use super::*;

#[test]
fn known_values_never_parse_to_unknown() {
    for (text, venue) in [
        ("hyperliquid", VenueId::Hyperliquid),
        ("polymarket", VenueId::Polymarket),
        ("gmx", VenueId::Gmx),
        ("lighter", VenueId::Lighter),
        ("aster", VenueId::Aster),
    ] {
        let parsed: VenueId = text.parse().unwrap();
        assert_eq!(parsed, venue);
        assert!(!parsed.is_unknown());
        assert_eq!(serde_json::from_str::<VenueId>(&format!("\"{text}\"")).unwrap(), venue);
        assert_eq!(serde_json::to_string(&venue).unwrap(), format!("\"{text}\""));
    }
}

#[test]
fn unknown_values_round_trip() {
    let parsed: VenueId = serde_json::from_str("\"orderly\"").unwrap();
    assert!(parsed.is_unknown());
    assert_eq!(parsed.as_str(), "orderly");
    assert_eq!(parsed.to_string(), "orderly");
    assert_eq!(serde_json::to_string(&parsed).unwrap(), "\"orderly\"");
    assert_eq!(parsed.decimals(), None);
    // Case matters on the wire: a differently cased id is not the known venue.
    assert!("Hyperliquid".parse::<VenueId>().unwrap().is_unknown());
}

#[test]
fn setup_steps_use_snake_case() {
    assert_eq!("api_key".parse::<SetupStepKind>().unwrap(), SetupStepKind::ApiKey);
    assert_eq!(SetupStepKind::ApiKey.as_str(), "api_key");
    assert!("apiKey".parse::<SetupStepKind>().unwrap().is_unknown());
}
