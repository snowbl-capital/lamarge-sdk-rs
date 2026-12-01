//! Venue setup checks: permits, Aster agent approvals, Lighter API key registrations.

use alloy_primitives::{Address, hex};
use chrono::{DateTime, Utc};
use serde_json::Value;

use super::{
    LighterOwners, SKEW_SECONDS, deadline_bound, deadline_within,
    details::{self, changed, differs, stale, unsupported},
    signed,
};
use crate::{
    deployments,
    error::VerificationError,
    model::{SetupStep, SignRequestKind, WalletPermit},
    protocol::{
        aster,
        eip712::{self, Message, Permit},
        lighter,
        signing::Verified,
    },
    types::{EscrowEnvironment, SetupStepKind, VenueId},
};

/// The longest a permit may stay signable.
const PERMIT_SECONDS: i64 = 600;
/// An agent approval lasts a year, in milliseconds.
const APPROVAL_MILLIS: u64 = 365 * 86_400_000;
/// The most addresses an agent may be used from.
const MAX_ADDRESSES: usize = 8;

/// Checks a prepared setup step of `venue` (`POST /v1/accounts/{venue}/setup/{step}`) for
/// `owner`, the linked address that signs it, and returns what it signs: the step's one kind of
/// request (`permit`, `agent`, `api_key`), for `owner`, on the venue it belongs to. A Lighter key
/// registration names `lighter_account`, the linked account index, whose owner `owners` must
/// show to be `owner`.
pub(crate) fn check_setup_step(
    step: &SetupStep,
    venue: &VenueId,
    owner: Address,
    lighter_account: Option<u64>,
    owners: &LighterOwners,
    environment: EscrowEnvironment,
    now: DateTime<Utc>,
) -> Result<Verified, VerificationError> {
    let request = step.to_sign.as_ref().ok_or(differs(details::TO_SIGN))?;
    check_setup_kind(&step.step, &request.kind)?;
    let settled = match step.step {
        SetupStepKind::Agent => Some(VenueId::Aster),
        SetupStepKind::ApiKey => Some(VenueId::Lighter),
        _ => None,
    };
    if settled.as_ref().is_some_and(|settled| settled != venue) {
        return Err(unsupported(details::SETUP_STEP));
    }
    if request.signer != owner {
        return Err(differs(details::TO_SIGN_SIGNER));
    }
    let typed_data = || request.typed_data.as_ref().ok_or(differs(details::TYPED_DATA));
    match request.kind {
        SignRequestKind::Permit => check_permit(typed_data()?, venue, owner, environment, now),
        SignRequestKind::AsterApproval => {
            check_aster_approval(typed_data()?, &request.reference, owner, environment, now)
        }
        _ => {
            let message = request.message.as_deref().ok_or(differs(details::MESSAGE))?;
            let account = lighter_account.ok_or(changed(details::LINKED_ACCOUNT))?;
            check_lighter_registration(
                message,
                &request.reference,
                account,
                owners,
                owner,
                environment,
            )
        }
    }
}

/// Checks that setup `step` asks its one kind of signature: a `permit`, Aster's agent approval
/// (`agent`) or a Lighter API key registration (`api_key`).
pub fn check_setup_kind(
    step: &SetupStepKind,
    kind: &SignRequestKind,
) -> Result<(), VerificationError> {
    let expected = match step {
        SetupStepKind::Permit => SignRequestKind::Permit,
        SetupStepKind::Agent => SignRequestKind::AsterApproval,
        SetupStepKind::ApiKey => SignRequestKind::LighterApiKey,
        SetupStepKind::Unknown(_) => return Err(unsupported(details::SETUP_STEP)),
    };
    if *kind == expected { Ok(()) } else { Err(differs(details::SETUP_KIND)) }
}

/// Checks the wallet permit a transfer from wallet funds asks for
/// (`POST /v1/wallets/{venue}/permit`): the unlimited permit of `venue`'s token to `environment`'s
/// escrow, by `owner`.
pub(crate) fn check_wallet_permit(
    permit: &WalletPermit,
    venue: &VenueId,
    owner: Address,
    environment: EscrowEnvironment,
    now: DateTime<Utc>,
) -> Result<Verified, VerificationError> {
    let request = &permit.to_sign;
    if request.kind != SignRequestKind::Permit {
        return Err(differs(details::SETUP_KIND));
    }
    if request.signer != owner {
        return Err(differs(details::TO_SIGN_SIGNER));
    }
    check_permit(&request.typed_data, venue, owner, environment, now)
}

