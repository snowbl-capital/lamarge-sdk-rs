//! One bridge of a move, journalled: created or found again by its client id, its order checked
//! against the move's own terms, then signed (`HyperCore`) or sent through the host (a wallet),
//! each step journalled first. Stored signatures are submitted again, never signed anew; a
//! deposit of unknown outcome is never asked again.

use std::time::Duration;

use alloy_primitives::{Address, B256, U256};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::{
    MoveWait,
    budget::{self, Amend, Part, Source},
    same_endpoint, same_recipient,
};
use crate::{
    Error, Result, SendError, SendStatus, Session, Transaction, TransactionSender,
    api::{BridgeRequest, MoveRecipient, MoveRequest},
    deployments,
    error::{ErrorCode, Reason},
    flows::{BridgeTerms, lighter_owner, records, transfer::FRESH_SECONDS},
    model::{Bridge, BridgeFailure, BridgeProvider, BridgeState, BridgeUnavailable, MoveVenue},
    protocol::{
        cctp,
        checks::details::{self, changed, differs, stale, unsupported},
        relay::{self, Checked, Transactions},
    },
    transport::{Call, ops},
    types::{Amount, BridgeId, ClientId, HyperliquidNonce, MoveId, SignatureBytes, VenueId},
};

/// A bridge's order is signed or sent only while its deadline is further away than this.
const SIGNING_MARGIN_SECONDS: i64 = 30;

/// One bridge of a move.
pub(super) struct BridgePart<'a> {
    pub(super) move_id: MoveId,
    pub(super) request: &'a MoveRequest,
    pub(super) recipient: MoveRecipient,
    pub(super) id: ClientId,
    pub(super) amount_in: Amount,
    /// The payer's wallet on the origin chain, instead of the origin.
    pub(super) from_wallet: Option<(u64, Address)>,
    /// What the origin's withdrawal to that wallet cost on top of `amount_in` (Aster's fee).
    pub(super) origin_fee: Amount,
    /// The plan's provider.
    pub(super) provider: BridgeProvider,
    /// The providers the move was narrowed to; every carried one without it.
    pub(super) providers: Option<&'a [BridgeProvider]>,
    pub(super) poll_interval: Duration,
    pub(super) arrival_timeout: Duration,
}

/// Where a bridge run stopped.
pub(super) enum Placed {
    /// As last read: final, prepared and past signing, or under way.
    Bridge(Box<Bridge>),
    /// Refused at creation for a reason no later run changes.
    Refused(String),
    /// Nothing failed: run again later.
    Waiting(MoveWait),
}

/// What the part was created for: a stored record answers only the same part.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pinned {
    move_id: MoveId,
    client_move_id: ClientId,
    amount_in: Amount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from_wallet: Option<(u64, Address)>,
    /// Kept only when it is not Relay, so a part journalled before providers were named still
    /// matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider: Option<BridgeProvider>,
    /// Kept only when not zero, so a part journalled before still matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin_fee: Option<Amount>,
}

/// The bridge first created for the part, and its order.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    bridge: BridgeId,
    order: B256,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nonce: Option<HyperliquidNonce>,
}

/// A `HyperCore` bridge's signatures, each kept as soon as given.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Signed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authorization: Option<SignatureBytes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send_asset: Option<SignatureBytes>,
}

/// A Lighter bridge's L1 signature, kept as soon as given.
#[derive(Debug, Serialize, Deserialize)]
struct L1Signed {
    signature: SignatureBytes,
}

#[derive(Serialize)]
struct SignaturesBody {
    authorization: SignatureBytes,
    send_asset: SignatureBytes,
}

/// A transaction asked of the sender: saved before asking, with its hash once returned;
/// `unsent` once the sender said it sent nothing; for a deposit, `fenced` once this store holds
/// the bridge's fence, before the sender is asked.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
struct Asked {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hash: Option<B256>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unsent: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    fenced: bool,
}

