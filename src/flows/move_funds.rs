//! Moves run to their end: LaMarge's makers first, then a bridge for the rest, every part counted
//! against `amount_in` in the journal.

use std::time::Duration;

use alloy_primitives::{Address, U256};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use tracing::Instrument as _;

use self::{
    bridging::{BridgePart, Placed},
    budget::{Amend, Part, Source},
};
use super::{
    DirectOutcome, DirectWait, PendingReason, Recipient, RouteLeg, RouteOutcome, RouteRequest,
    TradeTerms, TransferOutcome, TransferRequest, client_id,
    conversion::ConversionTerms,
    direct, groupable, poll_until, records, take,
    transfer::{TransferOut, TransferPointer, transfer_out_key, unsigned_reservation},
};
use crate::{
    Error, Result, SendStatus, Session, TransactionSender,
    api::{DirectRequest, MoveQuery, MoveRecipient, MoveRequest},
    deployments,
    model::{
        ArrivalState, BridgeFees, BridgeProvider, BridgeState, BridgeUnavailable, ConversionState,
        DirectState, Fill, FillState, Funding, Move, MoveCandidate, MoveEndpoint, MoveMode,
        MoveVenue, PaymentLeg, Route, TransferIntent, WithdrawalState,
    },
    protocol::{
        aster,
        checks::details::{self, changed, differs, unsupported},
        fees, relay,
    },
    types::{Amount, ClientId, MoveId, TransferId, VenueId},
};

mod bridging;
mod budget;

/// Bridges a leg tries, each after one that debited nothing.
const BRIDGE_ATTEMPTS: u32 = 4;

/// A move to run with [`Session::move_funds`].
///
/// Persist the request before the first call and run it again to resume; `client_move_id` with
/// other terms is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveFundsRequest {
    terms: MoveRequest,
    recipient: MoveRecipient,
    poll_interval: Duration,
    arrival_timeout: Duration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<MoveMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    providers: Option<Vec<BridgeProvider>>,
}

impl MoveFundsRequest {
    /// The move `terms` to `recipient`, polling every 2 s for up to 10 minutes per wait.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] when `recipient` is not the move's.
    pub fn new(terms: MoveRequest, recipient: MoveRecipient) -> Result<Self> {
        if recipient.wire() != terms.recipient {
            return Err(Error::InvalidRequest("recipient is not the move's".into()));
        }
        Ok(Self {
            terms,
            recipient,
            poll_interval: Duration::from_secs(2),
            arrival_timeout: Duration::from_secs(600),
            mode: None,
            providers: None,
        })
    }

    /// The first quote's mode, [`MoveMode::Fast`] when unset. A journalled plan keeps its own.
    #[must_use]
    pub fn mode(mut self, mode: MoveMode) -> Self {
        self.mode = Some(mode);
        self
    }

    /// Narrows the bridge providers, as [`MoveQuery::providers`]. A journalled plan keeps its own;
    /// an empty list leaves the move to LaMarge's makers.
    #[must_use]
    pub fn providers(mut self, providers: impl IntoIterator<Item = BridgeProvider>) -> Self {
        self.providers = Some(providers.into_iter().collect());
        self
    }

    /// Between reads while something arrives.
    #[must_use]
    pub const fn poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// How long to wait for each arrival before [`MoveOutcome::Pending`].
    #[must_use]
    pub const fn arrival_timeout(mut self, timeout: Duration) -> Self {
        self.arrival_timeout = timeout;
        self
    }

    /// The move's terms.
    pub const fn terms(&self) -> &MoveRequest {
        &self.terms
    }
}

/// The plan a move follows: its first quote, journalled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MovePlan {
    /// LaMarge's part, if its makers fill any.
    pub route: Option<Route>,
    /// What LaMarge's part takes from the origin, in its token's base units.
    pub budget: Amount,
    /// What neither part carries for a lasting reason, in the origin token's base units.
    pub unallocated: Amount,
    /// Why.
    pub reason: Option<String>,
    /// Why no bridge leaves the origin, whatever the amount.
    pub blocked: Option<BridgeUnavailable>,
    /// The plan's bridge provider; `None` when it priced none (Relay, or each narrowed provider in
    /// turn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<BridgeProvider>,
    /// Its bridge's fees as quoted, in destination base units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fees: Option<BridgeFees>,
    /// The narrowing ([`MoveFundsRequest::providers`]); `None` for every carried provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<BridgeProvider>>,
    /// The first quote's [`candidates`](crate::model::MoveQuote::candidates), if any.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::model::candidates_or_none"
    )]
    pub candidates: Option<Vec<MoveCandidate>>,
}

/// Journalled for a narrowed plan without a provider, so that versions without narrowing refuse it.
const NO_PROVIDER: &str = "none";

impl MovePlan {
    /// The providers the move's bridges try in turn.
    fn bridge_providers(&self) -> Vec<BridgeProvider> {
        match (&self.provider, &self.providers) {
            (Some(provider), _) => vec![provider.clone()],
            (None, Some(narrowed)) => narrowed.clone(),
            (None, None) => vec![BridgeProvider::Relay],
        }
    }

    fn journalled(&self) -> Self {
        let mut plan = self.clone();
        if plan.providers.is_some() && plan.provider.is_none() {
            let Ok(none) = NO_PROVIDER.parse();
            plan.provider = Some(none);
        }
        plan
    }

    /// As read back from the journal.
    fn read(mut self) -> Self {
        if self.provider.as_ref().is_some_and(|provider| provider.as_str() == NO_PROVIDER) {
            self.provider = None;
        }
        self
    }
}

#[derive(Serialize, Deserialize)]
struct Unrouted {
    providers: Vec<BridgeProvider>,
}

/// How a move run ended.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum MoveOutcome {
    /// Every part placed and the move closed.
    Closed(Box<Move>),
    /// Nothing failed; run the same request again later.
    Pending {
        /// The move.
        move_id: MoveId,
        /// What it waits for.
        reason: MoveWait,
    },
}

/// What a pending move waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MoveWait {
    /// LaMarge's payment from a wallet has not executed.
    Payment,
    /// The funds have not reached the payer's wallet.
    Withdrawal,
    /// A bridge awaits signatures, its deposit's outcome, an approval or its expiry.
    Bridge,
    /// The route's second take cannot meet the move's floor yet.
    Route,
    /// The sender sent nothing. A bridge deposit is asked again through a new bridge; a GMX
    /// withdrawal is never asked again and is released once it expires.
    NotSent,
    /// LaMarge's transfer waits.
    Transfer(PendingReason),
}

