//! Direct operations the owner sends itself: a wallet deposit into an escrow venue, or a GMX
//! withdrawal by its own `transferOut`.
//!
//! Journalled, checked against the request and the pins, calldata rebuilt from the terms, fenced
//! before the host is asked.

use alloy_primitives::{Address, U256};
use serde::{Deserialize, Serialize};
use tracing::Instrument as _;
use uuid::Uuid;

use super::{
    Asked,
    conversion::{DEADLINE_WINDOW_SECONDS, approve_data, check_conversion_capability},
    records, status,
};
use crate::{
    Error, Result, SendError, SendStatus, Session, Transaction, TransactionSender,
    api::DirectRequest,
    deployments,
    model::{BridgeFunding, DirectKind, DirectOperation, DirectState, EscrowChain},
    protocol::{
        checks::{
            deployment,
            details::{self, changed, differs, stale, unsupported},
        },
        gmx,
    },
    types::{Amount, VenueId},
};

mod inspect;

pub use inspect::{DirectInspection, DirectStep, check_direct_amounts, inspect_direct_transaction};

/// The escrow's `directDeposit(address recipient, address token, uint256 amount, uint256 minOut,
/// uint256 nonce, uint256 deadline)`.
const DEPOSIT: [u8; 4] = [0xfc, 0x95, 0x98, 0xe8];
/// How far a funds read may be from the client's clock.
const FUNDS_AHEAD_MS: i64 = 15_000;
const FUNDS_AGE_MS: i64 = 120_000;

/// Where [`Session::direct_transfer`] stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DirectOutcome {
    /// The operation as last read; run the same request again unless it is final.
    Operation(Box<DirectOperation>),
    /// Nothing failed: run the same request again later.
    Waiting(DirectWait),
}

/// What a direct operation waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DirectWait {
    /// The allowance does not show the `approve` asked yet.
    Approval,
    /// The sender sent nothing. A deposit is asked again under its nonce; a GMX withdrawal never
    /// is, and is released once it expires.
    NotSent,
    /// Outcome unknown: never asked again until [`TransactionSender::status`] says not sent.
    Unknown,
}

/// The operation first created for the request.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    id: Uuid,
    nonce: Amount,
    deadline: Amount,
    escrow: Address,
}

/// Final: nothing more moves.
fn is_final(state: &DirectState) -> bool {
    matches!(state, DirectState::Confirmed | DirectState::Failed | DirectState::Expired)
}

impl Session {
    /// Runs the direct operation `request` from the session's address through `sender`: records and
    /// checks it, reads the owner's funds fresh, then asks an `approve` if short and the call,
    /// rebuilt from the terms.
    ///
    /// Persist the request and run it again to resume: each transaction is journalled and fenced
    /// before it is asked, so a lost answer is never asked again, on any device.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] before any request when the owner is not the session's address,
    ///   or the journal holds another request under its id.
    /// - `Verification(..)` when the operation differs from the request, the journal or the pins, a
    ///   capability is missing or differs, the deadline is out of its window, or the funds read are
    ///   stale or short.
    pub async fn direct_transfer(
        &self,
        request: &DirectRequest,
        sender: &dyn TransactionSender,
    ) -> Result<DirectOutcome> {
        let span = tracing::info_span!(
            "lamarge.direct",
            client_operation_id = %request.client_operation_id,
        );
        run(self, request, Some(sender)).instrument(span).await
    }
}

