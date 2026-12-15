//! Moves run to their end: LaMarge's makers first, as far as they fill at the move's floor rate,
//! then an external bridge (Relay) for the rest, every part attached to one move and counted
//! against its `amount_in` in the journal, so that no fund is left between two parts.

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
    TradeTerms, TransferOutcome, TransferRequest,
    conversion::ConversionTerms,
    direct, records,
    transfer::{TransferOut, transfer_out_key, unsigned_reservation},
};
use crate::{
    Error, Result, SendStatus, Session, TransactionSender,
    api::{DirectRequest, MoveQuery, MoveRecipient, MoveRequest},
    deployments,
    model::{
        ArrivalState, BridgeFees, BridgeProvider, BridgeState, BridgeUnavailable, ConversionState,
        DirectState, FillState, Funding, Move, MoveCandidate, MoveEndpoint, MoveMode, MoveVenue,
        Route, TransferIntent, WithdrawalState,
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

/// How many bridges a leg tries in turn, each after one that ended with nothing debited.
const BRIDGE_ATTEMPTS: u32 = 4;

/// A move to run with [`Session::move_funds`]: its terms as created, and its recipient.
///
/// Persist the whole request (it is serializable) before the first call, then run that same
/// request again to resume: its plan, its parts and their signatures are journalled under the
/// move's `client_move_id`, and the same id with other terms is refused.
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
    /// The move `terms` to `recipient`, the one `terms` was made with, reading every 2 s while
    /// funds, payments or approvals arrive, for up to 10 minutes each.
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

    /// The first quote's mode, [`MoveMode::Fast`] when unset. A plan already
    /// journalled keeps its own.
    #[must_use]
    pub fn mode(mut self, mode: MoveMode) -> Self {
        self.mode = Some(mode);
        self
    }

    /// Narrows the bridge providers the move may take, as [`MoveQuery::providers`]: its plan
    /// and every bridge of the move. The plan journals it, and a move already planned keeps its
    /// journalled narrowing, none for a plan journalled before narrowings, whatever a later run
    /// names (a warning is logged when it names another; unset, it says nothing). None leaves the
    /// move to LaMarge's makers, the rest unallocated as `unsupported`.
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

/// The plan a move follows: its first quote, kept in the journal and read back by every later
/// run.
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
    /// Why no bridge leaves the origin at all, whatever the amount.
    pub blocked: Option<BridgeUnavailable>,
    /// The bridge provider the plan takes; `None` when it priced no bridge, or for a plan
    /// journalled before providers were named, both bridged through Relay, or with a narrowing
    /// through each provider it allows in turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<BridgeProvider>,
    /// Its bridge's fees as quoted, in the destination token's base units (`origin`: Aster's
    /// withdrawal fee); `None` when it priced no bridge, or for a plan journalled before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fees: Option<BridgeFees>,
    /// The bridge providers the move was narrowed to ([`MoveFundsRequest::providers`]), in this
    /// crate's order; `None` for every one it carries out, as for a plan journalled before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<BridgeProvider>>,
    /// What its first quote ranked under the move's mode ([`crate::model::MoveQuote::candidates`]), the
    /// plan's own marked; `None` from a server before it, or for a plan journalled before.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::model::candidates_or_none"
    )]
    pub candidates: Option<Vec<MoveCandidate>>,
}

/// The provider a narrowed plan without one journals: an earlier version, which reads no
/// narrowing and bridges a plan without a provider through Relay, refuses it before any request.
const NO_PROVIDER: &str = "none";

impl MovePlan {
    /// The providers the move's bridges try in turn: the plan's; without one, Relay, or each the
    /// narrowing allows, none for a move narrowed to LaMarge's makers.
    fn bridge_providers(&self) -> Vec<BridgeProvider> {
        match (&self.provider, &self.providers) {
            (Some(provider), _) => vec![provider.clone()],
            (None, Some(narrowed)) => narrowed.clone(),
            (None, None) => vec![BridgeProvider::Relay],
        }
    }

