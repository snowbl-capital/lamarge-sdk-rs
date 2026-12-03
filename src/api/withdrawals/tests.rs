use wiremock::MockServer;

use super::*;
use crate::{
    testing::{
        http::{Expect, client, served, session},
        json::{fixture, page},
    },
    types::PageCursor,
};

#[tokio::test]
async fn history_carries_the_credential_and_the_page() {
    let server = MockServer::start().await;
    let client = client(&server);
    let withdrawals = Withdrawals { inner: client.inner(), auth: Some(session()) };
    let rows = page(&[fixture("withdrawal_history_page/data/0")], Some("w2"));
    let history = Expect::get("/v1/withdrawals/history", rows)
        .query(&[("after", "w1"), ("limit", "1")])
        .bearer();
    let request = PageRequest::first(1).after(PageCursor::new("w1"));
    served(&server, history, withdrawals.history(&request)).await.unwrap();
}

#[tokio::test]
async fn chains_name_the_venue_with_the_session() {
    let server = MockServer::start().await;
    let client = client(&server);
    let withdrawals = Withdrawals { inner: client.inner(), auth: Some(session()) };
    let chains = Expect::get("/v1/withdrawals/chains", fixture("withdrawal_chains"))
        .query(&[("venue", "aster")])
        .bearer();
    let read = served(&server, chains, withdrawals.chains(&VenueId::Aster)).await.unwrap();
    assert_eq!(read.chains[1].chain_id, 42161);
}
