//! Circle's CCTP V2, the bridge LaMarge plans for USDC: burned on one chain, minted on another by
//! Circle's forwarding service.
//!
//! Follows `sdk-ts/src/protocol/cctp.ts`: `tests/vectors/pins.json` holds the pins equal, and
//! `tests/vectors/cctp.json` holds burns recorded on chain. Every address is pinned; a burn is
//! accepted only if it is the one these pins and the caller's own terms rebuild, byte for byte.

use alloy_primitives::{Address, B256, Bytes, U256, address, keccak256};
use alloy_sol_types::SolCall;
use serde_json::Value;

use super::{
    checks::details::{self, differs, unsupported},
    eip712::address_text,
    hyperliquid,
    relay::{Expectation, Recipient, Transactions},
};
use crate::{
    error::VerificationError,
    model::{BridgeProvider, MoveVenue},
};

/// `TokenMessengerV2`, the same address on every chain: the payer approves it and calls its
/// `depositForBurnWithHook`.
pub(crate) const TOKEN_MESSENGER: Address = address!("28b5a0e9c621a5badaa536219b3a228c8168cf5d");
/// `MessageTransmitterV2`, the same address on every chain.
pub(crate) const MESSAGE_TRANSMITTER: Address =
    address!("81d40f21f12a8f0e3252bccb954d722d4c464b64");
/// Circle's `CctpForwarder` on HyperEVM: a `HyperCore` delivery's mint recipient and only caller,
/// which credits the account its hook names.
pub(crate) const FORWARDER: Address = address!("b21d281dedb17ae5b501f6aa8256fe38c4e45757");
/// Circle's `CoreDepositWallet` on HyperEVM: USDC sent to it other than through its deposit is lost.
pub(crate) const CORE_DEPOSIT_WALLET: Address =
    address!("6b9e773128f453f5c2c60935ee2de2cbc5390a24");

/// Circle's pinned contracts, from its documentation and checked on chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CctpPins {
    /// `TokenMessengerV2`: the payer approves it and calls its `depositForBurnWithHook`.
    pub token_messenger: Address,
    /// `MessageTransmitterV2`.
    pub message_transmitter: Address,
    /// The `CctpForwarder` on HyperEVM, which credits a `HyperCore` account.
    pub forwarder: Address,
    /// The `CoreDepositWallet` on HyperEVM.
    pub core_deposit_wallet: Address,
}

/// Circle's CCTP V2: a burn is accepted only as these pins and the caller's terms rebuild it.
pub const CCTP: CctpPins = CctpPins {
    token_messenger: TOKEN_MESSENGER,
    message_transmitter: MESSAGE_TRANSMITTER,
    forwarder: FORWARDER,
    core_deposit_wallet: CORE_DEPOSIT_WALLET,
};

/// A CCTP chain: its domain and its USDC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CctpDomain {
    /// The EVM chain id.
    pub chain_id: u64,
    /// Circle's domain.
    pub domain: u32,
    /// Its USDC.
    pub usdc: Address,
}

const fn domain(chain_id: u64, domain: u32, usdc: Address) -> CctpDomain {
    CctpDomain { chain_id, domain, usdc }
}

/// CCTP's chains; Ethereum and Base are pinned for when LaMarge reads them.
pub const CCTP_DOMAINS: [CctpDomain; 5] = [
    domain(1, 0, address!("a0b86991c6218b36c1d19d4a2e9eb0ce3606eb48")),
    domain(42_161, 3, address!("af88d065e77c8cc2239327c5edb3a432268e5831")),
    domain(8453, 6, address!("833589fcd6edb6e08f4c7c32d4f71b54bda02913")),
    domain(137, 7, address!("3c499c542cef5e3811e1192ce70d8cc03d5c3359")),
    domain(999, 19, address!("b88339cb7199b77e23db6e890353e22632ba630f")),
];

/// Each CCTP provider's `minFinalityThreshold`: attested at confirmation, or at hard finality.
pub const CCTP_PROVIDERS: [(&str, u32); 2] = [("cctp_fast", 1000), ("cctp_standard", 2000)];

/// The `HyperCore` dex a deposit credits a spot (unified or portfolio-margin) account on; 0 is perps.
pub const SPOT_DEX: u32 = u32::MAX;

/// `provider`'s finality threshold; `None` for a provider other than CCTP's.
pub(crate) fn threshold(provider: &BridgeProvider) -> Option<u32> {
    CCTP_PROVIDERS
        .iter()
        .find(|(name, _)| *name == provider.as_str())
        .map(|(_, threshold)| *threshold)
}

mod typed {
    alloy_sol_types::sol! {
        function depositForBurnWithHook(uint256 amount, uint32 destinationDomain,
            bytes32 mintRecipient, address burnToken, bytes32 destinationCaller, uint256 maxFee,
            uint32 minFinalityThreshold, bytes hookData);
        function approve(address spender, uint256 amount);
    }
}

