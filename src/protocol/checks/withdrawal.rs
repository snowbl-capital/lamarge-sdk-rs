//! Withdrawal and send checks: Hyperliquid `SendAsset`, Polymarket `Withdraw` and internal
//! transfers, Aster transfers between accounts.

use alloy_primitives::{Address, U256};
use chrono::{DateTime, Utc};
use serde_json::Value;

use super::{
    SKEW_SECONDS,
    details::{self, differs, stale, unsupported},
    differs_unless, near_clock, signed,
};
use crate::{
    deployments,
    error::VerificationError,
    model::Dex,
    protocol::{
        aster,
        eip712::{self, Message, Withdraw},
        hyperliquid::{self, SendAsset},
        polymarket,
        signing::Verified,
    },
    types::{Amount, VenueId},
};

/// Checks a withdrawal of exactly `amount` from `signer`'s account on `venue` to `destination`
/// at `at`, as the TypeScript SDK's `checkWithdrawal` does: on Hyperliquid to the signer's own
/// HyperEVM address through USDC's bridge, on Polymarket to `destination` without fee, and on
/// Aster an `Action` withdrawing to the signer's own address on BSC, `amount` arriving there
/// after Aster's fee of 2 USDT at most, its nonce within a minute. With [`Dex::Xyz`], a standard
/// Hyperliquid account's trade.xyz balance pays it instead of its perps; any other venue refuses
/// a dex.
pub fn check_withdrawal(
    raw: &Value,
    venue: &VenueId,
    signer: Address,
    destination: Address,
    amount: Amount,
    at: DateTime<Utc>,
    dex: Option<&Dex>,
) -> Result<Verified, VerificationError> {
    if *venue == VenueId::Aster {
        if dex.is_some() {
            return Err(differs(details::VENUE));
        }
        check_aster_withdrawal(raw, signer, destination, positive(amount)?, at, aster::CHAIN_ID)
    } else {
        check_margin_withdrawal(raw, venue, signer, destination, amount, at, dex)
    }
}

/// Checks a withdrawal (`POST /v1/withdrawals/prepare`) of exactly `amount` from `signer`'s
/// account on `venue` to `destination` at `at`: on Hyperliquid to the signer's own HyperEVM
/// address through USDC's bridge, on Polymarket to `destination`, without fee. Aster's
/// withdrawals (`Action`) are refused: the SDK's flows sign none. With [`Dex::Xyz`], a standard
/// Hyperliquid account's trade.xyz balance pays it instead of its perps.
pub(crate) fn check_margin_withdrawal(
    raw: &Value,
    venue: &VenueId,
    signer: Address,
    destination: Address,
    amount: Amount,
    at: DateTime<Utc>,
    dex: Option<&Dex>,
) -> Result<Verified, VerificationError> {
    let amount = positive(amount)?;
    if dex.is_some() && *venue != VenueId::Hyperliquid {
        return Err(differs(details::VENUE));
    }
    match venue {
        VenueId::Hyperliquid => {
            let (parsed, not_after) = check_send_asset(raw, amount, at)?;
            let send = &parsed.message;
            if destination != signer
                || !send
                    .destination
                    .eq_ignore_ascii_case(&format!("{:#x}", deployments::HYPERLIQUID_BRIDGE))
            {
                return Err(differs(details::DESTINATION));
            }
            if !source_dexes(dex)?.contains(&send.source_dex.as_str()) {
                return Err(differs(details::SOURCE_DEX));
            }
            if send.destination_dex != "spot" {
                return Err(differs(details::DESTINATION_DEX));
            }
            Verified::typed(send.typed_data(), parsed.digest, signer, not_after)
        }
        VenueId::Polymarket => {
            let domain = polymarket::withdraw_domain();
            let parsed = eip712::parse_in::<Withdraw>(raw, &domain)?;
            let withdraw = &parsed.message;
            differs_unless([
                (withdraw.account == signer, details::ACCOUNT),
                (withdraw.token == deployments::POLYMARKET.token, details::TOKEN),
                (withdraw.to == destination, details::TO),
                (withdraw.amount == amount, details::AMOUNT),
                (withdraw.fee.is_zero(), details::FEE),
            ])?;
            let not_after = near_clock(signed(withdraw.ts), at.timestamp(), details::TS)?;
            Verified::typed(eip712::typed(withdraw, domain), parsed.digest, signer, Some(not_after))
        }
        _ => Err(unsupported(details::VENUE)),
    }
}

