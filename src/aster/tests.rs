use std::sync::{Arc, Mutex};

use alloy_primitives::{B256, b256};
use alloy_signer_local::PrivateKeySigner;
use alloy_sol_types::SolStruct;
use serde_json::json;

use super::*;
use crate::{
    delivery::testing::{Clock, Fills, Received, Venue, due},
    store::{Journal, MemoryStore},
};

/// The server's test key and Foundry-signed transfer (`server/src/aster.rs`).
fn owner() -> PrivateKeySigner {
    PrivateKeySigner::from_bytes(&b256!(
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    ))
    .unwrap()
}

fn agent() -> PrivateKeySigner {
    PrivateKeySigner::from_bytes(&B256::repeat_byte(0x55)).unwrap()
}

const TAKER: &str = "0x14791697260e4c9a71f18484c9f997b308e59325";
const FILL: &str = "0192f0a1-b2c3-7d4e-8f90-a1b2c3d4e5f6";
const SECOND: &str = "0192f0a1-b2c3-7d4e-8f90-00000000beef";
const THIRD: &str = "0192f0a1-b2c3-7d4e-8f90-00000000cafe";
/// 1.5 USDT.
const AMOUNT: &str = "1500000000000000000";

/// Aster's Spot read, margin move and transfer: a repeated `clientTranId` answers its first
/// id; `lose` answers drop, `refuse` refuses.
#[derive(Default)]
struct Book {
    spot: U256,
    reads: usize,
    moves: Vec<String>,
    sent: Vec<String>,
    lose: usize,
    refuse: bool,
    ids: Vec<String>,
}

fn param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

fn aster(spot: &str) -> (Arc<Mutex<Book>>, Arc<Venue>) {
    let book = Arc::new(Mutex::new(Book { spot: units(spot).unwrap(), ..Book::default() }));
    let state = Arc::clone(&book);
    let venue = Venue::new(move |request: &Received| {
        let mut book = state.lock().unwrap();
        let (path, query) = request.url.split_once('?').unwrap_or((&request.url, ""));
        if path == "http://spot.test/api/v3/account" {
            book.reads += 1;
            let free = protocol::aster_amount(book.spot).unwrap();
            return Ok((200, json!({"balances": [{"asset": "USDT", "free": free}]})));
        }
        if path == "http://futures.test/fapi/v3/asset/wallet/transfer" {
            book.moves.push(query.to_owned());
            book.spot += units(param(query, "amount").unwrap()).unwrap();
            return Ok((200, json!({"tranId": 1, "status": "SUCCESS"})));
        }
        if path == "http://chain.test/aster-chain/v3/transfer" {
            book.sent.push(query.to_owned());
            if book.refuse {
                return Ok((400, json!({"code": -5124, "msg": "private account"})));
            }
            let client = param(query, "clientTranId").unwrap().to_owned();
            let index = book.ids.iter().position(|id| *id == client).unwrap_or_else(|| {
                book.ids.push(client);
                book.ids.len() - 1
            });
            if book.lose > 0 {
                book.lose -= 1;
                return Err("connection reset".into());
            }
            return Ok((200, json!({"transferId": 73_170_000 + index, "status": "SUCCESS"})));
        }
        Ok((500, json!({"unexpected": request.url})))
    });
    (book, venue)
}

fn api() -> AsterApi {
    AsterApi::new("http://chain.test", "http://futures.test", "http://spot.test")
}

fn deliverer(venue: &Arc<Venue>, journal: &Journal, clock: &Clock) -> AsterDeliverer {
    let aster = AsterVenue::new(owner(), agent(), Arc::clone(venue), api());
    VenueDeliverer::new(aster, journal.clone()).clock(clock.reader())
}

fn fill(id: &str, clock: &Clock) -> Fill {
    due("aster", id, AMOUNT, TAKER, clock.now())
}

async fn saved(journal: &Journal, clock: &Clock, venue: &Arc<Venue>) -> Deliveries<AsterDelivery> {
    deliverer(venue, journal, clock).deliveries().await.unwrap()
}