fn same_endpoint(a: &MoveEndpoint, b: &MoveEndpoint) -> bool {
    a.venue == b.venue
        && (a.venue != MoveVenue::Wallet || (a.chain_id == b.chain_id && a.token == b.token))
}

/// An address in any case, or a Lighter account index exactly.
fn same_recipient(value: &str, recipient: &str) -> bool {
    if recipient.bytes().all(|byte| byte.is_ascii_digit()) {
        return value == recipient;
    }
    matches!((value.parse::<Address>(), recipient.parse::<Address>()), (Ok(a), Ok(b)) if a == b)
}

/// Whether an unpaid part's transfer is cancelled before its funds are counted: not taken,
/// cancelled, withdrawal-funded or converting.
fn dismissable(intent: &TransferIntent) -> bool {
    let converting = intent.conversion.as_ref().is_some_and(|conversion| {
        matches!(
            conversion.state.as_ref().unwrap_or(&ConversionState::Prepared),
            ConversionState::Prepared | ConversionState::Pending
        )
    });
    intent.take_id.is_none()
        && intent.cancelled_at.is_none()
        && intent.withdrawal.is_none()
        && !converting
}

/// Whether no payment of a take executed, and none can any more.
fn never_paid(fills: &[Fill]) -> bool {
    !fills.is_empty()
        && fills
            .iter()
            .all(|fill| fill.state == FillState::Expired && fill.payment_leg == PaymentLeg::None)
}

/// An account's venue, or the escrow venue on a wallet's chain (none on BSC, Base or Ethereum).
fn move_venue(endpoint: &MoveEndpoint) -> Option<VenueId> {
    if endpoint.venue == MoveVenue::Wallet {
        return [VenueId::Hyperliquid, VenueId::Polymarket, VenueId::Gmx].into_iter().find(
            |venue| {
                deployments::chain(venue).is_some_and(|chain| Some(chain.id) == endpoint.chain_id)
            },
        );
    }
    let Ok(venue) = endpoint.venue.as_str().parse::<VenueId>();
    deployments::chain(&venue).is_some().then_some(venue)
}

/// The least a take to a wallet on `to` delivers so its recipient receives `least`: Polygon's swap
/// bound inverted, rounded up.
fn delivery_floor(to: &VenueId, least: U256) -> Result<U256> {
    let out = if *to == VenueId::Polymarket {
        let bps = U256::from(deployments::WALLET_SWAP_MIN_BPS);
        least.checked_mul(U256::from(10_000u16)).ok_or(differs(details::AMOUNT))?.div_ceil(bps)
    } else {
        least
    };
    if fees::minimum_received(to, out).is_none_or(|received| received < least) {
        return Err(differs(details::AMOUNT).into());
    }
    Ok(out)
}

/// A Lighter origin's transfer amount (`external` less `fees.origin`) and that fee; `None` when
/// unpriced or the fee takes it all.
fn lighter_part(
    plan: &MovePlan,
    terms: &MoveRequest,
    external: U256,
    unplaced: &mut Unplaced,
) -> Result<Option<(U256, U256)>> {
    let Some(fees) = &plan.fees else {
        unplaced.add(external, BridgeUnavailable::ProviderUnavailable.as_str());
        return Ok(None);
    };
    let units = relay::relay_endpoint(&terms.to, false)?.units;
    let decimals = units.saturating_sub(deployments::LIGHTER.decimals);
    let fee = fees.origin.get() / U256::from(10u8).pow(U256::from(decimals));
    if external <= fee {
        unplaced.add(external, BridgeUnavailable::BelowMinimum.as_str());
        return Ok(None);
    }
    Ok(Some((external - fee, fee)))
}

impl Session {
    /// The plan `request` follows: its first quote, journalled. Call it first to choose signers
    /// from LaMarge's route.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] when the move's id was planned with other terms or names an
    /// unsupported provider; `Verification(Differs)` when the quote does not add up to `amount_in`
    /// or takes a provider outside the narrowing, or when a move to a Base or Ethereum wallet pays
    /// another than its payer.
    pub async fn move_plan(&self, request: &MoveFundsRequest) -> Result<MovePlan> {
        let narrowed = request.providers.as_deref().map(BridgeProvider::narrowing).transpose()?;
        let terms = &request.terms;
        relay::check_own_wallet(&terms.to, terms.payer, request.recipient.into())?;
        let key = self.record_key(&format!("move:{}:plan", terms.client_move_id));
        let _turn = self.journal().lock(&key).await;
        let pinned = self.record_key(&format!("move:{}:request", terms.client_move_id));
        match records::load::<MoveRequest>(self.journal(), &pinned).await? {
            Some(saved) if saved != *terms => {
                let message = format!("move {} names another move", terms.client_move_id);
                return Err(Error::InvalidRequest(message.into()));
            }
            Some(_) => {}
            None => records::save(self.journal(), &pinned, terms, false).await?,
        }
        if let Some(plan) = records::load::<MovePlan>(self.journal(), &key).await? {
            let plan = plan.read();
            if narrowed.is_some() && plan.providers != narrowed {
                tracing::warn!(
                    client_move_id = %terms.client_move_id,
                    "move planned with other bridge providers: keeping the plan's"
                );
            }
            return Ok(plan);
        }
        let plan = self.plan_for(request, narrowed).await?;
        records::save(self.journal(), &key, &plan.journalled(), false).await?;
        Ok(plan)
    }