    /// As journalled: a narrowed plan without a provider names [`NO_PROVIDER`].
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

/// The providers that answered a leg's bridge they have no route for (`unsupported`), each
/// journalled before the next is asked.
#[derive(Serialize, Deserialize)]
struct Unrouted {
    providers: Vec<BridgeProvider>,
}

/// How a move run ended.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum MoveOutcome {
    /// Every part placed and the move closed with what none carries: its parts settle on their
    /// own (`settling`), or did (`final`).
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
    /// LaMarge's payment from a wallet has not executed: a bridge from that wallet waits for it.
    Payment,
    /// The funds have not reached the payer's wallet, or are short of a bridge's deposit.
    Withdrawal,
    /// A bridge awaits its signatures' acceptance, its deposit's outcome, an approval or its
    /// expiry, or the provider is unavailable.
    Bridge,
    /// The route's second take cannot meet the move's floor yet.
    Route,
    /// The sender sent nothing (the owner declined, a signature timed out, gas was missing). A
    /// refused bridge deposit is asked again through a new bridge on the next run; a GMX
    /// withdrawal, which has no nonce, is never asked again: it is released once it expires.
    NotSent,
    /// LaMarge's transfer waits.
    Transfer(PendingReason),
}

/// An endpoint equal to another: the venue, and a wallet's chain and token.
fn same_endpoint(a: &MoveEndpoint, b: &MoveEndpoint) -> bool {
    a.venue == b.venue
        && (a.venue != MoveVenue::Wallet || (a.chain_id == b.chain_id && a.token == b.token))
}

/// An address, compared in any case, or a Lighter account index, compared exactly.
fn same_recipient(value: &str, recipient: &str) -> bool {
    if recipient.bytes().all(|byte| byte.is_ascii_digit()) {
        return value == recipient;
    }
    matches!((value.parse::<Address>(), recipient.parse::<Address>()), (Ok(a), Ok(b)) if a == b)
}

/// Whether an unpaid part's transfer is cancelled before its funds are counted: neither taken,
/// cancelled nor funded by a withdrawal, nor converting. LaMarge keeps a transfer whose
/// conversion is prepared or sent until the conversion resolves (it expires at its deadline).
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

/// The LaMarge venue an endpoint maps to: an account's own, or the escrow venue on a wallet's
/// chain (none on BSC).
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

/// The least a take to a wallet on `to` delivers so that its recipient receives `least`:
/// Polygon's swap bound inverted, rounded up.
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

/// What a Lighter origin's transfer carries of `external`, the part less Lighter's fee in the plan
/// (its bridge quote's `fees.origin`, in the destination's units), and that fee: the bridge's
/// floor still covers the whole part. Without a priced fee, or one taking the whole part, nothing
/// is sent and the part is unallocated.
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

fn client_id(text: String) -> Result<ClientId> {
    ClientId::new(text).map_err(|_| differs(details::CLIENT_REQUEST_ID).into())
}

