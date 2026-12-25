//! The vectors and rejections of `sdk-ts/src/protocol/cctp.test.ts`, on burns recorded on
//! Arbitrum with Circle's messages for them (`tests/vectors/cctp.json`).

use alloy_primitives::{address, hex};
use serde_json::{Value, json};

use super::*;
use crate::{error::VerificationKind, model::MoveEndpoint};

const VECTORS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/cctp.json"));
const PINS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/pins.json"));
const PAYER: Address = address!("2e88de7bb0eaf3581b0ddb2930f13a485856d603");
const ARBITRUM_USDC: Address = address!("af88d065e77c8cc2239327c5edb3a432268e5831");

fn burns() -> Value {
    serde_json::from_str::<Value>(VECTORS).unwrap()["burns"].clone()
}

/// A recorded burn's terms, read from Circle's message for it.
fn terms(recorded: &Value) -> CctpBurn {
    let decoded = &recorded["messages"]["messages"][0]["decodedMessage"];
    let body = &decoded["decodedMessageBody"];
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let number = |value: &Value| text(value).parse::<u32>().unwrap();
    let hook = hex::decode(text(&body["hookData"])).unwrap();
    let hypercore = hook.len() > 32;
    CctpBurn {
        source_domain: number(&decoded["sourceDomain"]),
        destination_domain: number(&decoded["destinationDomain"]),
        amount: text(&body["amount"]).parse().unwrap(),
        max_fee: text(&body["maxFee"]).parse().unwrap(),
        threshold: number(&decoded["minFinalityThreshold"]),
        recipient: if hypercore {
            Address::from_slice(&hook[32..52])
        } else {
            text(&body["mintRecipient"]).parse().unwrap()
        },
        dex: hypercore.then(|| u32::from_be_bytes(hook[52..56].try_into().unwrap())),
    }
}

/// "each recorded burn is rebuilt byte for byte".
#[test]
fn each_recorded_burn_is_rebuilt_byte_for_byte() {
    let burns = burns();
    let mut checked = 0;
    for (name, recorded) in burns.as_object().unwrap() {
        let tx = &recorded["tx"];
        assert_eq!(tx["to"].as_str().unwrap().parse::<Address>().unwrap(), TOKEN_MESSENGER);
        let data = cctp_burn_data(&terms(recorded)).unwrap();
        assert_eq!(hex::encode_prefixed(data), tx["input"].as_str().unwrap(), "{name}");
        checked += 1;
    }
    assert_eq!(checked, 3);
    let header = "0x636374702d666f72776172640000000000000000000000000000000000000000";
    assert_eq!(hex::encode_prefixed(cctp_hook_data(None).unwrap()), header);
    let refused = cctp_hook_data(Some((FORWARDER, 7))).unwrap_err();
    assert_eq!((refused.kind, refused.detail), (VerificationKind::Differs, details::BURN_DEX));
}

/// `pins.json` holds the TypeScript SDK's `CCTP`, `CCTP_DOMAINS` and `CCTP_PROVIDERS`.
#[test]
fn cctp_pins_equal_the_typescript_pins() {
    let pins: Value = serde_json::from_str(PINS).unwrap();
    let cctp = &pins["cctp"];
    let address = |value: &Value| value.as_str().unwrap().parse::<Address>().unwrap();
    assert_eq!(CCTP.token_messenger, address(&cctp["tokenMessenger"]));
    assert_eq!(CCTP.message_transmitter, address(&cctp["messageTransmitter"]));
    assert_eq!(CCTP.forwarder, address(&cctp["forwarder"]));
    assert_eq!(CCTP.core_deposit_wallet, address(&cctp["coreDepositWallet"]));
    let domains: Vec<CctpDomain> = cctp["domains"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            domain(
                d["chain_id"].as_u64().unwrap(),
                u32::try_from(d["domain"].as_u64().unwrap()).unwrap(),
                address(&d["usdc"]),
            )
        })
        .collect();
    assert_eq!(domains, CCTP_DOMAINS);
    let providers = cctp["providers"].as_object().unwrap();
    assert_eq!(providers.len(), CCTP_PROVIDERS.len());
    for (name, threshold) in CCTP_PROVIDERS {
        assert_eq!(providers[name].as_u64(), Some(u64::from(threshold)), "{name}");
    }
}