    /// A passing bridge refusal keeps the rest for the bridge, tried once LaMarge's part ran.
    async fn plan_for(
        &self,
        request: &MoveFundsRequest,
        narrowed: Option<Vec<BridgeProvider>>,
    ) -> Result<MovePlan> {
        let terms = &request.terms;
        let mut query = MoveQuery::new(
            terms.from.clone(),
            terms.to.clone(),
            terms.amount_in,
            terms.min_out,
            request.recipient,
        )
        .payer(terms.payer);
        if let Some(bps) = terms.max_fee_bps {
            query = query.max_fee_bps(bps);
        }
        query = query.mode(request.mode.clone().unwrap_or(MoveMode::Fast));
        if let Some(providers) = &narrowed {
            query = query.providers(providers.iter().cloned());
        }
        let quote = self.moves().quote(&query).await?;
        if quote.bridge.as_ref().is_some_and(|bridge| !bridge.provider.allowed(narrowed.as_deref()))
        {
            return Err(differs(details::MOVE_PLAN).into());
        }
        let budget = quote.lamarge.as_ref().map_or(Amount::ZERO, |part| part.budget);
        let bridged = quote.bridge.as_ref().map_or(U256::ZERO, |bridge| bridge.amount_in.get());
        let total = budget
            .get()
            .checked_add(bridged)
            .and_then(|sum| sum.checked_add(quote.unallocated.get()));
        if total != Some(terms.amount_in.get()) {
            return Err(differs(details::MOVE_PLAN).into());
        }
        let refusal = quote.bridge_unavailable;
        let refused = refusal.as_ref().map(|reason| reason.as_str().to_owned());
        let passing = refusal.as_ref().is_some_and(|reason| !bridging::is_lasting(reason));
        let blocked = refusal.filter(|reason| {
            matches!(
                reason,
                BridgeUnavailable::HyperliquidMode
                    | BridgeUnavailable::Unsupported
                    | BridgeUnavailable::Disabled
            )
        });
        let reason = (!passing).then(|| quote.unallocated_reason.or(refused));
        Ok(MovePlan {
            route: quote.lamarge.map(|part| part.route),
            budget,
            unallocated: if passing { Amount::ZERO } else { quote.unallocated },
            reason: reason.flatten(),
            blocked,
            fees: quote.bridge.as_ref().map(|bridge| bridge.fees.clone()),
            provider: quote.bridge.map(|bridge| bridge.provider),
            providers: narrowed,
            candidates: quote.candidates,
        })
    }

    /// [`Self::move_funds_with`] for a move that sends nothing from a wallet.
    pub async fn move_funds(&self, request: &MoveFundsRequest) -> Result<MoveOutcome> {
        self.move_funds_with(request, None).await
    }

    /// Moves `amount_in`: LaMarge's makers first, as far as they fill at the floor rate, then a
    /// bridge for the rest. A Polymarket or GMX origin first withdraws the rest to the payer's
    /// wallet. A LaMarge part that ends unpaid frees its share: what reached the wallet is bridged,
    /// what stayed at the origin is unallocated as `lamarge_unpaid`.
    ///
    /// A route from Lighter or Aster is signed at once ([`RouteRequest::grouped`]), its delivery
    /// between kept in escrow; one LaMarge cannot group goes leg by leg, except through GMX, whose
    /// second take would need the payer's own `transferOut` and its gas: it ends unpaid.
    ///
    /// `sender` sends the wallet's transactions. Running the same request again resumes: nothing is
    /// paid or signed twice.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] before any request when the payer is not the session's address
    ///   or a provider is unsupported.
    /// - `Verification(Changed)` naming the term when the move, a part or a bridge differs from the
    ///   request.
    /// - As [`Self::transfer`] and [`Self::route`] for LaMarge's part.
    ///
    /// Timeouts end in [`MoveOutcome::Pending`].
    pub async fn move_funds_with(
        &self,
        request: &MoveFundsRequest,
        sender: Option<&dyn TransactionSender>,
    ) -> Result<MoveOutcome> {
        let id = &request.terms.client_move_id;
        let span = tracing::info_span!("lamarge.move", client_move_id = %id);
        let run = MoveRun { session: self, request, sender };
        Box::pin(run.run().instrument(span)).await
    }
}

struct MoveRun<'a> {
    session: &'a Session,
    request: &'a MoveFundsRequest,
    sender: Option<&'a dyn TransactionSender>,
}

/// One bridge to place; `origin_fee` is the origin's withdrawal fee on top (Aster's).
struct Leg {
    id: ClientId,
    amount: U256,
    from_wallet: bool,
    origin_fee: U256,
}

/// What LaMarge's unpaid part left in the payer's wallet: from then on its whole share.
#[derive(Debug, Serialize, Deserialize)]
struct Freed {
    amount: Amount,
}

/// What no part carries, and the first reason why.
struct Unplaced {
    amount: U256,
    reason: Option<String>,
}

impl Unplaced {
    /// Aster's withdrawal stays in the payer's BSC wallet, said so: a later move carries it.
    fn refused(&mut self, leg: &Leg, why: &str, aster: bool) {
        self.add(leg.amount + leg.origin_fee, why);
        if aster && leg.from_wallet {
            self.reason = Some("left_in_wallet".to_owned());
        }
    }

    /// Keeps the first reason.
    fn add(&mut self, amount: U256, why: &str) {
        if amount.is_zero() {
            return;
        }
        self.amount += amount;
        self.reason.get_or_insert_with(|| why.to_owned());
    }
}

enum Moved {
    Credited,
    Refused,
    /// Not final: a wait to end the run on, or none to read again.
    Waiting(Option<MoveWait>),
}

/// An Aster withdrawal moves whole millionths of its 18-decimal USDT, the six decimals its
/// signed amount is checked in: one with more is never signed. Aster itself pays out eight.
fn aster_withdrawal_step() -> U256 {
    deployments::ASTER.step()
}

/// Another store's Aster withdrawal for the move, only followed here.
#[derive(Serialize, Deserialize)]
struct Following {}

enum Withdrawn {
    /// Recorded: followed to its arrival.
    Recorded,
    /// Nothing left Aster, for this lasting reason.
    Ended(&'static str),
    /// Another store's withdrawal for the move is recorded.
    Following,
}

enum AsterOut {
    /// What arrived in the BSC wallet, Aster's fee on top of it, and whether this store signed it
    /// rather than following another store's withdrawal.
    Arrived(U256, U256, bool),
    /// Nothing for the bridge, for this lasting reason.
    Ended(&'static str),
    /// A wait to end the run on.
    Wait(MoveWait),
}

/// Why LaMarge's part stopped short of an outcome.
enum Stop {
    Wait(MoveWait),
    Failed(Error),
    /// Its route was committed and its first payment never executed: nothing left the origin.
    Unpaid,
}

impl MoveRun<'_> {
    fn terms(&self) -> &MoveRequest {
        &self.request.terms
    }

    fn key(&self, record: &str) -> String {
        self.session.record_key(&format!("move:{}:{record}", self.terms().client_move_id))
    }

    fn pending(id: MoveId, reason: MoveWait) -> MoveOutcome {
        MoveOutcome::Pending { move_id: id, reason }
    }

