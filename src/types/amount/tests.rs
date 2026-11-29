use proptest::prelude::*;

use super::*;

#[test]
fn parses_exact_decimal_amounts() {
    assert_eq!(Amount::parse_units("1.5", 6).unwrap(), Amount::from(1_500_000u64));
    assert_eq!(Amount::parse_units("0.000001", 6).unwrap(), Amount::from(1u64));
    assert_eq!(Amount::parse_units("42", 0).unwrap(), Amount::from(42u64));
    assert_eq!(Amount::parse_units("007.10", 6).unwrap(), Amount::from(7_100_000u64));
}

#[test]
fn refuses_malformed_or_over_precise_amounts() {
    let kind = |text, decimals| Amount::parse_units(text, decimals).unwrap_err().0;
    assert_eq!(kind("1.0000001", 6), ParseAmountKind::TooManyDecimals);
    assert_eq!(kind("1.5", 0), ParseAmountKind::TooManyDecimals);
    for text in ["", ".5", "1.", "1,5", "-1", "+1", "1e6", " 1", "1.2.3", "0x10"] {
        assert_eq!(kind(text, 6), ParseAmountKind::Invalid, "{text:?}");
    }
    assert_eq!(kind("1", 78), ParseAmountKind::Overflow);
}

#[test]
fn venue_amounts_use_the_venue_decimals() {
    let usdt = Amount::parse_venue(&VenueId::Aster, "1").unwrap();
    assert_eq!(usdt.get(), U256::from(10u8).pow(U256::from(18u8)));
    assert_eq!(
        Amount::parse_venue(&VenueId::Hyperliquid, "1").unwrap(),
        Amount::from(1_000_000u64)
    );
    assert_eq!(usdt.format_venue(&VenueId::Aster).as_deref(), Some("1"));
    let unknown: VenueId = "orderly".parse().unwrap();
    let kind = |venue, text| Amount::parse_venue(venue, text).unwrap_err().0;
    assert_eq!(kind(&unknown, "1"), ParseAmountKind::UnknownVenue);
    assert_eq!(kind(&VenueId::Gmx, "0.0000001"), ParseAmountKind::TooManyDecimals);
    assert_eq!(usdt.format_venue(&unknown), None);
}

#[test]
fn formats_without_trailing_zeros() {
    assert_eq!(Amount::from(1_500_000u64).format_units(6), "1.5");
    assert_eq!(Amount::from(1_000_000u64).format_units(6), "1");
    assert_eq!(Amount::from(1u64).format_units(6), "0.000001");
    assert_eq!(Amount::ZERO.format_units(6), "0");
    assert_eq!(Amount::from(123u64).format_units(0), "123");
}

#[test]
fn wire_form_is_bounded_decimal_text() {
    let max = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
    assert_eq!(max.parse::<Amount>().unwrap().get(), U256::MAX);
    let over = "115792089237316195423570985008687907853269984665640564039457584007913129639936";
    assert!(over.parse::<Amount>().is_err());
    assert!(format!("0{max}").parse::<Amount>().is_err(), "79 digits");
    assert!("1.5".parse::<Amount>().is_err());
    assert!("".parse::<Amount>().is_err());
}

#[test]
fn serializes_as_decimal_string_never_hex() {
    let amount = Amount::from(255u64);
    assert_eq!(serde_json::to_string(&amount).unwrap(), "\"255\"");
    assert_eq!(serde_json::from_str::<Amount>("\"255\"").unwrap(), amount);
    assert!(serde_json::from_str::<Amount>("\"0xff\"").is_err());
    assert!(serde_json::from_str::<Amount>("255").is_err());
}

#[test]
fn signed_amounts_are_signed_decimal_text() {
    let locked: SignedAmount = serde_json::from_str("\"-20000\"").unwrap();
    assert!(locked < SignedAmount::ZERO);
    assert_eq!(locked.to_string(), "-20000");
    assert_eq!(serde_json::to_string(&locked).unwrap(), "\"-20000\"");
    assert_eq!(locked.format_units(6), "-0.02");
    assert_eq!("1500000".parse::<SignedAmount>().unwrap().format_units(6), "1.5");
    let min = format!("-{}", U256::from(1u8) << 255);
    assert_eq!(min.parse::<SignedAmount>().unwrap().get(), I256::MIN);
    assert!(min.trim_start_matches('-').parse::<SignedAmount>().is_err(), "above I256::MAX");
    for bad in ["", "-", "+1", "--1", "1.5", "0x10", " 1"] {
        assert!(bad.parse::<SignedAmount>().is_err(), "{bad:?}");
    }
}

#[test]
fn checked_arithmetic() {
    let max = Amount::new(U256::MAX);
    assert_eq!(max.checked_add(Amount::from(1u64)), None);
    assert_eq!(Amount::ZERO.checked_sub(Amount::from(1u64)), None);
    assert_eq!(Amount::from(3u64).checked_sub(Amount::from(1u64)), Some(Amount::from(2u64)));
    assert_eq!(Amount::from(3u64).checked_add(Amount::from(1u64)), Some(Amount::from(4u64)));
}

fn any_u256() -> impl Strategy<Value = U256> {
    any::<[u64; 4]>().prop_map(U256::from_limbs)
}

proptest! {
    #[test]
    fn parse_inverts_format(units in any_u256(), decimals in 0u8..=77) {
        let amount = Amount::new(units);
        prop_assert_eq!(Amount::parse_units(&amount.format_units(decimals), decimals).unwrap(), amount);
    }

    #[test]
    fn format_inverts_parse_on_canonical_text(text in "(0|[1-9][0-9]{0,40})(\\.[0-9]{0,17}[1-9])?") {
        let amount = Amount::parse_units(&text, 18).unwrap();
        prop_assert_eq!(amount.format_units(18), text);
    }

    #[test]
    fn wire_text_round_trips(units in any_u256()) {
        let amount = Amount::new(units);
        let json = serde_json::to_string(&amount).unwrap();
        prop_assert_eq!(serde_json::from_str::<Amount>(&json).unwrap(), amount);
    }
}