impl Session {
    /// The plan `request` follows: its first quote ([`Moves::quote`](crate::api::Moves::quote)),
    /// journalled under the move's id and read back afterwards. Concurrent first reads share one
    /// quote. A caller choosing signers from LaMarge's route reads it the same way beforehand.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] when the move's id was planned with other terms, or before
    /// anything when the request names a provider this crate does not carry out;
    /// `Verification(Differs)` when the quote does not add up to the move's `amount_in`, or takes
    /// a provider the move was not narrowed to.
    pub async fn move_plan(&self, request: &MoveFundsRequest) -> Result<MovePlan> {
        let narrowed = request.providers.as_deref().map(BridgeProvider::narrowing).transpose()?;
        let terms = &request.terms;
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
            // The journalled narrowing wins, none for a plan journalled before narrowings: a run
            // never changes the providers its move's bridges may take. A run naming none has no
            // opinion: only one naming another is told.
            if narrowed.is_some() && plan.providers != narrowed {
                tracing::warn!(
                    client_move_id = %terms.client_move_id,
                    "move planned with another narrowing of its bridge providers: the plan keeps its own"
                );
            }
            return Ok(plan);
        }
        let plan = self.plan_for(request, narrowed).await?;
        records::save(self.journal(), &key, &plan.journalled(), false).await?;
        Ok(plan)
    }

    /// The move's plan from its first quote: LaMarge's part, and what neither part carries for
    /// a lasting reason. A passing bridge refusal keeps the rest for the bridge, tried once
    /// LaMarge's part ran.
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
        // A request naming no mode gets the plan from before modes: Relay only, nothing ranked.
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

    /// [`Self::move_funds_with`] without a transaction sender: a move whose parts send nothing
    /// from a wallet (a `HyperCore` bridge, LaMarge's part funded from a venue).
    pub async fn move_funds(&self, request: &MoveFundsRequest) -> Result<MoveOutcome> {
        self.move_funds_with(request, None).await
    }

    /// Moves `amount_in` from the move's origin to its destination: LaMarge's makers first, as far
    /// as they fill at the floor rate, then an external bridge for the rest, every part attached
    /// to one move ([`Moves::create`](crate::api::Moves::create)) and counted against its
    /// `amount_in` in the journal. The bridge starts once LaMarge's part ran, and once its
    /// payment executed when the bridge leaves a wallet. A Polymarket origin first withdraws the
    /// rest to the payer's wallet there, a GMX origin by the payer's own `transferOut` through
    /// `sender`. A LaMarge part that ends unpaid frees its share: what
    /// its funding withdrawal moved is bridged from the wallet; from a Polymarket or GMX origin,
    /// the rest of that share stays there, unallocated as `lamarge_unpaid`.
    /// What no part carries is declared when the move is closed, with its reason.
    ///
    /// `sender` sends the transactions of a wallet: a wallet bridge's `approve` and deposit, a
    /// Polygon conversion funding LaMarge's part, GMX's `transferOut`.
    ///
    /// Running the same request again resumes: the plan is the first one, LaMarge's part is
    /// followed and never paid twice, a bridge is found again by its id, its signatures
    /// submitted again and never signed anew, and a deposit of unknown outcome never asked
    /// again.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] before any request when the move's payer is not the session's
    ///   address, or names a bridge provider this crate does not carry out.
    /// - `Verification(Changed)` naming the term when the move, a part or a bridge is answered
    ///   with other terms than the request's.
    /// - As [`Self::transfer`] and [`Self::route`] for LaMarge's part.
    ///
    /// Waits that outlast the request's arrival timeout end in [`MoveOutcome::Pending`].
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

/// One bridge to place: its id, amount, whether it leaves the payer's wallet, and what the
/// origin's withdrawal there cost on top (Aster's fee).
struct Leg {
    id: ClientId,
    amount: U256,
    from_wallet: bool,
    origin_fee: U256,
}

/// What LaMarge's part left in the payer's wallet once it ended unpaid: its share of the move is
/// then that alone, and it never runs again.
#[derive(Debug, Serialize, Deserialize)]
struct Freed {
    amount: Amount,
}

/// The transfer flow's pointer to the transfer it runs under a client id.
#[derive(Deserialize)]
struct Pointer {
    intent: TransferId,
}

/// What no part carries, and the first reason why.
struct Unplaced {
    amount: U256,
    reason: Option<String>,
}

impl Unplaced {
    /// A leg its bridge refused: what it took from the origin. What Aster's withdrawal put in the
    /// payer's BSC wallet stays there, said so: a move from that wallet carries it later.
    fn refused(&mut self, leg: &Leg, why: &str, aster: bool) {
        self.add(leg.amount + leg.origin_fee, why);
        if aster && leg.from_wallet {
            self.reason = Some("left_in_wallet".to_owned());
        }
    }

