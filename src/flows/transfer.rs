//! The transfer flow: one take, funded by a venue withdrawal or from the escrow-chain wallet.

use std::time::Duration;

use alloy_primitives::{Address, U256};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::{Value, json};
use tokio::time::Instant;
use tracing::Instrument as _;

use super::{
    Recipient, TradeTerms,
    conversion::{self, ConversionTerms, Progress},
    linked, poll_until, records,
    take::{self, AtOnce, TakeInput},
};
use crate::{
    Error, Result, SendError, SendStatus, Session, Transaction, TransactionSender,
    book::{BookError, SweepTerms, delivery_floor},
    deployments,
    error::{ApiError, ErrorCode, Reason},
    model::{
        self, Balance, Destination, Fill, FillState, Funding, FundingPlan, FundingRequestKind,
        MakerLeg, PaymentLeg, PaymentSetup, StepStatus, TakePreparation, TransferIntent, Withdraw,
        Withdrawal, WithdrawalState,
    },
    protocol::{
        checks::{
            details::{self, changed, differs, stale},
            funding::{
                PlanTerms, check_funding_plan, check_wallet_capability, check_wallet_funding,
            },
            take::{TakeIntent, at_once_cutoff, signable_until},
            withdrawal::{check_margin_withdrawal, signed_at},
        },
        gmx,
    },
    transport::{Call, ops},
    types::{
        Amount, Bps, ClientId, MaxParts, MoveId, SetupStepKind, SignatureBytes, TakeId, TransferId,
        VenueId,
    },
};

/// How long a prepared, unsigned withdrawal may wait before its transfer is replaced.
const STALE_PREPARATION_SECONDS: i64 = 45;

/// A transfer: `terms` traded by one take, funded first when the payer lacks the funds.
///
/// Persist the request before the first call and run it again to resume; the same id with other
/// terms is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferRequest {
    id: ClientId,
    terms: TradeTerms,
    poll_interval: Duration,
    arrival_timeout: Duration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    move_id: Option<MoveId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversion: Option<ConversionTerms>,
    /// A route's first transfer: where the route goes on from `to`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) then: Option<Continues>,
    /// A route's continuation: the first transfer it goes on from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) previous: Option<TransferId>,
    /// A continuation of a delivery kept in escrow: pays from the escrow's available balance.
    #[serde(skip)]
    pub(super) kept: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Continues {
    pub(super) to: VenueId,
    pub(super) recipient: Address,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) destination: Option<Destination>,
    pub(super) amount_in: Amount,
    pub(super) min_out: Amount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) max_fee_bps: Option<Bps>,
}

impl Continues {
    /// The intent's `then` states these terms.
    pub(super) fn stated_by(&self, then: &model::TransferThen) -> bool {
        then.to == self.to
            && then.recipient == self.recipient
            && then.destination.clone().unwrap_or(Destination::Venue)
                == self.destination.clone().unwrap_or(Destination::Venue)
            && then.amount_in == self.amount_in
            && then.min_out == self.min_out
            && then.max_fee_bps == self.max_fee_bps
    }
}

impl TransferRequest {
    /// A transfer of `terms` named `id`, polling every 2 s for up to 10 minutes per wait.
    pub fn new(id: ClientId, terms: TradeTerms) -> Self {
        Self {
            id,
            terms,
            poll_interval: Duration::from_secs(2),
            arrival_timeout: Duration::from_secs(600),
            move_id: None,
            conversion: None,
            then: None,
            previous: None,
            kept: false,
        }
    }

    /// `Whole` for a continuation from a GMX stopover: pays from the GMX Account, never the wallet.
    pub(super) fn withdraw(&self) -> Option<Withdraw> {
        let stopover = self.previous.is_some() && !self.kept && !self.terms.wallet_funding();
        (self.terms.from == VenueId::Gmx && stopover).then_some(Withdraw::Whole)
    }

    /// Converts native USDC first; `amount_in` must be the conversion's `min_out`. Needs
    /// [`Session::transfer_with`].
    #[must_use]
    pub fn conversion(mut self, terms: ConversionTerms) -> Self {
        self.conversion = Some(terms);
        self
    }

    /// Attaches the transfer and its replacements to move `id`.
    #[must_use]
    pub fn move_id(mut self, id: MoveId) -> Self {
        self.move_id = Some(id);
        self
    }

    /// Between reads while funds or a permit arrive.
    #[must_use]
    pub fn poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// How long to wait for funds, then for a permit, before [`TransferOutcome::Pending`].
    #[must_use]
    pub fn arrival_timeout(mut self, timeout: Duration) -> Self {
        self.arrival_timeout = timeout;
        self
    }
}

/// How a transfer run ended.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum TransferOutcome {
    /// The take is submitted, with its fills.
    Filled {
        /// The transfer, the replacement that took if it was replaced.
        intent: TransferIntent,
        /// The take's fills.
        fills: Vec<Fill>,
    },
    /// Nothing failed; run the same request again later.
    Pending {
        /// The transfer as last read.
        intent: TransferIntent,
        /// What it waits for.
        reason: PendingReason,
    },
}

/// What a pending transfer waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PendingReason {
    /// The funds have not reached the paying address within the arrival timeout.
    ArrivalUnconfirmed,
    /// The escrow's permit has not confirmed within the arrival timeout.
    AuthorizationUnconfirmed,
    /// The conversion is sent or of unknown outcome, unconfirmed in time; it is not asked again.
    ConversionUnconfirmed,
    /// The sender sent nothing for the conversion: running again asks again.
    ConversionNotSent,
    /// The venue's answer to the withdrawal is unknown. Never sign another.
    WithdrawalUnknown,
    /// The venue refused the withdrawal (`intent.withdrawal.error` says why).
    WithdrawalRefused,
    /// The sender sent nothing for GMX's `transferOut`: running again asks again.
    TransferOutNotSent,
    /// Arbitrum never knew the `transferOut` nor a replacement. Report a replacement with
    /// [`Transfers::report_transfer_out`]; if it was dropped, delete the journal's
    /// `transfer_out:{id}` record and run again.
    ///
    /// [`Transfers::report_transfer_out`]: crate::api::Transfers::report_transfer_out
    TransferOutUnknown,
}