/// "a delivery is the fill's transfer request, signed by the account at chain 1666".
#[tokio::test]
async fn a_delivery_is_the_fills_transfer_signed_at_chain_1666() {
    let (_, venue) = aster("10");
    let clock = Clock::new();
    let aster = AsterVenue::new(owner(), agent(), venue, api());
    let delivery =
        aster.sign(&fill(FILL, &clock), 1_791_220_981_561_788, clock.now()).await.unwrap();
    assert_eq!(
        delivery.query,
        "asset=USDT&amount=1.5&toAddress=0x14791697260E4c9A71f18484C9f997B308e59325&clientTranId=0192f0a1b2c37d4e8f90a1b2c3d4e5f6&nonce=1791220981561788&user=0xFCAd0B19bB29D4674531d6f115237E16AfCE377c\
         &signature=0x891aa73b0760e5a00d1797672995e7865ce99e4081b1cd1d9795430196f77097729aff036bfc07e39f4b9f03d5a36df49182252cf8a67e276c87d3b60d78e2431c"
    );
    // Six decimals at most, rounded up: the taker never gets less.
    let amount = |units: u128| amount_text(U256::from(units)).unwrap();
    assert_eq!(amount(1_500_000_000_000_000_001), "1.500001");
    assert_eq!(amount(2_000_000_000_000_000_000), "2");
}

/// "the agent moves the Spot shortfall from the margin, then the transfer is persisted, sent
/// once and reported".
#[tokio::test]
async fn the_spot_shortfall_moves_then_the_transfer_is_sent_once_and_reported() {
    let (book, venue) = aster("0.5");
    let clock = Clock::new();
    let journal = Journal::new(MemoryStore::new());
    let fills = Fills::new(vec![fill(FILL, &clock)]);
    let mut bot = deliverer(&venue, &journal, &clock);
    bot.run(&fills).await.unwrap();
    let moved = book.lock().unwrap().moves.clone();
    assert_eq!(moved.len(), 1);
    let names: Vec<&str> =
        moved[0].split('&').map(|pair| pair.split('=').next().unwrap()).collect();
    assert_eq!(
        names,
        ["amount", "asset", "clientTranId", "kindType", "nonce", "user", "signer", "signature"]
    );
    assert_eq!(param(&moved[0], "amount"), Some("1"));
    assert_eq!(param(&moved[0], "clientTranId"), Some("m0192f0a1b2c37d4e8f90a1b2c3d4e5f6"));
    let agent_address = agent().address().to_checksum(None);
    assert_eq!(param(&moved[0], "signer"), Some(agent_address.as_str()));
    let (message, signature) = moved[0].rsplit_once("&signature=").unwrap();
    let hash = eip712::Message { msg: message.to_owned() }
        .eip712_signing_hash(&aster::domain(aster::TRANSFER_CHAIN_ID));
    let signature: alloy_primitives::Signature = signature.parse().unwrap();
    assert_eq!(signature.recover_address_from_prehash(&hash).unwrap(), agent().address());
    let deliveries = saved(&journal, &clock, &venue).await;
    let delivery = &deliveries[FILL];
    assert_eq!(book.lock().unwrap().sent, std::slice::from_ref(&delivery.query));
    assert_eq!(fills.reported(), [(delivery.fill_id, "73170000".to_owned())]);
    assert_eq!(delivery.transfer_id.as_deref(), Some("73170000"));
    assert_eq!(delivery.outcome, Some(DeliveryOutcome::Reported));
    bot.run(&fills).await.unwrap();
    assert_eq!(book.lock().unwrap().sent.len(), 1);
}

/// "Spot is read once a pass, then again only after a margin move".
#[tokio::test]
async fn spot_is_read_once_a_pass_then_after_a_margin_move() {
    let (book, venue) = aster("2");
    let clock = Clock::new();
    let journal = Journal::new(MemoryStore::new());
    let fills = Fills::new(vec![fill(FILL, &clock), fill(SECOND, &clock), fill(THIRD, &clock)]);
    deliverer(&venue, &journal, &clock).run(&fills).await.unwrap();
    assert_eq!(fills.reported().len(), 3);
    let book = book.lock().unwrap();
    let amounts: Vec<&str> =
        book.moves.iter().map(|query| param(query, "amount").unwrap()).collect();
    assert_eq!(amounts, ["1"]);
    assert_eq!(book.reads, 2);
}