/// The bridge's `order.data` for a recorded burn, as the server writes it.
fn order(recorded: &Value, recipient: Address) -> Value {
    let burn = terms(recorded);
    let source = CCTP_DOMAINS.iter().find(|d| d.domain == burn.source_domain).unwrap();
    let hypercore = burn.dex.is_some();
    let lower = |address: Address| format!("{address:#x}");
    let approve = super::approve(burn.amount);
    json!({
        "source_domain": burn.source_domain, "destination_domain": burn.destination_domain,
        "messenger": lower(TOKEN_MESSENGER), "burn_token": lower(source.usdc),
        "amount": burn.amount.to_string(), "max_fee": burn.max_fee.to_string(),
        "min_finality_threshold": burn.threshold, "recipient": lower(recipient), "hypercore_dex": burn.dex,
        "mint_recipient": lower(if hypercore { FORWARDER } else { burn.recipient }),
        "destination_caller": lower(if hypercore { FORWARDER } else { Address::ZERO }),
        "hook_data": hex::encode_prefixed(cctp_hook_data(burn.dex.map(|dex| (burn.recipient, dex))).unwrap()),
        "transactions": [
            {"chain_id": source.chain_id, "to": lower(source.usdc), "data": hex::encode_prefixed(approve)},
            {"chain_id": source.chain_id, "to": lower(TOKEN_MESSENGER), "data": hex::encode_prefixed(cctp_burn_data(&burn).unwrap())},
        ],
    })
}

struct Ends {
    from: MoveEndpoint,
    to: MoveEndpoint,
}

fn arbitrum() -> MoveEndpoint {
    MoveEndpoint::wallet(42_161, ARBITRUM_USDC)
}

fn hyperliquid() -> MoveEndpoint {
    serde_json::from_value(json!({"venue": "hyperliquid"})).unwrap()
}

fn expect(ends: &Ends, recipient: Address, amount_in: u64, min_out: u64) -> Expectation<'_> {
    Expectation {
        from: &ends.from,
        to: &ends.to,
        payer: PAYER,
        recipient: Recipient::Address(recipient),
        amount_in: U256::from(amount_in),
        min_out: U256::from(min_out),
        credit: None,
        payer_account: None,
    }
}

fn fast() -> BridgeProvider {
    BridgeProvider::CctpFast
}