impl Session {
    /// Runs a transfer to its take: creates or resumes it, funds it, then reserves, checks, signs,
    /// journals and submits the take.
    ///
    /// Funding by `from`:
    /// - Hyperliquid or Polymarket margin: only the shortfall is withdrawn to the payer, once the
    ///   book pays `min_out`.
    /// - Wallet funds ([`Funding::Wallet`]): nothing is withdrawn; the escrow's permit is signed
    ///   first when needed.
    /// - GMX margin: the payer sends its own `transferOut` through [`Self::transfer_with`]'s
    ///   sender.
    /// - Lighter or Aster: the take pays directly.
    ///
    /// Running the same request again resumes: nothing is signed or withdrawn twice. A transfer
    /// whose withdrawal or take went unsigned too long is replaced with the same terms.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] before any request for a combination the API refuses;
    ///   `Verification(Unsupported)` for an unsupported venue or funding;
    ///   [`Error::TransactionSenderRequired`] for GMX funding without a sender.
    /// - `Verification(..)` when an answer differs from `request` or a check fails; nothing is
    ///   signed.
    ///
    /// Timeouts and a refused or unknown withdrawal end in [`TransferOutcome::Pending`].
    ///
    /// # Cancellation
    ///
    /// Safe: a reserved, unsigned take stays until it expires; the next run resumes.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn run(session: &lamarge::Session) -> Result<(), Box<dyn std::error::Error>> {
    /// use lamarge::flows::{Recipient, TradeTerms, TransferOutcome, TransferRequest};
    /// use lamarge::types::{Amount, ClientId, VenueId};
    ///
    /// let terms = TradeTerms::new(
    ///     VenueId::Hyperliquid,
    ///     VenueId::Polymarket,
    ///     Amount::parse_venue(&VenueId::Hyperliquid, "100")?,
    ///     Amount::parse_venue(&VenueId::Polymarket, "99.5")?,
    ///     Recipient::Account(session.address()),
    /// );
    /// let request = TransferRequest::new(ClientId::new("move-1")?, terms);
    /// match session.transfer(&request).await? {
    ///     TransferOutcome::Filled { fills, .. } => println!("{} fills", fills.len()),
    ///     TransferOutcome::Pending { reason, .. } => println!("pending: {reason:?}"),
    ///     _ => {}
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn transfer(&self, request: &TransferRequest) -> Result<TransferOutcome> {
        let span = tracing::info_span!("lamarge.transfer", client_transfer_id = %request.id);
        run(self, request, None).instrument(span).await
    }

    /// [`Self::transfer`], sending the conversion and any `approve` through `sender`. Each
    /// transaction is journalled under a stable [`Transaction::id`](crate::Transaction::id) and
    /// never asked again once possibly sent: a restart asks [`TransactionSender::status`].
    ///
    /// # Errors
    ///
    /// As [`Self::transfer`]; `Verification(..)` when the conversion differs from the request or
    /// the pins, or the native USDC balance no longer covers it.
    pub async fn transfer_with(
        &self,
        request: &TransferRequest,
        sender: &dyn TransactionSender,
    ) -> Result<TransferOutcome> {
        let span = tracing::info_span!("lamarge.transfer", client_transfer_id = %request.id);
        run(self, request, Some(sender)).instrument(span).await
    }
}

/// `POST /v1/transfers` body.
#[derive(Serialize)]
struct TransferInput<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    move_id: Option<MoveId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    funding: Option<Funding>,
    client_transfer_id: &'a ClientId,
    from: &'a VenueId,
    to: &'a VenueId,
    amount_in: Amount,
    min_out: Amount,
    max_parts: MaxParts,
    payer: Address,
    recipient: Address,
    #[serde(skip_serializing_if = "Option::is_none")]
    destination: Option<Destination>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_fee_bps: Option<Bps>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conversion: Option<ConversionInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    then: Option<&'a Continues>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_transfer_id: Option<TransferId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    withdraw: Option<Withdraw>,
}

/// `WalletConversionInput`: a replacement names the conversion it reuses.
#[derive(Serialize)]
struct ConversionInput {
    amount_in: Amount,
    min_out: Amount,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<uuid::Uuid>,
}

/// The transfer a request last became (`{ns}transfer:{client_transfer_id}`), kept after it fills.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct TransferPointer {
    pub(super) intent: TransferId,
}

/// A withdrawal signature, journalled before it is first submitted, deleted once its outcome is
/// known.
#[derive(Debug, Serialize, Deserialize)]
struct WithdrawalRecord {
    /// What it withdraws, in `from` base units.
    amount: Amount,
    typed_data: Value,
    signature: SignatureBytes,
}

/// `renewal:{id}`: a replacement decided before the cancellation's answer; `funded:{id}`: a
/// replacement whose funding was already sent.
#[derive(Debug, Serialize, Deserialize)]
struct Marker {}

#[derive(Serialize)]
struct PrepareBody {
    amount: Amount,
}

#[derive(Deserialize)]
struct Prepared {
    typed_data: Value,
}

#[derive(Serialize)]
struct SignatureBody {
    signature: SignatureBytes,
}

/// A reserved take as recovery reads it. A fill is an unsigned reservation only when it states
/// `signed_at: null`.
struct Recovered {
    prepared: TakePreparation,
    unsigned: bool,
}

impl<'de> Deserialize<'de> for Recovered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let stated: Vec<bool> = value["take"]["fills"].as_array().map_or_else(Vec::new, |fills| {
            fills.iter().map(|fill| fill.get("signed_at").is_some_and(Value::is_null)).collect()
        });
        let prepared = TakePreparation::deserialize(value).map_err(D::Error::custom)?;
        let fills = &prepared.take.fills;
        let unsigned = !fills.is_empty()
            && fills.iter().zip(&stated).all(|(fill, null)| *null && unsigned_reservation(fill));
        Ok(Self { prepared, unsigned })
    }
}

/// A reservation nothing was signed, paid or delivered for.
pub(super) fn unsigned_reservation(fill: &Fill) -> bool {
    matches!(fill.state, FillState::Prepared | FillState::Reserved | FillState::Expired)
        && fill.payment_leg == PaymentLeg::None
        && matches!(fill.maker_leg, MakerLeg::None | MakerLeg::Abandoned)
        && fill.transactions.is_empty()
        && fill.delivery_hash.is_none()
        && fill.payment_locked_at.is_none()
        && fill.maker_claimed_at.is_none()
}

/// What the payer holds: `ready` now, `supplied` once a deposit address's sweep lands.
struct Funds {
    ready: U256,
    supplied: U256,
    balances: Vec<Balance>,
}

/// Why a run stops: pending, or failed.
enum Halt {
    Pending(PendingReason),
    Failed(Error),
}