/// Circle's forwarding request: its header, and into `HyperCore` the account and dex it credits.
///
/// # Errors
///
/// `Differs(order.data.hypercore_dex)` for a dex other than perps (0) or spot (`u32::MAX`).
pub fn cctp_hook_data(hypercore: Option<(Address, u32)>) -> Result<Bytes, VerificationError> {
    let mut hook = b"cctp-forward".to_vec();
    hook.resize(24, 0);
    hook.extend(0u32.to_be_bytes());
    match hypercore {
        None => hook.extend(0u32.to_be_bytes()),
        Some((recipient, dex)) => {
            if dex != 0 && dex != SPOT_DEX {
                return Err(differs(details::BURN_DEX));
            }
            hook.extend(24u32.to_be_bytes());
            hook.extend(recipient.as_slice());
            hook.extend(dex.to_be_bytes());
        }
    }
    Ok(hook.into())
}

/// A burn's terms, as the server records them in a bridge's `order.data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CctpBurn {
    /// The origin's domain.
    pub source_domain: u32,
    /// The destination's domain: 19 into `HyperCore`.
    pub destination_domain: u32,
    /// Burned, USDC base units.
    pub amount: U256,
    /// The most Circle keeps of it.
    pub max_fee: U256,
    /// `minFinalityThreshold`.
    pub threshold: u32,
    /// The wallet minted to, or the `HyperCore` account credited.
    pub recipient: Address,
    /// Into `HyperCore`, the dex credited.
    pub dex: Option<u32>,
}

/// `depositForBurnWithHook(amount, destinationDomain, mintRecipient, burnToken, destinationCaller,
/// maxFee, minFinalityThreshold, hookData)` on the pinned messenger: into `HyperCore` minted to
/// the forwarder, which alone may mint; elsewhere to the recipient, anyone minting.
///
/// # Errors
///
/// `Unsupported(bridge origin)` for an unpinned source domain; as [`cctp_hook_data`].
pub fn cctp_burn_data(burn: &CctpBurn) -> Result<Bytes, VerificationError> {
    let source = CCTP_DOMAINS
        .iter()
        .find(|d| d.domain == burn.source_domain)
        .ok_or(unsupported(details::BRIDGE_ORIGIN))?;
    let hypercore = burn.dex.map(|dex| (burn.recipient, dex));
    let (mint, caller) =
        if hypercore.is_some() { (FORWARDER, FORWARDER) } else { (burn.recipient, Address::ZERO) };
    let call = typed::depositForBurnWithHookCall {
        amount: burn.amount,
        destinationDomain: burn.destination_domain,
        mintRecipient: mint.into_word(),
        burnToken: source.usdc,
        destinationCaller: caller.into_word(),
        maxFee: burn.max_fee,
        minFinalityThreshold: burn.threshold,
        hookData: cctp_hook_data(hypercore)?,
    };
    Ok(call.abi_encode().into())
}

/// The payer's `approve` of the messenger for `amount`.
pub(crate) fn approve(amount: U256) -> Bytes {
    typed::approveCall { spender: TOKEN_MESSENGER, amount }.abi_encode().into()
}

/// Where a burn may not mint: zero, the token, Circle's contracts, which would keep it, and on
/// HyperEVM a `HyperCore` system address.
fn refused_recipient(recipient: Address, destination: &CctpDomain) -> bool {
    let pins = [TOKEN_MESSENGER, MESSAGE_TRANSMITTER, FORWARDER, CORE_DEPOSIT_WALLET];
    recipient == Address::ZERO
        || recipient == destination.usdc
        || pins.contains(&recipient)
        || destination.chain_id == 999 && hyperliquid::is_system_address(&format!("{recipient:#x}"))
}

fn usdc_wallet(chain_id: Option<u64>, token: Option<Address>) -> Option<&'static CctpDomain> {
    CCTP_DOMAINS.iter().find(|d| Some(d.chain_id) == chain_id && Some(d.usdc) == token)
}

fn ensure(ok: bool, detail: &'static str) -> Result<(), VerificationError> {
    if ok { Ok(()) } else { Err(differs(detail)) }
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64()
}

fn amount(value: &Value) -> Option<U256> {
    let text = value.as_str()?;
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn same_address(value: &Value, expected: Address) -> bool {
    value.as_str().and_then(address_text) == Some(expected)
}

fn same_bytes(value: &Value, expected: &[u8]) -> bool {
    value.as_str().and_then(|text| alloy_primitives::hex::decode(text).ok()).as_deref()
        == Some(expected)
}

/// A burn the checks accepted: its id, the keccak256 of its call, and the transactions to send,
/// the deposit being the burn to the messenger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Checked {
    pub(crate) id: B256,
    pub(crate) transactions: Transactions,
}

