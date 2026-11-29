use wiremock::MockServer;

use super::*;
use crate::testing::{
    http::{Expect, client, served, session},
    json::fixture,
};

#[tokio::test]
async fn a_client_reads_the_public_journal_anonymously() {
    let server = MockServer::start().await;
    let client = client(&server);
    let events = client.events();
    let snapshot = Expect::get("/v1/snapshot", fixture("snapshot"));
    assert_eq!(
        served(&server, snapshot, events.snapshot()).await.unwrap().cursor,
        Cursor::new(1007)
    );
    let page = Expect::get("/v1/events", fixture("event_page"))
        .query(&[("after", "1000"), ("limit", "500")]);
    served(&server, page, events.page(Cursor::new(1000), Some(900))).await.unwrap();
}

#[tokio::test]
async fn a_reader_reads_its_own_journal() {
    let server = MockServer::start().await;
    let client = client(&server);
    let events = Events { inner: client.inner(), auth: Some(session()) };
    let snapshot = Expect::get("/v1/me/snapshot", fixture("private_snapshot")).bearer();
    served(&server, snapshot, events.snapshot()).await.unwrap();
    let page =
        Expect::get("/v1/me/events", fixture("event_page")).query(&[("after", "7")]).bearer();
    served(&server, page, events.page(Cursor::new(7), None)).await.unwrap();
}
