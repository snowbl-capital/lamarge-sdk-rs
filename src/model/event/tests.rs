use serde_json::json;

use super::*;
use crate::testing::json::fixture;

fn fill_event() -> Value {
    fixture("event_page/events/2")
}

#[test]
fn every_kind_decodes_to_its_variant() {
    let page: EventPage = serde_json::from_value(fixture("event_page")).unwrap();
    let kinds: Vec<&str> = page.events.iter().map(|event| event.data.kind()).collect();
    assert_eq!(
        kinds,
        [
            "book.changed",
            "order.changed",
            "fill.changed",
            "lease.changed",
            "withdrawal.changed",
            "balance.changed",
            "trade"
        ]
    );
}

#[test]
fn events_round_trip() {
    let page: EventPage = serde_json::from_value(fixture("event_page")).unwrap();
    let again: EventPage = serde_json::from_value(serde_json::to_value(&page).unwrap()).unwrap();
    assert_eq!(again, page);
}

#[test]
fn data_before_kind_is_decoded_by_kind() {
    let text = r#"{"data":{"from":"gmx"},"cursor":"5","resource_id":"gmx","revision":"1",
            "occurred_at":"2026-11-14T12:00:00Z","kind":"book.changed"}"#;
    let event: Event = serde_json::from_str(text).unwrap();
    let EventData::BookChanged(books) = event.data else { panic!("{event:?}") };
    assert_eq!((books.from, books.to), (Some(VenueId::Gmx), None));
    assert_eq!(event.cursor, Cursor::new(5));
}

#[test]
fn a_known_kind_with_a_bad_payload_fails() {
    let mut event = fill_event();
    event["data"]["state"] = json!(7);
    assert!(serde_json::from_value::<Event>(event).is_err());
    let mut event = fill_event();
    event["data"].as_object_mut().unwrap().remove("role");
    assert!(serde_json::from_value::<Event>(event).is_err());
}

#[test]
fn unknown_kinds_keep_their_payload() {
    let mut event = fill_event();
    event["kind"] = json!("route.changed");
    let decoded: Event = serde_json::from_value(event.clone()).unwrap();
    let EventData::Unknown { kind, data } = &decoded.data else { panic!("{decoded:?}") };
    assert_eq!(kind.as_str(), "route.changed");
    assert_eq!(data, &event["data"]);
    assert_eq!(serde_json::to_value(&decoded).unwrap(), event);
}

#[test]
fn missing_envelope_keys_fail() {
    for key in ["cursor", "resource_id", "revision", "occurred_at", "kind", "data"] {
        let mut event = fill_event();
        event.as_object_mut().unwrap().remove(key);
        assert!(serde_json::from_value::<Event>(event).is_err(), "{key}");
    }
}

#[test]
fn snapshot_rows_flatten_their_preview() {
    let fill: SnapshotFill = serde_json::from_value(fixture("private_snapshot/fills/0")).unwrap();
    let expected: FillPreview =
        serde_json::from_value(fixture("event_page/events/2/data")).unwrap();
    assert_eq!((fill.fill, fill.revision), (expected, Revision::new(9)));
    let order: SnapshotOrder =
        serde_json::from_value(fixture("private_snapshot/orders/0")).unwrap();
    let expected: OrderPreview =
        serde_json::from_value(fixture("private_snapshot/orders/0")).unwrap();
    assert_eq!(order.order, expected);
}
