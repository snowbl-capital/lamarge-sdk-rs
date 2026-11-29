use super::*;

#[test]
fn unknown_state_is_a_known_variant() {
    let state: WithdrawalState = serde_json::from_str("\"unknown\"").unwrap();
    assert_eq!(state, WithdrawalState::Uncertain);
    assert!(!state.is_unknown());
    assert_eq!(serde_json::to_string(&state).unwrap(), "\"unknown\"");
    assert!(serde_json::from_str::<WithdrawalState>("\"lost\"").unwrap().is_unknown());
}

#[test]
fn history_rows_flatten_their_withdrawal() {
    let value = crate::testing::json::fixture("withdrawal_history_page/data/0");
    let row: WithdrawalHistoryRow = serde_json::from_value(value.clone()).unwrap();
    let plain: Withdrawal = serde_json::from_value(value).unwrap();
    assert_eq!((row.withdrawal, row.revision), (plain, Revision::new(17)));
}