/// "a lost answer is resent as the same bytes within the window, and the first transfer is
/// reported".
#[tokio::test]
async fn a_lost_answer_resends_the_same_bytes() {
    let (book, venue) = aster("10");
    book.lock().unwrap().lose = 1;
    let clock = Clock::new();
    let journal = Journal::new(MemoryStore::new());
    let fills = Fills::new(vec![fill(FILL, &clock), fill(SECOND, &clock)]);
    let mut bot = deliverer(&venue, &journal, &clock);
    assert!(bot.run(&fills).await.is_ok());
    let deliveries = saved(&journal, &clock, &venue).await;
    assert!(deliveries[FILL].attempted);
    assert!(!deliveries.contains_key(SECOND));
    clock.advance(1_000);
    bot.run(&fills).await.unwrap();
    let sent = book.lock().unwrap().sent.clone();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0], sent[1]);
    let ids: Vec<String> = fills.reported().into_iter().map(|(_, hash)| hash).collect();
    assert_eq!(ids, ["73170000", "73170001"]);
}

/// "unanswered past its window, a transfer is never signed again and frees the pool".
#[tokio::test]
async fn unanswered_past_its_window_a_transfer_is_never_signed_again() {
    let (book, venue) = aster("10");
    book.lock().unwrap().lose = 1_000;
    let clock = Clock::new();
    let journal = Journal::new(MemoryStore::new());
    let mut late = fill(FILL, &clock);
    late.deliver_by = Some(clock.now() + TimeDelta::seconds(300));
    let fills = Fills::new(vec![late]);
    let mut bot = deliverer(&venue, &journal, &clock);
    for _ in 0..120 {
        let _ = bot.run(&fills).await;
        clock.advance(500);
    }
    let deliveries = saved(&journal, &clock, &venue).await;
    assert_eq!(deliveries[FILL].outcome, Some(DeliveryOutcome::Unknown));
    let sent = book.lock().unwrap().sent.clone();
    assert!(sent.len() <= 15, "{}", sent.len());
    assert!(sent.iter().all(|query| *query == sent[0]));
    assert!(!bot.blocked());
}

/// "a refused first send is final: the fill is left to its refund and the next one is
/// delivered".
#[tokio::test]
async fn a_refused_first_send_is_final() {
    let (book, venue) = aster("10");
    book.lock().unwrap().refuse = true;
    let clock = Clock::new();
    let journal = Journal::new(MemoryStore::new());
    let fills = Fills::new(vec![fill(FILL, &clock)]);
    let mut bot = deliverer(&venue, &journal, &clock);
    bot.run(&fills).await.unwrap();
    assert_eq!(saved(&journal, &clock, &venue).await[FILL].outcome, Some(DeliveryOutcome::Refused));
    book.lock().unwrap().refuse = false;
    fills.listed.lock().unwrap().push(fill(SECOND, &clock));
    clock.advance(1_000);
    bot.run(&fills).await.unwrap();
    assert_eq!(book.lock().unwrap().sent.len(), 2);
    let ids: Vec<String> = fills.reported().into_iter().map(|(id, _)| id.to_string()).collect();
    assert_eq!(ids, [SECOND]);
}

/// "nothing is signed or sent within fifteen seconds of `deliver_by`".
#[tokio::test]
async fn nothing_is_signed_within_fifteen_seconds_of_deliver_by() {
    let (book, venue) = aster("10");
    let clock = Clock::new();
    let journal = Journal::new(MemoryStore::new());
    let mut close = fill(FILL, &clock);
    close.deliver_by = Some(clock.now() + TimeDelta::seconds(15));
    let fills = Fills::new(vec![close]);
    deliverer(&venue, &journal, &clock).run(&fills).await.unwrap();
    assert!(book.lock().unwrap().sent.is_empty());
    assert!(saved(&journal, &clock, &venue).await.is_empty());
}

/// "acceptance retries a lost reply without delivering before verified payment".
#[tokio::test]
async fn requested_deliveries_are_accepted_before_payment() {
    let (book, venue) = aster("10");
    let clock = Clock::new();
    let journal = Journal::new(MemoryStore::new());
    let mut requested = fill(FILL, &clock);
    requested.state = crate::model::FillState::Prepared;
    requested.payment_leg = PaymentLeg::None;
    requested.payment_verified_at = None;
    requested.maker_accept_by = Some(clock.now() + TimeDelta::seconds(15));
    let fills = Fills::new(vec![requested]);
    let mut bot = deliverer(&venue, &journal, &clock);
    bot.run(&fills).await.unwrap();
    assert_eq!(fills.accepted.lock().unwrap().len(), 1);
    assert!(book.lock().unwrap().sent.is_empty());
    bot.stop_accepting();
    bot.run(&fills).await.unwrap();
    assert_eq!(fills.accepted.lock().unwrap().len(), 1);
}