/// Without a sender, only follows what was already sent.
#[expect(clippy::too_many_lines, reason = "the TypeScript directTransfer(), step by step")]
pub(super) async fn run(
    session: &Session,
    request: &DirectRequest,
    sender: Option<&dyn TransactionSender>,
) -> Result<DirectOutcome> {
    request.validate()?;
    if request.owner != session.address() {
        return Err(Error::InvalidRequest("direct payer differs from signer".into()));
    }
    let journal = session.journal();
    let key = |record: &str| {
        session.record_key(&format!("direct:{}{record}", request.client_operation_id))
    };
    let _turn = journal.lock(&key("")).await;
    match records::load::<DirectRequest>(journal, &key(":request")).await? {
        Some(saved) if saved != *request => {
            let message = format!("direct {} names another operation", request.client_operation_id);
            return Err(Error::InvalidRequest(message.into()));
        }
        Some(_) => {}
        None => records::save(journal, &key(":request"), request, false).await?,
    }
    let directs = session.directs();
    let created = directs.create(request).await?;
    check(session, &created, request)?;
    let identity = Identity {
        id: created.id,
        nonce: created.nonce,
        deadline: created.deadline,
        escrow: created.escrow,
    };
    match records::load::<Identity>(journal, &key(":identity")).await? {
        Some(saved) if saved != identity => return Err(changed(details::DIRECT).into()),
        Some(_) => {}
        None => records::save(journal, &key(":identity"), &identity, false).await?,
    }
    let read = || async {
        let operation = directs.get(identity.id).await?;
        check(session, &operation, request)?;
        let same = (operation.id, operation.nonce, operation.deadline, operation.escrow)
            == (identity.id, identity.nonce, identity.deadline, identity.escrow);
        if same { Ok(operation) } else { Err(Error::from(changed(details::DIRECT))) }
    };

    let sent_key = key(":sent");
    let step = request.kind.as_str();
    let mut sent = records::load::<Asked>(journal, &sent_key).await?;
    if let Some(asked) = &mut sent {
        if asked.fenced && asked.hash.is_none() && !asked.unsent {
            match status(sender, &transaction_id(identity.id, step)).await {
                SendStatus::Sent(hash) => asked.hash = Some(hash),
                SendStatus::NotSent => asked.unsent = true,
                _ => {}
            }
            records::save(journal, &sent_key, asked, true).await?;
        }
        if let Some(hash) = asked.hash
            && !created.attempts.iter().any(|seen| seen.parse() == Ok(hash))
        {
            directs.report_transaction(identity.id, hash).await?;
        }
    }
    let operation = read().await?;
    if is_final(&operation.state) {
        return Ok(DirectOutcome::Operation(Box::new(operation)));
    }
    // A deposit's nonce lands it once at most, so it may be asked again.
    let retry = request.kind == DirectKind::Deposit
        && sent.is_some_and(|asked| asked.unsent && asked.hash.is_none());
    if !retry && (operation.state != DirectState::Prepared || sent.is_some()) {
        return Ok(DirectOutcome::Operation(Box::new(operation)));
    }

    if !in_window(operation.deadline.get(), session.transport().now().timestamp()) {
        return Err(stale(details::DEADLINE).into());
    }
    let chain = enabled_chain(session, &request.venue).await?;
    if chain.escrow != operation.escrow {
        return Err(differs(details::ESCROW).into());
    }
    let capable = match request.kind {
        DirectKind::Deposit => chain.direct_deposit,
        _ => chain.direct_withdrawal,
    };
    if capable != Some(true) {
        return Err(unsupported(details::VENUE).into());
    }
    if request.token != chain.token {
        check_conversion_capability(&chain)?;
    }
    let sender = sender.ok_or(Error::TransactionSenderRequired)?;
    let read_funds = || async {
        let funds = directs.funding(identity.id).await?;
        check_funds(session, &funds, request, operation.escrow)?;
        Ok::<_, Error>(funds)
    };
    let funds = read_funds().await?;
    if request.kind == DirectKind::Deposit && funds.allowance < request.amount {
        let approval =
            Approval { id: transaction_id(identity.id, "approve"), key: key(":approval") };
        if let Some(wait) = approve(session, sender, &operation, &approval).await? {
            return Ok(DirectOutcome::Waiting(wait));
        }
        if read_funds().await?.allowance < request.amount {
            return Ok(DirectOutcome::Waiting(DirectWait::Approval));
        }
    }

    // A lost fence answer never prompts again.
    let fenced = Asked { fenced: true, ..Asked::default() };
    if !retry {
        records::save(journal, &sent_key, &Asked::default(), false).await?;
        directs.fence(identity.id).await?;
    }
    records::save(journal, &sent_key, &fenced, true).await?;
    let transaction = Transaction {
        id: transaction_id(identity.id, step),
        chain_id: operation.chain_id,
        to: target(&operation),
        data: calldata(&operation)?,
        value: U256::ZERO,
    };
    match sender.send(transaction).await {
        Ok(hash) => {
            records::save(journal, &sent_key, &Asked { hash: Some(hash), ..fenced }, true).await?;
            directs.report_transaction(identity.id, hash).await?;
        }
        Err(SendError::NotSent(error)) => {
            tracing::info!(%error, step, "direct transaction not sent");
            records::save(journal, &sent_key, &Asked { unsent: true, ..fenced }, true).await?;
            return Ok(DirectOutcome::Waiting(DirectWait::NotSent));
        }
        Err(error) => {
            tracing::warn!(%error, step, "direct transaction outcome unknown");
            return Ok(DirectOutcome::Waiting(DirectWait::Unknown));
        }
    }
    Ok(DirectOutcome::Operation(Box::new(read().await?)))
}

/// On the pinned deployment, sent by the session's address; a confirmed one received its floor.
fn check(session: &Session, operation: &DirectOperation, request: &DirectRequest) -> Result<()> {
    let chain = deployments::chain(&request.venue).ok_or(unsupported(details::VENUE))?;
    let pinned = deployments::escrow(chain.id, session.escrow_environment());
    let owner = session.address();
    let ok = operation.chain_id == chain.id
        && pinned == Some(operation.escrow)
        && operation.client_operation_id == request.client_operation_id
        && operation.venue == request.venue
        && operation.kind == request.kind
        && operation.owner == owner
        && request.owner == owner
        && operation.recipient == request.recipient
        && operation.token == request.token
        && operation.amount == request.amount
        && operation.min_out == request.min_out;
    if !ok {
        return Err(changed(details::DIRECT).into());
    }
    let deposit = request.kind == DirectKind::Deposit;
    check_direct_amounts(&request.venue, request.token, request.amount, request.min_out, deposit)?;
    calldata(operation)?;
    if operation.state == DirectState::Confirmed
        && (operation.tx_hash.is_none()
            || operation.received.is_none_or(|received| received < request.min_out))
    {
        return Err(differs(details::DIRECT).into());
    }
    Ok(())
}