    async fn run(&self) -> Result<MoveOutcome> {
        let (session, terms) = (self.session, self.terms());
        if terms.payer != session.address() {
            return Err(Error::InvalidRequest("move payer differs from the session".into()));
        }
        let journal = session.journal();
        let _turn = journal.lock(&self.key("turn")).await;
        let plan = session.move_plan(self.request).await?;
        let mut current = self.check(session.moves().create(terms).await?)?;
        let move_id = current.id;
        let from = move_venue(&terms.from);
        // Where a Polymarket withdrawal or an unpaid LaMarge part's funding lands.
        let wallet =
            from.as_ref().and_then(deployments::chain).map(|chain| (chain.id, chain.token));

        let freed_key = self.key("freed");
        let mut freed =
            records::load::<Freed>(journal, &freed_key).await?.map(|freed| freed.amount);
        if let (Some(route), None) = (&plan.route, freed) {
            if current.closed_at.is_none() {
                let part = Part::new("lamarge", plan.budget, Source::Origin);
                budget::reserve(session, terms, part).await?;
            }
            match self.lamarge(&plan, route, &current).await {
                Ok(()) => {}
                Err(Stop::Wait(reason)) => return Ok(Self::pending(move_id, reason)),
                Err(stop) => {
                    let withdrawn = match self.release(move_id, stop).await {
                        Ok(withdrawn) => withdrawn,
                        Err(Error::QuoteUnavailable(_)) => {
                            return Ok(Self::pending(move_id, MoveWait::Route));
                        }
                        Err(error) => return Err(error),
                    };
                    budget::amend(session, terms, "lamarge", Amend::Freed(withdrawn)).await?;
                    records::save(journal, &freed_key, &Freed { amount: withdrawn }, false).await?;
                    freed = Some(withdrawn);
                }
            }
        }

        if current.closed_at.is_none() {
            let amount_in = terms.amount_in.get();
            let mut unplaced =
                Unplaced { amount: plan.unallocated.get(), reason: plan.reason.clone() };
            let unallocated = unplaced.amount;
            let lamarge = match (&plan.route, freed) {
                (None, _) => U256::ZERO,
                (Some(_), Some(withdrawn)) => withdrawn.get(),
                (Some(_), None) => plan.budget.get(),
            };
            let external = amount_in
                .checked_sub(unallocated)
                .and_then(|rest| rest.checked_sub(lamarge))
                .ok_or(differs(details::MOVE_PLAN))?;
            let recovered = freed.map_or(U256::ZERO, Amount::get);
            let leg = |suffix: &str, amount: U256, from_wallet: bool, origin_fee: U256| {
                let id = client_id(format!("{move_id}.{suffix}"))?;
                Ok::<_, Error>(Leg { id, amount, from_wallet, origin_fee })
            };
            let origin = &terms.from.venue;
            let mut legs = Vec::new();
            if let Some(blocked) = &plan.blocked {
                // No bridge leaves this origin: only what reached the wallet is bridged.
                unplaced.add(external, blocked.as_str());
                legs.push(leg("r", recovered, true, U256::ZERO)?);
            } else if matches!(origin, MoveVenue::Polymarket | MoveVenue::Gmx | MoveVenue::Aster) {
                let (moved, fee) =
                    match self.withdrawn(move_id, &plan, freed, external, &mut unplaced).await? {
                        Ok(moved) => moved,
                        Err(wait) => return Ok(Self::pending(move_id, wait)),
                    };
                legs.push(leg("b", moved + recovered, true, fee)?);
            } else if *origin == MoveVenue::Lighter {
                if let Some((amount, fee)) = lighter_part(&plan, terms, external, &mut unplaced)? {
                    legs.push(leg("b", amount, false, fee)?);
                }
            } else {
                legs.push(leg("b", external, false, U256::ZERO)?);
                legs.push(leg("r", recovered, true, U256::ZERO)?);
            }
            let mut prepared = false;
            for leg in legs.iter().filter(|leg| !leg.amount.is_zero()) {
                match self.place(move_id, leg, wallet, &plan).await? {
                    Placed::Refused(why) => {
                        unplaced.refused(leg, &why, *origin == MoveVenue::Aster);
                    }
                    Placed::Bridge(bridge) => prepared |= bridge.state == BridgeState::Prepared,
                    Placed::Waiting(wait) => return Ok(Self::pending(move_id, wait)),
                }
            }
            if prepared {
                return Ok(Self::pending(move_id, MoveWait::Bridge));
            }
            let why = unplaced.reason.filter(|_| !unplaced.amount.is_zero());
            let unallocated = Amount::new(unplaced.amount);
            let closed = session.moves().close(move_id, unallocated, why.as_deref()).await?;
            current = self.check(closed)?;
        }
        let read = self.check(session.moves().get(current.id).await?)?;
        Ok(MoveOutcome::Closed(Box::new(read)))
    }

    fn check(&self, answer: Move) -> Result<Move> {
        let terms = self.terms();
        let ok = answer.client_move_id == terms.client_move_id
            && same_endpoint(&answer.from, &terms.from)
            && same_endpoint(&answer.to, &terms.to)
            && answer.amount_in == terms.amount_in
            && answer.min_out == terms.min_out
            && answer.payer == terms.payer
            && same_recipient(&answer.recipient, &terms.recipient)
            && answer.max_fee_bps == terms.max_fee_bps;
        if ok { Ok(answer) } else { Err(changed(details::MOVE).into()) }
    }