/// Final states: nothing more debits or credits.
pub(super) fn is_final(state: &BridgeState) -> bool {
    matches!(
        state,
        BridgeState::Completed
            | BridgeState::Refunded
            | BridgeState::Stuck
            | BridgeState::Failed
            | BridgeState::Expired
    )
}

/// Final with nothing debited.
pub(super) fn is_dead(state: &BridgeState) -> bool {
    matches!(state, BridgeState::Failed | BridgeState::Expired)
}

/// Prepared and still signable at `now`: its order's deadline more than 30 s away, as the server
/// sends a `HyperCore` one until then; a burn, which has none of its own, its bridge's.
pub(super) fn in_time(bridge: &Bridge, now: i64) -> bool {
    let deadline = match bridge.provider {
        BridgeProvider::Relay => {
            bridge.order.data.pointer("/output/deadline").and_then(serde_json::Value::as_i64)
        }
        _ => i64::try_from(bridge.order.deadline).ok(),
    };
    bridge.state == BridgeState::Prepared
        && deadline.is_some_and(|deadline| deadline > now + SIGNING_MARGIN_SECONDS)
}

/// Bridge refusals no later run changes: what they leave is unallocated.
pub(super) fn is_lasting(reason: &BridgeUnavailable) -> bool {
    matches!(
        reason,
        BridgeUnavailable::InsufficientLiquidity
            | BridgeUnavailable::BelowMinimum
            | BridgeUnavailable::Unsupported
            | BridgeUnavailable::Slippage
            | BridgeUnavailable::HyperliquidMode
            | BridgeUnavailable::Disabled
            | BridgeUnavailable::Slow
            | BridgeUnavailable::GasShort
    )
}

/// A refusal the API answered: nothing was created.
pub(super) fn answered(error: &Error) -> bool {
    error.api().is_some_and(|api| !api.code().is_unknown())
}

/// A lasting refusal at creation, by its reason.
fn lasting(error: &Error) -> Option<String> {
    let api = error.api()?;
    let reason: BridgeUnavailable = match api.reason() {
        Some(reason) => {
            let Ok(reason) = reason.as_str().parse();
            reason
        }
        None if *api.code() == ErrorCode::Slippage => BridgeUnavailable::Slippage,
        None => return None,
    };
    is_lasting(&reason).then(|| reason.as_str().to_owned())
}

/// What `part`'s order must do, from its own terms: from the payer's wallet, or its Lighter
/// account, whose owner Lighter shows is the session's; the floor covering the origin's fee.
async fn terms_of(session: &Session, part: &BridgePart<'_>, lighter: bool) -> Result<BridgeTerms> {
    let venue_wallet = part.from_wallet.is_some() && part.request.from.venue != MoveVenue::Wallet;
    if part.origin_fee != Amount::ZERO && !venue_wallet && !lighter {
        return Err(Error::InvalidRequest(
            "an origin fee goes with a bridge from Lighter, or from the wallet a venue's withdrawal fills"
                .into(),
        ));
    }
    let mut terms = BridgeTerms::for_move_after_fee(
        part.request,
        part.recipient,
        part.amount_in,
        part.origin_fee,
    )?;
    if let Some((chain_id, token)) = part.from_wallet {
        terms = terms.from_wallet(chain_id, token);
    }
    if lighter {
        terms = terms.lighter_account(lighter_account(session).await?);
    }
    Ok(terms)
}

