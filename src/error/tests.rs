use super::*;

#[test]
fn error_stays_small() {
    assert!(size_of::<Error>() <= 128, "Error is {} bytes", size_of::<Error>());
}

#[test]
fn error_is_send_sync_static() {
    fn check<T: Send + Sync + 'static>() {}
    check::<Error>();
    check::<ApiError>();
}

#[test]
fn reads_the_api_envelope() {
    let body = br#"{"error":{"code":"SETUP_REQUIRED","message":"set up first","request_id":"r-1","retryable":false,"reason":"no_deposit","venue":"aster","step":"agent","extra":1}}"#;
    let error = ApiError::from_answer(409, body, Some("header-id".into()), None);
    assert_eq!(error.status(), 409);
    assert_eq!(error.code(), &ErrorCode::SetupRequired);
    assert_eq!(error.message(), "set up first");
    assert_eq!(error.request_id(), Some("r-1"), "the envelope's id wins");
    assert!(!error.is_retryable());
    assert_eq!(error.reason(), Some(&Reason::NoDeposit));
    assert_eq!(error.venue(), Some(&VenueId::Aster));
    assert_eq!(error.step(), Some(&SetupStepKind::Agent));
    assert_eq!(error.to_string(), "409 SETUP_REQUIRED: set up first (request r-1)");
}

#[test]
fn envelope_retryable_overrides_status_default() {
    let internal =
        br#"{"error":{"code":"INTERNAL","message":"x","request_id":"r","retryable":false}}"#;
    assert!(!ApiError::from_answer(500, internal, None, None).is_retryable());
    let early = br#"{"error":{"code":"VENUE_UNAVAILABLE","message":"x","request_id":"r","retryable":true}}"#;
    assert!(ApiError::from_answer(425, early, None, None).is_retryable());
}

#[test]
fn answer_without_envelope_uses_status() {
    let error = ApiError::from_answer(502, b"<html>bad gateway</html>", Some("h".into()), None);
    assert!(error.code().is_unknown());
    assert_eq!(error.code().as_str(), "");
    assert_eq!(error.message(), "HTTP 502");
    assert_eq!(error.request_id(), Some("h"));
    assert!(error.is_retryable());
    assert!(ApiError::from_answer(429, b"", None, None).is_retryable());
    assert!(!ApiError::from_answer(404, b"{}", None, None).is_retryable());
    assert!(!ApiError::from_answer(302, b"", None, None).is_retryable());
}

#[test]
fn unknown_codes_are_kept() {
    let body = br#"{"error":{"code":"NEW_CODE","message":"m","request_id":"r","retryable":false,"reason":"new_reason"}}"#;
    let error = ApiError::from_answer(400, body, None, None);
    assert_eq!(error.code().as_str(), "NEW_CODE");
    assert!(error.reason().unwrap().is_unknown());
}

#[test]
fn error_helpers() {
    let body =
        br#"{"error":{"code":"UNAUTHENTICATED","message":"m","request_id":"r","retryable":false}}"#;
    let error =
        Error::Api(Box::new(ApiError::from_answer(401, body, None, Some(Duration::from_secs(2)))));
    assert!(error.is_unauthenticated());
    assert!(!error.is_retryable());
    assert_eq!(error.status(), Some(401));
    assert_eq!(error.request_id(), Some("r"));
    assert_eq!(error.retry_after(), Some(Duration::from_secs(2)));
    assert_eq!(error.code(), Some(&ErrorCode::Unauthenticated));
    let invalid = Error::InvalidRequest("x".into());
    assert!(!invalid.is_unauthenticated() && invalid.status().is_none());
}

#[test]
fn verification_display() {
    let error = VerificationError {
        kind: VerificationKind::Differs,
        detail: "payments.receiveEscrow",
        index: Some(1),
    };
    assert_eq!(error.to_string(), "differs: payments.receiveEscrow[1]");
    let error = Error::from(VerificationError { index: None, ..error });
    assert_eq!(error.to_string(), "refused to sign: differs: payments.receiveEscrow");
    assert!(std::error::Error::source(&error).is_none(), "shown once, not as a source too");
}

#[test]
fn secret_decode_errors_keep_no_body_text() {
    let body = br#"{"token":"mk_SENTINEL"}"#;
    let serde_error = serde_json::from_slice::<u64>(body).unwrap_err();
    let error = DecodeError::json(Some(200), Some("r".into()), body, &serde_error, true);
    assert_eq!(error.excerpt(), None);
    assert!(!format!("{error} {error:?}").contains("SENTINEL"));
    let error = DecodeError::json(Some(200), None, body, &serde_error, false);
    assert_eq!(error.excerpt(), Some(r#"{"token":"mk_SENTINEL"}"#));
}

#[test]
fn excerpt_is_bounded() {
    let body = vec![b'x'; 5000];
    let serde_error = serde_json::from_slice::<u64>(&body).unwrap_err();
    let error = DecodeError::json(None, None, &body, &serde_error, false);
    assert_eq!(error.excerpt().unwrap().len(), EXCERPT_BYTES);
}

#[test]
fn transport_error_classification() {
    assert!(TransportError::timeout().is_timeout());
    assert!(!TransportError::timeout().is_connect());
    let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
    let websocket = TransportError::websocket(tokio_tungstenite::tungstenite::Error::Io(refused));
    assert!(websocket.is_connect() && !websocket.is_timeout());
    assert!(std::error::Error::source(&websocket).is_some());
    assert!(Error::Transport(websocket).is_retryable());
}

#[test]
fn store_error_says_whether_submitted() {
    let error = StoreError::new("k", true, std::io::Error::other("disk"));
    assert!(error.submitted());
    assert_eq!(error.key(), "k");
    assert_eq!(error.to_string(), r#"store key "k" (after submission)"#);
    assert_eq!(
        StoreError::new("k", false, std::io::Error::other("d")).to_string(),
        r#"store key "k""#
    );
}
