use wiremock::MockServer;

use super::*;
use crate::testing::{
    http::{Expect, client, served, session},
    json::{fixture, list},
};

#[tokio::test]
async fn every_call_carries_the_session_and_its_terms() {
    let server = MockServer::start().await;
    let client = client(&server);
    let account = Account { inner: client.inner(), auth: Some(session()) };
    served(&server, Expect::get("/v1/me", fixture("me")).bearer(), account.me()).await.unwrap();
    let balances = Expect::get("/v1/balances", list("balance")).bearer();
    served(&server, balances, account.balances()).await.unwrap();
    let stats = Expect::get("/v1/me/stats", fixture("stats")).bearer();
    served(&server, stats, account.stats()).await.unwrap();
    let exposure = Expect::get("/v1/me/exposure", fixture("exposure")).bearer();
    served(&server, exposure, account.exposure()).await.unwrap();
    let setup = Expect::get("/v1/accounts/aster/setup", fixture("venue_setup")).bearer();
    served(&server, setup, account.venue_setup(&VenueId::Aster)).await.unwrap();
    let take: TakeId = "0190f3a4-7b2c-7d10-8e4f-000000000005".parse().unwrap();
    let funding = Expect::get("/v1/wallets/polymarket", fixture("wallet_funding"))
        .query(&[("take_id", "0190f3a4-7b2c-7d10-8e4f-000000000005")])
        .bearer();
    served(&server, funding, account.wallet_funding(&VenueId::Polymarket, Some(take)))
        .await
        .unwrap();
    let funding = Expect::get("/v1/wallets/gmx", fixture("wallet_funding")).bearer();
    served(&server, funding, account.wallet_funding(&VenueId::Gmx, None)).await.unwrap();
    let escrow = Expect::get("/v1/escrow", list("escrow_order")).bearer();
    served(&server, escrow, account.escrow()).await.unwrap();
    let unlink = Expect::delete("/v1/accounts/lighter", None).bearer();
    served(&server, unlink, account.unlink(&VenueId::Lighter)).await.unwrap();
}
