use alloy_primitives::{address, b256};
use serde_json::{Value, json};
use wiremock::MockServer;

use super::*;
use crate::testing::{
    http::{Expect, client, only_request, served, session},
    json::fixture,
};

async fn sent(server: &MockServer) -> Value {
    only_request(server).await.body_json().unwrap()
}

#[tokio::test]
async fn every_call_sends_its_terms_with_the_session() {
    let server = MockServer::start().await;
    let client = client(&server);
    let bridges = Bridges { inner: client.inner(), auth: Some(session()) };
    let answer = fixture("move/bridges/0");
    let bridge: Bridge = serde_json::from_value(answer.clone()).unwrap();
    let pusd = address!("c011a7e12a19f7b1f670d46f03b03f3342e82dfb");
    let request =
        BridgeRequest::new(ClientId::new("move-1.bridge-1").unwrap(), Amount::from(100_000_000u64))
            .from_wallet(137, pusd)
            .provider(BridgeProvider::Relay);
    let create =
        Expect::post(format!("/v1/moves/{}/bridges", bridge.move_id), answer.clone()).bearer();
    served(&server, create, bridges.create(bridge.move_id, &request)).await.unwrap();
    // Relay, the server's default, and a zero origin fee are not sent: the request stays the one
    // before either was named.
    let mut expected = fixture("bridge_request");
    expected.as_object_mut().unwrap().remove("provider");
    expected.as_object_mut().unwrap().remove("origin_fee");
    assert_eq!(sent(&server).await, expected);
    let fee = BridgeRequest::new(ClientId::new("x").unwrap(), Amount::from(1u64))
        .origin_fee(Amount::from(110_000_000_000_000_000u64));
    assert_eq!(serde_json::to_value(fee).unwrap()["origin_fee"], "110000000000000000");

    let one = format!("/v1/bridges/{}", bridge.id);
    served(&server, Expect::get(&one, answer.clone()).bearer(), bridges.get(bridge.id))
        .await
        .unwrap();
    let funding = Expect::get(format!("{one}/funding"), fixture("bridge_funding")).bearer();
    served(&server, funding, bridges.funding(bridge.id)).await.unwrap();
    let hash = b256!("3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f");
    let transactions = format!("{one}/transactions");
    let expect = || Expect::post(&transactions, answer.clone()).bearer();
    served(&server, expect(), bridges.fence(bridge.id)).await.unwrap();
    assert_eq!(sent(&server).await, json!({}));
    let fenced = json!({"error": {"code": "STATE_CONFLICT", "message": "fenced",
        "retryable": false, "reason": "fenced"}});
    let conflict = Expect::post(&transactions, fenced).status(409).bearer();
    let refused = served(&server, conflict, bridges.fence(bridge.id)).await.unwrap_err();
    assert!(matches!(refused, Error::DepositFenced(id) if id == bridge.id));
    let other = json!({"error": {"code": "STATE_CONFLICT", "message": "expired",
        "retryable": false}});
    let conflict = Expect::post(&transactions, other).status(409).bearer();
    let refused = served(&server, conflict, bridges.fence(bridge.id)).await.unwrap_err();
    assert_eq!(refused.status(), Some(409));
    served(&server, expect(), bridges.report_transaction(bridge.id, hash)).await.unwrap();
    assert_eq!(sent(&server).await, json!({"tx_hash": hash}));
    served(&server, expect(), bridges.report_unsent(bridge.id)).await.unwrap();
    assert_eq!(sent(&server).await, json!({"unsent": true}));
}
