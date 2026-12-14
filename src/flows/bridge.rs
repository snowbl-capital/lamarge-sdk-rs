//! Bridges of a move: the order checked against the caller's own terms, then the `HyperCore`
//! payloads signed or the wallet transactions returned. The crate sends no transaction and runs
//! no move: the caller keeps the move's budget (see [`Session::sign_bridge`]).

use alloy_primitives::{Address, Bytes};
use serde::{Deserialize, Serialize};
use tracing::Instrument as _;

use super::lighter_owner;
use crate::{
    Error, Result, Session,
    api::{MoveRecipient, MoveRequest},
    error::{ApiError, Reason},
    model::{Bridge, BridgeFunding, BridgeProvider, MoveEndpoint},
    protocol::{
        cctp,
        checks::details::{self, changed, differs, unsupported},
        relay::{self, Checked, Expectation, Recipient, Transactions},
    },
    transport::{Call, ops},
    types::{Amount, SignatureBytes},
};

/// What a bridge must do, from the caller's own records, never from the API: its order must
/// match exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeTerms {
    pub(super) from: MoveEndpoint,
    pub(super) to: MoveEndpoint,
    pub(super) payer: Address,
    pub(super) recipient: MoveRecipient,
    pub(super) amount_in: Amount,
    pub(super) min_out: Amount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_credit: Option<Amount>,
    /// A Lighter origin's account index, the payer's, as Lighter shows it owned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) payer_account: Option<u64>,
}

impl BridgeTerms {
    /// A bridge of `amount_in` (origin base units) for the move `request`, as the caller
    /// created it: its floor is its share of the move's `min_out`, rounded up; a Polymarket, GMX
    /// or Aster account receives the whole output, at least the floor and the venue's minimum
    /// (Polymarket: 5 pUSD). `recipient` is the move's.
    pub fn for_move(
        request: &MoveRequest,
        recipient: MoveRecipient,
        amount_in: Amount,
    ) -> Result<Self> {
        Self::for_move_after_fee(request, recipient, amount_in, Amount::ZERO)
    }

    /// [`Self::for_move`] of a bridge from the payer's wallet that a venue's withdrawal filled
    /// at `origin_fee` on top of `amount_in` (Aster's fee), in the origin token's base units: the
    /// floor is the share of both, what the part took from the origin.
    pub fn for_move_after_fee(
        request: &MoveRequest,
        recipient: MoveRecipient,
        amount_in: Amount,
        origin_fee: Amount,
    ) -> Result<Self> {
        if recipient.wire() != request.recipient {
            return Err(Error::InvalidRequest("recipient is not the move's".into()));
        }
        let invalid = || Error::InvalidRequest("invalid bridge amount".into());
        if amount_in.get().is_zero() {
            return Err(invalid());
        }
        let part = amount_in.get().checked_add(origin_fee.get()).ok_or_else(invalid)?;
        let floor = relay::part_floor(part, request.min_out.get(), request.amount_in.get())
            .ok_or_else(invalid)?;
        let to = request.to.clone();
        let credit = relay::is_call_venue(&to.venue)
            .then(|| Amount::new(floor.max(relay::account_minimum(&to.venue))));
        Ok(Self {
            from: request.from.clone(),
            to,
            payer: request.payer,
            recipient,
            amount_in,
            min_out: Amount::new(floor),
            account_credit: credit,
            payer_account: None,
        })
    }

    /// From the payer's Lighter account `index`, which the caller checked on Lighter is its own.
    #[must_use]
    pub fn lighter_account(mut self, index: u64) -> Self {
        self.payer_account = Some(index);
        self
    }

    /// From the payer's `token` wallet on `chain_id` instead of the move's origin.
    #[must_use]
    pub fn from_wallet(mut self, chain_id: u64, token: Address) -> Self {
        self.from = MoveEndpoint::wallet(chain_id, token);
        self
    }