/// An EIP-2612 permit in the pinned domain of `venue`'s token, by `owner`, of an unlimited
/// allowance to `environment`'s escrow on that chain, its deadline within ten minutes.
pub fn check_permit(
    raw: &Value,
    venue: &VenueId,
    owner: Address,
    environment: EscrowEnvironment,
    now: DateTime<Utc>,
) -> Result<Verified, VerificationError> {
    let chain = deployments::chain(venue).ok_or(unsupported(details::VENUE))?;
    let domain = eip712::permit_domain(chain).ok_or(unsupported(details::VENUE))?;
    let escrow = deployments::escrow(chain.id, environment).ok_or(unsupported(details::VENUE))?;
    let parsed = eip712::parse_in::<Permit>(raw, &domain)?;
    let permit = &parsed.message;
    if permit.owner != owner {
        return Err(differs(details::OWNER));
    }
    if permit.spender != escrow {
        return Err(differs(details::SPENDER));
    }
    if permit.value != deployments::UNLIMITED_ALLOWANCE {
        return Err(differs(details::VALUE));
    }
    if !deadline_within(permit.deadline, now.timestamp(), PERMIT_SECONDS) {
        return Err(stale(details::DEADLINE));
    }
    let not_after = Some(deadline_bound(permit.deadline));
    Verified::typed(eip712::typed(permit, domain), parsed.digest, owner, not_after)
}

/// Aster's agent approval: `Message{msg}` at BSC's chain id approving `environment`'s LaMarge
/// agent for `owner`, for a year, trading perps only (no spot, no withdrawal), from a few narrow
/// public addresses if it lists any, under the prepared nonce (`reference`), within a minute of
/// `now`.
pub fn check_aster_approval(
    raw: &Value,
    reference: &str,
    owner: Address,
    environment: EscrowEnvironment,
    now: DateTime<Utc>,
) -> Result<Verified, VerificationError> {
    const NAMES: [&str; 10] = [
        "user",
        "nonce",
        "agentName",
        "agentAddress",
        "expired",
        "signatureChainId",
        "canSpotTrade",
        "canPerpTrade",
        "canWithdraw",
        "ipWhitelist",
    ];
    let domain = aster::domain(aster::CHAIN_ID);
    let parsed = eip712::parse_in::<Message>(raw, &domain)?;
    let msg = parsed.message.msg.as_str();
    let listed = msg.split('&').count() > NAMES.len() - 1;
    let names = if listed { &NAMES[..] } else { &NAMES[..NAMES.len() - 1] };
    let values = aster::fields(msg, names).ok_or(differs(details::AGENT_APPROVAL))?;
    let [user, nonce, name, agent, expired, chain, spot, perp, withdraw] = values[..9] else {
        return Err(differs(details::AGENT_APPROVAL));
    };
    if eip712::address_text(user) != Some(owner) {
        return Err(differs(details::AGENT_USER));
    }
    let nonce = aster::parse_nonce(nonce)
        .filter(|_| nonce == reference)
        .ok_or(differs(details::AGENT_NONCE))?;
    if !aster::nonce_near(nonce, now.timestamp(), SKEW_SECONDS) {
        return Err(stale(details::AGENT_NONCE));
    }
    let agent = eip712::address_text(agent).filter(|agent| *agent != owner);
    if name != deployments::slots(environment).aster_agent_name || agent.is_none() {
        return Err(differs(details::AGENT));
    }
    if expired.parse::<u64>().ok() != (nonce / 1000).checked_add(APPROVAL_MILLIS) {
        return Err(differs(details::AGENT_EXPIRY));
    }
    let ips = values.get(9).copied();
    if chain != aster::CHAIN_ID.to_string()
        || spot != "false"
        || perp != "true"
        || withdraw != "false"
        || ips == Some("")
    {
        return Err(differs(details::AGENT_PERMISSIONS));
    }
    if ips.is_some_and(|ips| !narrow_addresses(ips)) {
        return Err(differs(details::AGENT_ADDRESSES));
    }
    let not_after = Some(signed(nonce / 1_000_000).saturating_add(SKEW_SECONDS));
    let message = Message { msg: msg.to_owned() };
    Verified::typed(eip712::typed(&message, domain), parsed.digest, owner, not_after)
}