/// Checks a CCTP bridge's `order.data` against the caller's expectation: the burn leaves the
/// payer's USDC on the expected origin chain for exactly `amount_in`, at `provider`'s finality,
/// Circle keeping at most `max_fee` so that the part's floor is delivered; into `HyperCore` it
/// mints to the pinned forwarder, which alone may mint, for the caller's account; to a wallet it
/// mints to the caller's recipient, never to one of Circle's contracts.
pub(crate) fn check_burn(
    data: &Value,
    expect: &Expectation<'_>,
    provider: &BridgeProvider,
) -> Result<Checked, VerificationError> {
    let threshold = threshold(provider).ok_or(unsupported(details::BRIDGE_PROVIDER))?;
    if expect.from.venue != MoveVenue::Wallet {
        return Err(unsupported(details::BRIDGE_ORIGIN));
    }
    let source = usdc_wallet(expect.from.chain_id, expect.from.token)
        .ok_or(unsupported(details::BRIDGE_ORIGIN))?;
    let hypercore = expect.to.venue == MoveVenue::Hyperliquid;
    let destination = match expect.to.venue {
        MoveVenue::Hyperliquid => CCTP_DOMAINS.iter().find(|d| d.chain_id == 999),
        MoveVenue::Wallet => usdc_wallet(expect.to.chain_id, expect.to.token),
        _ => None,
    }
    .ok_or(unsupported(details::BRIDGE_VENUE))?;
    ensure(source.domain != destination.domain, details::BURN_DOMAIN)?;
    ensure(
        number(&data["source_domain"]) == Some(source.domain.into())
            && number(&data["destination_domain"]) == Some(destination.domain.into()),
        details::BURN_DOMAIN,
    )?;
    ensure(
        same_address(&data["messenger"], TOKEN_MESSENGER)
            && same_address(&data["burn_token"], source.usdc),
        details::BURN_MESSENGER,
    )?;
    ensure(
        number(&data["min_finality_threshold"]) == Some(threshold.into()),
        details::BURN_THRESHOLD,
    )?;
    let burned = amount(&data["amount"]).ok_or(differs(details::BURN_AMOUNT))?;
    ensure(burned == expect.amount_in, details::BURN_AMOUNT)?;
    // Circle keeps at most `max_fee`: what is left is what the part delivers at least.
    let max_fee = amount(&data["max_fee"]).ok_or(differs(details::BURN_MAX_FEE))?;
    ensure(max_fee < burned && burned - max_fee >= expect.min_out, details::BURN_MAX_FEE)?;
    let Recipient::Address(recipient) = expect.recipient else {
        return Err(differs(details::BURN_RECIPIENT));
    };
    ensure(
        same_address(&data["recipient"], recipient) && !refused_recipient(recipient, destination),
        details::BURN_RECIPIENT,
    )?;
    let dex = match (hypercore, &data["hypercore_dex"]) {
        (true, value) => {
            let dex = number(value).and_then(|dex| u32::try_from(dex).ok());
            ensure(dex.is_some_and(|dex| dex == 0 || dex == SPOT_DEX), details::BURN_DEX)?;
            dex
        }
        (false, value) => {
            ensure(value.is_null(), details::BURN_DEX)?;
            None
        }
    };
    let burn = CctpBurn {
        source_domain: source.domain,
        destination_domain: destination.domain,
        amount: burned,
        max_fee,
        threshold,
        recipient,
        dex,
    };
    let call = cctp_burn_data(&burn)?;
    let approve = approve(burned);
    let steps = data["transactions"].as_array().ok_or(differs(details::BURN_TRANSACTIONS))?;
    let [first, second] = steps.as_slice() else {
        return Err(differs(details::BURN_TRANSACTIONS));
    };
    let on_origin = |step: &Value| number(&step["chain_id"]) == Some(source.chain_id);
    ensure(
        on_origin(first)
            && same_address(&first["to"], source.usdc)
            && same_bytes(&first["data"], &approve),
        details::BURN_APPROVE,
    )?;
    ensure(
        on_origin(second)
            && same_address(&second["to"], TOKEN_MESSENGER)
            && same_bytes(&second["data"], &call),
        details::BURN,
    )?;
    ensure(
        same_bytes(&data["hook_data"], &cctp_hook_data(dex.map(|dex| (recipient, dex)))?),
        details::BURN_HOOK,
    )?;
    let (mint, caller) =
        if hypercore { (FORWARDER, FORWARDER) } else { (recipient, Address::ZERO) };
    ensure(
        same_address(&data["mint_recipient"], mint)
            && same_address(&data["destination_caller"], caller),
        details::BURN_MINT,
    )?;
    Ok(Checked {
        id: keccak256(&call),
        transactions: Transactions {
            chain_id: source.chain_id,
            token: source.usdc,
            spender: TOKEN_MESSENGER,
            approve,
            deposit: call,
        },
    })
}

#[cfg(test)]
mod tests;
