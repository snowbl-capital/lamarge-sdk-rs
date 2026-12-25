//! Bridges of a move: the order checked against the caller's terms, then `HyperCore` payloads
//! signed or wallet transactions returned. The caller runs the move and keeps its budget.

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
        signing::Verified,
    },
    transport::{Call, ops},
    types::{Amount, SignatureBytes},
};

/// What a bridge must do, from the caller's records, never from the API.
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

impl From<MoveRecipient> for Recipient {
    fn from(recipient: MoveRecipient) -> Self {
        match recipient {
            MoveRecipient::Address(address) => Self::Address(address),
            MoveRecipient::LighterAccount { index, .. } => Self::Lighter(index),
        }
    }
}

impl BridgeTerms {
    /// A bridge of `amount_in` (origin base units) for the move `request`. Its floor is its share
    /// of `min_out`, rounded up; an account destination receives the whole output.
    pub fn for_move(
        request: &MoveRequest,
        recipient: MoveRecipient,
        amount_in: Amount,
    ) -> Result<Self> {
        Self::for_move_after_fee(request, recipient, amount_in, Amount::ZERO)
    }

    /// [`Self::for_move`] from a payer's wallet a venue withdrawal filled, `origin_fee` on top of
    /// `amount_in`; the floor is the share of both.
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

    /// From the payer's Lighter account `index`, checked on Lighter as its own.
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
            recipient: self.recipient.into(),
            amount_in: self.amount_in.get(),
            min_out: self.min_out.get(),
            credit: self.account_credit.map(Amount::get),
            payer_account: self.payer_account,
        }
    }

    /// A Lighter recipient is still owned by the address the move names.
    pub(super) async fn check_owner(&self, session: &Session) -> Result<()> {
        if let MoveRecipient::LighterAccount { index, owner } = self.recipient
            && lighter_owner(session.transport(), index).await? != Some(owner)
        {
            return Err(changed(details::DESTINATION_OWNER).into());
        }
        Ok(())
    }

    /// A `HyperCore`-origin bridge's nonce mapping and `SendAsset`, its nonce checked at the
    /// client's clock.
    pub(super) fn hypercore_payloads(
        &self,
        session: &Session,
        bridge: &Bridge,
        checked: Checked,
    ) -> Result<[Verified; 2]> {
        let nonce = bridge.nonce.ok_or(differs(details::NONCE))?.get();
        let now_ms = session.transport().now().timestamp_millis();
        let nonce = relay::check_bridge_nonce(nonce, now_ms)?;
        let expect = self.expectation();
        Ok(relay::hypercore_payloads(checked, &expect, nonce, bridge.source_dex.as_deref())?)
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
    /// An `approve` of exactly `amount_in` toward the provider's pinned contract, when the
    /// allowance is short or unknown.
    pub approve: Option<ContractCall>,
    /// The deposit: Relay's, or CCTP's burn.
    pub deposit: ContractCall,
    /// The payer's funds as the server read them; `None` when it cannot read the chain (BSC).
    pub funding: Option<BridgeFunding>,
}

#[derive(Serialize)]
pub(super) struct SignaturesBody {
    pub(super) authorization: SignatureBytes,
    pub(super) send_asset: SignatureBytes,
}

impl Session {
    /// Checks a `HyperCore`-origin bridge's order against `terms`, signs Relay's nonce mapping and
    /// `SendAsset`, and submits both. The same nonce makes one send at most: keep it with the
    /// bridge's id and compare before signing again.
    ///
    /// Before each bridge, check from your records that the move's parts that may still debit stay
    /// within its `amount_in`.
    ///
    /// # Errors
    ///
    /// `Verification(..)` naming the field when the order differs from `terms` or the pins, or a
    /// Lighter recipient's owner differs; nothing is signed.
    pub async fn sign_bridge(&self, bridge: &Bridge, terms: &BridgeTerms) -> Result<Bridge> {
        let span = tracing::info_span!("lamarge.bridge", bridge = %bridge.id);
        async {
            let checked = check(self, bridge, terms).await?;
            let [authorization, send] = terms.hypercore_payloads(self, bridge, checked)?;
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

    /// A wallet-origin bridge's checked transactions: an `approve` when the allowance is short
    /// (always, where the server cannot read the chain), then the deposit. Send them yourself after
    /// [`Bridges::fence`](crate::api::Bridges::fence), and report each hash. A CCTP burn is handed
    /// out only within its signing window.
    ///
    /// # Errors
    ///
    /// As [`sign_bridge`](Self::sign_bridge); `Verification(Unsupported)` for a `HyperCore` origin;
    /// `Verification(Changed)` while the balance is below `amount_in`.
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

/// Only within the signing window: later, the fee may not cover Circle's forwarding.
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

async fn check(session: &Session, bridge: &Bridge, terms: &BridgeTerms) -> Result<Checked> {
    if bridge.provider != BridgeProvider::Relay {
        return Err(unsupported(details::BRIDGE_PROVIDER).into());
    }
    let now = session.transport().now().timestamp();
    let checked = relay::check_bridge_order(&bridge.order.data, &terms.expectation(), now)?;
    if checked.id != bridge.order.id {
        return Err(differs(details::ORDER_ID).into());
    }
    terms.check_owner(session).await?;
    Ok(checked)
}

#[cfg(test)]
mod tests;