/// Checks a send (`POST /v1/withdrawals/prepare` with a recipient) of exactly `amount` from
/// `signer`'s account on `venue` to `recipient`, another account of the same venue, at `at`. A
/// Polymarket wallet shows only the operation's hash: it is rebuilt from the typed data's `op`,
/// whose terms are checked. With [`Dex::Xyz`], a standard Hyperliquid account's trade.xyz
/// balance pays it instead of its perps.
pub fn check_send(
    raw: &Value,
    venue: &VenueId,
    signer: Address,
    recipient: Address,
    amount: Amount,
    at: DateTime<Utc>,
    dex: Option<&Dex>,
) -> Result<Verified, VerificationError> {
    let amount = positive(amount)?;
    if recipient == signer {
        return Err(differs(details::RECIPIENT));
    }
    if dex.is_some() && *venue != VenueId::Hyperliquid {
        return Err(differs(details::VENUE));
    }
    match venue {
        VenueId::Polymarket => check_polymarket_send(raw, signer, recipient, amount, at),
        VenueId::Hyperliquid => {
            let (parsed, not_after) = check_send_asset(raw, amount, at)?;
            let send = &parsed.message;
            if send.destination != format!("{recipient:#x}")
                || hyperliquid::is_system_address(&send.destination)
            {
                return Err(differs(details::DESTINATION));
            }
            if !source_dexes(dex)?.contains(&send.source_dex.as_str()) {
                return Err(differs(details::SOURCE_DEX));
            }
            if !["", "spot"].contains(&send.destination_dex.as_str()) {
                return Err(differs(details::DESTINATION_DEX));
            }
            Verified::typed(send.typed_data(), parsed.digest, signer, not_after)
        }
        VenueId::Aster => {
            let domain = aster::domain(aster::TRANSFER_CHAIN_ID);
            let parsed = eip712::parse_in::<Message>(raw, &domain)?;
            let transfer = aster::parse_transfer(&parsed.message.msg)
                .ok_or(differs(details::ASTER_TRANSFER))?;
            // A send's own id: an `s` and 32 lowercase hex digits, never a fill's or a margin
            // move's.
            let id = transfer.client_id.strip_prefix('s').is_some_and(|hex| {
                hex.len() == 32
                    && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            });
            differs_unless([
                (transfer.user == signer, details::USER),
                (transfer.to == recipient, details::TO_ADDRESS),
                (id, details::CLIENT_TRAN_ID),
                (Some(transfer.amount) == deployments::venue_units(amount, venue), details::AMOUNT),
            ])?;
            // Microsecond-exact, unlike `near_clock`'s whole seconds.
            if !aster::nonce_near(transfer.nonce, at.timestamp(), SKEW_SECONDS) {
                return Err(stale(details::NONCE));
            }
            let not_after = Some(signed(transfer.nonce / 1_000_000).saturating_add(SKEW_SECONDS));
            Verified::typed(
                eip712::typed(&parsed.message, domain),
                parsed.digest,
                signer,
                not_after,
            )
        }
        _ => Err(unsupported(details::VENUE)),
    }
}

/// When a withdrawal or send was signed, from each venue's own unit: what a stored signature is
/// checked again at before it is submitted again.
pub fn signed_at(raw: &Value) -> Result<DateTime<Utc>, VerificationError> {
    let message = &raw["message"];
    let integer = |name: &str| {
        let value = &message[name];
        value.as_u64().or_else(|| value.as_str().and_then(|text| text.parse().ok()))
    };
    let seconds = match raw["primaryType"].as_str() {
        Some("Op") => integer("ts").map(|ms| ms / 1000),
        Some("HyperliquidTransaction:SendAsset") => integer("nonce").map(|ms| ms / 1000),
        Some("Message") => message["msg"]
            .as_str()
            .and_then(aster::parse_transfer)
            .map(|transfer| transfer.nonce / 1_000_000),
        Some("Withdraw") => integer("ts"),
        Some("Action") => integer("nonce").map(|micros| micros / 1_000_000),
        _ => None,
    };
    seconds
        .and_then(|seconds| DateTime::from_timestamp(signed(seconds), 0))
        .ok_or(differs(details::TYPED_DATA))
}

