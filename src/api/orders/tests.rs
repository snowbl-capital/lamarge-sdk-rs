use serde_json::json;
use wiremock::MockServer;

use super::*;
use crate::testing::{
    http::{Expect, client, served, session},
    json::{fixture, list, page},
};

#[tokio::test]
async fn every_call_carries_the_credential_and_its_terms() {
    let server = MockServer::start().await;
    let client = client(&server);
    let orders = Orders { inner: client.inner(), auth: Some(session()) };
    let id = ClientId::new("pool-hl-1").unwrap();
    let named = Expect::get("/v1/orders", list("maker_preparation/order"))
        .query(&[("client_order_id", "pool-hl-1")])
        .bearer();
    served(&server, named, orders.list(Some(&id))).await.unwrap();
    served(&server, Expect::get("/v1/orders", json!([])).bearer(), orders.list(None))
        .await
        .unwrap();
    let order = fixture("maker_preparation/order");
    let order_id: OrderId = order["id"].as_str().unwrap().parse().unwrap();
    let one = Expect::get(format!("/v1/orders/{order_id}"), order).bearer();
    assert_eq!(served(&server, one, orders.get(order_id)).await.unwrap().id, order_id);
    let cancelled = json!({"order_id": order_id, "cancel_epoch": "8"});
    let cancel = Expect::delete(format!("/v1/orders/{order_id}/quotes"), Some(cancelled)).bearer();
    served(&server, cancel, orders.cancel_quotes(order_id)).await.unwrap();
    let rows = page(&[fixture("order_history_page/data/0")], None);
    let history = Expect::get("/v1/orders/history", rows).query(&[("limit", "5")]).bearer();
    served(&server, history, orders.history(&PageRequest::first(5))).await.unwrap();
}