    /// Adds `amount`, the reason of the first amount added kept.
    fn add(&mut self, amount: U256, why: &str) {
        if amount.is_zero() {
            return;
        }
        self.amount += amount;
        self.reason.get_or_insert_with(|| why.to_owned());
    }
}

/// Where one pass of a withdrawal to the payer's wallet left it.
enum Moved {
    Credited,
    Refused,
    /// Not final: a wait to end the run on, or none to read again.
    Waiting(Option<MoveWait>),
}

/// Aster's payouts on BSC carry at most eight decimals: in its 18-decimal USDT, multiples of this.
const ASTER_PAYOUT_STEP: U256 = U256::from_limbs([10_000_000_000, 0, 0, 0]);

/// A move's Aster withdrawal another store recorded, which this one only follows.
#[derive(Serialize, Deserialize)]
struct Following {}

/// Where one pass of the move's Aster withdrawal left it.
enum Withdrawn {
    /// Recorded: followed to its arrival.
    Recorded,
    /// Nothing left Aster, for this lasting reason.
    Ended(&'static str),
    /// Another store's withdrawal for the move is recorded.
    Following,
}

/// Where a move's Aster withdrawal stands for its bridge.
enum AsterOut {
    /// What arrived in the BSC wallet, and Aster's fee on top of it.
    Arrived(U256, U256),
    /// Nothing for the bridge, for this lasting reason.
    Ended(&'static str),
    /// A wait to end the run on.
    Wait(MoveWait),
}

/// Why LaMarge's part stopped short of an outcome.
enum Stop {
    Wait(MoveWait),
    Failed(Error),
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
        // No LaMarge venue on the origin chain (BSC): the move is the bridge's alone.
        let from = move_venue(&terms.from);
        // The payer's wallet on the origin chain, which a Polymarket withdrawal or an unpaid
        // LaMarge part's funding reached.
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
                Err(Stop::Failed(error)) => {
                    // An unpaid part keeps only what its funding withdrawal took from the
                    // origin, now in the wallet.
                    let withdrawn = match self.release(move_id, error).await {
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
                // No bridge leaves this origin: a freed LaMarge share stays unallocated; only
                // what reached the wallet is bridged.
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

    /// The move is the request's: its terms as created.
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

    /// LaMarge's part, through one take or a route through a venue between, its root attached to
    /// the move; with a wallet origin, run until its payment pulled the funds from there.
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
        // Delivered to a Polygon wallet, the take's pUSD floor pays the part's native-USDC floor
        // after the escrow's swap bound.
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
                if let Some(bps) = terms.max_fee_bps {
                    trade = trade.max_fee_bps(bps);
                }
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
                // The first take's floor is its share of the part's, as the route's expected
                // output divides it; the second keeps the part's whole floor whatever the first
                // delivered.
                let first_least =
                    relay::part_floor(first.amount_out.get(), least, route.amount_out.get())
                        .ok_or_else(|| failed(differs(details::AMOUNT).into()))?;
                let mut then = RouteLeg::new(second.amount_in, Amount::new(least));
                if let Some(bps) = terms.max_fee_bps {
                    then = then.max_fee_bps(bps);
                }
                let mut ask = RouteRequest::new(
                    id,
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
                match session.route_with(&ask, None, self.sender).await {
                    Ok(RouteOutcome::Settled { first, .. }) => first.id,
                    Ok(RouteOutcome::Pending { reason, .. }) => {
                        return Err(Stop::Wait(MoveWait::Transfer(reason)));
                    }
                    // Through `release` first: a first take no book pays frees the share; a second
                    // that cannot meet the floor yet keeps the move waiting.
                    Err(error) => return Err(failed(error)),
                }
            }
            _ => return Err(failed(differs(details::MOVE_PLAN).into())),
        };
        if terms.from.venue == MoveVenue::Hyperliquid || opened.closed_at.is_some() {
            return Ok(());
        }
        // A bridge from a wallet waits until LaMarge's payment has pulled its funds from there.
        let deadline = Instant::now() + arrival;
        loop {
            let intent = session.transfers().get(paid_by).await.map_err(failed)?;
            let paying = match intent.take_id {
                Some(take) => session.takes().get(take).await.map_err(failed)?.take.fills,
                None => Vec::new(),
            };
            if !paying
                .iter()
                .any(|fill| matches!(fill.state, FillState::Prepared | FillState::Reserved))
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Stop::Wait(MoveWait::Payment));
            }
            tokio::time::sleep(self.request.poll_interval).await;
        }
    }