/// What a withdrawal on `venue` moves out of the account for its amount to arrive, as the
/// TypeScript SDK's `withdrawalCost` reads it: on Hyperliquid and Polymarket the signed amount,
/// on Aster the signed amount less Aster's fee (what arrives on BSC).
pub fn withdrawal_cost(raw: &Value, venue: &VenueId) -> Result<Amount, VerificationError> {
    if *venue != VenueId::Aster {
        return margin_withdrawal_cost(raw, venue);
    }
    let parsed = aster::parse_withdrawal(raw)?;
    let decimals = deployments::ASTER.decimals;
    let amount = deployments::decimal_units(&parsed.message.amount, decimals);
    let fee = deployments::decimal_units(&parsed.message.fee, decimals);
    let arrives = amount.zip(fee).and_then(|(amount, fee)| amount.checked_sub(fee));
    arrives.map(Amount::new).ok_or(differs(details::AMOUNT))
}

/// Aster's fee on top of what an Aster withdrawal delivers, in USDT base units.
pub(crate) fn aster_withdrawal_fee(raw: &Value) -> Result<Amount, VerificationError> {
    let parsed = aster::parse_withdrawal(raw)?;
    let fee = deployments::decimal_units(&parsed.message.fee, deployments::ASTER.decimals);
    fee.map(Amount::new).ok_or(differs(details::FEE))
}

/// What a margin withdrawal of `venue` moves out of the account: Hyperliquid and Polymarket move
/// exactly the signed amount; any other venue is refused.
pub(crate) fn margin_withdrawal_cost(
    raw: &Value,
    venue: &VenueId,
) -> Result<Amount, VerificationError> {
    let units = match venue {
        VenueId::Hyperliquid => {
            let parsed = eip712::parse::<SendAsset>(raw)?;
            deployments::decimal_units(&parsed.message.amount, deployments::HYPERLIQUID.decimals)
                .ok_or(differs(details::AMOUNT))?
        }
        VenueId::Polymarket => eip712::parse::<Withdraw>(raw)?.message.amount,
        _ => return Err(unsupported(details::VENUE)),
    };
    Ok(Amount::new(units))
}

/// An Aster withdrawal of exactly `amount` after its fee to `signer`'s own address on withdrawal
/// chain `chain_id` (`Session::withdraw`'s), signed at `at`.
pub(crate) fn check_aster_margin_withdrawal(
    raw: &Value,
    signer: Address,
    amount: Amount,
    at: DateTime<Utc>,
    chain_id: u64,
) -> Result<Verified, VerificationError> {
    check_aster_withdrawal(raw, signer, signer, positive(amount)?, at, chain_id)
}

/// Aster's withdrawal to `signer`'s own address on `chain_id` of `amount` after its fee: an
/// `Action` in Aster's withdrawal domain at that chain's id, its `destination Chain` that
/// chain's name, USDT from Aster's mainnet, its fee 2 USDT at most, its
/// nonce within a minute of `at`.
fn check_aster_withdrawal(
    raw: &Value,
    signer: Address,
    destination: Address,
    amount: U256,
    at: DateTime<Utc>,
    chain_id: u64,
) -> Result<Verified, VerificationError> {
    let parsed = aster::parse_withdrawal(raw)?;
    let withdrawal = &parsed.message;
    let decimals = deployments::ASTER.decimals;
    let fee = deployments::decimal_units(&withdrawal.fee, decimals);
    let sent = deployments::decimal_units(&withdrawal.amount, decimals);
    let max_fee = U256::from(ASTER_MAX_FEE_UNITS) * deployments::ASTER.step();
    differs_unless([
        (destination == signer && withdrawal.destination == signer, details::DESTINATION),
        (withdrawal.kind == "Withdraw", details::TYPE),
        (
            aster::withdraw_chain_name(chain_id) == Some(withdrawal.destination_chain.as_str()),
            details::DESTINATION_CHAIN,
        ),
        (withdrawal.token == aster::TOKEN, details::TOKEN),
        (withdrawal.aster_chain == "Mainnet", details::ASTER_CHAIN),
        (fee.is_some_and(|fee| fee <= max_fee), details::FEE),
        (sent.is_some() && sent == fee.and_then(|fee| amount.checked_add(fee)), details::AMOUNT),
    ])?;
    let nonce = u64::try_from(withdrawal.nonce).map_err(|_| stale(details::NONCE))?;
    if !aster::nonce_near_micros(nonce, i128::from(at.timestamp_micros()), SKEW_SECONDS) {
        return Err(stale(details::NONCE));
    }
    let not_after = signed(nonce / 1_000_000).saturating_add(SKEW_SECONDS);
    Verified::typed(withdrawal.typed_data(), parsed.digest, signer, Some(not_after))
}

