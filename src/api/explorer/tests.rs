use futures_util::StreamExt as _;
use serde_json::json;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

use super::*;
use crate::{
    testing::{
        http::{Expect, client, collect_spawned, served, session},
        json::{fixture, page},
    },
    types::PageCursor,
};

#[tokio::test]
async fn a_client_reads_every_users_items_anonymously() {
    let server = MockServer::start().await;
    let client = client(&server);
    let explorer = client.explorer();
    let request = PageRequest::first(20).after(PageCursor::new("c1"));
    let transfers = Expect::get("/v1/explorer/transfers", fixture("explorer_transfer_page"))
        .query(&[("after", "c1"), ("limit", "20")]);
    served(&server, transfers, explorer.transfers(&request)).await.unwrap();
    let pending = Expect::get("/v1/explorer/transfers/pending", json!({"data": []}));
    served(&server, pending, explorer.pending_transfers(None)).await.unwrap();
    let pair = (&VenueId::Lighter, &VenueId::Aster);
    let trades = Expect::get("/v1/trades/history", fixture("trade_history_page")).query(&[
        ("a", "lighter"),
        ("b", "aster"),
        ("limit", "1"),
    ]);
    served(&server, trades, explorer.trades(&PageRequest::first(1), Some(pair))).await.unwrap();
    let rows = json!({"data": [fixture("pending_trade_list/data/0")]});
    let pending = Expect::get("/v1/trades/pending", rows);
    assert_eq!(served(&server, pending, explorer.pending_trades(None)).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_session_reads_its_own_items_but_receipts_stay_public() {
    let server = MockServer::start().await;
    let client = client(&server);
    let explorer = Explorer { inner: client.inner(), auth: Some(session()) };
    let mine =
        Expect::get("/v1/explorer/transfers", page(&[], None)).query(&[("scope", "mine")]).bearer();
    served(&server, mine, explorer.transfers(&PageRequest::default())).await.unwrap();
    let pending = Expect::get("/v1/explorer/transfers/pending", json!({"data": []}))
        .query(&[("scope", "mine"), ("limit", "500")])
        .bearer();
    served(&server, pending, explorer.pending_transfers(Some(900))).await.unwrap();
    let trades =
        Expect::get("/v1/trades/history", page(&[], None)).query(&[("scope", "mine")]).bearer();
    served(&server, trades, explorer.trades(&PageRequest::default(), None)).await.unwrap();
    let pending =
        Expect::get("/v1/trades/pending", json!({"data": []})).query(&[("scope", "mine")]).bearer();
    served(&server, pending, explorer.pending_trades(None)).await.unwrap();
    let receipt = fixture("explorer_transfer_page/data/0");
    let id: TakeId = receipt["id"].as_str().unwrap().parse().unwrap();
    let public = Expect::get(format!("/v1/explorer/transfers/{id}"), receipt);
    assert_eq!(served(&server, public, explorer.transfer(id)).await.unwrap().id, id);
}

#[tokio::test]
async fn a_session_transfers_stream_stays_scoped_on_every_page() {
    let server = MockServer::start().await;
    let row = fixture("explorer_transfer_page/data/0");
    Mock::given(any())
        .respond_with(move |request: &wiremock::Request| {
            let after = request.url.query_pairs().any(|(key, _)| key == "after");
            let next = (!after).then_some("p2");
            ResponseTemplate::new(200).set_body_json(page(std::slice::from_ref(&row), next))
        })
        .mount(&server)
        .await;
    let stream =
        Explorer { inner: client(&server).inner(), auth: Some(session()) }.transfers_stream(2);
    assert_eq!(collect_spawned(stream).await.unwrap().len(), 2);
    for request in server.received_requests().await.unwrap() {
        assert!(request.url.query().unwrap().contains("scope=mine"), "{}", request.url);
    }
}

#[tokio::test]
async fn a_transfers_stream_ends_with_the_first_error() {
    let server = MockServer::start().await;
    Mock::given(any()).respond_with(ResponseTemplate::new(404)).mount(&server).await;
    let client = client(&server);
    let items: Vec<Result<ExplorerTransfer>> =
        client.explorer().transfers_stream(5).collect().await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].as_ref().unwrap_err().status(), Some(404));
}