    pub(crate) fn expectation(&self) -> Expectation<'_> {
        Expectation {
            from: &self.from,
            to: &self.to,
            payer: self.payer,
            recipient: match self.recipient {
                MoveRecipient::Address(address) => Recipient::Address(address),
                MoveRecipient::LighterAccount { index, .. } => Recipient::Lighter(index),
            },
            amount_in: self.amount_in.get(),
            min_out: self.min_out.get(),
            credit: self.account_credit.map(Amount::get),
            payer_account: self.payer_account,
        }
    }
}

/// A transaction to send: `data` to `to`, value zero.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContractCall {
    /// The contract.
    pub to: Address,
    /// The calldata.
    pub data: Bytes,
}

/// A wallet-origin bridge's checked transactions, from the payer's wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WalletDeposit {
    /// The origin chain.
    pub chain_id: u64,
    /// The token deposited.
    pub token: Address,
    /// To send first, for exactly `amount_in`: the allowance toward the provider's pinned contract
    /// (Relay's depository, CCTP's `TokenMessengerV2`) is below it, or unknown.
    pub approve: Option<ContractCall>,
    /// The deposit: Relay's, or CCTP's burn.
    pub deposit: ContractCall,
    /// The payer's funds as the server read them; `None` when it cannot read the origin chain
    /// (BSC): the balance is then unchecked.
    pub funding: Option<BridgeFunding>,
}

#[derive(Serialize)]
struct SignaturesBody {
    authorization: SignatureBytes,
    send_asset: SignatureBytes,
}

impl Session {
    /// Signs a `HyperCore`-origin bridge: checks its order against `terms`, signs Relay's nonce
    /// mapping and the `SendAsset` to Relay's pinned depository with the session's key (the
    /// payer), and submits both. Signing again signs the same payloads while the API serves the
    /// bridge with the same nonce, which makes one send at most: a caller that holds that against
    /// the API too keeps the nonce with the bridge's id and compares it before signing again, as
    /// [`move_funds`](Self::move_funds) does in its journal.
    ///
    /// The crate runs no move: before each bridge, the caller checks that the move's parts not
    /// final without a debit (bridges not `failed` or `expired`, transfers at their take's
    /// `amount_in`, withdrawals feeding the bridge) stay within the move's `amount_in`, from its
    /// own records, and that the part's floor is at least its share of the move's `min_out`.
    ///
    /// # Errors
    ///
    /// `Verification(..)` naming the field when the order differs from `terms` or the pins, or
    /// when a Lighter recipient's owner on Lighter's API is not the one `terms` names; nothing is
    /// signed.
    pub async fn sign_bridge(&self, bridge: &Bridge, terms: &BridgeTerms) -> Result<Bridge> {
        let span = tracing::info_span!("lamarge.bridge", bridge = %bridge.id);
        async {
            let checked = check(self, bridge, terms).await?;
            let nonce = bridge.nonce.ok_or(differs(details::NONCE))?.get();
            let now_ms = self.transport().now().timestamp_millis();
            let nonce = relay::check_bridge_nonce(nonce, now_ms)?;
            let [authorization, send] = relay::hypercore_payloads(
                checked,
                &terms.expectation(),
                nonce,
                bridge.source_dex.as_deref(),
            )?;
            let body = SignaturesBody {
                authorization: self.sign(&authorization).await?,
                send_asset: self.sign(&send).await?,
            };
            let call = Call::new(&ops::SIGN_BRIDGE).segment(bridge.id).json(&body)?;
            self.transport().send(call, self.auth()).await
        }
        .instrument(span)
        .await
    }

