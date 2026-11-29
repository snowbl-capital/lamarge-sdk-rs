use alloy_primitives::address;

use super::*;

const USDT: u128 = 1_000_000_000_000_000_000;

#[test]
fn fields_are_exactly_the_named_pairs_in_order() {
    assert_eq!(fields("a=1&b=2", &["a", "b"]), Some(vec!["1", "2"]));
    assert_eq!(fields("a=&b=2", &["a", "b"]), Some(vec!["", "2"]));
    assert_eq!(fields("b=2&a=1", &["a", "b"]), None);
    assert_eq!(fields("a=1&b=2&c=3", &["a", "b"]), None);
    assert_eq!(fields("a=1", &["a", "b"]), None);
    assert_eq!(fields("a=1&b", &["a", "b"]), None);
    assert_eq!(fields("a=1&b=2=3", &["a", "b"]), None);
}

#[test]
fn client_ids_are_bare_lowercase_uuids() {
    let fill: FillId = "0198F0A2-1C3D-7E4F-8A9B-0C1D2E3F4A5B".parse().unwrap();
    assert_eq!(client_id(fill), "0198f0a21c3d7e4f8a9b0c1d2e3f4a5b");
}

#[test]
fn nonces_are_sixteen_digit_microseconds() {
    assert_eq!(parse_nonce("1791220981000000"), Some(1_791_220_981_000_000));
    for text in ["179122098100000", "17912209810000000", "179122098100000a", "+791220981000000"] {
        assert_eq!(parse_nonce(text), None, "{text}");
    }
    let now = 1_791_220_981;
    let skew = 60;
    assert!(nonce_near(1_791_221_041_000_000, now, skew));
    assert!(nonce_near(1_791_220_921_000_000, now, skew));
    assert!(!nonce_near(1_791_221_041_000_001, now, skew));
    assert!(!nonce_near(1_791_220_920_999_999, now, skew));
}

#[test]
fn a_takes_nonce_window_follows_its_pay_by() {
    let now = 1_000;
    assert_eq!(transfer_nonce_window(now, now + 45), 1_020_000_000..=1_070_000_000);
    // A grouped preparation extends `pay_by` and its nonce together.
    assert_eq!(transfer_nonce_window(now, now + 200), 1_020_000_000..=1_220_000_000);
}

#[test]
fn a_transfer_reads_back_from_its_message() {
    let msg = "asset=USDT&amount=1.000001&toAddress=0x2222222222222222222222222222222222222222&clientTranId=0198f0a21c3d7e4f8a9b0c1d2e3f4a5b&nonce=1791221036000000&user=0x1111111111111111111111111111111111111111";
    assert_eq!(
        parse_transfer(msg),
        Some(Transfer {
            amount: U256::from(USDT + 1_000_000_000_000),
            to: address!("2222222222222222222222222222222222222222"),
            client_id: "0198f0a21c3d7e4f8a9b0c1d2e3f4a5b".to_owned(),
            nonce: 1_791_221_036_000_000,
            user: address!("1111111111111111111111111111111111111111"),
        })
    );
    for (from, to) in [
        ("asset=USDT", "asset=USDC"),
        ("amount=1.000001", "amount=1.0000001"),
        ("toAddress=0x2222222222222222222222222222222222222222", "toAddress=0x2222"),
        ("nonce=1791221036000000", "nonce=1791221036"),
        ("&user=", "&owner="),
    ] {
        assert_eq!(parse_transfer(&msg.replace(from, to)), None, "{to}");
    }
    assert_eq!(parse_transfer(&format!("{msg}&extra=1")), None);
}