/// Runs the bridge `part`: see the module.
pub(super) async fn run(
    session: &Session,
    part: &BridgePart<'_>,
    sender: Option<&dyn TransactionSender>,
) -> Result<Placed> {
    if !part.provider.allowed(part.providers) {
        return Err(unsupported(details::BRIDGE_PROVIDER).into());
    }
    let lighter = part.request.from.venue == MoveVenue::Lighter && part.from_wallet.is_none();
    let terms = terms_of(session, part, lighter).await?;
    let journal = session.journal();
    let key =
        |record: &str| session.record_key(&format!("bridge:{}:{}{record}", part.move_id, part.id));
    let _turn = journal.lock(&key("")).await;
    let pinned = Pinned {
        move_id: part.move_id,
        client_move_id: part.request.client_move_id.clone(),
        amount_in: part.amount_in,
        from_wallet: part.from_wallet,
        provider: (part.provider != BridgeProvider::Relay).then(|| part.provider.clone()),
        // From Lighter the fee is always named, 0 included.
        origin_fee: (part.origin_fee != Amount::ZERO || lighter).then_some(part.origin_fee),
    };
    match records::load::<Pinned>(journal, &key(":request")).await? {
        Some(saved) if saved != pinned => {
            let message = format!("bridge {} names another bridge", part.id);
            return Err(Error::InvalidRequest(message.into()));
        }
        Some(_) => {}
        None => records::save(journal, &key(":request"), &pinned, false).await?,
    }
    let source = if part.from_wallet.is_some() { Source::Wallet } else { Source::Origin };
    let name = part.id.as_str();
    budget::reserve(session, part.request, Part::new(name, part.amount_in, source)).await?;

    let identity = records::load::<Identity>(journal, &key(":identity")).await?;
    let bridge = if let Some(identity) = &identity {
        session.bridges().get(identity.bridge).await?
    } else {
        let mut body =
            BridgeRequest::new(part.id.clone(), part.amount_in).provider(part.provider.clone());
        body = if lighter {
            body.lighter_fee(part.origin_fee)
        } else {
            body.origin_fee(part.origin_fee)
        };
        if let Some((chain_id, token)) = part.from_wallet {
            body = body.from_wallet(chain_id, token);
        }
        match session.bridges().create(part.move_id, &body).await {
            Ok(bridge) => bridge,
            Err(error) => {
                if answered(&error) {
                    budget::amend(session, part.request, name, Amend::Forget).await?;
                }
                if let Some(reason) = lasting(&error) {
                    return Ok(Placed::Refused(reason));
                }
                if error.code() == Some(&ErrorCode::VenueUnavailable) {
                    tracing::info!(%error, "bridge unavailable");
                    return Ok(Placed::Waiting(MoveWait::Bridge));
                }
                return Err(error);
            }
        }
    };
    let run = Run {
        session,
        part,
        terms: &terms,
        sender,
        identity: key(":identity"),
        deposit: key(":deposit"),
    };
    let order = run.check(&bridge).await?;
    // A burn's journal comes before its state: a hash journalled but never reported is reported
    // first.
    if bridge.provider != BridgeProvider::Relay
        && let Some(asked) = records::load::<Asked>(journal, &run.deposit).await?
        && asked
            .hash
            .is_some_and(|hash| !bridge.origin_txs.iter().any(|seen| seen.parse() == Ok(hash)))
    {
        return run.report(&bridge, &asked).await;
    }
    if is_final(&bridge.state) {
        if is_dead(&bridge.state) && !run.free(&bridge).await? {
            return Ok(Placed::Waiting(MoveWait::Bridge));
        }
        return Ok(Placed::Bridge(Box::new(bridge)));
    }
    match order {
        Order::Relay(checked) if terms.from.venue == MoveVenue::Hyperliquid => {
            run.hypercore(bridge, checked, &key(":signatures")).await
        }
        Order::Relay(checked) if lighter => run.lighter(bridge, checked, &key(":l1")).await,
        order => run.wallet(bridge, &order, &key(":deposit"), &key(":approval")).await,
    }
}

/// A bridge's order as checked: Relay's, or CCTP's burn.
enum Order {
    Relay(Checked),
    Burn(cctp::Checked),
}

impl Order {
    fn id(&self) -> B256 {
        match self {
            Self::Relay(checked) => checked.id,
            Self::Burn(burn) => burn.id,
        }
    }
}

