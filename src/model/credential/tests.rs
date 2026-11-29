use super::*;

const TOKEN: &str = "mk_4f1c9a0e7b3d5f2a8c6e1b9d0a7f3c5e2b8d4a6f1c9e0b7d3a5f2c8e6b1d9a0f";

#[test]
fn token_requires_its_prefix_and_never_shows_in_debug() {
    assert_eq!("sk_abc".parse::<CredentialToken>(), Err(InvalidCredentialToken));
    assert_eq!("mk_".parse::<CredentialToken>(), Err(InvalidCredentialToken));
    let token: CredentialToken = TOKEN.parse().unwrap();
    assert_eq!(token.expose_secret(), TOKEN);
    assert_eq!(format!("{token:?}"), "CredentialToken(mk_****)");
    assert_eq!(serde_json::to_string(&token).unwrap(), format!("\"{TOKEN}\""));
    let error = serde_json::from_str::<CredentialToken>("\"secret-without-prefix\"")
        .unwrap_err()
        .to_string();
    assert!(!error.contains("secret-without-prefix"), "{error}");
}

#[test]
fn created_and_rotated_debug_redact_the_token() {
    let created: CredentialCreated =
        serde_json::from_value(crate::testing::json::fixture("credential_created")).unwrap();
    let rotated: CredentialRotated =
        serde_json::from_value(crate::testing::json::fixture("credential_rotated")).unwrap();
    for (debug, token) in [
        (format!("{created:?}"), created.token.expose_secret()),
        (format!("{rotated:?}"), rotated.token.expose_secret()),
    ] {
        let secret = token.trim_start_matches("mk_");
        assert!(!debug.contains(secret), "{debug}");
        assert!(debug.contains("CredentialToken(mk_****)"), "{debug}");
    }
    assert!(format!("{created:?}").contains("quote_signer"));
}
