use alloy_primitives::hex;
use serde_json::{Value, json};

use super::*;
use crate::protocol::LIGHTER_CHAIN_ID;

/// Lighter's Go libraries generate these (`scripts/lighter-vectors`); the server's port and the
/// TypeScript SDK check them too.
const VECTORS: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/lighter.json"));

fn vectors() -> Value {
    serde_json::from_str(VECTORS).unwrap()
}

fn number(case: &Value, name: &str) -> u64 {
    case[name].as_u64().unwrap()
}

fn transfer(case: &Value) -> LighterTransfer {
    LighterTransfer {
        from: number(case, "from"),
        api_key: u8::try_from(number(case, "api_key")).unwrap(),
        to: number(case, "to"),
        asset: u8::try_from(number(case, "asset")).unwrap(),
        from_route: u8::try_from(number(case, "from_route")).unwrap(),
        to_route: u8::try_from(number(case, "to_route")).unwrap(),
        amount: number(case, "amount"),
        fee: number(case, "fee"),
        memo: hex::decode_to_array(case["memo"].as_str().unwrap()).unwrap(),
        expired_at: number(case, "expired_at"),
        nonce: number(case, "nonce"),
    }
}

/// "Poseidon2 matches Lighter's".
#[test]
fn poseidon2_matches_lighters() {
    let cases = vectors()["poseidon"].as_array().unwrap().clone();
    assert!(!cases.is_empty());
    for case in cases {
        let input: Vec<u64> =
            case["input"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect();
        let output: Vec<u64> =
            case["output"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect();
        assert_eq!(hash_to_fp5(&input).to_vec(), output, "{input:?}");
    }
}

/// "transfers hash and read as Lighter signs them".
#[test]
fn transfers_hash_as_lighter_signs_them() {
    let cases = vectors()["transfers"].as_array().unwrap().clone();
    assert!(!cases.is_empty());
    for case in cases {
        let tx = transfer(&case);
        let chain_id = number(&case, "chain_id");
        assert_eq!(hex::encode(transfer_hash(&tx, chain_id)), case["hash"].as_str().unwrap());
        assert_eq!(transfer_message(&tx, chain_id), case["l1_body"].as_str().unwrap());
        let more = LighterTransfer { amount: tx.amount + 1, ..tx };
        assert_ne!(hex::encode(transfer_hash(&more, chain_id)), case["hash"].as_str().unwrap());
    }
}

fn tx_info() -> Value {
    json!({
        "FromAccountIndex": 731_033, "ApiKeyIndex": 4, "ToAccountIndex": 42, "AssetIndex": 3,
        "FromRouteType": 0, "ToRouteType": 0, "Amount": 2_000_000, "USDCFee": 0,
        "Memo": (0..32).map(|i| if i < 16 { i } else { 0 }).collect::<Vec<u8>>(),
        "ExpiredAt": 1_791_912_027_723_u64, "Nonce": 7, "L1Sig": "0xab", "Sig": "c2ln",
        "L2TxAttributes": null,
    })
}

#[test]
fn a_sent_transfer_reads_back_as_the_transfer_it_hashes() {
    let case = vectors()["transfers"][0].clone();
    let read = read_transfer_tx_info(&tx_info()).unwrap();
    assert_eq!(read.transfer, transfer(&case));
    assert_eq!(read.l1_signature, "0xab");
    assert_eq!(
        hex::encode(transfer_hash(&read.transfer, LIGHTER_CHAIN_ID)),
        case["hash"].as_str().unwrap()
    );
}

#[test]
fn transfer_attributes_and_unreadable_fields_are_refused() {
    let cases = [
        ("L2TxAttributes", json!({"integrator": 1}), "L2TxAttributes"),
        ("Memo", json!([1, 2, 3]), "Memo"),
        ("Memo", json!(vec![256; 32]), "Memo"),
        ("L1Sig", json!(null), "L1Sig"),
        ("Amount", json!(-1), "Amount"),
        ("Amount", json!(1u64 << 53), "Amount"),
        ("Nonce", json!("7"), "Nonce"),
        ("ApiKeyIndex", json!(256), "ApiKeyIndex"),
    ];
    for (field, value, failed) in cases {
        let mut info = tx_info();
        info[field] = value;
        assert_eq!(read_transfer_tx_info(&info), Err(UnreadableTransfer(failed)), "{field}");
    }
    let mut empty = tx_info();
    empty["L2TxAttributes"] = json!({});
    assert!(read_transfer_tx_info(&empty).is_ok());
}
