//! The withdrawal flow: withdrawals out of Hyperliquid, Polymarket and Aster, sends to another
//! account on Hyperliquid, Polymarket and Aster.

use alloy_primitives::Address;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::Instrument as _;

use super::{linked, records};
use crate::{
    Error, Result, Session,
    error::ErrorCode,
    model::{Dex, Withdrawal, WithdrawalState},
    protocol::{
        aster,
        checks::{
            details::{self, changed, differs, unsupported},
            withdrawal::{
                aster_withdrawal_fee, check_aster_margin_withdrawal, check_margin_withdrawal,
                check_send, signed_at,
            },
        },
        deliveries::aster_withdrawal_envelope,
        signing::Verified,
    },
    transport::{Call, ops},
    types::{Amount, ClientId, EscrowEnvironment, MoveId, SignatureBytes, VenueId},
};

/// Where a withdrawal goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WithdrawTo {
    /// Out of the venue to the session address (Hyperliquid: on HyperEVM; Polymarket: on
    /// Polygon; Aster: on BSC, or the chain [`WithdrawalRequest::chain`] names).
    Signer,
    /// Out of Polymarket to this wallet (Deposit Wallet or Safe), which must be the account's
    /// linked venue wallet: the SDK never takes the destination from the API.
    VenueWallet(Address),
    /// A send to another account on the same venue; on Polymarket, its Perps owner (signer)
    /// address.
    Account(Address),
}

/// Exactly `amount` out of the session's account on `venue`: a withdrawal (Hyperliquid,
/// Polymarket, Aster) or a send to another account (Hyperliquid, Polymarket, Aster).
///
/// Persist the whole request (it is serializable) before the first call, then run that same
/// request again to resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithdrawalRequest {
    id: ClientId,
    venue: VenueId,
    amount: Amount,
    to: WithdrawTo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    move_id: Option<MoveId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dex: Option<Dex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chain_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_fee: Option<Amount>,
}

impl WithdrawalRequest {
    /// A withdrawal named `id` of `amount` (in `venue`'s base units) to `to`. The same id
    /// finds this withdrawal again, never a second one.
    pub fn new(id: ClientId, venue: VenueId, amount: Amount, to: WithdrawTo) -> Self {
        Self { id, venue, amount, to, move_id: None, dex: None, chain_id: None, max_fee: None }
    }

    /// The most Aster's fee on top of `amount` may be, in USDT base units: a withdrawal
    /// prepared with a higher one is never signed. Refused on any other withdrawal.
    #[must_use]
    pub fn max_fee(mut self, fee: Amount) -> Self {
        self.max_fee = Some(fee);
        self
    }

    /// Sends an Aster withdrawal to the signer on `chain_id` instead of BSC: 42161 Arbitrum or
    /// 1 Ethereum (56 is BSC). Aster limits each chain on its own; `Withdrawals::chains` lists
    /// each one's withdrawable amount and fee. Refused on any other withdrawal.
    #[must_use]
    pub fn chain(mut self, chain_id: u64) -> Self {
        self.chain_id = Some(chain_id);
        self
    }

    /// Attaches a withdrawal to the signer to move `id`, from the move's origin account by its
    /// payer: what it moves feeds the move's bridge. An exact retry keeps the first move.
    #[must_use]
    pub fn move_id(mut self, id: MoveId) -> Self {
        self.move_id = Some(id);
        self
    }

    /// Pays a Hyperliquid withdrawal or send from `dex` instead of the perps: [`Dex::Xyz`], a
    /// standard account's trade.xyz balance. Refused on any other venue.
    #[must_use]
    pub fn dex(mut self, dex: Dex) -> Self {
        self.dex = Some(dex);
        self
    }
}

/// What a stored withdrawal was for: a stored record answers only the same request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Context {
    environment: EscrowEnvironment,
    venue: VenueId,
    amount: Amount,
    to: WithdrawTo,
    signer: Address,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    move_id: Option<MoveId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dex: Option<Dex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chain_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_fee: Option<Amount>,
}

/// A withdrawal's signature, saved before it is first submitted (`{ns}withdrawal:{id}`), then its
/// outcome.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct WithdrawalRecord {
    context: Context,
    /// As prepared, submitted exactly so.
    typed_data: Value,
    signature: SignatureBytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<Withdrawal>,
    /// The venue refused it: the id is spent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<ErrorCode>,
}