/// Public addresses only: at most eight, IPv4 ranges no wider than /24 and IPv6 no wider than
/// /64, no aliases, special ranges or embedded addresses.
fn narrow_addresses(list: &str) -> bool {
    let entries: Vec<&str> = list.split([' ', ',']).collect();
    entries.len() <= MAX_ADDRESSES
        && entries.iter().all(|entry| {
            let mut parts = entry.split('/');
            let host = parts.next().unwrap_or_default();
            let prefix = parts.next();
            if parts.next().is_some() {
                return false;
            }
            let width = match prefix {
                None => None,
                Some(text) if decimal(text, 3) => text.parse::<u16>().ok(),
                Some(_) => return false,
            };
            if let Some([first, ..]) = ipv4(host) {
                (1..=223).contains(&first) && width.is_none_or(|width| (24..=32).contains(&width))
            } else {
                public_ipv6(host) && width.is_none_or(|width| (64..=128).contains(&width))
            }
        })
}

/// A decimal of at most `digits` digits without leading zero.
fn decimal(text: &str, digits: usize) -> bool {
    (1..=digits).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'))
}

/// A dotted IPv4 address: four decimals of 0 to 255 without leading zeros.
fn ipv4(host: &str) -> Option<[u8; 4]> {
    let octets: Vec<u8> = host
        .split('.')
        .map(|part| if decimal(part, 3) { part.parse().ok() } else { None })
        .collect::<Option<_>>()?;
    octets.try_into().ok()
}

/// A full or `::`-compressed IPv6 address in the global unicast range `2000::/3`.
fn public_ipv6(host: &str) -> bool {
    let halves: Vec<&str> = host.split("::").collect();
    let groups: Vec<&str> =
        halves.iter().filter(|half| !half.is_empty()).flat_map(|half| half.split(':')).collect();
    let count = if halves.len() == 2 { groups.len() < 8 } else { groups.len() == 8 };
    let first = host.split(':').next().and_then(|group| u16::from_str_radix(group, 16).ok());
    halves.len() <= 2
        && count
        && groups.iter().all(|group| {
            (1..=4).contains(&group.len()) && group.bytes().all(|b| b.is_ascii_hexdigit())
        })
        && first.is_some_and(|first| (0x2000..=0x3fff).contains(&first))
}

/// Lighter's own owner message registering `environment`'s LaMarge key index on `account` at
/// the key's nonce (`reference`), exactly; `owners` must show Lighter's owner of `account` to be
/// `owner`.
fn check_lighter_registration(
    message: &str,
    reference: &str,
    account: u64,
    owners: &LighterOwners,
    owner: Address,
    environment: EscrowEnvironment,
) -> Result<Verified, VerificationError> {
    const PREFIX: &str = "Register Lighter Account\n\npubkey: 0x";
    let key = message
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.get(..80))
        .filter(|key| key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .and_then(|key| <[u8; 40]>::try_from(hex::decode(key).ok()?).ok())
        .ok_or(differs(details::LIGHTER_REGISTRATION))?;
    let nonce = reference
        .parse::<u64>()
        .ok()
        .filter(|_| reference.bytes().all(|b| b.is_ascii_digit()))
        .ok_or(differs(details::LIGHTER_REGISTRATION))?;
    let index = deployments::slots(environment).lighter_key_index;
    if message != lighter::registration_message(account, index, &key, nonce) {
        return Err(differs(details::LIGHTER_REGISTRATION));
    }
    if owners.get(&account) != Some(&owner) {
        return Err(differs(details::LIGHTER_OWNER));
    }
    Ok(Verified::text(message.to_owned(), owner, None))
}

#[cfg(test)]
mod tests;