    /// A wallet-origin bridge's transactions, after its order (Relay's, or CCTP's burn) is
    /// checked against `terms` and the payer's funds are read
    /// ([`Bridges::funding`](crate::api::Bridges::funding), for the payer, the origin token and the
    /// provider's pinned contract): the `approve` only when the allowance is below `amount_in`,
    /// then the deposit. Where the server has no reader for the
    /// origin chain (BSC, `chain_unread`), the `approve` always comes and the balance is unchecked;
    /// any other failure of the read is returned, to retry later. Send them yourself, fencing first with
    /// [`Bridges::fence`](crate::api::Bridges::fence) and reporting each broadcast hash. The
    /// caller keeps the move's budget as for [`sign_bridge`](Self::sign_bridge). A CCTP burn is
    /// handed out only within its signing window; one signed later still lands: report it, as it
    /// is followed, its fee possibly short of Circle's forwarding (then `stuck`).
    ///
    /// # Errors
    ///
    /// As [`sign_bridge`](Self::sign_bridge); `Verification(Unsupported)` for a `HyperCore`
    /// origin; `Verification(Changed)` while the balance is below `amount_in` (run it again once
    /// the funds arrived).
    pub async fn bridge_deposit(
        &self,
        bridge: &Bridge,
        terms: &BridgeTerms,
    ) -> Result<WalletDeposit> {
        let deposit = match bridge.provider {
            BridgeProvider::Relay => {
                let checked = check(self, bridge, terms).await?;
                let origin = relay::relay_endpoint(&terms.from, true)?;
                relay::bridge_transactions(checked.id, origin, terms.payer, terms.amount_in.get())
                    .ok_or(unsupported(details::BRIDGE_ORIGIN))?
            }
            _ => check_burn(bridge, terms, self.transport().now().timestamp())?,
        };
        let funding = match self.bridges().funding(bridge.id).await {
            Ok(funds) => Some(funds),
            Err(error) if error.api().and_then(ApiError::reason) == Some(&Reason::ChainUnread) => {
                None
            }
            Err(error) => return Err(error),
        };
        if let Some(funds) = &funding {
            if (funds.owner, funds.token, funds.spender)
                != (terms.payer, deposit.token, deposit.spender)
            {
                return Err(differs(details::BRIDGE_FUNDING).into());
            }
            if funds.balance < terms.amount_in {
                return Err(changed(details::WALLET_FUNDS).into());
            }
        }
        let short = funding.as_ref().is_none_or(|funds| funds.allowance < terms.amount_in);
        Ok(WalletDeposit {
            chain_id: deposit.chain_id,
            token: deposit.token,
            approve: short.then(|| ContractCall { to: deposit.token, data: deposit.approve }),
            deposit: ContractCall { to: deposit.spender, data: deposit.deposit },
            funding,
        })
    }
}

/// A CCTP bridge's burn, checked against `terms` and its own id, while its signing window is open:
/// its fee was read when the bridge was made, and a burn signed later may not cover Circle's
/// forwarding. Past it, ask for a new bridge.
fn check_burn(bridge: &Bridge, terms: &BridgeTerms, now: i64) -> Result<Transactions> {
    if i64::try_from(bridge.order.deadline).is_ok_and(|deadline| deadline <= now + 30) {
        return Err(details::stale(details::BRIDGE_DEADLINE).into());
    }
    let checked = cctp::check_burn(&bridge.order.data, &terms.expectation(), &bridge.provider)?;
    if checked.id != bridge.order.id {
        return Err(differs(details::ORDER_ID).into());
    }
    Ok(checked.transactions)
}

/// Relay's order, checked against `terms` and its own id; a Lighter recipient's owner read on
/// Lighter's API. Another provider's bridge is never signed here.
async fn check(session: &Session, bridge: &Bridge, terms: &BridgeTerms) -> Result<Checked> {
    if bridge.provider != BridgeProvider::Relay {
        return Err(unsupported(details::BRIDGE_PROVIDER).into());
    }
    let now = session.transport().now().timestamp();
    let checked = relay::check_bridge_order(&bridge.order.data, &terms.expectation(), now)?;
    if checked.id != bridge.order.id {
        return Err(differs(details::ORDER_ID).into());
    }
    if let MoveRecipient::LighterAccount { index, owner } = terms.recipient
        && lighter_owner(session.transport(), index).await? != Some(owner)
    {
        return Err(changed(details::DESTINATION_OWNER).into());
    }
    Ok(checked)
}

#[cfg(test)]
mod tests;