    /// What LaMarge's part moved to the payer's wallet, once every one of its transfers ended
    /// unpaid; otherwise `error` again. A transfer not yet funded nor taken is cancelled first.
    async fn release(&self, move_id: MoveId, error: Error) -> Result<Amount> {
        let session = self.session;
        let mut ids: Vec<TransferId> = session
            .moves()
            .get(move_id)
            .await?
            .transfers
            .iter()
            .map(|part| part.id.into())
            .collect();
        // The transfer the flow journalled, also before the move lists it.
        let pointer = session.record_key(&format!("transfer:{move_id}.t"));
        if let Some(known) = records::load::<Pointer>(session.journal(), &pointer).await?
            && !ids.contains(&known.intent)
        {
            ids.push(known.intent);
        }
        // Refused before a transfer existed: nothing of it can ever be signed.
        if ids.is_empty() {
            return if bridging::answered(&error) { Ok(Amount::ZERO) } else { Err(error) };
        }
        let mut moved = U256::ZERO;
        for id in ids {
            let mut intent = session.transfers().get(id).await?;
            if dismissable(&intent) {
                // A refusal or a lost answer cancels nothing this run counts on: the move ends on
                // the error that stopped it, not on the cancellation's.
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
            let settled = intent.withdrawal.as_ref().is_none_or(|withdrawal| {
                matches!(withdrawal.state, WithdrawalState::Relayed | WithdrawalState::Refused)
            });
            let converting = intent.conversion.as_ref().is_some_and(|conversion| {
                conversion.state.as_ref() != Some(&ConversionState::Expired)
            });
            let unsigned = match intent.take_id {
                Some(take) => {
                    session.takes().get(take).await?.take.fills.iter().all(unsigned_reservation)
                }
                None => true,
            };
            // A GMX `transferOut` counts what it moved once its funds arrived; one sent and not
            // seen arriving, or of unknown outcome, may still move them.
            let out = session.record_key(&transfer_out_key(id));
            let sent_out = match records::load::<TransferOut>(session.journal(), &out).await? {
                None => Some(U256::ZERO),
                Some(asked) if asked.arrived => Some(asked.amount.get()),
                Some(asked) if asked.hash.is_none() => match self.sender {
                    Some(sender) => match sender.status(&asked.id).await {
                        Ok(SendStatus::NotSent) => Some(U256::ZERO),
                        _ => None,
                    },
                    None => None,
                },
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

    /// What a Polymarket or GMX origin withdraws to the wallet for the bridge: the amount a
    /// withdrawal already counted asks, else `external` less what of a freed LaMarge share its
    /// funding withdrawal left at the origin, for which the plan priced no bridge.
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

    /// The budget part of the withdrawal to the wallet.
    fn wallet_part(&self) -> &'static str {
        if self.terms().from.venue == MoveVenue::Gmx { "gmx" } else { "withdrawal" }
    }

    /// What a Polymarket, GMX or Aster origin moved to the payer's wallet for the bridge, and
    /// Aster's fee on top of it, what it left unallocated added to `unplaced`.
    async fn withdrawn(
        &self,
        move_id: MoveId,
        plan: &MovePlan,
        freed: Option<Amount>,
        external: U256,
        unplaced: &mut Unplaced,
    ) -> Result<std::result::Result<(U256, U256), MoveWait>> {
        // The plan priced no bridge for a freed share: what of it never left the origin stays
        // there, never withdrawn for a bridge LaMarge may refuse.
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

    /// From Aster, the part `share` less Aster's fee reaches the BSC wallet, the bridge's floor
    /// still covering the whole part, once it arrived there: what arrived and the fee, what it
    /// left unallocated added to `unplaced`.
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
            AsterOut::Arrived(moved, fee) => {
                // Below Aster's eight decimals, or another store's smaller withdrawal: the rest
                // stays on Aster.
                let rest = share.saturating_sub(moved + fee);
                let why =
                    if rest < ASTER_PAYOUT_STEP { "below_minimum" } else { "withdrawal_recorded" };
                unplaced.add(rest, why);
                (moved, fee)
            }
            AsterOut::Ended(reason) => {
                unplaced.add(share, reason);
                // Aster's payout may still land in the payer's BSC wallet: the move says so,
                // whatever came before.
                if reason == "arrival_unseen" {
                    unplaced.reason = Some(reason.to_owned());
                }
                (U256::ZERO, U256::ZERO)
            }
            AsterOut::Wait(wait) => return Ok(Err(wait)),
        }))
    }

