use alloy_primitives::address;
use serde_json::json;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

use super::*;
use crate::{
    Error,
    testing::{
        http::{Expect, client, only_request, served, session},
        json::fixture,
    },
    types::VenueId,
};

const USDC: Address = address!("af88d065e77c8cc2239327c5edb3a432268e5831");
const PAYER: Address = address!("000000000000000000000000000000000000dead");

#[tokio::test]
async fn every_call_sends_its_terms_with_the_session() {
    let server = MockServer::start().await;
    let client = client(&server);
    let moves = Moves { inner: client.inner(), auth: Some(session()) };
    let from = MoveEndpoint::account(&VenueId::Hyperliquid);
    let to = MoveEndpoint::wallet(42161, USDC);
    let lighter = MoveRecipient::LighterAccount { index: 3, owner: PAYER };
    let query = MoveQuery::new(
        from.clone(),
        to.clone(),
        Amount::from(105_000_000u64),
        Amount::from(102_900_000u64),
        lighter,
    );
    let bare = Expect::get("/v1/moves/quote", fixture("move_quote"))
        .query(&[
            ("from", "hyperliquid"),
            ("to", "wallet"),
            ("to_chain_id", "42161"),
            ("to_token", "0xaf88d065e77c8cc2239327c5edb3a432268e5831"),
            ("amount_in", "105000000"),
            ("min_out", "102900000"),
            ("recipient", "3"),
            ("mode", "fast"),
            ("providers", "relay,cctp_fast,cctp_standard,relay_from_aster,relay_from_lighter"),
        ])
        .bearer();
    served(&server, bare, moves.quote(&query)).await.unwrap();
    let every = Expect::get("/v1/moves/quote", fixture("move_quote"))
        .query(&[
            ("from", "hyperliquid"),
            ("to", "wallet"),
            ("to_chain_id", "42161"),
            ("to_token", "0xaf88d065e77c8cc2239327c5edb3a432268e5831"),
            ("amount_in", "105000000"),
            ("min_out", "102900000"),
            ("recipient", "3"),
            ("payer", "0x000000000000000000000000000000000000dead"),
            ("max_fee_bps", "5"),
            ("mode", "cheapest"),
            ("providers", "relay,cctp_fast,cctp_standard,relay_from_aster,relay_from_lighter"),
        ])
        .bearer();
    let query = query.payer(PAYER).max_fee_bps(Bps::new(5).unwrap()).mode(MoveMode::Cheapest);
    served(&server, every, moves.quote(&query)).await.unwrap();

    let request = MoveRequest::new(
        ClientId::new("move-1").unwrap(),
        from,
        to,
        Amount::from(105_000_000u64),
        Amount::from(102_900_000u64),
        PAYER,
        &MoveRecipient::Address(PAYER),
    )
    .max_fee_bps(Bps::new(5).unwrap());
    let created = Expect::post("/v1/moves", fixture("move")).bearer();
    let created = served(&server, created, moves.create(&request)).await.unwrap();
    let sent = only_request(&server).await.body_json::<serde_json::Value>().unwrap();
    assert_eq!(sent, fixture("move_request"));

    let one = format!("/v1/moves/{}", created.id);
    served(&server, Expect::get(&one, fixture("move")).bearer(), moves.get(created.id))
        .await
        .unwrap();
    let close = Expect::post(format!("{one}/close"), fixture("move")).bearer();
    served(&server, close, moves.close(created.id, Amount::ZERO, None)).await.unwrap();
    let sent = only_request(&server).await.body_json::<serde_json::Value>().unwrap();
    assert_eq!(sent, json!({"unallocated": "0"}));
}

/// A narrowed quote names the providers it keeps only, in this crate's order, the venue origins
/// only with Relay, and none for LaMarge's makers alone; one this crate does not carry out is
/// refused before any request.
#[tokio::test]
async fn a_narrowed_quote_names_its_providers_only() {
    use BridgeProvider::{CctpFast, CctpStandard, Relay};
    let server = MockServer::start().await;
    let client = client(&server);
    let moves = Moves { inner: client.inner(), auth: Some(session()) };
    let query = MoveQuery::new(
        MoveEndpoint::account(&VenueId::Hyperliquid),
        MoveEndpoint::wallet(42161, USDC),
        Amount::from(1u64),
        Amount::from(1u64),
        MoveRecipient::Address(PAYER),
    );
    let answer = ResponseTemplate::new(200).set_body_json(fixture("move_quote"));
    Mock::given(any()).respond_with(answer).mount(&server).await;
    for (providers, named) in [
        (
            vec![CctpStandard, Relay, Relay],
            "relay,cctp_standard,relay_from_aster,relay_from_lighter",
        ),
        (vec![CctpFast], "cctp_fast"),
        (Vec::new(), ""),
    ] {
        moves.quote(&query.clone().providers(providers)).await.unwrap();
        let asked = server.received_requests().await.unwrap().pop().unwrap();
        let sent = asked.url.query_pairs().find(|(name, _)| name == "providers");
        assert_eq!(sent.map(|(_, value)| value.into_owned()).as_deref(), Some(named));
    }
    server.reset().await;
    let refused = moves.quote(&query.providers([Relay, "teleport".parse().unwrap()])).await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))), "{refused:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}