async fn enabled_chain(session: &Session, venue: &VenueId) -> Result<EscrowChain> {
    let venues = session.client().market().venues().await?;
    let chain = venues
        .into_iter()
        .find(|row| row.id == *venue && row.enabled)
        .and_then(|row| row.chain)
        .ok_or(unsupported(details::VENUE))?;
    if deployment::check_registry(venue, &chain)? != Some(session.escrow_environment()) {
        return Err(differs(details::ESCROW).into());
    }
    Ok(chain)
}

fn check_funds(
    session: &Session,
    funds: &BridgeFunding,
    request: &DirectRequest,
    escrow: Address,
) -> Result<()> {
    let age = (session.transport().now() - funds.observed_at).num_milliseconds();
    let fresh = (-FUNDS_AHEAD_MS..FUNDS_AGE_MS).contains(&age);
    if (funds.owner, funds.token, funds.spender) != (session.address(), request.token, escrow)
        || !fresh
        || funds.balance < request.amount
    {
        return Err(changed(details::DIRECT_FUNDING).into());
    }
    Ok(())
}

/// The escrow's allowance asked of the sender: its transaction id and journal key.
struct Approval {
    id: String,
    key: String,
}

/// An `approve` sent or of unknown outcome is waited for, one not sent asked again. `None` once
/// sent by this run.
async fn approve(
    session: &Session,
    sender: &dyn TransactionSender,
    operation: &DirectOperation,
    approval: &Approval,
) -> Result<Option<DirectWait>> {
    let journal = session.journal();
    if let Some(asked) = records::load::<Asked>(journal, &approval.key).await? {
        if asked.hash.is_some() {
            return Ok(Some(DirectWait::Approval));
        }
        match status(Some(sender), &approval.id).await {
            SendStatus::Sent(hash) => {
                let asked = Asked { hash: Some(hash), ..Asked::default() };
                records::save(journal, &approval.key, &asked, true).await?;
                return Ok(Some(DirectWait::Approval));
            }
            SendStatus::NotSent => {}
            _ => return Ok(Some(DirectWait::Approval)),
        }
    }
    records::save(journal, &approval.key, &Asked::default(), false).await?;
    let transaction = Transaction {
        id: approval.id.clone(),
        chain_id: operation.chain_id,
        to: operation.token,
        data: approve_data(operation.escrow, operation.amount),
        value: U256::ZERO,
    };
    match sender.send(transaction).await {
        Ok(hash) => {
            let asked = Asked { hash: Some(hash), ..Asked::default() };
            records::save(journal, &approval.key, &asked, true).await?;
            Ok(None)
        }
        Err(SendError::NotSent(error)) => {
            tracing::info!(%error, "direct approval not sent");
            records::delete(journal, &approval.key, true).await?;
            Ok(Some(DirectWait::NotSent))
        }
        Err(error) => {
            tracing::warn!(%error, "direct approval outcome unknown");
            Ok(Some(DirectWait::Approval))
        }
    }
}

/// `approve(spender, amount)`.
fn address_word(address: Address) -> [u8; 32] {
    let mut word = [0; 32];
    word[12..].copy_from_slice(address.as_slice());
    word
}

fn target(operation: &DirectOperation) -> Address {
    match operation.kind {
        DirectKind::Withdrawal => gmx::TRANSFER_ROUTER,
        _ => operation.escrow,
    }
}

/// Rebuilt from the operation's terms, never from API calldata.
fn calldata(operation: &DirectOperation) -> Result<Vec<u8>> {
    match operation.kind {
        DirectKind::Withdrawal
            if operation.venue == VenueId::Gmx && operation.owner == operation.recipient =>
        {
            Ok(gmx::transfer_out(operation.amount.get()).to_vec())
        }
        DirectKind::Deposit => {
            let mut data = DEPOSIT.to_vec();
            data.extend_from_slice(&address_word(operation.recipient));
            data.extend_from_slice(&address_word(operation.token));
            for value in [operation.amount, operation.min_out, operation.nonce, operation.deadline]
            {
                data.extend_from_slice(&value.get().to_be_bytes::<32>());
            }
            Ok(data)
        }
        _ => Err(changed(details::DIRECT).into()),
    }
}

/// After `now`, at most the server's 30 minutes plus 15 s of skew later.
fn in_window(deadline: U256, now: i64) -> bool {
    let Ok(now) = u64::try_from(now) else { return false };
    let latest = now.saturating_add(DEADLINE_WINDOW_SECONDS.unsigned_abs());
    deadline > U256::from(now) && deadline <= U256::from(latest)
}

/// The stable id of the operation's `step` transaction: `withdrawal`, `deposit` or `approve`.
fn transaction_id(id: Uuid, step: &str) -> String {
    format!("lamarge.direct.{id}.{step}")
}

#[cfg(test)]
mod tests;