    /// LaMarge's part; from a wallet, run until its payment pulled the funds.
    #[expect(clippy::too_many_lines, reason = "the TypeScript runLamarge(), step by step")]
    async fn lamarge(
        &self,
        plan: &MovePlan,
        route: &Route,
        opened: &Move,
    ) -> std::result::Result<(), Stop> {
        let move_id = opened.id;
        let failed = |error: Error| Stop::Failed(error);
        let (session, terms) = (self.session, self.terms());
        let from =
            move_venue(&terms.from).ok_or_else(|| failed(differs(details::MOVE_PLAN).into()))?;
        let to = move_venue(&terms.to).ok_or_else(|| {
            failed(Error::InvalidRequest("no LaMarge venue on the destination chain".into()))
        })?;
        let native_usdc = deployments::POLYMARKET.wallet_token;
        let conversion = (terms.from.venue == MoveVenue::Wallet
            && terms.from.token.is_some()
            && terms.from.token == native_usdc)
            .then(|| ConversionTerms::new(plan.budget, route.amount_in));
        let wallet_destination = terms.to.venue == MoveVenue::Wallet;
        let wallet_token = deployments::chain(&to).and_then(|chain| chain.wallet_token);
        let ok = route.from == from
            && route.to == to
            && (conversion.is_some() || route.amount_in == plan.budget)
            && (!wallet_destination
                || (terms.to.token.is_some() && terms.to.token == wallet_token));
        if !ok {
            return Err(failed(differs(details::MOVE_PLAN).into()));
        }
        // To a Polygon wallet, the pUSD floor covers the native-USDC floor after the swap bound.
        let part = relay::part_floor(plan.budget.get(), terms.min_out.get(), terms.amount_in.get())
            .ok_or_else(|| failed(differs(details::AMOUNT).into()))?;
        let least = if wallet_destination { delivery_floor(&to, part) } else { Ok(part) }
            .map_err(failed)?;
        let recipient = match self.request.recipient {
            MoveRecipient::LighterAccount { owner, .. } => Recipient::Account(owner),
            MoveRecipient::Address(address) if wallet_destination => Recipient::Wallet(address),
            MoveRecipient::Address(address) => Recipient::Account(address),
        };
        let funding =
            if terms.from.venue == MoveVenue::Wallet { Funding::Wallet } else { Funding::Venue };
        let id = client_id(format!("{move_id}.t")).map_err(failed)?;
        let (poll, arrival) = (self.request.poll_interval, self.request.arrival_timeout);
        let paid_by = match route.legs.as_slice() {
            [_] => {
                let mut trade =
                    TradeTerms::new(from, to, route.amount_in, Amount::new(least), recipient)
                        .funding(funding);
                trade.max_fee_bps = terms.max_fee_bps;
                let mut transfer = TransferRequest::new(id, trade)
                    .move_id(move_id)
                    .poll_interval(poll)
                    .arrival_timeout(arrival);
                if let Some(conversion) = conversion {
                    transfer = transfer.conversion(conversion);
                }
                let outcome = match self.sender {
                    Some(sender) => session.transfer_with(&transfer, sender).await,
                    None => session.transfer(&transfer).await,
                };
                match outcome.map_err(failed)? {
                    TransferOutcome::Filled { intent, .. } => intent.id,
                    TransferOutcome::Pending { reason, .. } => {
                        return Err(Stop::Wait(MoveWait::Transfer(reason)));
                    }
                }
            }
            [first, second] => {
                // The first take's floor is its share of the part's; the second keeps the whole
                // floor.
                let first_least =
                    relay::part_floor(first.amount_out.get(), least, route.amount_out.get())
                        .ok_or_else(|| failed(differs(details::AMOUNT).into()))?;
                let mut then = RouteLeg::new(second.amount_in, Amount::new(least));
                if let Some(bps) = terms.max_fee_bps {
                    then = then.max_fee_bps(bps);
                }
                let grouped = groupable(&from, &first.to).then_some(&first.to);
                let mut ask = RouteRequest::new(
                    id.clone(),
                    (from, first.to.clone(), to),
                    route.amount_in,
                    Amount::new(first_least),
                    then,
                    recipient,
                )
                .funding(funding)
                .move_id(move_id)
                .keep_floor(true)
                .poll_interval(poll)
                .arrival_timeout(arrival);
                if let Some(bps) = terms.max_fee_bps {
                    ask = ask.max_fee_bps(bps);
                }
                if let Some(conversion) = conversion {
                    ask = ask.conversion(conversion);
                }
                match self.route(&id, ask, grouped).await {
                    Ok(RouteOutcome::Settled { first_fills, .. })
                        if grouped.is_some() && never_paid(&first_fills) =>
                    {
                        return Err(Stop::Unpaid);
                    }
                    Ok(RouteOutcome::Settled { first, .. }) => first.id,
                    Ok(RouteOutcome::Pending { reason, .. }) => {
                        return Err(Stop::Wait(MoveWait::Transfer(reason)));
                    }
                    // A first take no book pays frees the share; a second that cannot meet the
                    // floor waits.
                    Err(error) => return Err(failed(error)),
                }
            }
            _ => return Err(failed(differs(details::MOVE_PLAN).into())),
        };
        if terms.from.venue == MoveVenue::Hyperliquid || opened.closed_at.is_some() {
            return Ok(());
        }
        let paid = || async {
            let intent = session.transfers().get(paid_by).await?;
            let paying = match intent.take_id {
                Some(take) => session.takes().get(take).await?.take.fills,
                None => Vec::new(),
            };
            Ok((!paying.iter().any(|fill| take::reserved(&fill.state))).then_some(()))
        };
        poll_until(Instant::now() + arrival, self.request.poll_interval, paid)
            .await
            .map_err(failed)?
            .ok_or(Stop::Wait(MoveWait::Payment))
    }

    /// Runs LaMarge's route `id`, signed at once when `grouped` names the venue between: see
    /// [`Session::move_funds_with`]. One already running leg by leg goes on so.
    async fn route(
        &self,
        id: &ClientId,
        ask: RouteRequest,
        grouped: Option<&VenueId>,
    ) -> Result<RouteOutcome> {
        let session = self.session;
        // A grouped route writes no pointer: its first transfer is never run alone.
        let pointer = session.record_key(&format!("transfer:{id}"));
        let leg_by_leg =
            records::load::<TransferPointer>(session.journal(), &pointer).await?.is_some();
        let Some(via) = grouped.filter(|_| !leg_by_leg) else {
            return session.route_with(&ask, None, self.sender).await;
        };
        let grouped = ask.clone().grouped(true);
        let outcome = session.route_with(&grouped, None, self.sender).await;
        let Err(Error::RouteNotCommitted { transfer, reason, .. }) = &outcome else {
            return outcome;
        };
        tracing::info!(%transfer, %reason, %via, "route not signed at once");
        if *via != VenueId::Gmx {
            return session.route_with(&ask, None, self.sender).await;
        }
        if let Some(take) = session.transfers().get(*transfer).await?.take_id {
            let fills = session.takes().get(take).await?.take.fills;
            // Signed alone, by a run whose journal is lost: only leg by leg goes on.
            if !fills.iter().all(|fill| fill.signed_at.is_none() && unsigned_reservation(fill)) {
                return session.route_with(&ask, None, self.sender).await;
            }
            // Released now rather than at its expiry, so that the move ends on this run.
            if fills.iter().any(|fill| fill.state != FillState::Expired)
                && let Err(error) = session.takes().cancel(take).await
            {
                tracing::warn!(%take, %error, "the route's unsigned take not released");
            }
        }
        outcome
    }