    /// Withdraws from Aster to the session's BSC wallet once for the move, as
    /// [`aster_withdrawal`](Self::aster_withdrawal) decides for `share`, then follows the move's
    /// Aster withdrawal to its own arrival there (its `arrival`, the server's reading of Aster's
    /// payout). A withdrawal the move already shows, another store's included, is followed
    /// without preparing or signing anything, as is one another store recorded meanwhile
    /// (`withdrawal_recorded`). A refusal for the payer's BNB (`gas_short`) withdraws nothing;
    /// one never seen arriving ends the move (`arrival_unseen`) rather than wait.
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
                    return Ok(AsterOut::Arrived(moved, fee));
                }
                Some(arrival) if arrival.state == ArrivalState::Unseen => {
                    return ended("arrival_unseen").await;
                }
                Some(_) => {}
                None => {
                    // The withdrawal another store recorded no longer shows: refused, nothing
                    // left Aster.
                    if records::load::<Following>(session.journal(), &following).await?.is_some() {
                        return ended("withdrawal_refused").await;
                    }
                    let (out, fee) = match decided {
                        Some(decided) => decided,
                        None => match self.aster_withdrawal(move_id, plan, share).await? {
                            Ok((out, fee)) => {
                                let part = Part::new(name, Amount::new(out + fee), Source::Origin);
                                budget::reserve(session, terms, part).await?;
                                *decided.insert((out, fee))
                            }
                            Err(reason) => return Ok(AsterOut::Ended(reason)),
                        },
                    };
                    match self.aster_withdraw(move_id, out, fee).await? {
                        Withdrawn::Recorded => {}
                        Withdrawn::Ended(reason) => return ended(reason).await,
                        // Another store's withdrawal for the move: only followed from now on,
                        // never signed again.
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

    /// One pass of the move's Aster withdrawal `<move>.w` of `amount` to BSC, at most `fee` on top.
    async fn aster_withdraw(&self, move_id: MoveId, amount: U256, fee: U256) -> Result<Withdrawn> {
        use crate::error::{ErrorCode, Reason};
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
            Err(error)
                if matches!(
                    error.code(),
                    Some(ErrorCode::VenueRejected | ErrorCode::WithdrawalExpired)
                ) =>
            {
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

    /// How an Aster origin withdraws the part `amount` to the session's BSC wallet: what arrives
    /// there and Aster's fee on top, as the withdrawal signed for the move, if any, else the part
    /// less Aster's BSC fee read now, floored to the eight decimals Aster pays out. A lasting reason, withdrawing nothing, when the plan priced
    /// no bridge, that fee alone breaks the part's floor or exceeds the plan's, or the chain's
    /// withdrawable is short.
    async fn aster_withdrawal(
        &self,
        move_id: MoveId,
        plan: &MovePlan,
        amount: U256,
    ) -> Result<std::result::Result<(U256, U256), &'static str>> {
        let id = client_id(format!("{move_id}.w"))?;
        if let Some((out, max_fee)) = super::withdraw::journalled(self.session, &id).await? {
            // Signed once: that withdrawal, never another.
            let fee = max_fee.map_or(U256::ZERO, Amount::get);
            let signed = out.get().checked_add(fee).filter(|signed| *signed <= amount);
            if signed.is_none_or(|signed| amount - signed >= ASTER_PAYOUT_STEP) {
                return Err(changed(details::MOVE_PLAN).into());
            }
            return Ok(Ok((out.get(), fee)));
        }
        // No bridge priced: Aster's fee could not be checked against the plan, and nothing may
        // carry what reached the wallet.
        if plan.fees.is_none() {
            return Ok(Err(BridgeUnavailable::ProviderUnavailable.as_str()));
        }
        let chains = self.session.withdrawals().chains(&VenueId::Aster).await?;
        let Some(bsc) = chains.chains.iter().find(|chain| chain.chain_id == aster::CHAIN_ID) else {
            return Ok(Err("withdrawal_refused"));
        };
        // Aster pays out at most eight decimals: the part less its fee, so floored, is what
        // arrives, exactly.
        let fee = bsc.fee.get();
        let out = amount.saturating_sub(fee);
        let out = out - out % ASTER_PAYOUT_STEP;
        if out.is_zero() {
            return Ok(Err(BridgeUnavailable::BelowMinimum.as_str()));
        }
        // Bridges deliver dollar stablecoins: what arrives, at most one destination unit a
        // dollar, must still cover the part's floor.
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
        if out + fee > bsc.withdrawable.get() {
            return Ok(Err("withdrawal_refused"));
        }
        Ok(Ok((out, fee)))
    }

    /// Moves `amount` from a Polymarket or GMX origin to the payer's wallet there, under the
    /// move: a Polymarket withdrawal LaMarge relays, or GMX's own `transferOut` the sender sends.
    /// What it credited once relayed or confirmed, zero when refused, failed or expired.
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

    /// One pass of the Polymarket withdrawal `<move>.w` to the signer.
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
            Err(error)
                if matches!(
                    error.code(),
                    Some(
                        crate::error::ErrorCode::VenueRejected
                            | crate::error::ErrorCode::WithdrawalExpired
                    )
                ) =>
            {
                WithdrawalState::Refused
            }
            Err(error) => return Err(error),
        };
        Ok(match state {
            WithdrawalState::Relayed => Moved::Credited,
            WithdrawalState::Refused => Moved::Refused,
            _ => Moved::Waiting(None),
        })
    }

    /// One pass of the GMX withdrawal `<move>.g`, the payer's `transferOut` to its own address.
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

    /// A bridge for `leg` through `plan`'s providers in turn ([`MovePlan::bridge_providers`]): the
    /// next only once the last answered it has no route (`unsupported`), so that nothing was
    /// created through it, journalled first and never asked again. None for a move narrowed to
    /// LaMarge's makers: nothing is asked for.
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
            // The first keeps the leg's own id, as before providers were tried in turn.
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

    /// A bridge `id` of `leg` through `provider`, a new attempt after one that ended with nothing
    /// debited.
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

    /// Reads bridge `id` until it is final, within the arrival timeout.
    async fn expired(&self, id: crate::types::BridgeId) -> Result<bool> {
        let deadline = Instant::now() + self.request.arrival_timeout;
        loop {
            if bridging::is_final(&self.session.bridges().get(id).await?.state) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(self.request.poll_interval).await;
        }
    }
}

#[cfg(test)]
mod tests;