#[derive(Serialize)]
struct PrepareBody<'a> {
    venue: &'a VenueId,
    amount: Amount,
    to: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipient: Option<Address>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dex: Option<&'a Dex>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chain_id: Option<u64>,
}

#[derive(Deserialize)]
struct Prepared {
    typed_data: Value,
}

#[derive(Serialize)]
struct SubmitBody<'a> {
    venue: &'a VenueId,
    typed_data: &'a Value,
    signature: SignatureBytes,
    #[serde(skip_serializing_if = "Option::is_none")]
    envelope: Option<Envelope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    move_id: Option<MoveId>,
}

/// The account's own envelope around an Aster withdrawal.
#[derive(Serialize)]
struct Envelope {
    signer: Address,
    /// Microseconds.
    nonce: String,
    signature: SignatureBytes,
}

impl Session {
    /// Withdraws or sends exactly `amount` from the session's account on the request's venue:
    /// prepared, checked (to the destination asked for, without fee, its time within a minute),
    /// signed, saved to the journal, then relayed.
    ///
    /// The journal keeps the signature and the outcome under the request's id: running the same
    /// request again returns a final outcome (`relayed`) without any request, or submits the
    /// same signature again (checked again at its own signing time), never a second withdrawal.
    ///
    /// Supported: withdrawals out of Hyperliquid and Aster ([`WithdrawTo::Signer`]) and
    /// Polymarket ([`WithdrawTo::Signer`], [`WithdrawTo::VenueWallet`], the linked wallet), sends
    /// on Hyperliquid, Polymarket and Aster ([`WithdrawTo::Account`], another address than the
    /// session's). An Aster withdrawal adds Aster's fee to `amount` (2 USDT at most), goes to BSC
    /// or the chain [`WithdrawalRequest::chain`] names, and is relayed in an envelope the session
    /// signs too, fresh at each submission.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] before any request for a zero amount, a send to the session's
    ///   own address or a destination the venue does not offer, or the same id with other terms;
    ///   `Verification(Unsupported)` for anything else this release does not support.
    /// - `Verification(..)` when the prepared withdrawal fails a check: nothing is signed.
    /// - `VENUE_REJECTED` or `WITHDRAWAL_EXPIRED` when the venue refused it, then
    ///   [`Error::WithdrawalRefused`] on every later run: use a new id.
    ///
    /// # Cancellation
    ///
    /// Dropping the future is safe: a saved signature is submitted by running the same request
    /// again, and an unsaved one is discarded.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn run(session: &lamarge::Session) -> Result<(), Box<dyn std::error::Error>> {
    /// use lamarge::flows::{WithdrawTo, WithdrawalRequest};
    /// use lamarge::types::{Amount, ClientId, VenueId};
    ///
    /// let amount = Amount::parse_venue(&VenueId::Hyperliquid, "25")?;
    /// let id = ClientId::new("out-1")?;
    /// let request = WithdrawalRequest::new(id, VenueId::Hyperliquid, amount, WithdrawTo::Signer);
    /// let withdrawal = session.withdraw(&request).await?;
    /// # Ok(()) }
    /// ```
    pub async fn withdraw(&self, request: &WithdrawalRequest) -> Result<Withdrawal> {
        let span =
            tracing::info_span!("lamarge.withdraw", id = %request.id, venue = %request.venue);
        run(self, request).instrument(span).await
    }
}

/// The amount and fee cap of withdrawal `id` as journalled once signed, if it was.
pub(super) async fn journalled(
    session: &Session,
    id: &ClientId,
) -> Result<Option<(Amount, Option<Amount>)>> {
    let key = session.record_key(&format!("withdrawal:{id}"));
    let record = records::load::<WithdrawalRecord>(session.journal(), &key).await?;
    Ok(record.map(|record| (record.context.amount, record.context.max_fee)))
}

/// The API's name of `to`, and the send's recipient.
fn target(to: WithdrawTo) -> (&'static str, Option<Address>) {
    match to {
        WithdrawTo::Signer => ("signer", None),
        WithdrawTo::VenueWallet(_) => ("wallet", None),
        WithdrawTo::Account(recipient) => ("account", Some(recipient)),
    }
}