    /// What LaMarge's part moved to the wallet once every transfer ended unpaid; otherwise the
    /// error that stopped it. Unfunded, untaken transfers are cancelled first.
    async fn release(&self, move_id: MoveId, stop: Stop) -> Result<Amount> {
        let Stop::Failed(error) = stop else { return Ok(Amount::ZERO) };
        let session = self.session;
        let mut ids: Vec<TransferId> = session
            .moves()
            .get(move_id)
            .await?
            .transfers
            .iter()
            .map(|part| part.id.into())
            .collect();
        let pointer = session.record_key(&format!("transfer:{move_id}.t"));
        if let Some(known) = records::load::<TransferPointer>(session.journal(), &pointer).await?
            && !ids.contains(&known.intent)
        {
            ids.push(known.intent);
        }
        if ids.is_empty() {
            return if bridging::answered(&error) { Ok(Amount::ZERO) } else { Err(error) };
        }
        let mut moved = U256::ZERO;
        for id in ids {
            let mut intent = session.transfers().get(id).await?;
            if dismissable(&intent) {
                // The move ends on the error that stopped it, not on the cancellation's.
                if let Err(cancel) = session.transfers().cancel(id).await {
                    tracing::warn!(transfer = %id, error = %cancel, "unpaid transfer not cancelled");
                    return Err(error);
                }
                intent = session.transfers().get(id).await?;
            }
            let ended = match intent.take_id {
                Some(_) => intent.take_final == Some(true),
                None => intent.cancelled_at.is_some(),
            };
            let settled = intent
                .withdrawal
                .as_ref()
                .is_none_or(|withdrawal| super::withdraw::is_final(&withdrawal.state));
            let converting = intent.conversion.as_ref().is_some_and(|conversion| {
                conversion.state.as_ref() != Some(&ConversionState::Expired)
            });
            let unsigned = match intent.take_id {
                Some(take) => {
                    session.takes().get(take).await?.take.fills.iter().all(unsigned_reservation)
                }
                None => true,
            };
            // A `transferOut` counts once its funds arrived; one unseen or unknown may still move
            // them.
            let out = session.record_key(&transfer_out_key(id));
            let sent_out = match records::load::<TransferOut>(session.journal(), &out).await? {
                None => Some(U256::ZERO),
                Some(asked) if asked.arrived => Some(asked.amount.get()),
                Some(asked) if asked.hash.is_none() => {
                    matches!(super::status(self.sender, &asked.id).await, SendStatus::NotSent)
                        .then_some(U256::ZERO)
                }
                Some(_) => None,
            };
            let Some(sent_out) = sent_out.filter(|_| ended && settled && !converting && unsigned)
            else {
                return Err(error);
            };
            if let Some(withdrawal) =
                intent.withdrawal.filter(|withdrawal| withdrawal.state == WithdrawalState::Relayed)
            {
                moved += withdrawal.amount.get();
            }
            moved += sent_out;
        }
        Ok(Amount::new(moved))
    }

    /// What a Polymarket or GMX origin withdraws for the bridge: what a counted withdrawal asks,
    /// else `external` less the freed share left at the origin.
    async fn wallet_share(
        &self,
        plan: &MovePlan,
        freed: Option<Amount>,
        external: U256,
    ) -> Result<U256> {
        if let Some(asked) = budget::counted(self.session, self.terms(), self.wallet_part()).await?
        {
            return Ok(asked.get());
        }
        let unpriced = match (&plan.route, freed) {
            (Some(_), Some(withdrawn)) => plan.budget.get().saturating_sub(withdrawn.get()),
            _ => U256::ZERO,
        };
        Ok(external.saturating_sub(unpriced))
    }

    fn wallet_part(&self) -> &'static str {
        if self.terms().from.venue == MoveVenue::Gmx { "gmx" } else { "withdrawal" }
    }

    /// What a venue origin moved to the wallet and Aster's fee; the rest goes to `unplaced`.
    async fn withdrawn(
        &self,
        move_id: MoveId,
        plan: &MovePlan,
        freed: Option<Amount>,
        external: U256,
        unplaced: &mut Unplaced,
    ) -> Result<std::result::Result<(U256, U256), MoveWait>> {
        let share = self.wallet_share(plan, freed, external).await?;
        let unpriced = external.checked_sub(share).ok_or(differs(details::MOVE_PLAN))?;
        unplaced.add(unpriced, "lamarge_unpaid");
        if self.terms().from.venue == MoveVenue::Aster {
            return self.aster_withdrawn(move_id, plan, share, unplaced).await;
        }
        let moved = match self.to_wallet(move_id, share).await? {
            Ok(moved) => moved,
            Err(wait) => return Ok(Err(wait)),
        };
        if moved < share {
            unplaced.add(share, "withdrawal_refused");
        }
        Ok(Ok((moved, U256::ZERO)))
    }

    /// What arrived of `share` on BSC and Aster's fee; the rest goes to `unplaced`.
    async fn aster_withdrawn(
        &self,
        move_id: MoveId,
        plan: &MovePlan,
        share: U256,
        unplaced: &mut Unplaced,
    ) -> Result<std::result::Result<(U256, U256), MoveWait>> {
        if share.is_zero() {
            return Ok(Ok((U256::ZERO, U256::ZERO)));
        }
        Ok(Ok(match self.aster_to_wallet(move_id, plan, share).await? {
            AsterOut::Arrived(moved, fee, own) => {
                // Below a millionth, past Aster's withdrawable, or another store's smaller
                // withdrawal: the rest is left unallocated.
                let rest = share.saturating_sub(moved + fee);
                let why = if rest < aster_withdrawal_step() {
                    "below_minimum"
                } else if own {
                    "withdrawal_refused"
                } else {
                    "withdrawal_recorded"
                };
                unplaced.add(rest, why);
                (moved, fee)
            }
            AsterOut::Ended(reason) => {
                unplaced.add(share, reason);
                // Aster's payout may still land in the wallet: this reason wins.
                if reason == "arrival_unseen" {
                    unplaced.reason = Some(reason.to_owned());
                }
                (U256::ZERO, U256::ZERO)
            }
            AsterOut::Wait(wait) => return Ok(Err(wait)),
        }))
    }