impl<E: Into<Error>> From<E> for Halt {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

type Step<T> = std::result::Result<T, Halt>;

async fn run(
    session: &Session,
    request: &TransferRequest,
    sender: Option<&dyn TransactionSender>,
) -> Result<TransferOutcome> {
    validate(request)?;
    // A delivery kept in escrow pays from there: nothing leaves the GMX Account.
    let gmx_margin =
        !request.terms.wallet_funding() && request.terms.from == VenueId::Gmx && !request.kept;
    if (request.conversion.is_some() || gmx_margin) && sender.is_none() {
        return Err(Error::TransactionSenderRequired);
    }
    let pointer = session.record_key(&format!("transfer:{}", request.id));
    // One run per request across the journal's sessions.
    let _turn = session.journal().lock(&pointer).await;
    let resumed = records::load::<TransferPointer>(session.journal(), &pointer).await?;
    let intent = if let Some(latest) = resumed {
        tracing::info!(transfer = %latest.intent, "resuming");
        read(session, latest.intent, true).await?
    } else {
        if request.terms.wallet_funding() {
            let venues = session.client().market().venues().await?;
            check_wallet_capability(&venues, &request.terms.from, session.escrow_environment())?;
        }
        post(session, request, &pointer, &request.id, false, None).await?
    };
    let conversion = intent.conversion.as_ref().and_then(|conversion| conversion.id);
    let mut run = Run {
        session,
        request,
        pointer,
        intent,
        authorizing: false,
        sender,
        conversion,
        moved_out: false,
    };
    match run.start().await {
        Ok(fills) => Ok(TransferOutcome::Filled { intent: run.intent, fills }),
        Err(Halt::Pending(reason)) => {
            tracing::info!(?reason, "transfer pending");
            Ok(TransferOutcome::Pending { intent: run.intent, reason })
        }
        Err(Halt::Failed(error)) => Err(error),
    }
}

/// Creates the transfer (idempotent) and points the request at it. The funded marker is written
/// first, so a crash never leaves a pointer to a transfer that looks unfunded.
async fn post(
    session: &Session,
    request: &TransferRequest,
    pointer: &str,
    client_id: &ClientId,
    funded: bool,
    conversion_id: Option<uuid::Uuid>,
) -> Result<TransferIntent> {
    let terms = &request.terms;
    let destination = terms.recipient.destination();
    let body = TransferInput {
        move_id: request.move_id,
        funding: terms.wallet_funding().then_some(Funding::Wallet),
        client_transfer_id: client_id,
        from: &terms.from,
        to: &terms.to,
        amount_in: terms.amount_in,
        min_out: terms.min_out,
        max_parts: terms.max_parts,
        payer: session.address(),
        recipient: terms.recipient.address(),
        destination: (destination == Destination::Wallet).then_some(destination),
        max_fee_bps: terms.max_fee_bps,
        conversion: request.conversion.map(|conversion| ConversionInput {
            amount_in: conversion.amount_in(),
            min_out: conversion.min_out(),
            id: conversion_id,
        }),
        then: request.then.as_ref(),
        previous_transfer_id: request.previous,
        withdraw: request.withdraw(),
    };
    let call = Call::new(&ops::POST_TRANSFER).json(&body)?;
    let intent: TransferIntent = session.transport().send(call, session.auth()).await?;
    if intent.client_transfer_id != *client_id {
        return Err(differs(details::CLIENT_REQUEST_ID).into());
    }
    if funded {
        let key = session.record_key(&self::funded(intent.id));
        records::save(session.journal(), &key, &Marker {}, true).await?;
    }
    let latest = TransferPointer { intent: intent.id };
    records::save(session.journal(), pointer, &latest, true).await?;
    Ok(intent)
}

/// The transfer a client id `retry:<id>` or `renew:<id>` follows, `<id>` hyphenated as LaMarge
/// reads it.
fn followed(client_id: &ClientId) -> Option<TransferId> {
    let id = client_id.as_str();
    let id = id.strip_prefix("retry:").or_else(|| id.strip_prefix("renew:"))?;
    // Of the forms a UUID parses from, only the hyphenated one is 36 characters long.
    id.parse().ok().filter(|_| id.len() == 36)
}

/// The continuation whose recorded `transferOut` brought the funds `intent` pays from, following
/// replacements back, unless those funds were left in the wallet.
pub(super) async fn funding_source(
    session: &Session,
    intent: &TransferIntent,
) -> Result<Option<TransferIntent>> {
    let mut current = intent.clone();
    // Replacements chain one by one; the bound only stops a loop.
    for _ in 0..16 {
        if current.withdraw != Some(Withdraw::Whole)
            || current.previous_transfer_id != intent.previous_transfer_id
        {
            break;
        }
        if current.transfer_out_hash.is_some() {
            return Ok(current.left_in_wallet.is_none().then_some(current));
        }
        let Some(id) = followed(&current.client_transfer_id) else {
            break;
        };
        current = read(session, id, false).await?;
    }
    Ok(None)
}

/// Transfer `id`, with its funding plan when `plan`.
pub(super) async fn read(session: &Session, id: TransferId, plan: bool) -> Result<TransferIntent> {
    let transfers = session.transfers();
    let intent =
        if plan { transfers.get_with_funding_plan(id).await? } else { transfers.get(id).await? };
    if intent.id == id { Ok(intent) } else { Err(differs(details::CLIENT_REQUEST_ID).into()) }
}

fn validate(request: &TransferRequest) -> Result<()> {
    take::validate(&request.terms)?;
    let terms = &request.terms;
    if let Some(conversion) = &request.conversion {
        let funded = terms.from == VenueId::Polymarket
            && terms.wallet_funding()
            && terms.amount_in == conversion.min_out();
        if !funded {
            return Err(Error::InvalidRequest(
                "a conversion funds a wallet-funded transfer from Polymarket of its min_out".into(),
            ));
        }
        if !conversion.valid() {
            return Err(Error::InvalidRequest("conversion below the escrow's floor".into()));
        }
    }
    Ok(())
}

struct Run<'a> {
    session: &'a Session,
    request: &'a TransferRequest,
    /// The journal key of the request's latest transfer.
    pointer: String,
    /// The transfer as last read.
    intent: TransferIntent,
    /// The permit of the plan is not final yet: the take waits for it.
    authorizing: bool,
    /// Sends the conversion's transactions.
    sender: Option<&'a dyn TransactionSender>,
    /// The conversion the transfer was first answered with: its replacements reuse it.
    conversion: Option<uuid::Uuid>,
    /// GMX funds sent to the wallet by the payer's `transferOut`, which the plan has yet to see.
    moved_out: bool,
}

