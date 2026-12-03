use alloy_dyn_abi::TypedData;
use alloy_primitives::{Address, U256, address};
use serde_json::Value;

use super::*;
use crate::error::VerificationKind;

const VENUES: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/venues.json"));
const OWNER: Address = address!("84026D3BefF123AAb7DFF957574D1362d6F880A5");
/// A contract wallet, such as a Safe: a venue's own transfer pays any address its owner names.
const SAFE: Address = address!("9eaF8740074Be3D09b38d4698f7B54b288F50150");

fn units(terms: &Value, name: &str) -> Amount {
    Amount::new(terms[name].as_str().and_then(|text| text.parse().ok()).expect(name))
}

fn integer(terms: &Value, name: &str) -> u64 {
    terms[name]
        .as_u64()
        .or_else(|| terms[name].as_str().and_then(|text| text.parse().ok()))
        .expect(name)
}

fn account(terms: &Value, name: &str) -> Address {
    terms[name].as_str().and_then(|text| text.parse().ok()).expect(name)
}

/// Builds `name`'s terms with the crate's builder.
fn build(name: &str, terms: &Value) -> Value {
    let built = match name {
        "hyperliquid_withdrawal" | "hyperliquid_send" => hyperliquid_send_asset(
            units(terms, "amount"),
            integer(terms, "nonce"),
            terms["source_dex"].as_str().expect("source_dex"),
            terms.get("recipient").map(|_| account(terms, "recipient")),
        ),
        "polymarket_withdrawal" => polymarket_withdrawal(
            account(terms, "account"),
            account(terms, "recipient"),
            units(terms, "amount"),
            integer(terms, "salt"),
            integer(terms, "ts"),
        ),
        "polymarket_send" => polymarket_send(
            account(terms, "account"),
            account(terms, "recipient"),
            units(terms, "amount"),
            integer(terms, "salt"),
            integer(terms, "ts"),
        ),
        "aster_withdrawal" => aster_withdrawal(
            account(terms, "account"),
            integer(terms, "chain_id"),
            units(terms, "amount"),
            units(terms, "fee"),
            integer(terms, "nonce"),
        ),
        "aster_send" => aster_send(
            account(terms, "account"),
            account(terms, "recipient"),
            units(terms, "amount"),
            terms["id"].as_str().expect("id"),
            integer(terms, "nonce"),
        ),
        _ => panic!("no builder for {name}"),
    };
    built.expect(name)
}

#[test]
fn builders_equal_the_typescript_sdks() {
    let vectors: Value = serde_json::from_str(VENUES).expect("venues.json");
    for (name, case) in vectors.as_object().expect("cases") {
        let built = build(name, &case["terms"]);
        assert_eq!(built, case["typed_data"], "{name}");
        let mut signed = built.clone();
        signed.as_object_mut().expect("typed data").remove("op");
        let typed: TypedData = serde_json::from_value(signed).expect(name);
        let digest = typed.eip712_signing_hash().expect(name);
        assert_eq!(format!("{digest:#x}"), case["digest"], "{name}");
    }
}

#[test]
fn a_built_transfer_reads_back_as_its_terms() {
    let vectors: Value = serde_json::from_str(VENUES).expect("venues.json");
    let read = |name: &str, venue: VenueId| {
        read_venue_transfer(&vectors[name]["typed_data"], &venue).expect(name)
    };
    let withdrawal = read("hyperliquid_withdrawal", VenueId::Hyperliquid);
    assert_eq!(
        (withdrawal.kind, withdrawal.recipient, withdrawal.chain_id),
        (TransferKind::Withdrawal, None, Some(999))
    );
    assert_eq!(withdrawal.source_dex.as_deref(), Some("xyz"));
    assert_eq!(withdrawal.amount, Amount::new(U256::from(12_500_000u64)));
    assert_eq!(withdrawal.signed_at.timestamp(), 1_790_000_000);
    let send = read("hyperliquid_send", VenueId::Hyperliquid);
    assert_eq!((send.kind, send.recipient), (TransferKind::Send, Some(SAFE)));
    for name in ["polymarket_withdrawal", "polymarket_send"] {
        let transfer = read(name, VenueId::Polymarket);
        assert_eq!((transfer.account, transfer.recipient), (Some(OWNER), Some(SAFE)), "{name}");
    }
    let aster = read("aster_withdrawal", VenueId::Aster);
    assert_eq!((aster.recipient, aster.chain_id), (Some(OWNER), Some(42161)));
    assert_eq!(aster.amount, Amount::new(U256::from(10u64).pow(U256::from(19u8))));
    assert_eq!(
        aster.cost,
        Amount::new(U256::from(105u64) * U256::from(10u64).pow(U256::from(17u8)))
    );
    let send = read("aster_send", VenueId::Aster);
    assert_eq!(
        (send.recipient, send.id.as_deref()),
        (Some(SAFE), Some("s0198f0a21c3d7e4f8a9b0c1d2e3f4a5b"))
    );
    assert_eq!(send.signed_at.timestamp_micros(), 1_790_000_055_000_000);
}

