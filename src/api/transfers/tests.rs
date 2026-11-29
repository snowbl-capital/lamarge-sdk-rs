use futures_util::TryStreamExt as _;
use serde_json::Value;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path, query_param, query_param_is_missing},
};

use super::*;
use crate::{
    Error,
    testing::{
        http::{Expect, client, collect_spawned, served, session},
        json::{fixture, page},
    },
    types::PageCursor,
};

fn intent() -> Value {
    fixture("transfer_page/data/0")
}

#[tokio::test]
async fn every_call_sends_its_terms_with_the_session() {
    let server = MockServer::start().await;
    let client = client(&server);
    let transfers = Transfers { inner: client.inner(), auth: Some(session()) };
    let route = RouteQuery::new(VenueId::Gmx, VenueId::Lighter, Amount::from(1u64));
    let bare = Expect::get("/v1/routes", fixture("route"))
        .query(&[("from", "gmx"), ("to", "lighter"), ("amount_in", "1")])
        .bearer();
    served(&server, bare, transfers.quote(&route)).await.unwrap();
    let route = route
        .min_out(Amount::from(4_990_000u64))
        .max_fee_bps(Bps::new(5).unwrap())
        .funding(Funding::Wallet)
        .destination(Destination::Wallet);
    let every = Expect::get("/v1/routes", fixture("route"))
        .query(&[
            ("from", "gmx"),
            ("to", "lighter"),
            ("amount_in", "1"),
            ("min_out", "4990000"),
            ("max_fee_bps", "5"),
            ("funding", "wallet"),
            ("destination", "wallet"),
        ])
        .bearer();
    served(&server, every, transfers.quote(&route)).await.unwrap();
    let request = PageRequest::first(20).after(PageCursor::new("c1"));
    let listed = Expect::get("/v1/transfers", page(&[intent()], Some("c2")))
        .query(&[("after", "c1"), ("limit", "20")])
        .bearer();
    let listed = served(&server, listed, transfers.history(&request)).await.unwrap();
    assert_eq!(listed.next_cursor, Some(PageCursor::new("c2")));
    let id: TransferId = intent()["id"].as_str().unwrap().parse().unwrap();
    let one = format!("/v1/transfers/{id}");
    served(&server, Expect::get(&one, intent()).bearer(), transfers.get(id)).await.unwrap();
    let planned = Expect::get(&one, intent()).query(&[("funding_plan", "true")]).bearer();
    served(&server, planned, transfers.get_with_funding_plan(id)).await.unwrap();
    served(&server, Expect::delete(&one, None).bearer(), transfers.cancel(id)).await.unwrap();
}

#[tokio::test]
async fn history_stream_outlives_its_client_and_follows_cursors_until_the_last_page() {
    let server = MockServer::start().await;
    let first = page(&[intent(), intent()], Some("c1"));
    Mock::given(method("GET"))
        .and(path("/v1/transfers"))
        .and(query_param_is_missing("after"))
        .and(query_param("limit", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(first))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/transfers"))
        .and(query_param("after", "c1"))
        .and(query_param("limit", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(&[intent()], None)))
        .expect(1)
        .mount(&server)
        .await;
    let stream =
        Transfers { inner: client(&server).inner(), auth: Some(session()) }.history_stream(2);
    assert_eq!(collect_spawned(stream).await.unwrap().len(), 3);
}

#[tokio::test]
async fn history_stream_yields_the_first_error_and_ends() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
    let client = client(&server);
    let mut stream = Transfers { inner: client.inner(), auth: Some(session()) }.history_stream(10);
    assert!(matches!(stream.try_next().await, Err(Error::Api(_))));
    assert!(stream.try_next().await.unwrap().is_none());
}