impl Run<'_> {
    fn terms(&self) -> &TradeTerms {
        &self.request.terms
    }

    fn wallet_funding(&self) -> bool {
        self.terms().wallet_funding()
    }

    fn payer(&self) -> Address {
        self.session.address()
    }

    fn now(&self) -> DateTime<Utc> {
        self.session.transport().now()
    }

    fn key(&self, record: &str) -> String {
        self.session.record_key(record)
    }

    /// Resumes durable operations before new funding or payment.
    async fn start(&mut self) -> Step<Vec<Fill>> {
        // A replacement decided before a lost cancellation answer is completed, never decided
        // again.
        let mut renewed_from = None;
        let id = self.intent.id;
        if self.intent.cancelled_at.is_some() && self.marked(&renewal(id)).await? {
            renewed_from = Some(id);
            self.replace(&format!("renew:{id}"), false).await?;
        } else {
            self.check_intent()?;
        }
        if let Some(id) = self.renew_stale().await? {
            renewed_from = Some(id);
        }
        self.renewed(renewed_from).await?;
        if self.intent.conversion.is_some() && self.intent.take_id.is_none() {
            self.convert().await?;
        }
        let funded = self.marked(&funded(self.intent.id)).await? || self.funded_before().await?;
        if let Some(fills) = self.recover_take().await? {
            return Ok(fills);
        }
        // A replacement of a take that expired unsigned after its funding: never funded again.
        if funded {
            return self.repriced(None).await;
        }
        if let Some(id) = self.renew_stale().await? {
            self.renewed(Some(id)).await?;
        }
        if deployments::is_venue_settled(&self.intent.from) {
            tracing::info!("taking");
            return self.pay(None, None).await;
        }
        self.fund_and_take().await
    }

    async fn convert(&mut self) -> Step<()> {
        let (Some(sender), Some(terms)) = (self.sender, self.request.conversion.as_ref()) else {
            return Err(Error::TransactionSenderRequired.into());
        };
        tracing::info!("converting");
        let deadline = Instant::now() + self.request.arrival_timeout;
        loop {
            match conversion::convert(self.session, &self.intent, terms, sender).await? {
                Progress::Ready => break,
                Progress::NotSent => return Err(Halt::Pending(PendingReason::ConversionNotSent)),
                Progress::Waiting => {}
            }
            if Instant::now() >= deadline {
                return Err(Halt::Pending(PendingReason::ConversionUnconfirmed));
            }
            tokio::time::sleep(self.request.poll_interval).await;
            self.read_intent(false).await?;
        }
        self.read_intent(true).await?;
        Ok(())
    }

    async fn fund_and_take(&mut self) -> Step<Vec<Fill>> {
        self.check_withdrawal_state()?;
        let mut funds = self.read_funds().await?;
        // A transfer the wallet cannot pay signs nothing, not even the permit.
        if self.wallet_funding() && self.intent.withdrawal.is_none() {
            covers(funds.as_ref(), self.intent.amount_in)?;
        }
        // Recorded before the plan is read: once mined, the GMX Account no longer holds the amount.
        if self.record_out().await? {
            self.moved_out = true;
            self.read_intent(true).await?;
        }
        // A balances read may predate a payment that spent it.
        let plan = if self.intent.withdrawal.is_none() && !self.moved_out {
            self.fund().await?
        } else {
            None
        };
        let withdrawal = plan.as_ref().map_or(Amount::ZERO, |plan| plan.withdrawal_amount);
        let mut reread = false;
        if withdrawal != Amount::ZERO {
            // Margin leaves the venue only for a take the book can execute now.
            if self.intent.withdrawal_preparation.is_none() {
                self.review_quote().await?;
            }
            tracing::info!(amount = %withdrawal, "funding");
            let at_once = plan.as_ref().is_some_and(|plan| plan.signed_at_once);
            match self.withdraw(withdrawal, at_once, funds.as_ref()).await {
                Ok(Some(fills)) => return Ok(fills),
                Ok(None) => {}
                Err(Halt::Failed(error))
                    if error.api().and_then(ApiError::reason) == Some(&Reason::FundsArriving) =>
                {
                    return Err(Halt::Pending(PendingReason::ArrivalUnconfirmed));
                }
                Err(halt) => return Err(halt),
            }
            self.check_withdrawal_state()?;
            let relayed = self
                .intent
                .withdrawal
                .as_ref()
                .is_some_and(|withdrawal| withdrawal.state == WithdrawalState::Relayed);
            self.read_intent(relayed || self.moved_out).await?;
            reread = true;
        }
        if self.intent.withdrawal.is_none() && !self.moved_out && funds.is_none() {
            return Err(stale(details::WALLET_FUNDS_OBSERVED_AT).into());
        }
        // Only the live funding plan proves arrival or detects funds spent since the read.
        let deadline = Instant::now() + self.request.arrival_timeout;
        if self.waiting(funds.as_ref())? {
            tracing::info!("waiting for the funds");
        }
        while self.waiting(funds.as_ref())? {
            if Instant::now() >= deadline {
                return Err(Halt::Pending(PendingReason::ArrivalUnconfirmed));
            }
            tokio::time::sleep(self.request.poll_interval).await;
            if self.moved_out {
                self.record_out().await?;
            }
            self.read_intent(true).await?;
            funds = self.read_funds().await?;
            if let Some(fills) = self.recover_take().await? {
                return Ok(fills);
            }
            self.check_withdrawal_state()?;
            reread = true;
        }
        if self.intent.from == VenueId::Gmx {
            self.transfer_out_arrived().await?;
        }
        if !reread {
            self.read_intent(plan.is_none()).await?;
            if let Some(fills) = self.recover_take().await? {
                return Ok(fills);
            }
        }
        if plan.is_none() && self.intent.funding_plan.is_some() {
            self.fund().await?;
        }
        if self.authorizing {
            let confirm_by = Instant::now() + self.request.arrival_timeout;
            let done = || async { Ok(self.permission_done().await?.then_some(())) };
            if poll_until(confirm_by, self.request.poll_interval, done).await?.is_none() {
                return Err(Halt::Pending(PendingReason::AuthorizationUnconfirmed));
            }
        }
        tracing::info!("taking");
        let funds = funds.ok_or(stale(details::WALLET_FUNDS_OBSERVED_AT))?;
        self.repriced(Some(funds.balances)).await
    }

    /// Signed at once with the take when the plan says so (`None` when another run submitted it),
    /// else submitted alone.
    async fn withdraw(
        &mut self,
        amount: Amount,
        at_once: bool,
        funds: Option<&Funds>,
    ) -> Step<Option<Vec<Fill>>> {
        let record = self.key(&withdrawal_key(self.intent.id));
        if at_once
            && records::load::<WithdrawalRecord>(self.session.journal(), &record).await?.is_none()
        {
            let (prepared, typed_data) = match &self.intent.withdrawal_preparation {
                Some(preparation) => (preparation.amount, preparation.typed_data.clone()),
                None => (amount, self.prepare_withdrawal(amount).await?),
            };
            if prepared != amount {
                return Err(changed(details::FUNDING_PLAN).into());
            }
            let balances = funds.map(|funds| funds.balances.as_slice());
            return self.take_at_once(amount, &typed_data, balances).await;
        }
        if self.intent.from == VenueId::Gmx {
            if funds.is_none() {
                return Err(stale(details::WALLET_FUNDS_OBSERVED_AT).into());
            }
            self.transfer_out(amount).await?;
            self.moved_out = true;
            self.record_out().await?;
            return Ok(None);
        }
        let withdrawal = self.withdraw_alone(amount, &record).await?;
        self.intent.withdrawal = Some(withdrawal);
        Ok(None)
    }

    /// From GMX, the payer's own `transferOut` of `amount` to itself. Never asked again once sent,
    /// nor within ten minutes when its outcome is unknown; after that, a second only moves the
    /// payer's funds to itself.
    async fn transfer_out(&self, amount: Amount) -> Step<()> {
        let sender = self.sender.ok_or(Error::TransactionSenderRequired)?;
        let journal = self.session.journal();
        let key = self.key(&transfer_out_key(self.intent.id));
        let _turn = journal.lock(&key).await;
        let now = self.now().timestamp_millis();
        if let Some(mut known) = records::load::<TransferOut>(journal, &key).await? {
            if known.hash.is_some() {
                return Ok(());
            }
            // Asked with no answer recorded: one of unknown outcome is never asked again.
            match super::status(Some(sender), &known.id).await {
                SendStatus::Sent(hash) => {
                    known.hash = Some(hash);
                    records::save(journal, &key, &known, true).await?;
                    return Ok(());
                }
                SendStatus::NotSent => {}
                _ => return Ok(()),
            }
        }
        let id = format!("lamarge.transfer-out.{}.{now}", self.intent.id);
        let asked = TransferOut { amount, at: now, id, hash: None, arrived: false };
        records::save(journal, &key, &asked, false).await?;
        tracing::info!(%amount, "sending GMX's transferOut");
        let transaction = Transaction {
            id: asked.id.clone(),
            chain_id: deployments::GMX.id,
            to: gmx::TRANSFER_ROUTER,
            data: gmx::transfer_out(amount.get()).to_vec(),
            value: U256::ZERO,
        };
        match sender.send(transaction).await {
            Ok(hash) => {
                records::save(journal, &key, &TransferOut { hash: Some(hash), ..asked }, true)
                    .await?;
                Ok(())
            }
            Err(SendError::NotSent(error)) => {
                // Refused before broadcast: nothing left GMX.
                tracing::info!(%error, "transferOut not sent");
                records::delete(journal, &key, true).await?;
                Err(Halt::Pending(PendingReason::TransferOutNotSent))
            }
            Err(error) => {
                tracing::warn!(%error, "transferOut outcome unknown");
                Ok(())
            }
        }
    }

    /// Records a GMX stopover's journalled `transferOut`; whether one is journalled. Pending:
    /// reported again; reverted: forgotten; unknown: waits for the sender.
    async fn record_out(&mut self) -> Step<bool> {
        if self.intent.withdraw != Some(Withdraw::Whole) || self.intent.transfer_out_hash.is_some()
        {
            return Ok(false);
        }
        let journal = self.session.journal();
        let key = self.key(&transfer_out_key(self.intent.id));
        let sent = records::load::<TransferOut>(journal, &key).await?;
        let Some(hash) = sent.and_then(|sent| sent.hash) else {
            return Ok(false);
        };
        let Err(error) = self.session.transfers().report_transfer_out(self.intent.id, hash).await
        else {
            return Ok(true);
        };
        match error.api().and_then(ApiError::reason) {
            Some(Reason::FundsArriving) => Ok(true),
            Some(Reason::Reverted) => {
                // Forgotten only while the journal still holds the hash reported.
                let _turn = journal.lock(&key).await;
                let held = records::load::<TransferOut>(journal, &key).await?;
                if held.is_some_and(|held| held.hash == Some(hash)) {
                    records::delete(journal, &key, true).await?;
                }
                Ok(false)
            }
            Some(Reason::UnknownTransaction) => {
                self.read_intent(false).await?;
                Err(Halt::Pending(PendingReason::TransferOutUnknown))
            }
            _ => Err(error.into()),
        }
    }

    /// Whether a stopover's replacement (`retry:<id>`, `renew:<id>`) pays from what an earlier
    /// one's recorded `transferOut` brought.
    async fn funded_before(&self) -> Result<bool> {
        if self.intent.withdraw != Some(Withdraw::Whole) || self.intent.transfer_out_hash.is_some()
        {
            return Ok(false);
        }
        Ok(funding_source(self.session, &self.intent).await?.is_some())
    }

    /// Its `transferOut` counts as moved from now on.
    async fn transfer_out_arrived(&self) -> Result<()> {
        let journal = self.session.journal();
        let key = self.key(&transfer_out_key(self.intent.id));
        let _turn = journal.lock(&key).await;
        match records::load::<TransferOut>(journal, &key).await? {
            Some(sent) if sent.hash.is_some() && !sent.arrived => {
                records::save(journal, &key, &TransferOut { arrived: true, ..sent }, true).await
            }
            _ => Ok(()),
        }
    }

    /// The take prepared against its withdrawal, signed and submitted with it.
    async fn take_at_once(
        &mut self,
        amount: Amount,
        typed_data: &Value,
        balances: Option<&[Balance]>,
    ) -> Step<Option<Vec<Fill>>> {
        let payer = self.payer();
        check_margin_withdrawal(
            typed_data,
            &self.intent.from,
            payer,
            payer,
            amount,
            self.now(),
            None,
        )?;
        let call = Call::new(&ops::POST_TAKE).json(&self.take_input())?;
        let prepared = match self.session.transport().send(call, self.session.auth()).await {
            Ok(prepared) => prepared,
            Err(error)
                if error.api().and_then(ApiError::reason) == Some(&Reason::WithdrawalSubmitted) =>
            {
                // Submitted meanwhile by another run: followed, never sent again.
                if self.read_intent(false).await.is_ok() && self.intent.withdrawal.is_some() {
                    return Ok(None);
                }
                return Err(error.into());
            }
            Err(error) => return Err(error.into()),
        };
        tracing::info!("taking");
        self.sign_at_once(prepared, amount, typed_data, balances).await.map(Some)
    }

    /// A withdrawal refused or of unknown outcome never pays the take.
    async fn sign_at_once(
        &mut self,
        prepared: TakePreparation,
        amount: Amount,
        typed_data: &Value,
        balances: Option<&[Balance]>,
    ) -> Step<Vec<Fill>> {
        let intent = self.take_intent(balances, true).await?;
        let withdrawal = AtOnce { amount, typed_data };
        let input = self.take_input();
        let fills = take::pay(self.session, &input, &intent, prepared, Some(withdrawal)).await?;
        self.read_intent(false).await?;
        self.check_withdrawal_state()?;
        Ok(fills)
    }

    /// The withdrawal alone, to the session address, for exactly `amount`.
    async fn withdraw_alone(&self, amount: Amount, key: &str) -> Result<Withdrawal> {
        let journal = self.session.journal();
        let (from, payer, id) = (&self.intent.from, self.payer(), self.intent.id);
        let record = if let Some(saved) = records::load::<WithdrawalRecord>(journal, key).await? {
            // Checked again at its own signing time, never above what the transfer pays.
            if saved.amount > self.intent.amount_in {
                return Err(differs(details::AMOUNT).into());
            }
            let at = signed_at(&saved.typed_data)?;
            check_margin_withdrawal(&saved.typed_data, from, payer, payer, saved.amount, at, None)?;
            tracing::info!("submitting the saved withdrawal");
            saved
        } else {
            let typed_data = match &self.intent.withdrawal_preparation {
                Some(preparation) => preparation.typed_data.clone(),
                None => self.prepare_withdrawal(amount).await?,
            };
            let verified =
                check_margin_withdrawal(&typed_data, from, payer, payer, amount, self.now(), None)?;
            let signature = self.session.sign(&verified).await?;
            let record = WithdrawalRecord { amount, typed_data, signature };
            records::save(journal, key, &record, false).await?;
            tracing::info!("withdrawal signed");
            record
        };
        let call = Call::new(&ops::SUBMIT_TRANSFER_WITHDRAWAL)
            .segment(id)
            .json(&SignatureBody { signature: record.signature })?;
        match self.session.transport().send::<Withdrawal>(call, self.session.auth()).await {
            Ok(withdrawal) => {
                // An unknown outcome keeps the signature: never another for it.
                if withdrawal.state != WithdrawalState::Uncertain {
                    records::delete(journal, key, true).await?;
                }
                tracing::info!(state = %withdrawal.state, "withdrawal submitted");
                Ok(withdrawal)
            }
            Err(error) if error.code() == Some(&ErrorCode::VenueRejected) => {
                records::delete(journal, key, true).await?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    async fn prepare_withdrawal(&self, amount: Amount) -> Result<Value> {
        let call = Call::new(&ops::PREPARE_TRANSFER_WITHDRAWAL)
            .segment(self.intent.id)
            .json(&PrepareBody { amount })?;
        let prepared: Prepared = self.session.transport().send(call, self.session.auth()).await?;
        Ok(prepared.typed_data)
    }

    /// Settles the reserved take; one expired unsigned is replaced (`retry:{id}`) and taken again.
    async fn recover_take(&mut self) -> Step<Option<Vec<Fill>>> {
        let mut renewed = false;
        while let Some(take_id) = self.intent.take_id {
            tracing::info!(take_id = %take_id, "recovering the take");
            let mut take = self.read_take(take_id).await?;
            let intent = &self.intent;
            let preparation = if intent.withdrawal.is_none() {
                intent
                    .withdrawal_preparation
                    .as_ref()
                    .map(|preparation| (preparation.amount, preparation.typed_data.clone()))
            } else {
                None
            };
            let fills = &take.prepared.take.fills;
            if take.unsigned && fills.iter().any(|fill| take::reserved(&fill.state)) {
                // Cancellation serializes with acceptance: a late or uncertain signature is never
                // replaced.
                let late = signable_until(&take.prepared)? <= self.now().timestamp()
                    || match &preparation {
                        Some((amount, typed_data)) => {
                            !self.sendable(*amount, typed_data, &take.prepared).await?
                        }
                        None => false,
                    };
                if late {
                    self.session.takes().cancel(take_id).await?;
                    take = self.read_take(take_id).await?;
                }
            }
            let fills = &take.prepared.take.fills;
            if !take.unsigned || !fills.iter().all(|fill| fill.state == FillState::Expired) {
                if take.prepared.to_sign.is_empty()
                    || !fills.iter().all(|fill| take::reserved(&fill.state))
                {
                    self.check_withdrawal_state()?;
                    return Ok(Some(take.prepared.take.fills));
                }
                return match preparation {
                    Some((amount, typed_data)) => {
                        self.sign_at_once(take.prepared, amount, &typed_data, None).await.map(Some)
                    }
                    None => self.pay(Some(take.prepared), None).await.map(Some),
                };
            }
            // Deterministic: survives a lost answer or a restart. One whose withdrawal was never
            // sent is funded again.
            renewed = preparation.is_none();
            self.replace(&format!("retry:{}", self.intent.id), renewed).await?;
        }
        // Already funded: repricing never withdraws again.
        if renewed { self.repriced(None).await.map(Some) } else { Ok(None) }
    }

    /// Whether a take prepared against a withdrawal can still be submitted with it in time.
    async fn sendable(
        &self,
        amount: Amount,
        typed_data: &Value,
        prepared: &TakePreparation,
    ) -> Result<bool> {
        let now = self.now();
        if at_once_cutoff(prepared)? <= now.timestamp() {
            return Ok(false);
        }
        if take::saved(self.session, prepared.take.id).await? {
            return Ok(true);
        }
        if !take::signable_at_once(prepared, now)? {
            return Ok(false);
        }
        let payer = self.payer();
        Ok(check_margin_withdrawal(typed_data, &self.intent.from, payer, payer, amount, now, None)
            .is_ok())
    }

    async fn read_take(&self, id: TakeId) -> Result<Recovered> {
        let call = Call::new(&ops::GET_TAKE).segment(id);
        self.session.transport().send(call, self.session.auth()).await
    }

    /// The transfer's take: from the current intent's ids, checked against the request.
    fn take_input(&self) -> TakeInput {
        let intent = &self.intent;
        TakeInput {
            transfer_intent_id: Some(intent.id),
            ..TakeInput::new(intent.client_take_id.clone(), self.terms())
        }
    }

    /// The terms the take is checked against, from `balances` or a fresh read of them.
    async fn take_intent(&self, balances: Option<&[Balance]>, at_once: bool) -> Result<TakeIntent> {
        let mut intent = if let Some(balances) = balances {
            take::intent(self.session, self.terms(), balances)?
        } else {
            let balances = self.session.account().balances().await?;
            take::intent(self.session, self.terms(), &balances)?
        };
        intent.at_once = at_once;
        Ok(intent)
    }

    /// Signs and submits the take: `prepared`, or a new reservation.
    async fn pay(
        &self,
        prepared: Option<TakePreparation>,
        balances: Option<&[Balance]>,
    ) -> Step<Vec<Fill>> {
        let intent = self.take_intent(balances, false).await?;
        let input = self.take_input();
        Ok(match prepared {
            Some(prepared) => take::pay(self.session, &input, &intent, prepared, None).await?,
            None => take::take_input(self.session, &input, &intent).await?,
        })
    }

    /// Priced first: a book that no longer pays the minimum takes nothing.
    async fn repriced(&self, balances: Option<Vec<Balance>>) -> Step<Vec<Fill>> {
        let balances = if let Some(balances) = balances {
            self.review_quote().await?;
            balances
        } else {
            let account = self.session.account();
            futures_util::future::try_join(self.review_quote(), account.balances()).await?.1
        };
        self.pay(None, Some(&balances)).await
    }

    /// The book pays the whole amount for at least `min_out`, above the delivery floor, within the
    /// fee, without the session's own orders.
    async fn review_quote(&self) -> Result<()> {
        let terms = self.terms();
        let market = self.session.client().market();
        let (book, orders, venues) = futures_util::future::try_join3(
            market.book(&terms.from, &terms.to),
            self.session.orders().list(None),
            market.venues(),
        )
        .await?;
        let sweep = SweepTerms::new(terms.max_fee_bps)
            .max_parts(terms.max_parts)
            .floor(delivery_floor(&venues, &terms.to, &terms.recipient.destination()))
            .own(orders.into_iter().map(|order| order.id).collect());
        book.check(terms.amount_in, terms.min_out, &sweep, self.now())
            .map_err(|error: BookError| error.into())
    }

    /// `None` for venue funding without a recent, successful chain read.
    async fn read_funds(&self) -> Result<Option<Funds>> {
        let balances = self.session.account().balances().await?;
        let terms = self.terms();
        let payer = self.payer();
        // A wallet delivery needs no account on `to`.
        if let Recipient::Account(account) = terms.recipient {
            linked(&balances, &terms.to, account)?;
        }
        if self.wallet_funding() {
            let account = self.session.account();
            let funds = account.wallet_funding(&terms.from, self.intent.take_id).await?;
            let environment = self.session.escrow_environment();
            let spendable =
                check_wallet_funding(&funds, &terms.from, payer, environment, self.now())?;
            return Ok(Some(Funds { ready: spendable, supplied: spendable, balances }));
        }
        let from = linked(&balances, &terms.from, payer)?;
        let Some(ready) = prefunded(from, self.now()) else { return Ok(None) };
        let supplied = ready
            .checked_add(crate::funds::sweepable(from).get())
            .ok_or(differs(details::WALLET_FUNDS))?;
        Ok(Some(Funds { ready, supplied, balances }))
    }

    /// Whether the take still waits for funds. A plan asking for a withdrawal now is a change.
    fn waiting(&self, funds: Option<&Funds>) -> Result<bool> {
        let intent = &self.intent;
        if let Some(withdrawal) = &intent.withdrawal {
            return Ok(funds.is_none()
                || withdrawal.state != WithdrawalState::Relayed
                || intent.funding_plan.is_none());
        }
        if self.moved_out
            && intent
                .funding_plan
                .as_ref()
                .is_none_or(|plan| plan.withdrawal_amount != Amount::ZERO)
        {
            return Ok(true);
        }
        if intent.funding_plan.as_ref().is_some_and(|plan| plan.withdrawal_amount != Amount::ZERO) {
            let detail =
                if self.wallet_funding() { details::WALLET_FUNDS } else { details::FUNDING_PLAN };
            return Err(changed(detail).into());
        }
        Ok(funds.is_none_or(|funds| funds.ready < intent.amount_in.get()))
    }

    /// Checks the plan, signs its permit if asked, and reads it again before deciding a withdrawal.
    /// `None` once a withdrawal is recorded.
    async fn fund(&mut self) -> Result<Option<FundingPlan>> {
        let plan = self.check_plan()?;
        if !plan.requests.iter().any(|request| request.kind == FundingRequestKind::Permit) {
            return Ok(Some(plan));
        }
        tracing::info!("signing the permit");
        if self.wallet_funding() {
            // Every wallet signature is preceded by a fresh read covering the transfer.
            covers(self.read_funds().await?.as_ref(), self.intent.amount_in)?;
            self.session.authorize_wallet(&self.terms().from).await?;
        } else {
            let (venue, step) = (&self.terms().from, SetupStepKind::Permit);
            if self.session.run_step(venue, &step, None).await? == StepStatus::Required {
                return Err(Error::SetupIncomplete { venue: venue.clone(), step });
            }
        }
        // Another run may have withdrawn while the permit waited.
        self.read_intent(true).await?;
        if self.intent.withdrawal.is_some() { Ok(None) } else { self.check_plan().map(Some) }
    }

    /// A plan the server could not compute fails as its refusal would.
    fn check_plan(&mut self) -> Result<FundingPlan> {
        let intent = &self.intent;
        if intent.funding_plan.is_none()
            && let Some(refused) = &intent.funding_plan_error
        {
            return Err(Error::Api(Box::new(plan_refusal(refused))));
        }
        let terms = PlanTerms {
            from: intent.from.clone(),
            payer: self.payer(),
            amount_in: intent.amount_in,
            wallet_funding: self.wallet_funding(),
            whole: intent.withdraw == Some(Withdraw::Whole),
            transferred_out: intent.transfer_out_hash.is_some(),
        };
        let environment = self.session.escrow_environment();
        let plan =
            check_funding_plan(intent.funding_plan.as_ref(), &terms, environment, self.now())?
                .clone();
        self.authorizing =
            matches!(plan.payment_setup, PaymentSetup::Required | PaymentSetup::Pending);
        Ok(plan)
    }

    /// The wallet's authorization, or the account's permit step (failed if required again).
    async fn permission_done(&self) -> Result<bool> {
        let (venue, payer) = (&self.terms().from, self.payer());
        let account = self.session.account();
        if self.wallet_funding() {
            let funds = account.wallet_funding(venue, self.intent.take_id).await?;
            check_wallet_funding(
                &funds,
                venue,
                payer,
                self.session.escrow_environment(),
                self.now(),
            )?;
            return Ok(funds.payment_setup.authorized);
        }
        let setup = account.venue_setup(venue).await?;
        if setup.address != payer {
            return Err(differs(details::OWNER).into());
        }
        let permit = setup
            .steps
            .iter()
            .find(|row| row.step == SetupStepKind::Permit)
            .ok_or(differs(details::SETUP_STEP))?;
        match permit.status {
            StepStatus::Required => {
                Err(Error::SetupIncomplete { venue: venue.clone(), step: SetupStepKind::Permit })
            }
            StepStatus::Done => Ok(true),
            _ => Ok(false),
        }
    }

    fn check_withdrawal_state(&self) -> Step<()> {
        match self.intent.withdrawal.as_ref().map(|withdrawal| &withdrawal.state) {
            Some(WithdrawalState::Refused) => Err(Halt::Pending(PendingReason::WithdrawalRefused)),
            Some(WithdrawalState::Uncertain) => {
                Err(Halt::Pending(PendingReason::WithdrawalUnknown))
            }
            _ => Ok(()),
        }
    }

    /// Cancels and replaces (`renew:{id}`) a transfer whose withdrawal preparation went unsigned
    /// over 45 s.
    async fn renew_stale(&mut self) -> Result<Option<TransferId>> {
        let intent = &self.intent;
        let stale = intent.withdrawal.is_none()
            && intent.take_id.is_none()
            && intent.withdrawal_preparation.as_ref().is_some_and(|preparation| {
                (self.now() - preparation.created_at).num_seconds() > STALE_PREPARATION_SECONDS
            });
        if !stale {
            return Ok(None);
        }
        let id = intent.id;
        tracing::info!(transfer = %id, "replacing a stale withdrawal preparation");
        // Cancellation serializes with acceptance; an uncertain withdrawal is never replaced.
        let marker = self.key(&renewal(id));
        records::save(self.session.journal(), &marker, &Marker {}, false).await?;
        if let Err(error) = self.session.transfers().cancel(id).await {
            // A 4xx other than 429 cancelled nothing; any other failure may hide a cancellation, so
            // the marker stays.
            if error.status().is_some_and(|status| (400..500).contains(&status) && status != 429) {
                records::delete(self.session.journal(), &marker, false).await?;
            }
            return Err(error);
        }
        self.replace(&format!("renew:{id}"), false).await?;
        Ok(Some(id))
    }

    async fn renewed(&self, from: Option<TransferId>) -> Result<()> {
        match from {
            Some(id) => {
                records::delete(self.session.journal(), &self.key(&renewal(id)), true).await
            }
            None => Ok(()),
        }
    }

    async fn marked(&self, record: &str) -> Result<bool> {
        let key = self.key(record);
        Ok(records::load::<Marker>(self.session.journal(), &key).await?.is_some())
    }

    /// Same terms under a client id derived from the replaced transfer; `funded` when its funding
    /// was already sent.
    async fn replace(&mut self, client_id: &str, funded: bool) -> Result<()> {
        let client_id = super::client_id(client_id)?;
        let conversion = self.intent.conversion.as_ref().and_then(|conversion| conversion.id);
        let intent =
            post(self.session, self.request, &self.pointer, &client_id, funded, conversion).await?;
        tracing::info!(transfer = %intent.id, "replaced");
        self.intent = intent;
        self.check_intent()
    }

    async fn read_intent(&mut self, plan: bool) -> Result<()> {
        let intent = read(self.session, self.intent.id, plan).await?;
        self.intent = intent;
        self.check_intent()
    }

    /// The transfer is the request's and not cancelled: every term it states, none it does not.
    fn check_intent(&self) -> Result<()> {
        let (intent, terms) = (&self.intent, self.terms());
        let chain = |venue| deployments::chain(venue).map(|chain| chain.id);
        let funding = if self.wallet_funding() { Funding::Wallet } else { Funding::Venue };
        let rules = [
            (intent.cancelled_at.is_none(), details::STATE),
            (
                intent.from == terms.from
                    && intent.to == terms.to
                    && Some(intent.from_chain_id) == chain(&terms.from)
                    && Some(intent.to_chain_id) == chain(&terms.to),
                details::VENUE,
            ),
            (intent.amount_in == terms.amount_in, details::AMOUNT_IN),
            (intent.min_out == terms.min_out, details::AMOUNT_OUT),
            (intent.max_parts == terms.max_parts, details::FILLS),
            (intent.max_fee_bps == terms.max_fee_bps, details::FEE_ABOVE_ACCEPTED),
            (intent.payer == self.payer(), details::PAYER),
            (intent.recipient == terms.recipient.address(), details::RECIPIENT),
            (
                intent.destination == terms.recipient.destination()
                    && match (&intent.then, &self.request.then) {
                        (None, None) => true,
                        (Some(then), Some(asked)) => asked.stated_by(then),
                        _ => false,
                    },
                details::DESTINATION,
            ),
            (
                intent.funding.as_ref().unwrap_or(&Funding::Venue) == &funding
                    && conversion::check_conversion(intent, self.request.conversion.as_ref())
                        .is_ok()
                    && self.conversion.is_none_or(|id| {
                        intent.conversion.as_ref().and_then(|conversion| conversion.id) == Some(id)
                    }),
                details::FUNDING,
            ),
            (intent.from_dex.is_none(), details::SOURCE_DEX),
            (intent.previous_transfer_id == self.request.previous, details::CLIENT_REQUEST_ID),
            (intent.move_id == self.request.move_id, details::MOVE_ID),
        ];
        match rules.into_iter().find(|(ok, _)| !ok) {
            Some((_, detail)) => Err(changed(detail).into()),
            None => Ok(()),
        }
    }
}

/// The funds cover `amount`.
fn covers(funds: Option<&Funds>, amount: Amount) -> Result<()> {
    if funds.is_some_and(|funds| funds.supplied >= amount.get()) {
        Ok(())
    } else {
        Err(changed(details::WALLET_FUNDS).into())
    }
}

/// What a take pays without moving margin, from a recent, successful escrow-chain read.
pub(super) fn prefunded(row: &Balance, now: DateTime<Utc>) -> Option<U256> {
    crate::funds::prefunded(row, now).map(Amount::get)
}

/// The refusal a funding plan error stands for, as the API would have answered it.
fn plan_refusal(refused: &model::FundingPlanError) -> ApiError {
    let envelope = json!({"error": {
        "code": refused.code, "message": refused.message, "reason": refused.reason,
        "venue": refused.venue, "step": refused.step,
    }});
    let body = serde_json::to_vec(&envelope).unwrap_or_default();
    let retry_after = refused.retry_after.map(Duration::from_secs);
    ApiError::from_answer(refused.status, &body, None, retry_after)
}

fn renewal(id: TransferId) -> String {
    format!("renewal:{id}")
}

fn funded(id: TransferId) -> String {
    format!("funded:{id}")
}

fn withdrawal_key(id: TransferId) -> String {
    format!("transfer-withdrawal:{id}")
}

/// Written just before the `transferOut` is asked: its funds may have left GMX.
pub(super) fn transfer_out_key(id: TransferId) -> String {
    format!("transfer_out:{id}")
}

/// A `transferOut` asked at `at` (Unix ms) under the sender's `id`. It counts as moved only once
/// `arrived`: the sender returns no receipt.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TransferOut {
    pub(crate) amount: Amount,
    at: i64,
    pub(crate) id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hash: Option<alloy_primitives::B256>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) arrived: bool,
}

#[cfg(test)]
pub(super) mod tests;