#[test]
fn a_venue_transfer_reads_nothing_its_venue_would_not_move_as_asked() {
    let vectors: Value = serde_json::from_str(VENUES).expect("venues.json");
    let send = &vectors["hyperliquid_send"]["typed_data"];
    let patched = |field: &str, value: Value| {
        let mut typed = send.clone();
        typed["message"][field] = value;
        typed
    };
    for (field, value, detail) in [
        ("fromSubAccount", Value::from(format!("{OWNER:#x}")), details::FROM_SUB_ACCOUNT),
        ("hyperliquidChain", Value::from("Testnet"), details::HYPERLIQUID_CHAIN),
        ("token", Value::from("HYPE:0x0d01dc56dcaaca66ad901c959b4011ec"), details::TOKEN),
        (
            "destination",
            Value::from("0x2000000000000000000000000000000000000001"),
            details::DESTINATION,
        ),
        ("destination", Value::from(SAFE.to_checksum(None)), details::DESTINATION),
        (
            "destination",
            Value::from("0x2000000000000000000000000000000000000000"),
            details::DESTINATION,
        ),
        ("destinationDex", Value::from("xyz"), details::DESTINATION_DEX),
        ("sourceDex", Value::from("flx"), details::SOURCE_DEX),
        ("amount", Value::from("0"), details::AMOUNT),
    ] {
        let error = read_venue_transfer(&patched(field, value), &VenueId::Hyperliquid).unwrap_err();
        assert_eq!((error.kind, error.detail), (VerificationKind::Differs, detail), "{field}");
    }
    assert!(read_venue_transfer(send, &VenueId::Polymarket).is_err());
    assert!(
        read_venue_transfer(&vectors["polymarket_send"]["typed_data"], &VenueId::Aster).is_err()
    );
    let aster_send = &vectors["aster_send"]["typed_data"];
    let msg = aster_send["message"]["msg"].as_str().expect("msg");
    let id = msg.split('&').find(|field| field.starts_with("clientTranId=")).expect("id");
    for unwritten in ["clientTranId=", "clientTranId=s-1"] {
        let mut typed = aster_send.clone();
        typed["message"]["msg"] = Value::from(msg.replace(id, unwritten));
        let error = read_venue_transfer(&typed, &VenueId::Aster).unwrap_err();
        assert_eq!(error.detail, details::CLIENT_TRAN_ID, "{unwritten}");
    }
    let mut aster = vectors["aster_withdrawal"]["typed_data"].clone();
    aster["message"]["fee"] = Value::from("2.000001");
    aster["message"]["amount"] = Value::from("3.000001");
    assert_eq!(read_venue_transfer(&aster, &VenueId::Aster).unwrap_err().detail, details::FEE);
    let mut withdrawal = vectors["polymarket_withdrawal"]["typed_data"].clone();
    withdrawal["message"]["fee"] = Value::from("1");
    assert_eq!(
        read_venue_transfer(&withdrawal, &VenueId::Polymarket).unwrap_err().detail,
        details::FEE
    );
    assert_eq!(
        read_venue_transfer(send, &VenueId::Gmx).unwrap_err().kind,
        VerificationKind::Unsupported
    );
}

#[test]
fn builders_refuse_what_their_venue_cannot_carry_exactly() {
    let one = Amount::new(U256::from(1u8));
    assert_eq!(decimal_text(U256::from(5_250_000u64), 6).as_deref(), Ok("5.25"));
    assert_eq!(decimal_text(U256::from(1u8), 18).unwrap_err().detail, details::AMOUNT);
    let bridge = Some(HYPERLIQUID_BRIDGE);
    assert_eq!(hyperliquid_send_asset(one, 1, "", bridge).unwrap_err().detail, details::RECIPIENT);
    assert_eq!(
        hyperliquid_send_asset(one, 1, "flx", None).unwrap_err().detail,
        details::SOURCE_DEX
    );
    let usdt = Amount::new(U256::from(10u64).pow(U256::from(18u8)));
    let nonce = 1_790_000_000_000_000;
    let fee = |units: u64| Amount::new(U256::from(units) * U256::from(10u64).pow(U256::from(12u8)));
    assert_eq!(
        aster_withdrawal(OWNER, 137, usdt, fee(0), nonce).unwrap_err().detail,
        details::DESTINATION_CHAIN
    );
    assert_eq!(
        aster_withdrawal(OWNER, 56, usdt, fee(2_000_001), nonce).unwrap_err().detail,
        details::FEE
    );
    assert_eq!(
        aster_send(OWNER, SAFE, usdt, "s1", 1_790_000_000).unwrap_err().detail,
        details::NONCE
    );
    assert_eq!(
        aster_send(OWNER, SAFE, usdt, "s-1", nonce).unwrap_err().detail,
        details::CLIENT_TRAN_ID
    );
    // A JSON number keeps 2^53 − 1 exactly, and nothing above it.
    let safe = (1 << 53) - 1;
    assert!(hyperliquid_send_asset(one, safe, "", None).is_ok());
    assert_eq!(hyperliquid_send_asset(one, safe + 1, "", None).unwrap_err().detail, details::NONCE);
    let pusd = Amount::new(U256::from(1_000_000u64));
    assert!(polymarket_withdrawal(OWNER, SAFE, pusd, safe, safe).is_ok());
    assert_eq!(
        polymarket_withdrawal(OWNER, SAFE, pusd, safe + 1, 1).unwrap_err().detail,
        details::SALT
    );
    assert_eq!(polymarket_send(OWNER, SAFE, pusd, 1, safe + 1).unwrap_err().detail, details::NONCE);
    assert_eq!(polymarket_send(OWNER, SAFE, pusd, u64::MAX, 1).unwrap_err().detail, details::SALT);
}
