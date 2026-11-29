use serde_json::json;

use super::*;

fn typed() -> Value {
    json!({"types": {}, "primaryType": "PayTake", "domain": {}, "message": {}})
}

#[test]
fn sign_requests_are_chosen_by_kind() {
    let signer = format!("0x{}", "11".repeat(20));
    let take = "0192f1c2-3d4e-7f00-8a1b-000000000001";
    let escrow =
        json!({"kind": "pay_take", "signer": signer, "fill_id": take, "typed_data": typed()});
    assert!(matches!(serde_json::from_value(escrow).unwrap(), TakeSignRequest::Typed(_)));
    let aster =
        json!({"kind": "aster_transfer", "signer": signer, "fill_id": take, "typed_data": typed()});
    assert!(matches!(serde_json::from_value(aster).unwrap(), TakeSignRequest::Aster(_)));
    let terms = json!({
        "api_key_index": 254, "from_account_index": 1, "to_account_index": 2,
        "amount": "1000000", "usdc_fee": "0", "memo": "ab".repeat(32), "nonce": 3
    });
    let lighter =
        json!({"kind": "lighter_transfer", "signer": signer, "fill_id": take, "typed_data": terms});
    let parsed: TakeSignRequest = serde_json::from_value(lighter.clone()).unwrap();
    assert_eq!(parsed.kind(), &ToSignKind::LighterTransfer);
    assert_eq!(serde_json::to_value(&parsed).unwrap(), lighter);
    let unknown = json!({"kind": "future_kind", "signer": signer, "typed_data": typed()});
    let parsed: TakeSignRequest = serde_json::from_value(unknown).unwrap();
    assert!(parsed.kind().is_unknown());
}

#[test]
fn a_malformed_lighter_item_is_not_read_as_typed_data() {
    let signer = format!("0x{}", "11".repeat(20));
    let item = json!({
        "kind": "lighter_transfer", "signer": signer,
        "fill_id": "0192f1c2-3d4e-7f00-8a1b-000000000001", "typed_data": typed()
    });
    assert!(serde_json::from_value::<TakeSignRequest>(item).is_err());
    assert!(serde_json::from_value::<TakeSignRequest>(json!({"signer": signer})).is_err());
}

#[test]
fn attested_terms_are_told_apart_by_destination() {
    let venue = json!({
        "take": format!("0x{}", "ab".repeat(32)), "from": "hyperliquid", "to": "polymarket",
        "recipient": format!("0x{}", "11".repeat(20)), "token": format!("0x{}", "22".repeat(20)),
        "amountOut": "1000000", "payBy": 1_794_657_660_u64
    });
    assert!(matches!(
        serde_json::from_value(venue.clone()).unwrap(),
        AttestedTerms::Venue(TakeTerms { pay_by: 1_794_657_660, .. })
    ));
    let mut wallet = venue;
    wallet["destination"] = json!("wallet");
    assert!(matches!(serde_json::from_value(wallet).unwrap(), AttestedTerms::Wallet(_)));
}

#[test]
fn aster_reissue_defaults_to_false_and_round_trips() {
    let mut preparation: TakePreparation =
        serde_json::from_value(crate::testing::json::fixture("take_preparation")).unwrap();
    assert!(preparation.aster_reissue);
    preparation.aster_reissue = false;
    let value = serde_json::to_value(&preparation).unwrap();
    assert!(value.get("aster_reissue").is_none());
    assert_eq!(serde_json::from_value::<TakePreparation>(value).unwrap(), preparation);
}