/// Refuses, before any request, what this release does not support or the API would refuse.
fn validate(session: &Session, request: &WithdrawalRequest) -> Result<()> {
    match (&request.venue, request.to) {
        (
            VenueId::Hyperliquid | VenueId::Polymarket | VenueId::Aster,
            WithdrawTo::Signer | WithdrawTo::Account(_),
        )
        | (VenueId::Polymarket, WithdrawTo::VenueWallet(_)) => {}
        (VenueId::Hyperliquid, WithdrawTo::VenueWallet(_)) => {
            return Err(Error::InvalidRequest("Hyperliquid withdraws to the signer only".into()));
        }
        _ => return Err(unsupported(details::VENUE).into()),
    }
    if request.to == WithdrawTo::Account(session.address()) {
        return Err(Error::InvalidRequest("a send goes to another account".into()));
    }
    if request.move_id.is_some() && request.to != WithdrawTo::Signer {
        return Err(Error::InvalidRequest("a move's withdrawal goes to the signer".into()));
    }
    match (&request.dex, &request.venue) {
        (None, _) | (Some(Dex::Xyz), VenueId::Hyperliquid) => {}
        (Some(Dex::Xyz), _) => {
            return Err(Error::InvalidRequest(
                "only a Hyperliquid withdrawal or send pays from trade.xyz".into(),
            ));
        }
        (Some(Dex::Unknown(_)), _) => return Err(unsupported(details::SOURCE_DEX).into()),
    }
    if request.amount == Amount::ZERO {
        return Err(Error::InvalidRequest("amount must be positive".into()));
    }
    if request.max_fee.is_some() && !aster_withdrawal(request) {
        return Err(Error::InvalidRequest(
            "a fee cap goes only with an Aster withdrawal to the signer".into(),
        ));
    }
    if let Some(chain_id) = request.chain_id {
        if !aster_withdrawal(request) {
            return Err(Error::InvalidRequest(
                "a chain goes only with an Aster withdrawal to the signer".into(),
            ));
        }
        if aster::withdraw_chain_name(chain_id).is_none() {
            return Err(Error::InvalidRequest(
                format!("Aster does not withdraw to chain {chain_id}").into(),
            ));
        }
    }
    Ok(())
}

/// An Aster withdrawal, relayed in the account's own envelope.
fn aster_withdrawal(request: &WithdrawalRequest) -> bool {
    request.venue == VenueId::Aster && request.to == WithdrawTo::Signer
}

async fn run(session: &Session, request: &WithdrawalRequest) -> Result<Withdrawal> {
    validate(session, request)?;
    let id = &request.id;
    let signer = session.address();
    let (to, recipient) = target(request.to);
    let journal = session.journal();
    let key = session.record_key(&format!("withdrawal:{id}"));
    let _turn = journal.lock(&key).await;
    let context = Context {
        environment: session.escrow_environment(),
        venue: request.venue.clone(),
        amount: request.amount,
        to: request.to,
        signer,
        move_id: request.move_id,
        dex: request.dex.clone(),
        chain_id: request.chain_id,
        max_fee: request.max_fee,
    };
    let stored = records::load::<WithdrawalRecord>(journal, &key).await?;
    if let Some(record) = &stored {
        if record.context != context {
            return Err(Error::InvalidRequest(
                format!("withdrawal {id} names another withdrawal").into(),
            ));
        }
        if let Some(code) = &record.refused {
            return Err(Error::WithdrawalRefused { id: id.clone(), code: code.clone() });
        }
        if let Some(result) = record.result.as_ref().filter(|result| is_final(&result.state)) {
            return Ok(result.clone());
        }
    }
    let destination = destination(session, request).await?;
    let record = if let Some(record) = stored {
        check(request, signer, destination, &record.typed_data, signed_at(&record.typed_data)?)?;
        tracing::info!("submitting the saved signature");
        record
    } else {
        let body = PrepareBody {
            venue: &request.venue,
            amount: request.amount,
            to,
            recipient,
            dex: request.dex.as_ref(),
            chain_id: request.chain_id,
        };
        let call = Call::new(&ops::PREPARE_WITHDRAWAL).json(&body)?;
        let prepared: Prepared = session.transport().send(call, session.auth()).await?;
        let now = session.transport().now();
        let verified = check(request, signer, destination, &prepared.typed_data, now)?;
        let signature = session.sign(&verified).await?;
        let record = WithdrawalRecord {
            context,
            typed_data: prepared.typed_data,
            signature,
            result: None,
            refused: None,
        };
        records::save(journal, &key, &record, false).await?;
        tracing::info!("withdrawal signed");
        record
    };
    submit(session, request, &key, record).await
}