    /// Withdraws `share` to the session's BSC wallet once, then follows its `arrival`; one the move
    /// already shows is only followed.
    async fn aster_to_wallet(
        &self,
        move_id: MoveId,
        plan: &MovePlan,
        share: U256,
    ) -> Result<AsterOut> {
        let (session, terms) = (self.session, self.terms());
        let name = self.wallet_part();
        let following = session.record_key(&format!("withdrawal:{move_id}.w:following"));
        let ended = |reason: &'static str| async move {
            budget::amend(session, terms, name, Amend::Release).await?;
            Ok::<_, Error>(AsterOut::Ended(reason))
        };
        let mut decided = None;
        let deadline = Instant::now() + self.request.arrival_timeout;
        loop {
            let current = session.moves().get(move_id).await?;
            match current.withdrawals.iter().find_map(|part| part.arrival.clone()) {
                Some(arrival) if arrival.state == ArrivalState::Arrived => {
                    let (moved, fee) = (arrival.amount.get(), arrival.fee.get());
                    let part = Part::new(name, Amount::new(moved + fee), Source::Origin);
                    budget::reserve(session, terms, part).await?;
                    budget::amend(session, terms, name, Amend::Credit(arrival.amount)).await?;
                    let id = client_id(format!("{move_id}.w"))?;
                    let own = super::withdraw::journalled(session, &id).await?.is_some()
                        && records::load::<Following>(session.journal(), &following)
                            .await?
                            .is_none();
                    return Ok(AsterOut::Arrived(moved, fee, own));
                }
                Some(arrival) if arrival.state == ArrivalState::Unseen => {
                    return ended("arrival_unseen").await;
                }
                Some(_) => {}
                None => {
                    // Another store's withdrawal no longer shows: refused.
                    if records::load::<Following>(session.journal(), &following).await?.is_some() {
                        return ended("withdrawal_refused").await;
                    }
                    let (out, fee) = match decided {
                        Some(decided) => decided,
                        None => match self.aster_withdrawal(move_id, plan, share).await? {
                            Ok((out, fee)) => {
                                // The whole part, whatever the withdrawable leaves of it: every
                                // later run sees the same part.
                                let part = Part::new(name, Amount::new(share), Source::Origin);
                                budget::reserve(session, terms, part).await?;
                                *decided.insert((out, fee))
                            }
                            Err(reason) => return Ok(AsterOut::Ended(reason)),
                        },
                    };
                    match self.aster_withdraw(move_id, out, fee).await? {
                        Withdrawn::Recorded => {}
                        Withdrawn::Ended(reason) => return ended(reason).await,
                        // Another store's withdrawal: followed, never signed here.
                        Withdrawn::Following => {
                            records::save(session.journal(), &following, &Following {}, true)
                                .await?;
                        }
                    }
                }
            }
            if Instant::now() >= deadline {
                return Ok(AsterOut::Wait(MoveWait::Withdrawal));
            }
            tokio::time::sleep(self.request.poll_interval).await;
        }
    }

    async fn aster_withdraw(&self, move_id: MoveId, amount: U256, fee: U256) -> Result<Withdrawn> {
        use crate::error::Reason;
        let id = client_id(format!("{move_id}.w"))?;
        let request = super::WithdrawalRequest::new(
            id,
            VenueId::Aster,
            Amount::new(amount),
            super::WithdrawTo::Signer,
        )
        .move_id(move_id)
        .chain(aster::CHAIN_ID)
        .max_fee(Amount::new(fee));
        Ok(match self.session.withdraw(&request).await {
            Ok(withdrawal) if withdrawal.state == WithdrawalState::Refused => {
                Withdrawn::Ended("withdrawal_refused")
            }
            Ok(_) => Withdrawn::Recorded,
            Err(Error::WithdrawalRefused { .. }) => Withdrawn::Ended("withdrawal_refused"),
            Err(error) if super::withdraw::refusal(&error) => {
                Withdrawn::Ended("withdrawal_refused")
            }
            // Nothing was recorded.
            Err(error) if error.api().and_then(|api| api.reason()) == Some(&Reason::GasShort) => {
                Withdrawn::Ended("gas_short")
            }
            Err(error)
                if error.api().and_then(|api| api.reason())
                    == Some(&Reason::WithdrawalRecorded) =>
            {
                Withdrawn::Following
            }
            Err(error) => return Err(error),
        })
    }

    /// What an Aster withdrawal of `amount` delivers and its fee: the journalled one's, else
    /// `amount`, at most the withdrawable, less the current fee floored to a millionth. A lasting
    /// reason when unpriced, past the floor or the plan's fee, or when the withdrawable leaves less
    /// than the floor.
    async fn aster_withdrawal(
        &self,
        move_id: MoveId,
        plan: &MovePlan,
        amount: U256,
    ) -> Result<std::result::Result<(U256, U256), &'static str>> {
        let id = client_id(format!("{move_id}.w"))?;
        if let Some((out, max_fee)) = super::withdraw::journalled(self.session, &id).await? {
            // Signed once: that withdrawal, never another. Less than the part when the
            // withdrawable capped it, possibly lower on a run deciding again after one that
            // stopped before signing.
            let fee = max_fee.map_or(U256::ZERO, Amount::get);
            if out.get().checked_add(fee).is_none_or(|signed| signed > amount) {
                return Err(changed(details::MOVE_PLAN).into());
            }
            return Ok(Ok((out.get(), fee)));
        }
        if plan.fees.is_none() {
            return Ok(Err(BridgeUnavailable::ProviderUnavailable.as_str()));
        }
        let chains = self.session.withdrawals().chains(&VenueId::Aster).await?;
        let Some(bsc) = chains.chains.iter().find(|chain| chain.chain_id == aster::CHAIN_ID) else {
            return Ok(Err("withdrawal_refused"));
        };
        let fee = bsc.fee.get();
        let net = |amount: U256| {
            let out = amount.saturating_sub(fee);
            out - out % aster_withdrawal_step()
        };
        let out = net(amount);
        if out.is_zero() {
            return Ok(Err(BridgeUnavailable::BelowMinimum.as_str()));
        }
        // At most one destination unit per dollar arrives: it must cover the part's floor.
        let terms = self.terms();
        let units = relay::relay_endpoint(&terms.to, false)?.units;
        let decimals = deployments::ASTER.decimals.saturating_sub(units);
        let scale = U256::from(10u8).pow(U256::from(decimals));
        let floor = relay::part_floor(amount, terms.min_out.get(), terms.amount_in.get())
            .ok_or(differs(details::MOVE_PLAN))?;
        let priced = plan.fees.as_ref().map(|fees| fees.origin.get().saturating_mul(scale));
        if out / scale < floor || priced.is_some_and(|priced| fee > priced) {
            return Ok(Err(BridgeUnavailable::Slippage.as_str()));
        }
        // Aster pays LaMarge's makers in whole millionths, each rounded up, so it may hold less
        // than the part the plan counts.
        let out = out.min(net(bsc.withdrawable.get()));
        if out.is_zero() || out / scale < floor {
            return Ok(Err("withdrawal_refused"));
        }
        Ok(Ok((out, fee)))
    }

    /// What a Polymarket or GMX origin credited to the payer's wallet; zero when refused, failed or
    /// expired.
    async fn to_wallet(
        &self,
        move_id: MoveId,
        amount: U256,
    ) -> Result<std::result::Result<U256, MoveWait>> {
        if amount.is_zero() {
            return Ok(Ok(U256::ZERO));
        }
        let (session, terms) = (self.session, self.terms());
        let gmx = terms.from.venue == MoveVenue::Gmx;
        let name = self.wallet_part();
        let part = Part::new(name, Amount::new(amount), Source::Origin);
        budget::reserve(session, terms, part).await?;
        let deadline = Instant::now() + self.request.arrival_timeout;
        loop {
            let moved = if gmx {
                self.gmx_withdrawal(move_id, amount).await?
            } else {
                self.venue_withdrawal(move_id, amount).await?
            };
            match moved {
                Moved::Credited => {
                    budget::amend(session, terms, name, Amend::Credit(Amount::new(amount))).await?;
                    return Ok(Ok(amount));
                }
                Moved::Refused => {
                    budget::amend(session, terms, name, Amend::Release).await?;
                    return Ok(Ok(U256::ZERO));
                }
                Moved::Waiting(Some(wait)) => return Ok(Err(wait)),
                Moved::Waiting(None) if Instant::now() >= deadline => {
                    return Ok(Err(MoveWait::Withdrawal));
                }
                Moved::Waiting(None) => tokio::time::sleep(self.request.poll_interval).await,
            }
        }
    }

    async fn venue_withdrawal(&self, move_id: MoveId, amount: U256) -> Result<Moved> {
        let id = client_id(format!("{move_id}.w"))?;
        let withdrawal = super::WithdrawalRequest::new(
            id,
            VenueId::Polymarket,
            Amount::new(amount),
            super::WithdrawTo::Signer,
        )
        .move_id(move_id);
        let state = match self.session.withdraw(&withdrawal).await {
            Ok(withdrawal) => withdrawal.state,
            Err(Error::WithdrawalRefused { .. }) => WithdrawalState::Refused,
            Err(error) if super::withdraw::refusal(&error) => WithdrawalState::Refused,
            Err(error) => return Err(error),
        };
        Ok(match state {
            WithdrawalState::Relayed => Moved::Credited,
            WithdrawalState::Refused => Moved::Refused,
            _ => Moved::Waiting(None),
        })
    }

    async fn gmx_withdrawal(&self, move_id: MoveId, amount: U256) -> Result<Moved> {
        let token = deployments::GMX.token;
        let id = client_id(format!("{move_id}.g"))?;
        let request =
            DirectRequest::gmx_withdrawal(id, self.terms().payer, token, Amount::new(amount))
                .move_id(move_id);
        Ok(match direct::run(self.session, &request, self.sender).await? {
            DirectOutcome::Operation(operation) => match operation.state {
                DirectState::Confirmed => Moved::Credited,
                DirectState::Failed | DirectState::Expired => Moved::Refused,
                _ => Moved::Waiting(None),
            },
            DirectOutcome::Waiting(DirectWait::NotSent) => Moved::Waiting(Some(MoveWait::NotSent)),
            DirectOutcome::Waiting(_) => Moved::Waiting(Some(MoveWait::Withdrawal)),
        })
    }

    /// Tries the plan's providers in turn, the next only after `unsupported` (nothing created).
    async fn place(
        &self,
        move_id: MoveId,
        leg: &Leg,
        wallet: Option<(u64, Address)>,
        plan: &MovePlan,
    ) -> Result<Placed> {
        let no_route = BridgeUnavailable::Unsupported.as_str();
        let providers = plan.bridge_providers();
        let (journal, key) = (self.session.journal(), self.key(&format!("unrouted:{}", leg.id)));
        let mut unrouted = records::load::<Unrouted>(journal, &key).await?.map(|u| u.providers);
        let mut last = Placed::Refused(no_route.to_owned());
        for (index, provider) in providers.iter().enumerate() {
            if unrouted.as_ref().is_some_and(|known| known.contains(provider)) {
                continue;
            }
            // The leg's own id first: earlier journals hold it.
            let id = if index == 0 {
                leg.id.clone()
            } else {
                client_id(format!("{}.{provider}", leg.id))?
            };
            match self.attempts(move_id, leg, &id, wallet, provider, plan).await? {
                Placed::Refused(why) if why == no_route && index + 1 < providers.len() => {
                    let known = unrouted.get_or_insert_with(Vec::new);
                    known.push(provider.clone());
                    let record = Unrouted { providers: known.clone() };
                    records::save(journal, &key, &record, false).await?;
                    last = Placed::Refused(why);
                }
                placed => return Ok(placed),
            }
        }
        Ok(last)
    }

    async fn attempts(
        &self,
        move_id: MoveId,
        leg: &Leg,
        id: &ClientId,
        wallet: Option<(u64, Address)>,
        provider: &BridgeProvider,
        plan: &MovePlan,
    ) -> Result<Placed> {
        let from_wallet = if leg.from_wallet {
            Some(wallet.ok_or(unsupported(details::BRIDGE_ORIGIN))?)
        } else {
            None
        };
        for attempt in 0..BRIDGE_ATTEMPTS {
            let id = if attempt == 0 { id.clone() } else { client_id(format!("{id}.{attempt}"))? };
            let part = BridgePart {
                move_id,
                request: self.terms(),
                recipient: self.request.recipient,
                id,
                amount_in: Amount::new(leg.amount),
                from_wallet,
                origin_fee: Amount::new(leg.origin_fee),
                provider: provider.clone(),
                providers: plan.providers.as_deref(),
                poll_interval: self.request.poll_interval,
                arrival_timeout: self.request.arrival_timeout,
            };
            let mut placed = bridging::run(self.session, &part, self.sender).await?;
            // An unsigned quote past its deadline counts until the API reads it expired.
            if let Placed::Bridge(bridge) = &placed
                && bridge.state == BridgeState::Prepared
                && !bridging::in_time(bridge, self.session.transport().now().timestamp())
            {
                if !self.expired(bridge.id).await? {
                    return Ok(Placed::Waiting(MoveWait::Bridge));
                }
                placed = bridging::run(self.session, &part, self.sender).await?;
            }
            match &placed {
                Placed::Bridge(bridge) if bridging::is_dead(&bridge.state) => {}
                _ => return Ok(placed),
            }
        }
        Ok(Placed::Refused("bridge_failed".to_owned()))
    }

    async fn expired(&self, id: crate::types::BridgeId) -> Result<bool> {
        let deadline = Instant::now() + self.request.arrival_timeout;
        let ended = || async {
            Ok(bridging::is_final(&self.session.bridges().get(id).await?.state).then_some(()))
        };
        Ok(poll_until(deadline, self.request.poll_interval, ended).await?.is_some())
    }
}

#[cfg(test)]
mod tests;