struct Run<'a> {
    session: &'a Session,
    part: &'a BridgePart<'a>,
    terms: &'a BridgeTerms,
    sender: Option<&'a dyn TransactionSender>,
    identity: String,
    /// The deposit's journal: fenced, sent with its hash, or refused unsent.
    deposit: String,
}

impl Run<'_> {
    /// The bridge is the part's: its terms, its order (at any time: a final one is read after
    /// its deadline) and the identity first journalled. A dead one frees its budget.
    async fn check(&self, bridge: &Bridge) -> Result<Order> {
        let (part, terms) = (self.part, self.terms);
        let ok = bridge.move_id == part.move_id
            && bridge.client_bridge_id == part.id
            && bridge.provider == part.provider
            && bridge.amount_in == part.amount_in
            && bridge.origin_fee.unwrap_or(Amount::ZERO) == part.origin_fee
            && same_endpoint(&bridge.from, &terms.from)
            && same_endpoint(&bridge.to, &terms.to)
            && bridge.payer == self.session.address()
            && same_recipient(&bridge.recipient, &part.request.recipient)
            && bridge.min_out >= terms.min_out;
        if !ok {
            return Err(changed(details::BRIDGE).into());
        }
        let (data, expect) = (&bridge.order.data, &terms.expectation());
        let order = match part.provider {
            BridgeProvider::Relay => Order::Relay(relay::check_bridge_order(data, expect, 0)?),
            _ => Order::Burn(cctp::check_burn(data, expect, &part.provider)?),
        };
        if order.id() != bridge.order.id {
            return Err(differs(details::ORDER_ID).into());
        }
        let identity = Identity { bridge: bridge.id, order: order.id(), nonce: bridge.nonce };
        let journal = self.session.journal();
        match records::load::<Identity>(journal, &self.identity).await? {
            Some(saved) if saved != identity => return Err(changed(details::BRIDGE).into()),
            Some(_) => {}
            None => records::save(journal, &self.identity, &identity, false).await?,
        }
        if is_dead(&bridge.state) && self.free(bridge).await? {
            let name = part.id.as_str();
            budget::amend(self.session, part.request, name, Amend::Release).await?;
        }
        Ok(order)
    }

    fn now(&self) -> i64 {
        self.session.transport().now().timestamp()
    }

    /// Whether a dead bridge debited nothing for certain: Relay's by its state; a burn once expired
    /// unfenced, failed holding no hash while this store journalled none sent, or failed as
    /// reverted holding only the one hash its one prompt sent.
    async fn free(&self, bridge: &Bridge) -> Result<bool> {
        if bridge.provider == BridgeProvider::Relay || bridge.state == BridgeState::Expired {
            return Ok(true);
        }
        let asked = records::load::<Asked>(self.session.journal(), &self.deposit).await?;
        let held =
            |hash: B256| matches!(&bridge.origin_txs[..], [only] if only.parse() == Ok(hash));
        let reverted = bridge.failure == Some(BridgeFailure::Reverted)
            && asked.and_then(|asked| asked.hash).is_some_and(held);
        Ok(reverted || bridge.origin_txs.is_empty() && asked.is_none_or(|asked| asked.unsent))
    }

    /// A Lighter recipient is still owned by the address the move names.
    async fn owned(&self) -> Result<()> {
        if let MoveRecipient::LighterAccount { index, owner } = self.terms.recipient
            && lighter_owner(self.session.transport(), index).await? != Some(owner)
        {
            return Err(changed(details::DESTINATION_OWNER).into());
        }
        Ok(())
    }

    /// Signs the nonce mapping and the send, each journalled once given, then submits both.
    async fn hypercore(&self, bridge: Bridge, checked: Checked, key: &str) -> Result<Placed> {
        let journal = self.session.journal();
        let mut signed = records::load::<Signed>(journal, key).await?.unwrap_or_default();
        if signed.send_asset.is_none() {
            if !in_time(&bridge, self.now()) {
                return Ok(Placed::Bridge(Box::new(bridge)));
            }
            self.owned().await?;
            let nonce = bridge.nonce.ok_or(differs(details::NONCE))?.get();
            let now_ms = self.session.transport().now().timestamp_millis();
            let nonce = relay::check_bridge_nonce(nonce, now_ms)?;
            let [authorization, send] = relay::hypercore_payloads(
                checked,
                &self.terms.expectation(),
                nonce,
                bridge.source_dex.as_deref(),
            )?;
            if signed.authorization.is_none() {
                signed.authorization = Some(self.session.sign(&authorization).await?);
                records::save(journal, key, &signed, false).await?;
            }
            signed.send_asset = Some(self.session.sign(&send).await?);
            records::save(journal, key, &signed, false).await?;
        }
        let (Some(authorization), Some(send_asset)) = (signed.authorization, signed.send_asset)
        else {
            return Err(changed(details::BRIDGE).into());
        };
        if bridge.state != BridgeState::Prepared {
            return Ok(Placed::Bridge(Box::new(bridge)));
        }
        let body = SignaturesBody { authorization, send_asset };
        let call = Call::new(&ops::SIGN_BRIDGE).segment(bridge.id).json(&body)?;
        // Once signed, the bridge may still debit: a failure leaves it pending, never refused.
        match self.session.transport().send::<Bridge>(call, self.session.auth()).await {
            Ok(signed) => {
                self.check(&signed).await?;
                Ok(Placed::Bridge(Box::new(signed)))
            }
            Err(error) => {
                tracing::warn!(%error, "bridge signatures not accepted yet");
                Ok(Placed::Waiting(MoveWait::Bridge))
            }
        }
    }

    /// Signs the Lighter transfer the bridge names, rebuilt from the part's own terms and
    /// journalled once given, then submits it: never signed anew, as it binds the key's nonce.
    async fn lighter(&self, bridge: Bridge, checked: Checked, key: &str) -> Result<Placed> {
        let journal = self.session.journal();
        let signature = if let Some(saved) = records::load::<L1Signed>(journal, key).await? {
            saved.signature
        } else {
            if !in_time(&bridge, self.now()) {
                return Ok(Placed::Bridge(Box::new(bridge)));
            }
            self.owned().await?;
            let asked = bridge.lighter.as_ref().ok_or(differs(details::LIGHTER_TRANSFER))?;
            let index = deployments::slots(self.session.escrow_environment()).lighter_key_index;
            let nonce =
                asked.nonce.parse::<u64>().map_err(|_| differs(details::LIGHTER_TRANSFER))?;
            let terms = (index, nonce, self.part.origin_fee.get());
            let expect = self.terms.expectation();
            let message = asked.message.as_deref();
            let verified = relay::lighter_payload(checked, &expect, terms, message)?;
            let signature = self.session.sign(&verified).await?;
            records::save(journal, key, &L1Signed { signature }, false).await?;
            signature
        };
        if bridge.state != BridgeState::Prepared {
            return Ok(Placed::Bridge(Box::new(bridge)));
        }
        let body = serde_json::json!({ "l1_signature": signature });
        let call = Call::new(&ops::SIGN_BRIDGE).segment(bridge.id).json(&body)?;
        // Once signed, the bridge may still debit: a failure leaves it pending, never refused.
        match self.session.transport().send::<Bridge>(call, self.session.auth()).await {
            Ok(signed) => {
                self.check(&signed).await?;
                Ok(Placed::Bridge(Box::new(signed)))
            }
            Err(error) => {
                tracing::warn!(%error, "bridge signature not accepted yet");
                Ok(Placed::Waiting(MoveWait::Bridge))
            }
        }
    }

    /// Sends a wallet bridge's `approve` when the allowance is short, fences, then sends its
    /// deposit (Relay's, or CCTP's burn) through the host and reports it.
    async fn wallet(
        &self,
        bridge: Bridge,
        order: &Order,
        deposit_key: &str,
        approval_key: &str,
    ) -> Result<Placed> {
        let journal = self.session.journal();
        let deposit_id = format!("lamarge.bridge.{}.deposit", bridge.id);
        if let Some(mut asked) = records::load::<Asked>(journal, deposit_key).await? {
            // Journalled: the deposit is never asked again, only its outcome reported. Only a store
            // holding the fence asked the sender; one that lost it, or its answer, never says unsent.
            if asked.fenced && asked.hash.is_none() && !asked.unsent {
                match self.status(&deposit_id).await {
                    SendStatus::Sent(hash) => asked.hash = Some(hash),
                    SendStatus::NotSent => {
                        asked.unsent = true;
                        records::save(journal, deposit_key, &asked, true).await?;
                        return self.refused(&bridge, &asked).await;
                    }
                    _ => return Ok(Placed::Waiting(MoveWait::Bridge)),
                }
                records::save(journal, deposit_key, &asked, true).await?;
            }
            return self.report(&bridge, &asked).await;
        }
        if !in_time(&bridge, self.now()) {
            return Ok(Placed::Bridge(Box::new(bridge)));
        }
        let sender = self.sender.ok_or_else(|| {
            Error::InvalidRequest("a wallet bridge needs a transaction sender".into())
        })?;
        self.owned().await?;
        let amount = self.terms.amount_in.get();
        let burn = matches!(order, Order::Burn(_));
        let tx = match order {
            Order::Relay(checked) => {
                let origin = relay::relay_endpoint(&self.terms.from, true)?;
                relay::bridge_transactions(checked.id, origin, self.terms.payer, amount)
                    .ok_or(unsupported(details::BRIDGE_ORIGIN))?
            }
            Order::Burn(burn) => burn.transactions.clone(),
        };
        let allowance = match self.funds(bridge.id, &tx).await? {
            Ok(allowance) => allowance,
            Err(wait) => return Ok(Placed::Waiting(wait)),
        };
        let approved = records::load::<Asked>(journal, approval_key).await?;
        // Where the chain is unread (BSC), an approval sent once counts: the sender sends the
        // deposit after it from the same address.
        let short = match allowance {
            Some(allowance) => allowance < amount,
            None => approved.as_ref().is_none_or(|asked| asked.hash.is_none()),
        };
        if short
            && let Some(wait) = self.approve(sender, &bridge, &tx, approval_key, approved).await?
        {
            return Ok(Placed::Waiting(wait));
        }

        // A burn's fee was read when its bridge was made: past its signing window it may no longer
        // cover Circle's forwarding. Unfenced, it is left to expire and the move asks for another.
        if burn && !in_time(&bridge, self.now()) {
            return Ok(Placed::Bridge(Box::new(bridge)));
        }
        // Journalled, then fenced, before the prompt: only the first fence succeeds, and a lost
        // answer or a fence another store holds never prompts again.
        records::save(journal, deposit_key, &Asked::default(), false).await?;
        if let Err(error) = self.session.bridges().fence(bridge.id).await {
            tracing::warn!(%error, "bridge deposit not fenced");
            return Ok(Placed::Waiting(MoveWait::Bridge));
        }
        let fenced = Asked { fenced: true, ..Asked::default() };
        records::save(journal, deposit_key, &fenced, true).await?;
        if burn && !in_time(&bridge, self.now()) {
            let asked = Asked { unsent: true, ..fenced };
            records::save(journal, deposit_key, &asked, true).await?;
            return self.refused(&bridge, &asked).await;
        }
        let transaction = transaction(deposit_id, tx.chain_id, tx.spender, &tx.deposit);
        match sender.send(transaction).await {
            Ok(hash) => {
                let asked = Asked { hash: Some(hash), ..fenced };
                records::save(journal, deposit_key, &asked, true).await?;
                // The sender signs and broadcasts at once: a burn signed past its window cannot
                // be held back, so it is reported and followed, never replaced by a fresh bridge
                // that would burn twice. Its fee may fall short of Circle's forwarding: Circle
                // mints it later, or the bridge ends `stuck`.
                if burn && !in_time(&bridge, self.now()) {
                    tracing::warn!(bridge = %bridge.id, %hash, "a burn was signed past its window");
                }
                self.report(&bridge, &asked).await
            }
            Err(SendError::NotSent(error)) => {
                tracing::info!(%error, "bridge deposit not sent");
                let asked = Asked { unsent: true, ..fenced };
                records::save(journal, deposit_key, &asked, true).await?;
                self.refused(&bridge, &asked).await
            }
            Err(error) => {
                tracing::warn!(%error, "bridge deposit outcome unknown");
                Ok(Placed::Waiting(MoveWait::Bridge))
            }
        }
    }

    /// The sender sent no deposit: reported, which fails the bridge, and the run ends there, as
    /// the owner's refusal does; running again asks for a new bridge.
    async fn refused(&self, bridge: &Bridge, asked: &Asked) -> Result<Placed> {
        // As fenced: the bridge read before the fence is still `prepared`.
        let fenced = self.session.bridges().get(bridge.id).await?;
        self.check(&fenced).await?;
        match self.report(&fenced, asked).await? {
            Placed::Bridge(_) => Ok(Placed::Waiting(MoveWait::NotSent)),
            other => Ok(other),
        }
    }

    /// Reports the deposit's hash, or that none was sent, then reads the bridge.
    async fn report(&self, bridge: &Bridge, asked: &Asked) -> Result<Placed> {
        let bridges = self.session.bridges();
        let reported = match asked.hash {
            Some(hash) if !bridge.origin_txs.iter().any(|seen| seen.parse() == Ok(hash)) => {
                Some(bridges.report_transaction(bridge.id, hash).await)
            }
            None if asked.unsent
                && bridge.state == BridgeState::Submitting
                && bridge.origin_txs.is_empty() =>
            {
                Some(bridges.report_unsent(bridge.id).await)
            }
            _ => None,
        };
        let hashed = asked.hash.is_some() && matches!(reported, Some(Ok(_)));
        if let Some(Err(error)) = reported {
            tracing::warn!(%error, "bridge deposit not reported yet");
            return Ok(Placed::Waiting(MoveWait::Bridge));
        }
        let read = self.session.bridges().get(bridge.id).await?;
        // A burn that may have debited is never read as debiting nothing: the move waits, its
        // part counted, and no other bridge is made for it.
        if read.provider != BridgeProvider::Relay
            && is_dead(&read.state)
            && (hashed || !self.free(&read).await?)
        {
            return Ok(Placed::Waiting(MoveWait::Bridge));
        }
        self.check(&read).await?;
        Ok(Placed::Bridge(Box::new(read)))
    }

    /// The allowance toward the provider's pinned contract, `None` where the server reads no such
    /// chain (a BSC wallet origin); a wait while the funds are short of the deposit, or the
    /// chain did not answer. Funds a venue's withdrawal brings are never deposited unseen.
    async fn funds(
        &self,
        id: BridgeId,
        tx: &Transactions,
    ) -> Result<std::result::Result<Option<U256>, MoveWait>> {
        let funds = match self.session.bridges().funding(id).await {
            Ok(funds) => funds,
            Err(error) => {
                let reason = error.api().and_then(|api| api.reason());
                let withdrawn = self.part.from_wallet.is_some()
                    && self.part.request.from.venue != MoveVenue::Wallet;
                return match reason {
                    Some(Reason::ChainUnread) if withdrawn => Ok(Err(MoveWait::Withdrawal)),
                    Some(Reason::ChainUnread) => Ok(Ok(None)),
                    Some(Reason::ChainUnavailable) => Ok(Err(MoveWait::Bridge)),
                    _ => Err(error),
                };
            }
        };
        if (funds.owner, funds.token, funds.spender) != (self.terms.payer, tx.token, tx.spender) {
            return Err(differs(details::BRIDGE_FUNDING).into());
        }
        let age = self.session.transport().now() - funds.observed_at;
        if age.num_seconds() >= FRESH_SECONDS {
            return Err(stale(details::BRIDGE_FUNDING).into());
        }
        if funds.balance < self.terms.amount_in {
            return Ok(Err(MoveWait::Withdrawal));
        }
        Ok(Ok(Some(funds.allowance.get())))
    }

    /// Asks for the `approve` once, then waits until the allowance shows it; `None` once it
    /// does (or the chain is unread). One asked of unknown outcome is never asked again.
    async fn approve(
        &self,
        sender: &dyn TransactionSender,
        bridge: &Bridge,
        tx: &Transactions,
        key: &str,
        approved: Option<Asked>,
    ) -> Result<Option<MoveWait>> {
        let journal = self.session.journal();
        let id = format!("lamarge.bridge.{}.approve", bridge.id);
        let mut asked = approved;
        if let Some(known) = &mut asked
            && known.hash.is_none()
        {
            match self.status(&id).await {
                SendStatus::Sent(hash) => {
                    known.hash = Some(hash);
                    records::save(journal, key, known, true).await?;
                }
                SendStatus::NotSent => asked = None,
                _ => return Ok(Some(MoveWait::Bridge)),
            }
        }
        if asked.is_none() {
            records::save(journal, key, &Asked::default(), false).await?;
            let transaction = transaction(id, tx.chain_id, tx.token, &tx.approve);
            match sender.send(transaction).await {
                Ok(hash) => {
                    let asked = Asked { hash: Some(hash), ..Asked::default() };
                    records::save(journal, key, &asked, true).await?;
                }
                Err(SendError::NotSent(error)) => {
                    tracing::info!(%error, "bridge approval not sent");
                    records::delete(journal, key, true).await?;
                    return Ok(Some(MoveWait::NotSent));
                }
                Err(error) => {
                    tracing::warn!(%error, "bridge approval outcome unknown");
                    return Ok(Some(MoveWait::Bridge));
                }
            }
        }
        let deadline = Instant::now() + self.part.arrival_timeout;
        loop {
            match self.funds(bridge.id, tx).await? {
                Ok(None) => return Ok(None),
                Ok(Some(allowance)) if allowance >= self.terms.amount_in.get() => return Ok(None),
                Err(wait) => return Ok(Some(wait)),
                Ok(Some(_)) if Instant::now() >= deadline => return Ok(Some(MoveWait::Bridge)),
                Ok(Some(_)) => tokio::time::sleep(self.part.poll_interval).await,
            }
        }
    }

    /// What the sender knows of `id`; without a sender or a lookup, nothing.
    async fn status(&self, id: &str) -> SendStatus {
        match self.sender {
            Some(sender) => sender.status(id).await.unwrap_or(SendStatus::Unknown),
            None => SendStatus::Unknown,
        }
    }
}

/// The session's Lighter account index: the one linked to LaMarge, whose owner Lighter says is the
/// session's address.
async fn lighter_account(session: &Session) -> Result<u64> {
    let balances = session.account().balances().await?;
    let row = super::super::linked(&balances, &VenueId::Lighter, session.address())?;
    let index = row.venue_wallet.as_deref().and_then(|index| index.parse::<u64>().ok());
    let index = index.ok_or(changed(details::LINKED_ACCOUNT))?;
    if lighter_owner(session.transport(), index).await? != Some(session.address()) {
        return Err(changed(details::LINKED_ACCOUNT).into());
    }
    Ok(index)
}

fn transaction(id: String, chain_id: u64, to: Address, data: &[u8]) -> Transaction {
    Transaction { id, chain_id, to, data: data.to_vec(), value: U256::ZERO }
}