/// "a burn is accepted only as the caller's terms and the pins rebuild it".
#[test]
fn a_burn_is_accepted_only_as_the_callers_terms_and_the_pins_rebuild_it() {
    let burns = burns();
    let perps = &burns["arbitrum_to_hypercore_perps"];
    let data = order(perps, PAYER);
    let ends = Ends { from: arbitrum(), to: hyperliquid() };
    let checked =
        check_burn(&data, &expect(&ends, PAYER, 10_350_000, 10_100_000), &fast()).unwrap();
    let input = perps["tx"]["input"].as_str().unwrap();
    assert_eq!(checked.transactions.chain_id, 42_161);
    assert_eq!(checked.transactions.spender, TOKEN_MESSENGER);
    assert_eq!(hex::encode_prefixed(&checked.transactions.deposit), input);
    assert_eq!(checked.id, keccak256(hex::decode(input).unwrap()));
    let refused = |data: &Value, expect: &Expectation<'_>, provider: &BridgeProvider| {
        let error = check_burn(data, expect, provider).unwrap_err();
        (error.kind, error.detail)
    };
    let edited = |field: &str, value: Value| {
        let mut data = data.clone();
        data[field] = value;
        refused(&data, &expect(&ends, PAYER, 10_350_000, 10_100_000), &fast())
    };
    let differs = |detail| (VerificationKind::Differs, detail);
    let base = expect(&ends, PAYER, 10_350_000, 10_100_000);
    assert_eq!(
        refused(&data, &base, &BridgeProvider::CctpStandard),
        differs(details::BURN_THRESHOLD)
    );
    assert_eq!(
        refused(&data, &base, &BridgeProvider::Relay),
        (VerificationKind::Unsupported, details::BRIDGE_PROVIDER)
    );
    assert_eq!(edited("destination_domain", json!(7)), differs(details::BURN_DOMAIN));
    assert_eq!(edited("amount", json!("10350001")), differs(details::BURN_AMOUNT));
    // A fee past the part's floor, or taking everything, is refused before anything is signed.
    assert_eq!(
        refused(&data, &expect(&ends, PAYER, 10_350_000, 10_150_001), &fast()),
        differs(details::BURN_MAX_FEE)
    );
    assert_eq!(edited("max_fee", json!("10350000")), differs(details::BURN_MAX_FEE));
    let stranger = address!("000000000000000000000000000000000000dead");
    assert_eq!(
        refused(&data, &expect(&ends, stranger, 10_350_000, 10_100_000), &fast()),
        differs(details::BURN_RECIPIENT)
    );
    assert_eq!(edited("hypercore_dex", json!(7)), differs(details::BURN_DEX));
    assert_eq!(edited("hypercore_dex", Value::Null), differs(details::BURN_DEX));
    assert_eq!(edited("mint_recipient", json!(format!("{PAYER:#x}"))), differs(details::BURN_MINT));
    assert_eq!(edited("hook_data", json!("0x00")), differs(details::BURN_HOOK));
    assert_eq!(
        edited("messenger", json!(format!("{CORE_DEPOSIT_WALLET:#x}"))),
        differs(details::BURN_MESSENGER)
    );
    // The transactions sent are the ones rebuilt: another spender or burn is refused.
    let core = json!(format!("{CORE_DEPOSIT_WALLET:#x}"));
    let mut approve = data["transactions"].clone();
    approve[0]["to"] = core.clone();
    assert_eq!(edited("transactions", approve), differs(details::BURN_APPROVE));
    let mut burn = data["transactions"].clone();
    burn[1]["to"] = core;
    assert_eq!(edited("transactions", burn), differs(details::BURN));
    let one = json!([data["transactions"][1]]);
    assert_eq!(edited("transactions", one), differs(details::BURN_TRANSACTIONS));
    // The spot dex credits the same account.
    let spot = &burns["arbitrum_to_hypercore_spot"];
    let recipient = terms(spot).recipient;
    let checked =
        check_burn(&order(spot, recipient), &expect(&ends, recipient, 39_062_000_000, 1), &fast());
    assert!(checked.is_ok());
    // No burn from `HyperCore`.
    let from_hypercore = Ends { from: hyperliquid(), to: arbitrum() };
    assert_eq!(
        refused(&data, &expect(&from_hypercore, PAYER, 10_350_000, 1), &fast()),
        (VerificationKind::Unsupported, details::BRIDGE_ORIGIN)
    );
}

/// "a wallet delivery mints to the caller's recipient and never to Circle's contracts".
#[test]
fn a_wallet_delivery_mints_to_the_callers_recipient_and_never_to_circles_contracts() {
    let recorded = &burns()["arbitrum_to_base_wallet"];
    let recipient = terms(recorded).recipient;
    let base = order(recorded, recipient);
    let to_base = Ends { from: arbitrum(), to: MoveEndpoint::wallet(8453, CCTP_DOMAINS[2].usdc) };
    let standard = BridgeProvider::CctpStandard;
    let theirs = expect(&to_base, recipient, 103_000_000, 102_000_000);
    // On Base and Ethereum, only the payer's own wallet.
    let error = check_burn(&base, &theirs, &standard).unwrap_err();
    assert_eq!((error.kind, error.detail), (VerificationKind::Differs, details::BRIDGE_RECIPIENT));
    let own = Expectation { payer: recipient, ..theirs };
    let checked = check_burn(&base, &own, &standard);
    assert_eq!(checked.unwrap().transactions.token, ARBITRUM_USDC);
    // HyperEVM's `CoreDepositWallet` keeps a plain mint forever.
    let to_hyperevm =
        Ends { from: arbitrum(), to: MoveEndpoint::wallet(999, CCTP_DOMAINS[4].usdc) };
    let mut core = base.clone();
    core["destination_domain"] = json!(19);
    core["recipient"] = json!(format!("{CORE_DEPOSIT_WALLET:#x}"));
    core["mint_recipient"] = core["recipient"].clone();
    let error =
        check_burn(&core, &expect(&to_hyperevm, CORE_DEPOSIT_WALLET, 103_000_000, 1), &standard)
            .unwrap_err();
    assert_eq!((error.kind, error.detail), (VerificationKind::Differs, details::BURN_RECIPIENT));
    // No burn within one domain.
    let within = Ends { from: arbitrum(), to: arbitrum() };
    let error =
        check_burn(&base, &expect(&within, recipient, 103_000_000, 1), &standard).unwrap_err();
    assert_eq!((error.kind, error.detail), (VerificationKind::Differs, details::BURN_DOMAIN));
}
