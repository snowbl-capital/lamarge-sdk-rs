use serde::Deserialize;

use super::*;
use crate::store::MemoryStore;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Note {
    id: String,
}

fn note() -> Note {
    Note { id: "n-1".to_owned() }
}

#[tokio::test]
async fn records_round_trip_with_their_version() {
    let journal = Journal::new(MemoryStore::new());
    save(&journal, "k", &note(), false).await.unwrap();
    let raw: Value = serde_json::from_slice(&journal.load("k").await.unwrap().unwrap()).unwrap();
    assert_eq!(raw["v"], 1);
    assert_eq!(load::<Note>(&journal, "k").await.unwrap(), Some(note()));
    delete(&journal, "k", true).await.unwrap();
    assert_eq!(load::<Note>(&journal, "k").await.unwrap(), None);
}

#[tokio::test]
async fn another_version_or_shape_is_refused() {
    let journal = Journal::new(MemoryStore::new());
    let mut raw = serde_json::to_value(note()).unwrap();
    for version in [Value::from(2), Value::Null] {
        raw["v"] = version;
        journal.save("k", &serde_json::to_vec(&raw).unwrap()).await.unwrap();
        let Err(Error::Store(error)) = load::<Note>(&journal, "k").await else {
            panic!("a record of another version is refused");
        };
        assert!(!error.submitted());
        assert_eq!(error.key(), "k");
    }
    journal.save("k", br#"{"v":1,"id":5}"#).await.unwrap();
    assert!(matches!(load::<Note>(&journal, "k").await, Err(Error::Store(_))));
}