/// The withdrawal's destination, as the request names it, after a fresh read of the account
/// linked on the venue: the session address's, and its venue wallet the one the request names.
async fn destination(session: &Session, request: &WithdrawalRequest) -> Result<Address> {
    let balances = session.account().balances().await?;
    let row = linked(&balances, &request.venue, session.address())?;
    Ok(match request.to {
        WithdrawTo::Signer => session.address(),
        WithdrawTo::VenueWallet(wallet) => {
            let linked = row.venue_wallet.as_deref().and_then(|linked| linked.parse().ok());
            if linked != Some(wallet) {
                return Err(changed(details::LINKED_ACCOUNT).into());
            }
            wallet
        }
        WithdrawTo::Account(recipient) => recipient,
    })
}

/// Checks `typed` as `request`'s withdrawal or send to `destination`, signed at `at`.
fn check(
    request: &WithdrawalRequest,
    signer: Address,
    destination: Address,
    typed: &Value,
    at: DateTime<Utc>,
) -> Result<Verified> {
    let (venue, amount, dex) = (&request.venue, request.amount, request.dex.as_ref());
    let checked = match request.to {
        WithdrawTo::Account(_) => check_send(typed, venue, signer, destination, amount, at, dex),
        WithdrawTo::Signer if aster_withdrawal(request) => check_aster_margin_withdrawal(
            typed,
            signer,
            amount,
            at,
            request.chain_id.unwrap_or(aster::CHAIN_ID),
        ),
        WithdrawTo::Signer | WithdrawTo::VenueWallet(_) => {
            check_margin_withdrawal(typed, venue, signer, destination, amount, at, dex)
        }
    };
    let checked = checked?;
    if let Some(max) = request.max_fee
        && aster_withdrawal_fee(typed)? > max
    {
        return Err(differs(details::FEE).into());
    }
    Ok(checked)
}

/// Relays the saved signature and records the outcome: the result, or the venue's refusal.
async fn submit(
    session: &Session,
    request: &WithdrawalRequest,
    key: &str,
    mut record: WithdrawalRecord,
) -> Result<Withdrawal> {
    let journal = session.journal();
    // A fresh envelope each time: the server ignores it on an exact retry it already recorded.
    let envelope = if aster_withdrawal(request) {
        let nonce = u64::try_from(session.transport().now().timestamp_micros())
            .map_err(|_| Error::InvalidRequest("the clock is before 1970".into()))?;
        let verified = aster_withdrawal_envelope(
            &record.typed_data,
            &record.signature,
            nonce,
            session.address(),
        )?;
        let signature = session.sign(&verified).await?;
        Some(Envelope { signer: session.address(), nonce: nonce.to_string(), signature })
    } else {
        None
    };
    let body = SubmitBody {
        venue: &request.venue,
        typed_data: &record.typed_data,
        signature: record.signature,
        envelope,
        move_id: request.move_id,
    };
    let call = Call::new(&ops::SUBMIT_WITHDRAWAL).json(&body)?;
    match session.transport().send::<Withdrawal>(call, session.auth()).await {
        Ok(result) => {
            record.result = Some(result.clone());
            records::save(journal, key, &record, true).await?;
            tracing::info!(state = %result.state, "withdrawal submitted");
            Ok(result)
        }
        Err(error) if refusal(&error) => {
            record.refused = error.code().cloned();
            records::save(journal, key, &record, true).await?;
            Err(error)
        }
        Err(error) => Err(error),
    }
}

/// An outcome running the request again cannot change.
fn is_final(state: &WithdrawalState) -> bool {
    matches!(state, WithdrawalState::Relayed | WithdrawalState::Refused)
}

/// The venue refused the signed withdrawal: it can never go.
fn refusal(error: &Error) -> bool {
    matches!(error.code(), Some(ErrorCode::VenueRejected | ErrorCode::WithdrawalExpired))
}

#[cfg(test)]
mod tests;