/// The most Aster charges for a withdrawal, in millionths of USDT: 2 USDT.
pub(crate) const ASTER_MAX_FEE_UNITS: u32 = 2_000_000;

/// The `sourceDex` a Hyperliquid transfer must sign: trade.xyz when asked, else the account
/// mode's perps or spot. Another dex is refused.
fn source_dexes(dex: Option<&Dex>) -> Result<&'static [&'static str], VerificationError> {
    match dex {
        None => Ok(&["", "spot"]),
        Some(Dex::Xyz) => Ok(&["xyz"]),
        Some(Dex::Unknown(_)) => Err(unsupported(details::SOURCE_DEX)),
    }
}

pub(crate) fn positive(amount: Amount) -> Result<U256, VerificationError> {
    let units = amount.get();
    if units.is_zero() { Err(differs(details::AMOUNT)) } else { Ok(units) }
}

/// What every Hyperliquid `SendAsset` the SDK signs shares: USDC from the main account on
/// mainnet, exactly `amount`, its nonce within a minute of `at`. Returns it with its signing
/// bound.
fn check_send_asset(
    raw: &Value,
    amount: U256,
    at: DateTime<Utc>,
) -> Result<(eip712::Parsed<SendAsset>, Option<i64>), VerificationError> {
    let parsed = eip712::parse_in::<SendAsset>(raw, &hyperliquid::domain())?;
    let send = &parsed.message;
    let decimals = deployments::HYPERLIQUID.decimals;
    differs_unless([
        (send.hyperliquid_chain == "Mainnet", details::HYPERLIQUID_CHAIN),
        (send.token == deployments::HYPERLIQUID_USDC, details::TOKEN),
        (send.from_sub_account.is_empty(), details::FROM_SUB_ACCOUNT),
        (deployments::decimal_units(&send.amount, decimals) == Some(amount), details::AMOUNT),
    ])?;
    let not_after = near_clock(signed(send.nonce / 1000), at.timestamp(), details::NONCE)?;
    Ok((parsed, Some(not_after)))
}

/// A Polymarket internal transfer: the operation's `op` names the signer's account, pUSD, the
/// recipient and the amount, and its `data` is their hash.
fn check_polymarket_send(
    raw: &Value,
    signer: Address,
    recipient: Address,
    amount: U256,
    at: DateTime<Utc>,
) -> Result<Verified, VerificationError> {
    let domain = polymarket::operation_domain();
    let (parsed, op) = eip712::parse_operation(raw, &domain)?;
    let transfer = polymarket::InternalTransfer::read(op).ok_or(differs(details::OP))?;
    let decimals = deployments::POLYMARKET.decimals;
    differs_unless([
        (eip712::address_text(&transfer.account) == Some(signer), details::ACCOUNT),
        (
            eip712::address_text(&transfer.token) == Some(deployments::POLYMARKET.token),
            details::TOKEN,
        ),
        (eip712::address_text(&transfer.to) == Some(recipient), details::TO),
        (deployments::decimal_units(&transfer.amount, decimals) == Some(amount), details::AMOUNT),
        (transfer.hash() == Some(parsed.message.data), details::DATA),
    ])?;
    let not_after = near_clock(signed(parsed.message.ts / 1000), at.timestamp(), details::TS)?;
    Verified::typed(eip712::typed(&parsed.message, domain), parsed.digest, signer, Some(not_after))
}

#[cfg(test)]
mod tests;
