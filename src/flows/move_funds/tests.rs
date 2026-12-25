//! Move flow tests ported from `sdk-ts/src/move.test.ts` and `bridge.test.ts`, on a stateful mock
//! of moves and bridges over Relay's saved orders.

use std::sync::{Arc, Mutex};

use alloy_primitives::{Address, B256, U256, hex, keccak256};
use serde_json::{Value, json};
use wiremock::{Mock, Request, ResponseTemplate, matchers::path_regex};

use super::*;
use crate::{
    SendFuture, SendStatus, StatusFuture, Transaction,
    error::VerificationKind,
    flows::{route, transfer::tests::simulated},
    model::MoveEndpoint,
    protocol::{
        cctp, gmx,
        relay::{bridge_authorization, bridge_send_asset, relay_order_id},
    },
    store::{Journal, MemoryStore},
    testing::{NOW, OTHER, harness::*, json::fixture, time},
    types::EscrowEnvironment,
};

const VECTORS: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/relay.json"));
const MOVE: &str = "0192f1c2-3d4e-7f00-8a1b-2c3d4e5f6a60";
/// The transfer the transfer mock serves.
const T1: &str = "0192f1c2-3d4e-7f00-8a1b-2c3d4e5f6a10";
/// The GMX withdrawal.
const DIRECT: &str = "0192f1c2-3d4e-7f00-8a1b-2c3d4e5f6a90";
const ARBITRUM: u64 = 42_161;
const ARBITRUM_USDC: &str = "0xaf88d065e77c8cc2239327c5edb3a432268e5831";
const HASH: B256 = B256::repeat_byte(0x22);
const HUNDRED: u64 = 100_000_000;

/// The vector `name`'s request and order, paid by `payer`.
fn case(name: &str, payer: Address) -> Value {
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    let dead = vectors["payer"].as_str().unwrap();
    let text = vectors["cases"][name]
        .to_string()
        .replace(&dead.to_lowercase(), &format!("{payer:#x}"))
        .replace(dead, &format!("{payer:#x}"));
    serde_json::from_str(&text).unwrap()
}

/// The takes of a move's route and its second transfer.
const TAKES: [&str; 2] =
    ["0192f1c2-3d4e-7f00-8a1b-2c3d4e5f6b01", "0192f1c2-3d4e-7f00-8a1b-2c3d4e5f6b02"];
const T2: &str = "0192f1c2-3d4e-7f00-8a1b-2c3d4e5f6a11";

/// What the server holds of the move and its bridges.
struct Api {
    request: Value,
    quote: Value,
    /// Relay's order every bridge serves.
    order: Value,
    bridges: Vec<Value>,
    transfers: Vec<Value>,
    closed: Option<Value>,
    /// Answers to bridge creations, in turn, before any is created.
    refusals: Vec<ResponseTemplate>,
    balance: U256,
    allowance: U256,
    /// Another store holds every fence.
    fenced_elsewhere: bool,
    /// The GMX withdrawal, once created.
    direct: Option<Value>,
    /// What the bridges' funding names: Relay's depository, or CCTP's messenger.
    spender: Address,
    /// A field of every CCTP burn's terms the server answers otherwise.
    burn_patch: Option<(&'static str, Value)>,
    /// A reported hash leaves its bridge failed, for this `failure`.
    failed_on_report: Option<Value>,
    /// Hash reports answered 400, as lost, before one is taken.
    lost_reports: u32,
    /// The server reads no node of the bridges' origin chain.
    unread: bool,
    /// The move's Aster withdrawal's arrival, as the move shows it once withdrawn, after
    /// `arrivals_before` in turn, one a read.
    arrival: Option<Value>,
    arrivals_before: Vec<Value>,
    /// Whether the move shows its Aster withdrawal.
    withdrawn: bool,
}

impl Api {
    fn view(&self) -> Value {
        let mut view = fixture("move");
        for field in ["client_move_id", "from", "to", "amount_in", "min_out", "payer", "recipient"]
        {
            view[field] = self.request[field].clone();
        }
        view["id"] = json!(MOVE);
        view["max_fee_bps"] = self.request.get("max_fee_bps").cloned().unwrap_or(Value::Null);
        view["transfers"] = json!(self.transfers);
        view["bridges"] = json!(self.bridges);
        view["withdrawals"] = json!([]);
        if self.withdrawn {
            let arrival = self.arrivals_before.first().cloned().or_else(|| self.arrival.clone());
            view["withdrawals"] = json!([{"id": T1, "final": true, "arrival": arrival}]);
        }
        let closed = self.closed.as_ref();
        view["closed_at"] = closed.map_or(Value::Null, |_| json!(time(0)));
        view["unallocated"] = closed.map_or(Value::Null, |body| body["unallocated"].clone());
        view["unallocated_reason"] =
            closed.and_then(|body| body.get("unallocated_reason").cloned()).unwrap_or(Value::Null);
        view["state"] = json!(if closed.is_some() { "settling" } else { "open" });
        view
    }

    fn bridge(&mut self, body: &Value) -> Value {
        if let Some(found) = self
            .bridges
            .iter()
            .find(|bridge| bridge["client_bridge_id"] == body["client_bridge_id"])
        {
            return found.clone();
        }
        let from = match body.get("from_wallet") {
            Some(wallet) => {
                json!({"venue": "wallet", "chain_id": wallet["chain_id"], "token": wallet["token"]})
            }
            None => self.request["from"].clone(),
        };
        let hypercore = from["venue"] == "hyperliquid";
        let mut bridge = fixture("move/bridges/0");
        bridge["id"] = json!(format!("0192f1c2-3d4e-7f00-8a1b-{:012}", self.bridges.len() + 1));
        bridge["move_id"] = json!(MOVE);
        bridge["client_bridge_id"] = body["client_bridge_id"].clone();
        bridge["amount_in"] = body["amount_in"].clone();
        bridge["min_out"] = self.request["min_out"].clone();
        bridge["from"] = from;
        bridge["to"] = self.request["to"].clone();
        bridge["payer"] = self.request["payer"].clone();
        bridge["recipient"] = self.request["recipient"].clone();
        bridge["state"] = json!("prepared");
        bridge["nonce"] = if hypercore { json!((NOW * 1000).to_string()) } else { Value::Null };
        bridge["source_dex"] = if hypercore { json!("") } else { Value::Null };
        bridge["order"] = json!({
            "id": relay_order_id(&self.order).unwrap(),
            "data": self.order,
            "deadline": self.order["output"]["deadline"],
        });
        if let Some(fee) = body.get("origin_fee") {
            bridge["origin_fee"] = fee.clone();
        }
        // From Lighter, the transfer of the account the payer linked, LaMarge's key at nonce 5.
        if self.request["from"]["venue"] == "lighter" {
            let amount: u64 = body["amount_in"].as_str().unwrap().parse().unwrap();
            let fee: u64 = body["origin_fee"].as_str().unwrap_or("0").parse().unwrap();
            let id = relay_order_id(&self.order).unwrap();
            let transfer = relay::bridge_lighter_transfer(id, 3, 254, 5, amount, fee);
            let message = crate::protocol::lighter::transfer_message(&transfer, 304);
            bridge["lighter"] = json!({"account_index": "3", "api_key_index": 254, "nonce": "5",
                "message": message, "tx_hash": null});
        }
        if let Some(provider) = body.get("provider") {
            let amount: u64 = body["amount_in"].as_str().unwrap().parse().unwrap();
            let mut data = burn(&bridge["from"], &self.request, amount);
            if let Some((field, value)) = &self.burn_patch {
                data[*field] = value.clone();
            }
            let call = hex::decode(data["transactions"][1]["data"].as_str().unwrap()).unwrap();
            bridge["provider"] = provider.clone();
            bridge["order"] = json!({"id": keccak256(call), "data": data, "deadline": NOW + 600});
        }
        bridge["origin_txs"] = json!([]);
        self.bridges.push(bridge.clone());
        bridge
    }

    fn handle(&mut self, request: &Request) -> ResponseTemplate {
        let path = request.url.path().to_owned();
        let body: Value = request.body_json().unwrap_or(Value::Null);
        let route = format!("{} {path}", request.method.as_str());
        match route.as_str() {
            "GET /v1/moves/quote" => ok(self.quote.clone()),
            "POST /v1/moves" => ok(self.view()),
            _ if route == format!("GET /v1/moves/{MOVE}") => {
                let view = ok(self.view());
                if self.withdrawn && !self.arrivals_before.is_empty() {
                    self.arrivals_before.remove(0);
                }
                view
            }
            _ if route == format!("POST /v1/moves/{MOVE}/close") => {
                self.closed = Some(body);
                ok(self.view())
            }
            _ if route == format!("POST /v1/moves/{MOVE}/bridges") => {
                let known = self
                    .bridges
                    .iter()
                    .any(|bridge| bridge["client_bridge_id"] == body["client_bridge_id"]);
                if !known && !self.refusals.is_empty() {
                    return self.refusals.remove(0);
                }
                ok(self.bridge(&body))
            }
            _ if path.starts_with("/v1/direct") => {
                self.direct_route(request.method.as_str(), &path, &body)
            }
            _ => self.bridge_route(request.method.as_str(), &path, &body),
        }
    }

    /// A GMX withdrawal: created once, fenced by an empty report, confirmed by its hash.
    fn direct_route(&mut self, verb: &str, path: &str, body: &Value) -> ResponseTemplate {
        let escrow = deployments::contract(&VenueId::Gmx, EscrowEnvironment::Production).unwrap();
        match (verb, path) {
            ("POST", "/v1/direct") => {
                let created = self.direct.get_or_insert_with(|| {
                    let mut operation = body.clone();
                    operation["id"] = json!(DIRECT);
                    operation["chain_id"] = json!(ARBITRUM);
                    operation["escrow"] = json!(escrow);
                    operation["nonce"] = json!("0");
                    operation["deadline"] = json!((NOW + 600).to_string());
                    operation["state"] = json!("prepared");
                    operation["attempts"] = json!([]);
                    operation["tx_hash"] = Value::Null;
                    operation["received"] = Value::Null;
                    operation
                });
                return ok(created.clone());
            }
            ("GET", _) if path.ends_with("/funding") => {
                return ok(json!({
                    "owner": self.request["payer"], "token": ARBITRUM_USDC, "spender": escrow,
                    "balance": self.balance.to_string(), "allowance": "0", "block": 1,
                    "observed_at": time(0),
                }));
            }
            _ => {}
        }
        let Some(operation) = self.direct.as_mut().filter(|_| path.ends_with(DIRECT)) else {
            return api_error(404, "NOT_FOUND");
        };
        if verb == "POST" {
            if let Some(hash) = body.get("tx_hash") {
                operation["attempts"].as_array_mut().unwrap().push(hash.clone());
                operation["tx_hash"] = hash.clone();
                operation["received"] = operation["amount"].clone();
                operation["state"] = json!("confirmed");
            } else {
                operation["state"] = json!("pending");
            }
        }
        ok(operation.clone())
    }

    fn bridge_route(&mut self, verb: &str, path: &str, body: &Value) -> ResponseTemplate {
        let Some(rest) = path.strip_prefix("/v1/bridges/") else {
            return api_error(404, "NOT_FOUND");
        };
        let (id, action) = rest.split_once('/').unwrap_or((rest, ""));
        let Some(at) = self.bridges.iter().position(|bridge| bridge["id"] == id) else {
            return api_error(404, "NOT_FOUND");
        };
        match (verb, action) {
            ("GET", "") => {}
            ("GET", "funding") if self.unread => {
                return ResponseTemplate::new(502).set_body_json(json!({"error": {
                    "code": "VENUE_UNAVAILABLE", "message": "unread", "status": 502,
                    "reason": "chain_unread",
                }}));
            }
            ("GET", "funding") => {
                return ok(json!({
                    "owner": self.request["payer"], "token": self.bridges[at]["from"]["token"],
                    "spender": format!("{:#x}", self.spender),
                    "balance": self.balance.to_string(), "allowance": self.allowance.to_string(),
                    "block": 1, "observed_at": time(0),
                }));
            }
            ("POST", "signatures") => self.bridges[at]["state"] = json!("submitting"),
            ("POST", "transactions") => {
                let bridge = &mut self.bridges[at];
                if let Some(hash) = body.get("tx_hash") {
                    if self.lost_reports > 0 {
                        self.lost_reports -= 1;
                        return api_error(400, "VALIDATION_ERROR");
                    }
                    bridge["origin_txs"].as_array_mut().unwrap().push(hash.clone());
                    bridge["state"] = json!("pending");
                    if let Some(failure) = &self.failed_on_report {
                        (bridge["state"], bridge["failure"]) = (json!("failed"), failure.clone());
                    }
                } else if body.get("unsent").is_some() {
                    (bridge["state"], bridge["failure"]) = (json!("failed"), json!("unsent"));
                } else if bridge["state"] == "prepared" {
                    bridge["state"] = json!("submitting");
                    if self.fenced_elsewhere {
                        return ResponseTemplate::new(409).set_body_json(json!({"error": {
                            "code": "STATE_CONFLICT", "message": "fenced", "status": 409,
                            "reason": "fenced",
                        }}));
                    }
                } else {
                    return api_error(409, "STATE_CONFLICT");
                }
            }
            _ => return api_error(404, "NOT_FOUND"),
        }
        ok(self.bridges[at].clone())
    }
}

/// The host's wallet: what it is asked, and what it answers.
#[derive(Default)]
struct Wallet {
    sent: Mutex<Vec<Transaction>>,
    /// The deposit's outcome is lost: maybe sent, unknown to the SDK.
    lost: Mutex<bool>,
    /// Deposits declined before broadcast, in turn.
    declines: Mutex<usize>,
    /// GMX `transferOut`s declined before broadcast, in turn.
    declined_out: Mutex<usize>,
    /// What `status` answers.
    status: Mutex<Option<SendStatus>>,
    /// An approval raises the allowance there.
    api: Mutex<Option<Arc<Mutex<Api>>>>,
}

impl TransactionSender for Wallet {
    fn send(&self, transaction: Transaction) -> SendFuture<'_> {
        Box::pin(async move {
            let deposit = transaction.to == relay::DEPOSITORY;
            if !deposit && let Some(api) = self.api.lock().unwrap().as_ref() {
                api.lock().unwrap().allowance = U256::MAX;
            }
            let transfer_out = transaction.to == gmx::TRANSFER_ROUTER;
            self.sent.lock().unwrap().push(transaction);
            let mut declined_out = self.declined_out.lock().unwrap();
            if transfer_out && *declined_out > 0 {
                *declined_out -= 1;
                return Err(crate::SendError::NotSent("declined".into()));
            }
            drop(declined_out);
            let mut declines = self.declines.lock().unwrap();
            if deposit && *declines > 0 {
                *declines -= 1;
                return Err(crate::SendError::NotSent("declined".into()));
            }
            drop(declines);
            if deposit && *self.lost.lock().unwrap() {
                return Err(crate::SendError::Unknown("lost".into()));
            }
            Ok(HASH)
        })
    }

    fn status<'a>(&'a self, _: &'a str) -> StatusFuture<'a> {
        Box::pin(async move { Ok(self.status.lock().unwrap().unwrap_or(SendStatus::Unknown)) })
    }
}

/// A CCTP bridge's `order.data` as the server writes it, as `mock.test.ts`'s `cctpOrder()`: a fast
/// burn of `amount` from `from` into the recipient's `HyperCore` perps, or wallet where the move
/// delivers to one, 0.2 USDC of fee at most.
fn burn(from: &Value, request: &Value, amount: u64) -> Value {
    let (chain, token) = (&from["chain_id"], &from["token"]);
    let domain =
        |chain: &Value| cctp::CCTP_DOMAINS.iter().find(|d| *chain == d.chain_id).unwrap().domain;
    let to = &request["to"];
    let hypercore = to["venue"] == "hyperliquid";
    let (source, destination) =
        (domain(chain), if hypercore { 19 } else { domain(&to["chain_id"]) });
    let recipient: Address = request["recipient"].as_str().unwrap().parse().unwrap();
    let terms = cctp::CctpBurn {
        source_domain: source,
        destination_domain: destination,
        amount: U256::from(amount),
        max_fee: U256::from(200_000u32),
        threshold: 1000,
        recipient,
        dex: hypercore.then_some(0),
    };
    let (mint, caller) =
        if hypercore { (cctp::FORWARDER, cctp::FORWARDER) } else { (recipient, Address::ZERO) };
    let hook = cctp::cctp_hook_data(terms.dex.map(|dex| (recipient, dex))).unwrap();
    let approve = cctp::approve(U256::from(amount));
    let lower = |address: Address| format!("{address:#x}");
    json!({
        "source_domain": source, "destination_domain": destination,
        "messenger": lower(cctp::TOKEN_MESSENGER),
        "burn_token": token, "amount": amount.to_string(), "max_fee": "200000",
        "min_finality_threshold": 1000, "recipient": lower(recipient), "hypercore_dex": terms.dex,
        "mint_recipient": lower(mint), "destination_caller": lower(caller),
        "hook_data": hex::encode_prefixed(hook),
        "transactions": [
            {"chain_id": chain, "to": token, "data": hex::encode_prefixed(approve)},
            {"chain_id": chain, "to": lower(cctp::TOKEN_MESSENGER),
             "data": hex::encode_prefixed(cctp::cctp_burn_data(&terms).unwrap())},
        ],
    })
}

/// `move.test.ts`'s `quote()`.
fn quote(lamarge: Option<Value>, bridge: Option<u64>, rest: u64, reason: Option<&str>) -> Value {
    let unavailable = if lamarge.is_some() { Value::Null } else { json!("no_liquidity") };
    json!({
        "lamarge_unavailable": unavailable,
        "lamarge": lamarge.unwrap_or(Value::Null),
        "bridge": bridge.map(|amount| json!({
            "provider": "relay", "amount_in": amount.to_string(), "amount_out": amount.to_string(),
            "minimum_out": amount.to_string(), "account_credit": null, "wallet_surplus": null,
            "fees": {"provider": "0", "gas": null, "origin": "0"}, "eta_seconds": 10,
        })),
        "bridge_unavailable": reason,
        "unallocated": rest.to_string(),
        "unallocated_reason": reason,
        "mode": "fast", "amount_out": "0", "eta_seconds": 10,
        "modes": {"fast": null, "cheapest": null},
    })
}

/// LaMarge's part the transfer mock fills: 1 USDC from Hyperliquid to Polymarket.
fn one_take() -> Value {
    let leg = json!({"from": "hyperliquid", "to": "polymarket", "amount_in": "1000000",
                     "amount_out": "1005000", "parts": 1, "taker_fee": "0", "taker_fee_bps": 0});
    json!({"budget": "1000000", "eta_seconds": 60, "route": {
        "from": "hyperliquid", "to": "polymarket", "amount_in": "1000000", "amount_out": "1005000",
        "capped": false, "destination": "venue", "minimum_received": null, "legs": [leg],
    }})
}

fn arbitrum_wallet() -> Value {
    json!({"venue": "wallet", "chain_id": ARBITRUM, "token": ARBITRUM_USDC})
}

/// A move on the mock API: the harness, the server's state, the journal and the host's wallet.
struct Scenario {
    harness: Harness,
    api: Arc<Mutex<Api>>,
    journal: Journal,
    wallet: Arc<Wallet>,
    request: MoveFundsRequest,
}

impl Scenario {
    /// A move of `amount_in` for `min_out` from `from` to `to`, to the payer, as `quote` plans it,
    /// each bridge serving the vector `order`'s order; `levels` replaces the transfer mock's book.
    async fn new(
        (from, to): (Value, Value),
        (amount_in, min_out): (u64, u64),
        quote: Value,
        order: &str,
        levels: Option<Value>,
    ) -> Self {
        let harness = simulated(levels).await;
        let me = harness.address();
        let terms = MoveRequest::new(
            ClientId::new("move-a").unwrap(),
            serde_json::from_value(from).unwrap(),
            serde_json::from_value(to).unwrap(),
            Amount::from(amount_in),
            Amount::from(min_out),
            me,
            &MoveRecipient::Address(me),
        );
        let api = Arc::new(Mutex::new(Api {
            request: serde_json::to_value(&terms).unwrap(),
            quote,
            order: case(order, me)["order"].clone(),
            bridges: Vec::new(),
            transfers: Vec::new(),
            closed: None,
            refusals: Vec::new(),
            balance: U256::from(HUNDRED),
            allowance: U256::ZERO,
            fenced_elsewhere: false,
            direct: None,
            spender: relay::DEPOSITORY,
            burn_patch: None,
            failed_on_report: None,
            lost_reports: 0,
            unread: false,
            arrival: None,
            arrivals_before: Vec::new(),
            withdrawn: false,
        }));
        let shared = Arc::clone(&api);
        Mock::given(path_regex(r"^/v1/(moves|bridges|direct)"))
            .respond_with(move |request: &Request| shared.lock().unwrap().handle(request))
            .with_priority(1)
            .mount(&harness.server)
            .await;
        let wallet = Arc::new(Wallet::default());
        *wallet.api.lock().unwrap() = Some(Arc::clone(&api));
        let request = MoveFundsRequest::new(terms, MoveRecipient::Address(me))
            .unwrap()
            .poll_interval(Duration::from_millis(1))
            .arrival_timeout(Duration::from_millis(50));
        Self { harness, api, journal: Journal::new(MemoryStore::new()), wallet, request }
    }

    /// From `HyperCore` to the payer's Arbitrum USDC, 100 USDC for at least 90.
    async fn hypercore(quote: Value) -> Self {
        let from = json!({"venue": "hyperliquid"});
        let amounts = (HUNDRED, 90_000_000);
        Self::new((from, arbitrum_wallet()), amounts, quote, "hyperliquid_to_arbitrum", None).await
    }

    /// From the payer's Arbitrum USDC to Hyperliquid, 100 USDC for at least 90.
    async fn from_wallet(quote: Value) -> Self {
        let to = json!({"venue": "hyperliquid"});
        let amounts = (HUNDRED, 90_000_000);
        Self::new((arbitrum_wallet(), to), amounts, quote, "arbitrum_to_hyperliquid", None).await
    }

    /// From Hyperliquid to Polymarket, 1 USDC through LaMarge and 100 more, for as much.
    async fn lamarge(quote: Value, levels: Option<Value>) -> Self {
        let amount = HUNDRED + 1_000_000;
        let ends = (json!({"venue": "hyperliquid"}), json!({"venue": "polymarket"}));
        Self::new(ends, (amount, amount), quote, "hyperliquid_to_arbitrum", levels).await
    }

    async fn run(&self) -> Result<MoveOutcome> {
        let session = self.harness.session_with(self.journal.clone()).await;
        let sender: &dyn TransactionSender = self.wallet.as_ref();
        session.move_funds_with(&self.request, Some(sender)).await
    }

    fn edit(&self, edit: impl FnOnce(&mut Api)) {
        edit(&mut self.api.lock().unwrap());
    }

    fn closed(&self) -> Option<Value> {
        self.api.lock().unwrap().closed.clone()
    }

    fn bridges(&self) -> Vec<Value> {
        self.api.lock().unwrap().bridges.clone()
    }

    async fn count(&self, verb: &str, route: &str) -> usize {
        self.harness.requests(verb, route).await.len()
    }

    fn sent(&self) -> Vec<Transaction> {
        self.wallet.sent.lock().unwrap().clone()
    }

    async fn budget(&self) -> Value {
        let key = crate::store::scoped_key(
            crate::types::EscrowEnvironment::Production,
            self.harness.address(),
            "move:move-a:parts",
        );
        let bytes = self.journal.load(&key).await.unwrap().unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

fn closed(outcome: Result<MoveOutcome>) -> Move {
    match outcome {
        Ok(MoveOutcome::Closed(found)) => *found,
        other => panic!("not closed: {other:?}"),
    }
}

fn waiting(outcome: Result<MoveOutcome>) -> MoveWait {
    match outcome {
        Ok(MoveOutcome::Pending { reason, .. }) => reason,
        other => panic!("not pending: {other:?}"),
    }
}

fn refusal(reason: &str) -> ResponseTemplate {
    ResponseTemplate::new(400).set_body_json(json!({"error": {
        "code": "VALIDATION_ERROR", "message": "no bridge", "status": 400, "reason": reason,
    }}))
}

fn closing(amount: u64, reason: &str) -> Value {
    json!({"unallocated": amount.to_string(), "unallocated_reason": reason})
}

#[test]
fn an_endpoint_maps_to_its_accounts_venue_or_the_escrow_venue_on_its_wallets_chain() {
    assert_eq!(move_venue(&MoveEndpoint::account(&VenueId::Lighter)), Some(VenueId::Lighter));
    let arbitrum = MoveEndpoint::wallet(ARBITRUM, ARBITRUM_USDC.parse().unwrap());
    assert_eq!(move_venue(&arbitrum), Some(VenueId::Gmx));
    assert_eq!(move_venue(&MoveEndpoint::wallet(137, Address::ZERO)), Some(VenueId::Polymarket));
    for chain in [56, 8453, 1] {
        assert_eq!(move_venue(&MoveEndpoint::wallet(chain, Address::ZERO)), None);
    }
}

#[test]
fn a_wallet_delivery_on_polygon_covers_the_floor_after_the_swap_bound() {
    let part = U256::from(99_950_000u64);
    let floor = delivery_floor(&VenueId::Polymarket, part).unwrap();
    assert_eq!(floor, U256::from(100_000_000u64));
    assert!(fees::minimum_received(&VenueId::Polymarket, floor).unwrap() >= part);
    assert_eq!(delivery_floor(&VenueId::Gmx, U256::from(7u8)).unwrap(), U256::from(7u8));
}

#[tokio::test]
async fn a_move_lamarge_cannot_take_goes_whole_through_a_hypercore_bridge() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    let me = s.harness.address();
    let found = closed(s.run().await);
    assert_eq!(found.unallocated, Some(Amount::ZERO));
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["client_bridge_id"], format!("{MOVE}.b"));
    assert_eq!(bridge["state"], "submitting");
    assert_eq!(s.closed().unwrap(), json!({"unallocated": "0"}));

    let route = format!("/v1/bridges/{}/signatures", bridge["id"].as_str().unwrap());
    let [body] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    let order: B256 = bridge["order"]["id"].as_str().unwrap().parse().unwrap();
    let nonce = u64::try_from(NOW * 1000).unwrap();
    let mapping = bridge_authorization(order, me, nonce);
    let send = bridge_send_asset(U256::from(HUNDRED), nonce, Some("")).unwrap().typed_data();
    for (field, typed) in [("authorization", mapping), ("send_asset", send)] {
        let item = json!({"signature": body[field]});
        assert_eq!(signer_of(&item, &typed.eip712_signing_hash().unwrap()), me, "{field}");
    }
    assert_eq!(s.harness.flow_signatures(), 2);
}

#[tokio::test]
async fn a_send_declined_after_the_mapping_asks_only_for_the_send_again() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    let nonce = u64::try_from(NOW * 1000).unwrap();
    let send = bridge_send_asset(U256::from(HUNDRED), nonce, Some("")).unwrap().typed_data();
    s.harness.signer().serve(&serde_json::to_value(&send).unwrap(), "send_asset");
    s.harness.decline("send_asset", 1);
    let sends =
        |s: &Scenario| s.harness.kinds().iter().filter(|kind| **kind == "send_asset").count();
    assert!(s.run().await.is_err());
    assert_eq!(
        (s.harness.flow_signatures(), sends(&s)),
        (2, 0),
        "the mapping, then the send declined"
    );
    let first = s.harness.flow_signatures();
    closed(s.run().await);
    assert_eq!(s.harness.flow_signatures(), first + 1, "only the send is asked again");
    assert_eq!(sends(&s), 1);

    // Closed: a later run signs, creates and closes nothing more.
    closed(s.run().await);
    assert_eq!(s.harness.flow_signatures(), first + 1);
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 1);
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/close")).await, 1);
}

#[tokio::test]
async fn a_wallet_bridge_approves_when_short_fences_then_sends_and_reports_its_deposit() {
    let s = Scenario::from_wallet(quote(None, Some(HUNDRED), 0, None)).await;
    closed(s.run().await);
    let [approve, deposit] = s.sent().try_into().unwrap();
    assert_eq!(approve.to, ARBITRUM_USDC.parse::<Address>().unwrap());
    assert_eq!((approve.chain_id, deposit.chain_id), (ARBITRUM, ARBITRUM));
    assert_eq!(deposit.to, relay::DEPOSITORY);
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["origin_txs"], json!([format!("{HASH:#x}")]));
    let route = format!("/v1/bridges/{}/transactions", bridge["id"].as_str().unwrap());
    let bodies = s.harness.bodies("POST", &route).await;
    assert_eq!(bodies, vec![json!({}), json!({"tx_hash": format!("{HASH:#x}")})]);
    assert_eq!(s.harness.flow_signatures(), 0);

    closed(s.run().await);
    assert_eq!(s.sent().len(), 2, "nothing is sent again");
}

/// Base and Ethereum, where LaMarge has no venue: Relay's deposit of a live order, then CCTP's burn.
#[tokio::test]
async fn a_move_from_a_base_or_ethereum_wallet_deposits_or_burns_there() {
    for (chain, token, order) in [
        (8453, "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913", "base_to_hyperliquid"),
        (1, "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48", "ethereum_to_hyperliquid"),
    ] {
        for provider in ["relay", "cctp_fast"] {
            let from = json!({"venue": "wallet", "chain_id": chain, "token": token});
            let mut plan = quote(None, Some(HUNDRED), 0, None);
            plan["bridge"]["provider"] = json!(provider);
            let ends = (from, json!({"venue": "hyperliquid"}));
            let s = Scenario::new(ends, (HUNDRED, 90_000_000), plan, order, None).await;
            let spender = match provider {
                "relay" => relay::DEPOSITORY,
                _ => cctp::TOKEN_MESSENGER,
            };
            s.edit(|api| api.spender = spender);
            closed(s.run().await);
            let [approve, deposit] = s.sent().try_into().unwrap();
            assert_eq!((approve.chain_id, approve.to), (chain, token.parse().unwrap()));
            assert_eq!((deposit.chain_id, deposit.to), (chain, spender), "{provider}");
            let [bridge] = s.bridges().try_into().unwrap();
            assert_eq!(bridge["origin_txs"], json!([format!("{HASH:#x}")]));
        }
    }
}

/// A burn into the Hyperliquid account the move names, another's than the payer's; one rebuilt
/// for any other account is never sent.
#[tokio::test]
async fn a_burn_pays_the_hyperliquid_account_the_move_names_and_no_other() {
    let mut plan = quote(None, Some(HUNDRED), 0, None);
    plan["bridge"]["provider"] = json!("cctp_fast");
    let to_other = |mut s: Scenario| {
        let account = MoveRecipient::Address(OTHER);
        s.edit(|api| {
            api.spender = cctp::TOKEN_MESSENGER;
            api.request["recipient"] = json!(account.wire());
        });
        s.request.terms.recipient = account.wire();
        s.request.recipient = account;
        s
    };
    let diverted = to_other(Scenario::from_wallet(plan.clone()).await);
    let payer = json!(format!("{:#x}", diverted.harness.address()));
    diverted.edit(|api| api.burn_patch = Some(("recipient", payer)));
    let Err(error) = diverted.run().await else { panic!("a burn paying another account ran") };
    assert!(format!("{error:?}").contains(details::BURN_RECIPIENT), "{error:?}");
    assert!(diverted.sent().is_empty());

    let s = to_other(Scenario::from_wallet(plan).await);
    closed(s.run().await);
    let [_, sent] = s.sent().try_into().unwrap();
    let expected = cctp::CctpBurn {
        source_domain: 3,
        destination_domain: 19,
        amount: U256::from(HUNDRED),
        max_fee: U256::from(200_000u32),
        threshold: 1000,
        recipient: OTHER,
        dex: Some(0),
    };
    assert_eq!(sent.data, cctp::cctp_burn_data(&expected).unwrap());
}

/// The payer's USDC to its own address on another chain: Relay's deposit of a live order, into
/// USDT on BSC too, or CCTP's burn.
#[tokio::test]
async fn a_move_between_two_wallets_deposits_or_burns_on_the_first() {
    let usdc = |chain: u64| {
        let token = cctp::CCTP_DOMAINS.iter().find(|d| d.chain_id == chain).unwrap().usdc;
        json!({"venue": "wallet", "chain_id": chain, "token": token})
    };
    let bsc = json!({"venue": "wallet", "chain_id": 56,
        "token": "0x55d398326f99059ff775485246999027b3197955"});
    for (from, to, order, min_out, provider) in [
        (ARBITRUM, usdc(8453), "arbitrum_to_base", 90_000_000, "relay"),
        (8453, usdc(1), "base_to_ethereum", 90_000_000, "relay"),
        (1, bsc, "ethereum_to_bsc", 9_000_000_000_000_000_000, "relay"),
        (ARBITRUM, usdc(8453), "arbitrum_to_base", 90_000_000, "cctp_fast"),
        (1, usdc(ARBITRUM), "ethereum_to_base", 90_000_000, "cctp_fast"),
    ] {
        let mut plan = quote(None, Some(HUNDRED), 0, None);
        plan["bridge"]["provider"] = json!(provider);
        let ends = (usdc(from), to);
        let s = Scenario::new(ends, (HUNDRED, min_out), plan, order, None).await;
        let spender = if provider == "relay" { relay::DEPOSITORY } else { cctp::TOKEN_MESSENGER };
        s.edit(|api| api.spender = spender);
        closed(s.run().await);
        let [approve, deposit] = s.sent().try_into().unwrap();
        assert_eq!((approve.chain_id, deposit.chain_id), (from, from), "{order}");
        assert_eq!(deposit.to, spender, "{order} {provider}");
        assert_eq!(s.bridges().len(), 1);
    }
}

/// On Base and Ethereum only the payer's own wallet receives: nothing is asked or journalled for
/// another, the venue's withdrawal included.
#[tokio::test]
async fn a_move_to_another_wallet_on_base_or_ethereum_never_starts() {
    for from in [json!({"venue": "hyperliquid"}), arbitrum_wallet()] {
        let to = json!({"venue": "wallet", "chain_id": 8453,
            "token": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"});
        let plan = quote(None, Some(HUNDRED), 0, None);
        let mut s =
            Scenario::new((from, to), (HUNDRED, 90_000_000), plan, "arbitrum_to_base", None).await;
        let stranger = MoveRecipient::Address(OTHER);
        s.request.terms.recipient = stranger.wire();
        s.request.recipient = stranger;
        let Err(error) = s.run().await else { panic!("a move paying another wallet ran") };
        assert!(format!("{error:?}").contains(details::BRIDGE_RECIPIENT), "{error:?}");
        assert!(s.sent().is_empty() && s.bridges().is_empty());
    }
}

#[tokio::test]
async fn a_deposit_of_unknown_outcome_is_never_asked_again() {
    let s = Scenario::from_wallet(quote(None, Some(HUNDRED), 0, None)).await;
    s.edit(|api| api.allowance = U256::MAX);
    *s.wallet.lost.lock().unwrap() = true;
    assert_eq!(waiting(s.run().await), MoveWait::Bridge);
    assert_eq!(waiting(s.run().await), MoveWait::Bridge);
    assert_eq!(s.sent().len(), 1);
    *s.wallet.status.lock().unwrap() = Some(SendStatus::Sent(HASH));
    closed(s.run().await);
    assert_eq!(s.sent().len(), 1);
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["origin_txs"], json!([format!("{HASH:#x}")]));
}

#[tokio::test]
async fn a_cctp_plan_burns_from_the_wallet_approving_the_messenger_when_short() {
    let mut plan = quote(None, Some(HUNDRED), 0, None);
    plan["bridge"]["provider"] = json!("cctp_fast");
    let s = Scenario::from_wallet(plan.clone()).await;
    s.edit(|api| api.spender = cctp::TOKEN_MESSENGER);
    closed(s.run().await);
    let asked = s.harness.bodies("POST", &format!("/v1/moves/{MOVE}/bridges")).await;
    let request = json!({"client_bridge_id": format!("{MOVE}.b"), "amount_in": HUNDRED.to_string(),
        "provider": "cctp_fast"});
    assert_eq!(asked, vec![request]);
    let [bridge] = s.bridges().try_into().unwrap();
    let steps = &bridge["order"]["data"]["transactions"];
    let [approve, burned] = s.sent().try_into().unwrap();
    assert_eq!((approve.chain_id, approve.to), (ARBITRUM, ARBITRUM_USDC.parse().unwrap()));
    assert_eq!(hex::encode_prefixed(&approve.data), steps[0]["data"].as_str().unwrap());
    assert_eq!((burned.chain_id, burned.to), (ARBITRUM, cctp::TOKEN_MESSENGER));
    assert_eq!(hex::encode_prefixed(&burned.data), steps[1]["data"].as_str().unwrap());
    assert_eq!(bridge["origin_txs"], json!([format!("{HASH:#x}")]));

    // A burn whose terms differ from the move's is never sent.
    let tampered = Scenario::from_wallet(plan).await;
    tampered.edit(|api| {
        api.spender = cctp::TOKEN_MESSENGER;
        api.burn_patch = Some(("max_fee", json!("99999999")));
    });
    let Err(Error::Verification(error)) = tampered.run().await else { panic!("refused") };
    assert_eq!((error.kind, error.detail), (VerificationKind::Differs, details::BURN_MAX_FEE));
    assert!(tampered.sent().is_empty());
}

#[tokio::test]
async fn a_burn_reported_to_a_bridge_read_failed_is_never_taken_as_debiting_nothing() {
    let mut plan = quote(None, Some(HUNDRED), 0, None);
    plan["bridge"]["provider"] = json!("cctp_fast");
    let s = Scenario::from_wallet(plan).await;
    // The bridge reads failed as the hash is reported, for no reason that proves nothing was
    // debited: neither run, nor the next, makes another bridge.
    s.edit(|api| {
        api.spender = cctp::TOKEN_MESSENGER;
        api.failed_on_report = Some(Value::Null);
    });
    for _ in 0..2 {
        assert_eq!(waiting(s.run().await), MoveWait::Bridge);
        let made = s.harness.bodies("POST", &format!("/v1/moves/{MOVE}/bridges")).await;
        assert_eq!((made.len(), s.sent().len()), (1, 2), "one approve, one burn");
        let parts = &s.budget().await["parts"];
        assert_eq!((parts.as_array().unwrap().len(), &parts[0]["released"]), (1, &Value::Null));
    }
}

#[tokio::test]
async fn a_burn_journalled_but_never_reported_is_reported_first_when_the_move_resumes() {
    let mut plan = quote(None, Some(HUNDRED), 0, None);
    plan["bridge"]["provider"] = json!("cctp_fast");
    let s = Scenario::from_wallet(plan).await;
    s.edit(|api| {
        api.spender = cctp::TOKEN_MESSENGER;
        api.lost_reports = 1;
    });
    // Run 1 burns, and its report is lost.
    assert_eq!(waiting(s.run().await), MoveWait::Bridge);
    // Whatever the bridge then shows, failed here, run 2 reports the journalled hash and makes no
    // other bridge.
    s.edit(|api| {
        api.bridges[0]["state"] = json!("failed");
        api.failed_on_report = Some(Value::Null);
    });
    assert_eq!(waiting(s.run().await), MoveWait::Bridge);
    let made = s.harness.bodies("POST", &format!("/v1/moves/{MOVE}/bridges")).await;
    assert_eq!((made.len(), s.sent().len()), (1, 2), "one approve, one burn");
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["origin_txs"], json!([format!("{HASH:#x}")]));
    let parts = &s.budget().await["parts"];
    assert_eq!((parts.as_array().unwrap().len(), &parts[0]["released"]), (1, &Value::Null));
}

#[tokio::test]
async fn a_burn_that_reverted_frees_its_part_and_the_move_closes() {
    let mut plan = quote(None, Some(HUNDRED), 0, None);
    plan["bridge"]["provider"] = json!("cctp_fast");
    let s = Scenario::from_wallet(plan).await;
    // The first burn reverted: the server fails its bridge as reverted, holding its hash.
    s.edit(|api| {
        api.spender = cctp::TOKEN_MESSENGER;
        api.failed_on_report = Some(json!("reverted"));
    });
    assert_eq!(waiting(s.run().await), MoveWait::Bridge);
    s.edit(|api| api.failed_on_report = None);
    closed(s.run().await);
    let states: Vec<Value> = s.bridges().iter().map(|bridge| bridge["state"].clone()).collect();
    assert_eq!(states, [json!("failed"), json!("pending")]);
    let parts = &s.budget().await["parts"];
    assert_eq!((&parts[0]["released"], &parts[1]["released"]), (&json!(true), &Value::Null));
    assert_eq!(s.closed().unwrap()["unallocated"], "0");
}

#[tokio::test]
async fn funds_not_yet_in_the_wallet_wait_before_any_approval_or_fence() {
    let s = Scenario::from_wallet(quote(None, Some(HUNDRED), 0, None)).await;
    s.edit(|api| api.balance = U256::from(1u8));
    assert_eq!(waiting(s.run().await), MoveWait::Withdrawal);
    assert!(s.sent().is_empty());
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["state"], "prepared");
    assert!(s.closed().is_none());
}

#[tokio::test]
async fn a_provider_that_does_not_answer_leaves_the_move_open_a_lasting_refusal_closes_it() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    s.edit(|api| api.refusals = vec![api_error(503, "VENUE_UNAVAILABLE"), refusal("unsupported")]);
    assert_eq!(waiting(s.run().await), MoveWait::Bridge);
    assert!(s.closed().is_none());
    assert_eq!(s.budget().await["parts"], json!([]), "a bridge never created counts nothing");
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(HUNDRED, "unsupported"));
    assert_eq!(s.harness.flow_signatures(), 0);
}

#[tokio::test]
async fn what_no_part_carries_is_closed_as_unallocated_with_its_reason() {
    let quote = quote(Some(one_take()), None, HUNDRED, Some("insufficient_liquidity"));
    let s = Scenario::lamarge(quote, None).await;
    let found = closed(s.run().await);
    assert_eq!(found.unallocated, Some(Amount::from(HUNDRED)));
    assert_eq!(s.closed().unwrap(), closing(HUNDRED, "insufficient_liquidity"));
    assert!(s.bridges().is_empty());
    let [transfer] = s.harness.bodies("POST", "/v1/transfers").await.try_into().unwrap();
    assert_eq!(transfer["move_id"], MOVE);
    assert_eq!(transfer["client_transfer_id"], format!("{MOVE}.t"));
    assert_eq!(transfer["amount_in"], "1000000");
    assert_eq!(transfer["min_out"], "1000000");
    assert_eq!(s.harness.flow_signatures(), 1);

    closed(s.run().await);
    assert_eq!(s.harness.flow_signatures(), 1, "LaMarge is never paid twice");
}

#[tokio::test]
async fn a_bridge_the_preview_could_not_quote_is_tried_after_lamarges_part() {
    let quote = quote(Some(one_take()), None, HUNDRED, Some("provider_unavailable"));
    let s = Scenario::lamarge(quote, None).await;
    s.edit(|api| api.refusals = vec![refusal("insufficient_liquidity")]);
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(HUNDRED, "insufficient_liquidity"));
    let route = format!("/v1/moves/{MOVE}/bridges");
    let [creation] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    let asked = json!({"client_bridge_id": format!("{MOVE}.b"), "amount_in": HUNDRED.to_string()});
    assert_eq!(creation, asked);
    assert_eq!(s.harness.flow_signatures(), 1);
}

#[tokio::test]
async fn an_unpaid_lamarge_part_frees_its_share_for_the_bridge() {
    let s =
        Scenario::lamarge(quote(Some(one_take()), Some(HUNDRED), 0, None), Some(json!([]))).await;
    s.edit(|api| {
        api.transfers = vec![json!({"id": T1, "final": false})];
        api.refusals = vec![refusal("unsupported")];
    });
    closed(s.run().await);
    assert_eq!(s.count("DELETE", &format!("/v1/transfers/{T1}")).await, 1);
    let route = format!("/v1/moves/{MOVE}/bridges");
    let [creation] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    let all = (HUNDRED + 1_000_000).to_string();
    assert_eq!(creation["amount_in"], all, "LaMarge's freed share goes to the bridge too");
    assert_eq!(s.closed().unwrap(), closing(HUNDRED + 1_000_000, "unsupported"));
    assert_eq!(s.harness.flow_signatures(), 0);
    let parts = s.budget().await["parts"].clone();
    assert_eq!(parts[0]["name"], "lamarge");
    assert_eq!(parts[0]["amount"], "0");
}

#[tokio::test]
async fn a_freed_share_stays_at_a_withdrawal_origin() {
    let mut take = one_take();
    take["route"]["from"] = json!("gmx");
    take["route"]["to"] = json!("hyperliquid");
    let ends = (json!({"venue": "gmx"}), json!({"venue": "hyperliquid"}));
    let amounts = (HUNDRED + 1_000_000, 90_000_000);
    let quote = quote(Some(take), Some(HUNDRED), 0, None);
    let s = Scenario::new(ends, amounts, quote, "arbitrum_to_hyperliquid", Some(json!([]))).await;
    s.edit(|api| api.transfers = vec![json!({"id": T1, "final": false})]);
    closed(s.run().await);
    assert_eq!(s.count("DELETE", &format!("/v1/transfers/{T1}")).await, 1);
    let [out] = s.harness.bodies("POST", "/v1/direct").await.try_into().unwrap();
    assert_eq!(out["amount"], HUNDRED.to_string(), "only the bridge's share leaves GMX");
    let route = format!("/v1/moves/{MOVE}/bridges");
    let [bridge] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    assert_eq!(bridge["amount_in"], HUNDRED.to_string());
    assert_eq!(s.closed().unwrap(), closing(1_000_000, "lamarge_unpaid"));
}

#[tokio::test]
async fn a_withdrawal_counted_before_keeps_its_amount() {
    let mut take = one_take();
    take["route"]["from"] = json!("gmx");
    take["route"]["to"] = json!("hyperliquid");
    let ends = (json!({"venue": "gmx"}), json!({"venue": "hyperliquid"}));
    let quote = quote(Some(take), Some(HUNDRED - 1_000_000), 0, None);
    let s =
        Scenario::new(ends, (HUNDRED, 90_000_000), quote, "arbitrum_to_hyperliquid", None).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    let terms = &s.request.terms;
    let part = |name: &str, amount: u64| Part::new(name, Amount::from(amount), Source::Origin);
    budget::reserve(&session, terms, part("lamarge", 1_000_000)).await.unwrap();
    budget::amend(&session, terms, "lamarge", Amend::Freed(Amount::ZERO)).await.unwrap();
    let freed = session.record_key("move:move-a:freed");
    records::save(&s.journal, &freed, &Freed { amount: Amount::ZERO }, false).await.unwrap();
    budget::reserve(&session, terms, part("gmx", HUNDRED)).await.unwrap();
    closed(s.run().await);
    let [out] = s.harness.bodies("POST", "/v1/direct").await.try_into().unwrap();
    assert_eq!(out["amount"], HUNDRED.to_string());
    assert_eq!(s.closed().unwrap(), json!({"unallocated": "0"}));
}

#[tokio::test]
async fn no_bridge_leaves_a_blocked_origin_its_rest_unallocated() {
    let s = Scenario::hypercore(quote(None, None, HUNDRED, Some("hyperliquid_mode"))).await;
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(HUNDRED, "hyperliquid_mode"));
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0);
}

#[tokio::test]
async fn a_lighter_part_with_no_priced_fee_sends_nothing() {
    let ends = (json!({"venue": "lighter"}), json!({"venue": "hyperliquid"}));
    let quote = quote(None, None, HUNDRED, Some("provider_unavailable"));
    let s = Scenario::new(ends, (HUNDRED, HUNDRED), quote, "lighter_to_hyperliquid", None).await;
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(HUNDRED, "provider_unavailable"));
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0);
}

#[tokio::test]
async fn concurrent_first_reads_share_one_quote_and_other_terms_are_refused() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    let (a, b) = tokio::join!(session.move_plan(&s.request), session.move_plan(&s.request));
    assert_eq!(a.unwrap(), b.unwrap());
    assert_eq!(s.count("GET", "/v1/moves/quote").await, 1);
    let me = s.harness.address();
    let terms = &s.request.terms;
    let other = MoveRequest::new(
        ClientId::new("move-a").unwrap(),
        terms.from.clone(),
        terms.to.clone(),
        Amount::from(HUNDRED + 1),
        terms.min_out,
        me,
        &MoveRecipient::Address(me),
    );
    let other = MoveFundsRequest::new(other, MoveRecipient::Address(me)).unwrap();
    assert!(matches!(session.move_plan(&other).await, Err(Error::InvalidRequest(_))));
}

#[tokio::test]
async fn the_first_quotes_mode_is_asked_once_and_the_plan_keeps_its_provider() {
    let mut s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    s.request = s.request.clone().mode(MoveMode::Cheapest);
    let session = s.harness.session_with(s.journal.clone()).await;
    let plan = session.move_plan(&s.request).await.unwrap();
    assert_eq!(plan.provider, Some(BridgeProvider::Relay));
    let asked = s.harness.requests("GET", "/v1/moves/quote").await;
    let mode = asked[0].url.query_pairs().find(|(name, _)| name == "mode");
    assert_eq!(mode.map(|(_, value)| value.into_owned()).as_deref(), Some("cheapest"));
    // It names the providers this crate carries out: the plan takes no other.
    let providers = asked[0].url.query_pairs().find(|(name, _)| name == "providers");
    assert_eq!(
        providers.map(|(_, value)| value.into_owned()).as_deref(),
        Some(
            "relay,cctp_fast,cctp_standard,relay_from_aster,relay_from_lighter,from_base,from_ethereum,to_base,to_ethereum"
        )
    );
    // A request persisted before the mode was named still reads, without one.
    let mut persisted = serde_json::to_value(&s.request).unwrap();
    persisted.as_object_mut().unwrap().remove("mode");
    let old: MoveFundsRequest = serde_json::from_value(persisted).unwrap();
    assert_eq!(old.mode, None);
    // Without one the crate asks fast.
    let fresh = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    let session = fresh.harness.session_with(fresh.journal.clone()).await;
    session.move_plan(&fresh.request).await.unwrap();
    let asked = fresh.harness.requests("GET", "/v1/moves/quote").await;
    let mode = asked[0].url.query_pairs().find(|(name, _)| name == "mode");
    assert_eq!(mode.map(|(_, value)| value.into_owned()).as_deref(), Some("fast"));
    // A plan journalled before providers were named still reads, and bridges through Relay.
    let mut stored = serde_json::to_value(&plan).unwrap();
    stored.as_object_mut().unwrap().remove("provider");
    let stored: MovePlan = serde_json::from_value(stored).unwrap();
    assert_eq!(stored.provider, None);
}

#[tokio::test]
async fn a_provider_the_crate_cannot_check_is_never_asked_for() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    let part = BridgePart {
        move_id: MOVE.parse().unwrap(),
        request: &s.request.terms,
        recipient: s.request.recipient,
        id: ClientId::new("x").unwrap(),
        amount_in: Amount::from(1u64),
        from_wallet: None,
        origin_fee: Amount::ZERO,
        provider: "teleport".parse().unwrap(),
        providers: None,
        poll_interval: Duration::from_millis(1),
        arrival_timeout: Duration::from_millis(1),
    };
    let Err(Error::Verification(error)) = bridging::run(&session, &part, None).await else {
        panic!("refused")
    };
    assert_eq!(
        (error.kind, error.detail),
        (VerificationKind::Unsupported, details::BRIDGE_PROVIDER)
    );
    // Nor one the move was not narrowed to.
    let narrowed = [BridgeProvider::Relay];
    let part = BridgePart {
        provider: BridgeProvider::CctpFast,
        providers: Some(&narrowed),
        id: ClientId::new("y").unwrap(),
        ..part
    };
    let Err(Error::Verification(error)) = bridging::run(&session, &part, None).await else {
        panic!("refused")
    };
    assert_eq!(
        (error.kind, error.detail),
        (VerificationKind::Unsupported, details::BRIDGE_PROVIDER)
    );
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0);
    // Relay is not named: the request stays the one before providers were named.
    let body = serde_json::to_value(
        crate::api::BridgeRequest::new(ClientId::new("x").unwrap(), Amount::from(1u64))
            .provider(BridgeProvider::Relay),
    )
    .unwrap();
    assert!(body.get("provider").is_none());
}

#[tokio::test]
async fn a_moves_narrowing_is_journalled_with_its_plan_which_a_later_run_keeps() {
    use BridgeProvider::{CctpFast, CctpStandard, Relay};
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    let sender: &dyn TransactionSender = s.wallet.as_ref();
    let narrowed = |providers: Vec<BridgeProvider>| s.request.clone().providers(providers);
    // A provider this crate cannot carry out is refused before any request.
    let refused = session.move_plan(&narrowed(vec![Relay, "teleport".parse().unwrap()])).await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))), "{refused:?}");
    assert_eq!(s.count("GET", "/v1/moves/quote").await, 0);
    // A plan taking a provider the move was not narrowed to is neither journalled nor followed.
    let Err(Error::Verification(error)) = session.move_plan(&narrowed(vec![CctpFast])).await else {
        panic!("refused")
    };
    assert_eq!((error.kind, error.detail), (VerificationKind::Differs, details::MOVE_PLAN));
    // Named in this crate's order, each once, the venue origins with Relay only.
    let both = narrowed(vec![CctpStandard, Relay, Relay]);
    let plan = session.move_plan(&both).await.unwrap();
    assert_eq!(plan.providers, Some(vec![Relay, CctpStandard]));
    let asked = s.harness.requests("GET", "/v1/moves/quote").await;
    let named: Vec<String> = asked
        .iter()
        .filter_map(|request| request.url.query_pairs().find(|(name, _)| name == "providers"))
        .map(|(_, value)| value.into_owned())
        .collect();
    assert_eq!(
        named,
        [
            "cctp_fast,from_base,from_ethereum,to_base,to_ethereum",
            "relay,cctp_standard,relay_from_aster,relay_from_lighter,from_base,from_ethereum,to_base,to_ethereum"
        ]
    );
    // Every later run keeps it, whatever it names: none, another, or none at all, Relay's
    // bridge included.
    for other in [s.request.clone(), narrowed(vec![CctpFast])] {
        assert_eq!(session.move_plan(&other).await.unwrap(), plan);
    }
    closed(session.move_funds_with(&narrowed(Vec::new()), Some(sender)).await);
    assert_eq!(s.count("GET", "/v1/moves/quote").await, 2);
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["provider"], "relay");
}

#[tokio::test]
async fn a_move_planned_before_narrowings_resumed_with_one_keeps_its_plan() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    // As an earlier version journalled it: no narrowing, and before providers, none named.
    let mut old = serde_json::to_value(session.move_plan(&s.request).await.unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("provider");
    records::save(&s.journal, &session.record_key("move:move-a:plan"), &old, false).await.unwrap();
    let sender: &dyn TransactionSender = s.wallet.as_ref();
    let request = s.request.clone().providers([BridgeProvider::CctpFast]);
    closed(session.move_funds_with(&request, Some(sender)).await);
    assert_eq!(s.count("GET", "/v1/moves/quote").await, 1);
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["provider"], "relay");
}

#[tokio::test]
async fn a_move_narrowed_to_lamarges_makers_asks_for_no_bridge() {
    // As LaMarge plans a mode naming no provider: the makers' part, the rest unallocated.
    let quote = quote(Some(one_take()), None, HUNDRED, Some("unsupported"));
    let mut s = Scenario::lamarge(quote, None).await;
    s.request = s.request.clone().providers([]);
    // LaMarge's part ended unpaid, its funding withdrawal's 1 USDC in the wallet.
    let session = s.harness.session_with(s.journal.clone()).await;
    let terms = &s.request.terms;
    let part = Part::new("lamarge", Amount::from(1_000_000u64), Source::Origin);
    budget::reserve(&session, terms, part).await.unwrap();
    let freed = Amount::from(1_000_000u64);
    budget::amend(&session, terms, "lamarge", Amend::Freed(freed)).await.unwrap();
    let key = session.record_key("move:move-a:freed");
    records::save(&s.journal, &key, &Freed { amount: freed }, false).await.unwrap();
    closed(s.run().await);
    let [asked] = s.harness.requests("GET", "/v1/moves/quote").await.try_into().unwrap();
    let named = asked.url.query_pairs().find(|(name, _)| name == "providers");
    assert_eq!(named.map(|(_, value)| value.into_owned()).as_deref(), Some(""));
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0);
    assert_eq!(s.closed().unwrap(), closing(HUNDRED + 1_000_000, "unsupported"));
    // Journalled with a provider an earlier version refuses, never with none it would bridge
    // through Relay; read back as none.
    let key = session.record_key("move:move-a:plan");
    let stored: Value =
        serde_json::from_slice(&s.journal.load(&key).await.unwrap().unwrap()).unwrap();
    assert_eq!((&stored["provider"], &stored["providers"]), (&json!("none"), &json!([])));
    assert_eq!(session.move_plan(&s.request).await.unwrap().provider, None);
}

#[tokio::test]
async fn a_plan_without_a_provider_tries_each_its_narrowing_allows_in_turn() {
    use BridgeProvider::{CctpFast, Relay};
    let mut s = Scenario::hypercore(quote(None, None, HUNDRED, Some("provider_unavailable"))).await;
    s.request = s.request.clone().providers([CctpFast, Relay]);
    s.edit(|api| api.refusals = vec![refusal("unsupported"), api_error(503, "VENUE_UNAVAILABLE")]);
    assert_eq!(waiting(s.run().await), MoveWait::Bridge);
    s.edit(|api| api.refusals = vec![refusal("insufficient_liquidity")]);
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(HUNDRED, "insufficient_liquidity"));
    let route = format!("/v1/moves/{MOVE}/bridges");
    let asked: Vec<Value> = s.harness.bodies("POST", &route).await;
    let ids: Vec<&str> =
        asked.iter().map(|body| body["client_bridge_id"].as_str().unwrap()).collect();
    let next = format!("{MOVE}.b.cctp_fast");
    assert_eq!(ids, [format!("{MOVE}.b").as_str(), &next, &next], "Relay is never asked again");
    assert_eq!((&asked[0].get("provider"), &asked[1]["provider"]), (&None, &json!("cctp_fast")));
    assert_eq!(s.budget().await["parts"], json!([]), "no bridge was created");
}

#[tokio::test]
async fn a_quote_that_does_not_add_up_creates_nothing() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED - 1), 0, None)).await;
    let Err(Error::Verification(error)) = s.run().await else { panic!("refused") };
    assert_eq!((error.kind, error.detail), (VerificationKind::Differs, details::MOVE_PLAN));
    assert_eq!(s.count("POST", "/v1/moves").await, 0);
}

#[tokio::test]
async fn a_move_answered_with_other_terms_goes_no_further() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    s.edit(|api| api.request["min_out"] = json!("1"));
    let Err(Error::Verification(error)) = s.run().await else { panic!("refused") };
    assert_eq!((error.kind, error.detail), (VerificationKind::Changed, details::MOVE));
    assert!(s.bridges().is_empty());
}

#[tokio::test]
async fn a_gmx_origin_sends_its_transfer_out_then_bridges_from_the_wallet() {
    let ends = (json!({"venue": "gmx"}), json!({"venue": "hyperliquid"}));
    let quote = quote(None, Some(HUNDRED), 0, None);
    let s =
        Scenario::new(ends, (HUNDRED, 90_000_000), quote, "arbitrum_to_hyperliquid", None).await;
    let me = s.harness.address();
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), json!({"unallocated": "0"}));

    let [created] = s.harness.bodies("POST", "/v1/direct").await.try_into().unwrap();
    assert_eq!(created["client_operation_id"], format!("{MOVE}.g"));
    assert_eq!(created["move_id"], MOVE);
    assert_eq!(
        (created["kind"].as_str(), created["venue"].as_str()),
        (Some("withdrawal"), Some("gmx"))
    );
    assert_eq!(created["owner"], json!(me));
    assert_eq!(created["recipient"], json!(me));
    assert_eq!(created["amount"], HUNDRED.to_string());
    let route = format!("/v1/direct/{DIRECT}");
    let reports = s.harness.bodies("POST", &route).await;
    assert_eq!(reports, vec![json!({}), json!({"tx_hash": format!("{HASH:#x}")})]);

    let [transfer_out, deposit] = s.sent().try_into().unwrap();
    assert_eq!((transfer_out.chain_id, transfer_out.to), (ARBITRUM, gmx::TRANSFER_ROUTER));
    assert_eq!(transfer_out.data, gmx::transfer_out(U256::from(HUNDRED)).to_vec());
    assert_eq!(deposit.to, relay::DEPOSITORY);
    let route = format!("/v1/moves/{MOVE}/bridges");
    let [bridge] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    let wallet = json!({"chain_id": ARBITRUM, "token": ARBITRUM_USDC});
    assert_eq!(bridge["from_wallet"], wallet, "from the wallet the transferOut reached");

    closed(s.run().await);
    assert_eq!(s.sent().len(), 2, "nothing is sent again");
}

#[tokio::test]
async fn the_budget_counts_every_part_not_final_without_a_debit() {
    let s = Scenario::hypercore(quote(None, Some(HUNDRED), 0, None)).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    let terms = &s.request.terms;
    let part = |name: &str, amount: u64, from| Part::new(name, Amount::from(amount), from);
    let half = HUNDRED / 2;
    budget::reserve(&session, terms, part("a", half, Source::Origin)).await.unwrap();
    budget::reserve(&session, terms, part("a", half, Source::Origin)).await.unwrap();
    budget::reserve(&session, terms, part("b", half, Source::Origin)).await.unwrap();
    let over = budget::reserve(&session, terms, part("c", 1, Source::Origin)).await;
    assert!(matches!(over, Err(Error::InvalidRequest(_))));
    budget::amend(&session, terms, "b", Amend::Release).await.unwrap();
    budget::reserve(&session, terms, part("c", 1, Source::Origin)).await.unwrap();
    let wallet = budget::reserve(&session, terms, part("w", 1, Source::Wallet)).await;
    assert!(matches!(wallet, Err(Error::InvalidRequest(_))));
    budget::amend(&session, terms, "a", Amend::Credit(Amount::from(5u64))).await.unwrap();
    budget::reserve(&session, terms, part("w", 5, Source::Wallet)).await.unwrap();
}

#[tokio::test]
async fn a_deposit_declined_before_broadcast_ends_the_run_and_the_next_asks_once_more() {
    let s = Scenario::from_wallet(quote(None, Some(HUNDRED), 0, None)).await;
    s.edit(|api| api.allowance = U256::MAX);
    *s.wallet.declines.lock().unwrap() = 1;
    assert_eq!(waiting(s.run().await), MoveWait::NotSent);
    assert_eq!(s.sent().len(), 1, "asked once");
    assert!(s.closed().is_none());
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["state"], "failed");
    let route = format!("/v1/bridges/{}/transactions", bridge["id"].as_str().unwrap());
    let bodies = s.harness.bodies("POST", &route).await;
    assert_eq!(bodies, vec![json!({}), json!({"unsent": true})]);

    closed(s.run().await);
    assert_eq!(s.sent().len(), 2);
    let [failed, sent] = s.bridges().try_into().unwrap();
    assert_eq!(failed["client_bridge_id"], format!("{MOVE}.b"));
    assert_eq!(sent["client_bridge_id"], format!("{MOVE}.b.1"));
    assert_eq!(s.closed().unwrap(), json!({"unallocated": "0"}));
}

#[tokio::test]
async fn a_store_that_lost_the_fence_never_sends_nor_says_unsent() {
    let s = Scenario::from_wallet(quote(None, Some(HUNDRED), 0, None)).await;
    s.edit(|api| {
        api.allowance = U256::MAX;
        api.fenced_elsewhere = true;
    });
    *s.wallet.status.lock().unwrap() = Some(SendStatus::NotSent);
    assert_eq!(waiting(s.run().await), MoveWait::Bridge);
    closed(s.run().await);
    assert!(s.sent().is_empty());
    let [bridge] = s.bridges().try_into().unwrap();
    assert_eq!(bridge["state"], "submitting");
    let route = format!("/v1/bridges/{}/transactions", bridge["id"].as_str().unwrap());
    assert_eq!(s.harness.bodies("POST", &route).await, vec![json!({})]);
}

#[tokio::test]
async fn a_declined_gmx_withdrawal_is_never_asked_again_and_released_once_expired() {
    let ends = (json!({"venue": "gmx"}), json!({"venue": "hyperliquid"}));
    let quote = quote(None, Some(HUNDRED), 0, None);
    let s =
        Scenario::new(ends, (HUNDRED, 90_000_000), quote, "arbitrum_to_hyperliquid", None).await;
    *s.wallet.declined_out.lock().unwrap() = 1;
    assert_eq!(waiting(s.run().await), MoveWait::NotSent);
    assert_eq!(waiting(s.run().await), MoveWait::Withdrawal);
    assert_eq!(s.sent().len(), 1, "never asked again");
    s.edit(|api| api.direct.as_mut().unwrap()["state"] = json!("expired"));
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(HUNDRED, "withdrawal_refused"));
    assert!(s.bridges().is_empty());
    assert_eq!(s.sent().len(), 1);
}

#[test]
fn an_unpaid_transfer_still_converting_is_never_cancelled() {
    let mut open = fixture("transfer_page/data/0");
    for field in ["take_id", "cancelled_at", "withdrawal"] {
        open[field] = Value::Null;
    }
    let with = |state: Option<&str>| {
        let mut intent = open.clone();
        match state {
            Some(state) => intent["conversion"]["state"] = json!(state),
            None => intent["conversion"] = Value::Null,
        }
        dismissable(&serde_json::from_value(intent).unwrap())
    };
    assert!(with(None), "no conversion");
    assert!(!with(Some("prepared")));
    assert!(!with(Some("pending")));
    assert!(with(Some("ready")));
    assert!(with(Some("expired")));
    let mut taken = open.clone();
    taken["conversion"] = Value::Null;
    taken["take_id"] = json!(T1);
    assert!(!dismissable(&serde_json::from_value(taken).unwrap()));
}

/// 10 USDT of Aster base units.
const TEN_USDT: u64 = 10_000_000_000_000_000_000;
/// Aster's BSC fee as the plan priced it: 0.11 USDT.
const ASTER_FEE: u64 = 110_000_000_000_000_000;

/// From Aster to Hyperliquid, 10 USDT for at least 9.8 USDC, the plan's bridge pricing Aster's
/// 0.11 USDT fee; Aster's BSC chain answers `fee` and `withdrawable`, and its withdrawal
/// arrives.
async fn aster(fee: u64, withdrawable: u64) -> Scenario {
    let mut plan = quote(None, Some(TEN_USDT), 0, None);
    plan["bridge"]["fees"]["origin"] = json!("110000");
    aster_planned(plan, fee, withdrawable, None).await
}

/// The move's Aster withdrawal of `amount` with `fee`, as the move shows it in `state`.
fn arrival(state: &str, amount: u64, fee: u64) -> Value {
    json!({"state": state, "amount": amount.to_string(), "fee": fee.to_string(),
        "tx_hash": (state == "arrived").then(|| format!("0x{}", "22".repeat(32)))})
}

/// The server's refusal of a move's Aster withdrawal with `reason`, nothing recorded.
fn withdrawal_refused(reason: &str) -> ResponseTemplate {
    ResponseTemplate::new(409).set_body_json(json!({"error": {
        "code": "STATE_CONFLICT", "message": reason, "retryable": false, "reason": reason,
    }}))
}

/// [`aster`] under `plan`, the withdrawal answered `withdrawal` in turn (relayed when `None`),
/// its arrival shown as arrived once one is posted.
async fn aster_planned(
    plan: Value,
    fee: u64,
    withdrawable: u64,
    withdrawal: Option<Vec<ResponseTemplate>>,
) -> Scenario {
    aster_moving(TEN_USDT, plan, fee, withdrawable, withdrawal).await
}

/// Aster's decimal text of USDT base units, as the server writes a withdrawal's: trailing zeros
/// dropped.
fn aster_decimal(units: u64) -> String {
    let (whole, fraction) = (units / 10u64.pow(18), units % 10u64.pow(18));
    let fraction = format!("{fraction:018}");
    match fraction.trim_end_matches('0') {
        "" => whole.to_string(),
        fraction => format!("{whole}.{fraction}"),
    }
}

/// [`aster_planned`] for a move of `amount` USDT base units: the withdrawal prepared as the
/// server prepares it, the asked amount with `fee` on top.
async fn aster_moving(
    amount: u64,
    plan: Value,
    fee: u64,
    withdrawable: u64,
    withdrawal: Option<Vec<ResponseTemplate>>,
) -> Scenario {
    let ends = (json!({"venue": "aster"}), json!({"venue": "hyperliquid"}));
    let mut s =
        Scenario::new(ends, (amount, 9_800_000), plan, "arbitrum_to_hyperliquid", None).await;
    // Waits long enough for an arrival shown at once, however slow the machine.
    s.request = s.request.clone().arrival_timeout(Duration::from_secs(10));
    let me = s.harness.address();
    let chains = json!({"venue": "aster", "chains": [{"chain_id": 56, "name": "BSC",
        "withdrawable": withdrawable.to_string(), "fee": fee.to_string()}]});
    s.harness.mount("GET", "/v1/withdrawals/chains", vec![ok(chains)]).await;
    s.harness.mount("GET", "/v1/balances", vec![ok(json!([balance("aster", me, None)]))]).await;
    let typed = move |asked: u64| {
        json!({
            "types": {
                "EIP712Domain": [
                    {"name": "name", "type": "string"}, {"name": "version", "type": "string"},
                    {"name": "chainId", "type": "uint256"}, {"name": "verifyingContract", "type": "address"},
                ],
                "Action": [
                    {"name": "type", "type": "string"}, {"name": "destination", "type": "address"},
                    {"name": "destination Chain", "type": "string"}, {"name": "token", "type": "string"},
                    {"name": "amount", "type": "string"}, {"name": "fee", "type": "string"},
                    {"name": "nonce", "type": "uint256"}, {"name": "aster chain", "type": "string"},
                ],
            },
            "primaryType": "Action",
            "domain": {"name": "Aster", "version": "1", "chainId": 56, "verifyingContract": Address::ZERO},
            "message": {
                "type": "Withdraw", "destination": format!("{me:#x}"), "destination Chain": "BSC",
                "token": "USDT", "amount": aster_decimal(asked + fee), "fee": aster_decimal(fee),
                "nonce": (NOW * 1_000_000).to_string(), "aster chain": "Mainnet",
            },
        })
    };
    Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/withdrawals/prepare"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let asked = body["amount"].as_str().unwrap().parse().unwrap();
            ok(json!({"typed_data": typed(asked)}))
        })
        .mount(&s.harness.server)
        .await;
    let mut relayed = fixture("transfer_page/data/0/withdrawal");
    (relayed["venue"], relayed["state"], relayed["from_dex"]) =
        (json!("aster"), json!("relayed"), Value::Null);
    // The move shows its withdrawal once one is posted.
    let answers = script(withdrawal.unwrap_or_else(|| vec![ok(relayed)]));
    let api = Arc::clone(&s.api);
    Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/withdrawals"))
        .respond_with(move |request: &Request| {
            api.lock().unwrap().withdrawn = true;
            answers(request)
        })
        .mount(&s.harness.server)
        .await;
    s.edit(|api| api.arrival = Some(arrival("arrived", amount - fee, fee)));
    s
}

/// LaMarge's part of an Aster move to Hyperliquid, `fills` USDT base units its makers took: its
/// route, and the transfer and take that paid them, as the server shows them.
async fn aster_makers(s: &Scenario, fills: &[u64]) -> Value {
    let budget: u64 = fills.iter().sum();
    let mut take = fixture("take_preparation");
    take["to_sign"] = json!([]);
    let paid = take["take"]["fills"][0].clone();
    take["take"]["fills"] = fills
        .iter()
        .map(|amount| {
            let mut fill = paid.clone();
            (fill["from_venue"], fill["to_venue"], fill["amount_in"]) =
                (json!("aster"), json!("hyperliquid"), json!(amount.to_string()));
            fill
        })
        .collect();
    let take_id = take["take"]["id"].clone();
    s.harness
        .mount("GET", &format!("/v1/takes/{}", take_id.as_str().unwrap()), vec![ok(take)])
        .await;
    let intent = Arc::new(Mutex::new(Value::Null));
    let created = Arc::clone(&intent);
    Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/transfers"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let mut row = json!({
                "id": T1, "client_take_id": format!("transfer:{T1}"), "funding": "venue",
                "destination": "venue", "from_chain_id": deployments::ASTER.id,
                "to_chain_id": deployments::chain(&VenueId::Hyperliquid).unwrap().id,
                "withdrawal_preparation": null, "withdrawal": null, "funding_plan": null,
                "funding_plan_error": null, "take_id": take_id, "take_final": true,
                "previous_transfer_id": null, "continuable": null, "cancelled_at": null,
                "created_at": time(0), "grouped": null,
            });
            // The transfer as asked.
            for (field, value) in body.as_object().unwrap() {
                row[field] = value.clone();
            }
            *created.lock().unwrap() = row.clone();
            ok(row)
        })
        .mount(&s.harness.server)
        .await;
    Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(format!("/v1/transfers/{T1}")))
        .respond_with(move |_: &Request| ok(intent.lock().unwrap().clone()))
        .mount(&s.harness.server)
        .await;
    let out = (budget / 10u64.pow(12)).to_string();
    let leg = json!({"from": "aster", "to": "hyperliquid", "amount_in": budget.to_string(),
                     "amount_out": out, "parts": fills.len(), "taker_fee": "0", "taker_fee_bps": 0});
    json!({"budget": budget.to_string(), "eta_seconds": 60, "route": {
        "from": "aster", "to": "hyperliquid", "amount_in": budget.to_string(), "amount_out": out,
        "capped": false, "destination": "venue", "minimum_received": null, "legs": [leg],
    }})
}

#[tokio::test]
async fn an_aster_origin_withdraws_the_part_less_its_fee_and_bridges_it_with_that_fee() {
    let s = aster(ASTER_FEE, u64::MAX).await;
    s.edit(|api| api.refusals = vec![api_error(422, "SLIPPAGE")]);
    closed(s.run().await);
    let arrives = (TEN_USDT - ASTER_FEE).to_string();
    let [prepared] = s.harness.bodies("POST", "/v1/withdrawals/prepare").await.try_into().unwrap();
    assert_eq!(
        prepared,
        json!({"venue": "aster", "amount": arrives, "to": "signer", "chain_id": 56})
    );
    let [submitted] = s.harness.bodies("POST", "/v1/withdrawals").await.try_into().unwrap();
    assert_eq!(submitted["move_id"], MOVE);
    let route = format!("/v1/moves/{MOVE}/bridges");
    let [bridge] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    let wallet = json!({"chain_id": 56, "token": format!("{:#x}", deployments::ASTER.token)});
    assert_eq!(
        (&bridge["amount_in"], &bridge["from_wallet"], &bridge["origin_fee"]),
        (&json!(arrives), &wallet, &json!(ASTER_FEE.to_string()))
    );
    // What the withdrawal put in the wallet stays there, said so.
    assert_eq!(s.closed().unwrap(), closing(TEN_USDT, "left_in_wallet"));
    assert!(s.sent().is_empty());
}

#[tokio::test]
async fn an_aster_part_finer_than_a_millionth_is_withdrawn_in_whole_millionths() {
    // 10.0000123456789 USDT, as what LaMarge's makers leave of a move is: past six decimals.
    let amount = TEN_USDT + 12_345_678_900_000;
    let mut plan = quote(None, Some(amount), 0, None);
    plan["bridge"]["fees"]["origin"] = json!("110000");
    let s = aster_moving(amount, plan, ASTER_FEE, u64::MAX, None).await;
    let out = 9_890_012_000_000_000_000u64;
    s.edit(|api| {
        api.arrival = Some(arrival("arrived", out, ASTER_FEE));
        api.refusals = vec![api_error(422, "SLIPPAGE")];
    });
    closed(s.run().await);
    let [prepared] = s.harness.bodies("POST", "/v1/withdrawals/prepare").await.try_into().unwrap();
    assert_eq!(prepared["amount"], json!(out.to_string()));
    // Signed and sent: the server's "10.000012" reads back as what was asked, fee included.
    let [submitted] = s.harness.bodies("POST", "/v1/withdrawals").await.try_into().unwrap();
    assert_eq!(submitted["move_id"], MOVE);
    let route = format!("/v1/moves/{MOVE}/bridges");
    let [bridge] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    assert_eq!(bridge["amount_in"], json!(out.to_string()));
}

/// What a run resuming the move leaves unallocated of `external` on its Aster path, and why: no
/// bridge from BSC passes these tests (no vector holds one), and its refusal would say
/// `left_in_wallet` instead.
async fn aster_rest(s: &Scenario, external: u64) -> (U256, Option<String>) {
    let session = s.harness.session_with(s.journal.clone()).await;
    let run = MoveRun { session: &session, request: &s.request, sender: None };
    let plan = session.move_plan(&s.request).await.unwrap();
    let mut unplaced = Unplaced { amount: U256::ZERO, reason: None };
    let id = MOVE.parse().unwrap();
    let withdrawn = run.withdrawn(id, &plan, None, U256::from(external), &mut unplaced).await;
    assert!(withdrawn.unwrap().is_ok());
    (unplaced.amount, unplaced.reason)
}

#[tokio::test]
async fn a_whole_aster_balance_whose_makers_payments_rounded_up_is_withdrawn_within_its_limit() {
    // Aster pays each maker's 1.0000003 USDT as 1.000001: it lets go of less than the part the
    // plan counts.
    let (maker, paid) = (10u64.pow(18) + 300_000_000_000, 10u64.pow(18) + 10u64.pow(12));
    for (balance, fills, withdrawable) in [
        // Two fills on a balance in whole millionths: 0.6 µ counted, 2 µ paid.
        (TEN_USDT, vec![maker, maker], TEN_USDT - 2 * paid),
        // One fill on a balance with eight decimals, 10.0000005: Aster shows what is left in whole
        // millionths.
        (TEN_USDT + 500_000_000_000, vec![maker], TEN_USDT - paid),
    ] {
        let share = balance - fills.iter().sum::<u64>();
        let mut plan = quote(None, Some(share), 0, None);
        plan["bridge"]["fees"]["origin"] = json!("110000");
        let s = aster_moving(balance, Value::Null, ASTER_FEE, withdrawable, None).await;
        plan["lamarge"] = aster_makers(&s, &fills).await;
        plan["lamarge_unavailable"] = Value::Null;
        let out = withdrawable - ASTER_FEE;
        s.edit(|api| {
            api.quote = plan;
            api.arrival = Some(arrival("arrived", out, ASTER_FEE));
            api.refusals = vec![api_error(422, "SLIPPAGE")];
        });
        closed(s.run().await);
        let [prepared] =
            s.harness.bodies("POST", "/v1/withdrawals/prepare").await.try_into().unwrap();
        assert_eq!(prepared["amount"], json!(out.to_string()));
        let route = format!("/v1/moves/{MOVE}/bridges");
        let [bridge] = s.harness.bodies("POST", &route).await.try_into().unwrap();
        assert_eq!(
            (&bridge["amount_in"], &bridge["origin_fee"]),
            (&json!(out.to_string()), &json!(ASTER_FEE.to_string()))
        );
        // The bridge refused, what arrived stays in the wallet: unallocated with the rest.
        assert_eq!(s.closed().unwrap(), closing(share, "left_in_wallet"));
        // What Aster kept is refused, never LaMarge's, on any later run as well.
        let rest = U256::from(share - withdrawable);
        assert_eq!(aster_rest(&s, share).await, (rest, Some("withdrawal_refused".into())));
    }
}

#[tokio::test]
async fn a_run_resuming_after_one_that_stopped_before_signing_withdraws_what_aster_lets_go_now() {
    let conflict = |route: &str, message: &str| {
        let error =
            json!({"error": {"code": "STATE_CONFLICT", "message": message, "retryable": false}});
        Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path(route))
            .respond_with(ResponseTemplate::new(409).set_body_json(error))
            .up_to_n_times(1)
            .with_priority(1)
    };
    let s = aster(ASTER_FEE, 9_995_000_000_000_000_000).await;
    // The part is counted, then the withdrawal is refused for now, before anything is signed.
    conflict("/v1/withdrawals/prepare", "an earlier transfer must be resolved first")
        .mount(&s.harness.server)
        .await;
    assert!(s.run().await.is_err());
    // Aster lets go of less meanwhile: the next run signs 9.884998, less than the first one
    // decided, and stops before the server records it.
    let withdrawable = 9_994_998_000_000_000_000u64;
    let chains = json!({"venue": "aster", "chains": [{"chain_id": 56, "name": "BSC",
        "withdrawable": withdrawable.to_string(), "fee": ASTER_FEE.to_string()}]});
    Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/v1/withdrawals/chains"))
        .respond_with(ok(chains))
        .with_priority(1)
        .mount(&s.harness.server)
        .await;
    conflict("/v1/withdrawals", "an earlier transfer is being sent").mount(&s.harness.server).await;
    assert!(s.run().await.is_err());
    let out = withdrawable - ASTER_FEE;
    s.edit(|api| {
        api.arrival = Some(arrival("arrived", out, ASTER_FEE));
        api.refusals = vec![api_error(422, "SLIPPAGE")];
    });
    // Every later run sends that signed withdrawal.
    closed(s.run().await);
    let prepared = s.harness.bodies("POST", "/v1/withdrawals/prepare").await;
    assert_eq!(prepared.last().unwrap()["amount"], json!(out.to_string()));
    assert_eq!(s.count("POST", "/v1/withdrawals").await, 2);
    let route = format!("/v1/moves/{MOVE}/bridges");
    let [bridge] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    assert_eq!(bridge["amount_in"], json!(out.to_string()));
    assert_eq!(s.closed().unwrap(), closing(TEN_USDT, "left_in_wallet"));
    // The whole part stayed counted: what Aster kept is refused, never LaMarge's.
    let rest = U256::from(TEN_USDT - withdrawable);
    assert_eq!(aster_rest(&s, TEN_USDT).await, (rest, Some("withdrawal_refused".into())));
}

#[tokio::test]
async fn asters_fee_above_the_plan_or_a_short_limit_withdraws_nothing() {
    for (fee, withdrawable, reason) in [
        (ASTER_FEE + 10u64.pow(16), u64::MAX, "slippage"),
        (TEN_USDT, u64::MAX, "below_minimum"),
        // 9.9 USDT withdrawable, 9.79 less the fee: short of the 9.8 floor.
        (ASTER_FEE, TEN_USDT / 100 * 99, "withdrawal_refused"),
    ] {
        let s = aster(fee, withdrawable).await;
        closed(s.run().await);
        assert_eq!(s.closed().unwrap(), closing(TEN_USDT, reason), "{reason}");
        assert_eq!(s.count("POST", "/v1/withdrawals/prepare").await, 0, "{reason}");
        assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0, "{reason}");
    }
}

#[tokio::test]
async fn an_aster_origin_with_no_bridge_priced_withdraws_nothing() {
    let plan = quote(None, None, TEN_USDT, Some("provider_unavailable"));
    let s = aster_planned(plan, ASTER_FEE, u64::MAX, None).await;
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(TEN_USDT, "provider_unavailable"));
    assert_eq!(s.count("GET", "/v1/withdrawals/chains").await, 0);
    assert_eq!(s.count("POST", "/v1/withdrawals/prepare").await, 0);
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0);
}

#[tokio::test]
async fn an_aster_bridge_waits_for_its_withdrawals_own_arrival() {
    let mut s = aster(ASTER_FEE, u64::MAX).await;
    s.request = s.request.clone().arrival_timeout(Duration::from_millis(50));
    s.edit(|api| api.arrival = Some(arrival("waiting", TEN_USDT - ASTER_FEE, ASTER_FEE)));
    assert_eq!(waiting(s.run().await), MoveWait::Withdrawal);
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0);
    s.edit(|api| api.arrival = Some(arrival("unseen", TEN_USDT - ASTER_FEE, ASTER_FEE)));
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(TEN_USDT, "arrival_unseen"));
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0);
}

#[tokio::test]
async fn an_aster_origin_without_bnb_withdraws_nothing() {
    let plan = quote(None, None, TEN_USDT, Some("gas_short"));
    let s = aster_planned(plan, ASTER_FEE, u64::MAX, None).await;
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(TEN_USDT, "gas_short"));
    assert_eq!(s.count("POST", "/v1/withdrawals/prepare").await, 0);
    let mut plan = quote(None, Some(TEN_USDT), 0, None);
    plan["bridge"]["fees"]["origin"] = json!("110000");
    let refused = Some(vec![withdrawal_refused("gas_short")]);
    let s = aster_planned(plan, ASTER_FEE, u64::MAX, refused).await;
    closed(s.run().await);
    assert_eq!(s.closed().unwrap(), closing(TEN_USDT, "gas_short"));
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 0);
}

#[tokio::test]
async fn another_stores_aster_withdrawal_is_followed() {
    let mut plan = quote(None, Some(TEN_USDT), 0, None);
    plan["bridge"]["fees"]["origin"] = json!("110000");
    let s = aster_planned(plan, ASTER_FEE, u64::MAX, None).await;
    let (other, other_fee) = (TEN_USDT - 2 * ASTER_FEE, ASTER_FEE);
    s.edit(|api| {
        api.withdrawn = true;
        api.arrival = Some(arrival("arrived", other, other_fee));
        api.refusals = vec![api_error(422, "SLIPPAGE")];
    });
    closed(s.run().await);
    let [bridge] =
        s.harness.bodies("POST", &format!("/v1/moves/{MOVE}/bridges")).await.try_into().unwrap();
    assert_eq!(
        (&bridge["amount_in"], &bridge["origin_fee"]),
        (&json!(other.to_string()), &json!(other_fee.to_string()))
    );
    assert_eq!(s.count("POST", "/v1/withdrawals/prepare").await, 0);
    assert_eq!(s.count("POST", "/v1/withdrawals").await, 0);
}

#[tokio::test]
async fn an_aster_withdrawal_recorded_meanwhile_is_only_followed() {
    let mut plan = quote(None, Some(TEN_USDT), 0, None);
    plan["bridge"]["fees"]["origin"] = json!("110000");
    let answers =
        vec![withdrawal_refused("withdrawal_recorded"), api_error(400, "WITHDRAWAL_EXPIRED")];
    let s = aster_planned(plan, ASTER_FEE, u64::MAX, Some(answers)).await;
    let waiting = arrival("waiting", TEN_USDT - ASTER_FEE, ASTER_FEE);
    s.edit(|api| {
        api.arrivals_before = vec![waiting; 5];
        api.refusals = vec![api_error(422, "SLIPPAGE")];
    });
    closed(s.run().await);
    assert_eq!(s.count("POST", "/v1/withdrawals").await, 1);
    assert_eq!(s.count("POST", &format!("/v1/moves/{MOVE}/bridges")).await, 1);
}

#[tokio::test]
async fn funds_a_venue_withdrawal_brings_are_never_deposited_unseen() {
    let ends = (json!({"venue": "gmx"}), json!({"venue": "hyperliquid"}));
    let quote = quote(None, Some(HUNDRED), 0, None);
    let s =
        Scenario::new(ends, (HUNDRED, 90_000_000), quote, "arbitrum_to_hyperliquid", None).await;
    s.edit(|api| api.unread = true);
    assert_eq!(waiting(s.run().await), MoveWait::Withdrawal);
    let [transfer_out] = s.sent().try_into().unwrap();
    assert_eq!(transfer_out.to, gmx::TRANSFER_ROUTER);
    s.edit(|api| api.unread = false);
    closed(s.run().await);
    assert_eq!(s.sent().len(), 2);
}

#[tokio::test]
async fn a_lighter_origin_signs_one_transfer_to_relays_account() {
    let ends = (json!({"venue": "lighter"}), json!({"venue": "hyperliquid"}));
    let mut plan = quote(None, Some(HUNDRED + 1_000_000), 0, None);
    plan["bridge"]["fees"]["origin"] = json!("1000000");
    let amounts = (HUNDRED + 1_000_000, 90_000_000);
    let s = Scenario::new(ends, amounts, plan, "lighter_to_hyperliquid", None).await;
    let me = s.harness.address();
    s.harness
        .mount("GET", "/v1/balances", vec![ok(json!([balance("lighter", me, Some("3"))]))])
        .await;
    s.harness.lighter_owner(3, me).await;
    closed(s.run().await);
    let route = format!("/v1/moves/{MOVE}/bridges");
    let [created] = s.harness.bodies("POST", &route).await.try_into().unwrap();
    assert_eq!(
        created,
        json!({"client_bridge_id": format!("{MOVE}.b"), "amount_in": HUNDRED.to_string(),
            "origin_fee": "1000000"})
    );
    let bridge = s.bridges()[0].clone();
    let signed = s
        .harness
        .bodies("POST", &format!("/v1/bridges/{}/signatures", bridge["id"].as_str().unwrap()))
        .await;
    assert_eq!(signed.len(), 1);
    let message = bridge["lighter"]["message"].as_str().unwrap();
    let digest = alloy_primitives::eip191_hash_message(message.as_bytes());
    let signature: alloy_primitives::Signature =
        signed[0]["l1_signature"].as_str().unwrap().parse().unwrap();
    assert_eq!(signature.recover_address_from_prehash(&digest).unwrap(), me);
    assert!(message.contains("to: 0x00000000000b2799 (route 0x0000000000000000)"), "{message}");
    let order = bridge["order"]["id"].as_str().unwrap().trim_start_matches("0x").to_owned();
    assert!(message.contains(&format!("memo: {order}")), "{message}");
    assert_eq!(s.closed().unwrap(), json!({"unallocated": "0"}));
    assert_eq!(s.harness.flow_signatures(), 1);
    // A message other than the transfer rebuilt from the part's own terms is never signed.
    let ends = (json!({"venue": "lighter"}), json!({"venue": "hyperliquid"}));
    let mut plan = quote(None, Some(HUNDRED + 1_000_000), 0, None);
    plan["bridge"]["fees"]["origin"] = json!("0");
    let other = Scenario::new(ends, amounts, plan, "lighter_to_hyperliquid", None).await;
    other
        .harness
        .mount(
            "GET",
            "/v1/balances",
            vec![ok(json!([balance("lighter", other.harness.address(), Some("3"))]))],
        )
        .await;
    other.harness.lighter_owner(3, other.harness.address()).await;
    // The leg carries 101 USDC against Relay's order of 100: the order is refused before any
    // message.
    assert!(other.run().await.is_err());
    assert_eq!(other.harness.flow_signatures(), 0);
}

#[tokio::test]
async fn candidates_that_dont_read_leave_the_quote_and_its_plan_whole() {
    let mut answer = quote(None, Some(HUNDRED), 0, None);
    answer["candidates"] = json!([{"lamarge": "yes", "steps": [{"kind": 7}]}]);
    let read: crate::model::MoveQuote = serde_json::from_value(answer.clone()).unwrap();
    assert_eq!((read.candidates, read.bridge.is_some()), (None, true));
    let s = Scenario::hypercore(answer).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    let plan = session.move_plan(&s.request).await.unwrap();
    assert_eq!((&plan.candidates, &plan.provider), (&None, &Some(BridgeProvider::Relay)));
    let mut stored = serde_json::to_value(&plan).unwrap();
    stored["candidates"] = json!({"from": "a later version"});
    let stored: MovePlan = serde_json::from_value(stored).unwrap();
    assert_eq!(stored.candidates, None);
}

#[test]
fn a_take_reads_its_gain_and_a_step_from_a_server_before_none() {
    let step = |gain: Option<&str>| {
        let mut step = json!({"kind": "take", "from": {"venue": "polymarket"},
            "to": {"venue": "aster"}, "provider": null, "fee": "0", "eta_seconds": 60});
        if let Some(gain) = gain {
            step["gain"] = json!(gain);
        }
        serde_json::from_value::<crate::model::MoveStep>(step).unwrap().gain
    };
    assert_eq!(step(Some("649491")), Some(crate::types::Amount::from(649_491u64)));
    assert_eq!(step(None), None);
}

/// A move LaMarge fills whole from Lighter to Aster through `via`, its first take's fill edited by
/// `first`; `grouped` is its route's state, none when LaMarge refuses to group it.
async fn through(via: &str, grouped: Option<&str>, first: impl FnOnce(&mut Value)) -> Scenario {
    let hundred = HUNDRED.to_string();
    let leg = |from: &str, to: &str| {
        json!({"from": from, "to": to, "amount_in": hundred, "amount_out": hundred, "parts": 1,
               "taker_fee": "0", "taker_fee_bps": 0})
    };
    let part = json!({"budget": hundred, "eta_seconds": 60, "route": {
        "from": "lighter", "to": "aster", "amount_in": hundred, "amount_out": hundred,
        "capped": false, "destination": "venue", "minimum_received": null,
        "legs": [leg("lighter", via), leg(via, "aster")],
    }});
    let ends = (json!({"venue": "lighter"}), json!({"venue": "aster"}));
    let amounts = (HUNDRED, 90_000_000);
    let plan = quote(Some(part), None, 0, None);
    let s = Scenario::new(ends, amounts, plan, "hyperliquid_to_arbitrum", None).await;
    let mut paid = route::tests::settled(TAKES[0], TAKES[0], ("lighter", via), &hundred, "escrow");
    first(&mut paid);
    let onward = route::tests::settled(TAKES[1], TAKES[1], (via, "aster"), &hundred, "venue");
    for (take, fill) in TAKES.into_iter().zip([paid.clone(), onward]) {
        let mut preparation = fixture("take_preparation");
        preparation["to_sign"] = json!([]);
        preparation["take"]["id"] = json!(take);
        preparation["take"]["fills"] = json!([fill]);
        let preparation = Mutex::new(preparation);
        Mock::given(wiremock::matchers::path(format!("/v1/takes/{take}")))
            .respond_with(move |request: &Request| {
                let mut preparation = preparation.lock().unwrap();
                if request.method.as_str() == "DELETE" {
                    preparation["take"]["fills"][0]["state"] = json!("EXPIRED");
                    preparation["take"]["fills"][0]["maker_leg"] = json!("ABANDONED");
                    return ResponseTemplate::new(204);
                }
                ok(preparation.clone())
            })
            .mount(&s.harness.server)
            .await;
    }
    let me = s.harness.address();
    let chain = |venue: &str| deployments::chain(&venue.parse().unwrap()).unwrap().id;
    let mut intent = route::tests::intent(&json!({
        "id": T1, "client_take_id": format!("transfer:{T1}"), "from": "lighter", "to": via,
        "from_chain_id": chain("lighter"), "to_chain_id": chain(via), "take_id": TAKES[0],
        "take_final": true, "continuable": "0",
    }));
    let second = route::tests::intent(&json!({
        "id": T2, "client_transfer_id": format!("grouped:{T1}"),
        "client_take_id": format!("transfer:{T2}"), "from": via, "to": "aster",
        "from_chain_id": chain(via), "to_chain_id": chain("aster"), "take_id": TAKES[1],
        "amount_in": hundred, "min_out": "90000000", "payer": me, "recipient": me,
        "previous_transfer_id": T1,
    }));
    s.harness.mount("GET", &format!("/v1/transfers/{T2}"), vec![ok(second)]).await;
    if let Some(state) = grouped {
        intent["grouped"] = json!({"state": state, "second_transfer_id": T2,
            "first_take_id": TAKES[0], "second_take_id": TAKES[1], "commit_by": time(40)});
    }
    let refused = ResponseTemplate::new(409).set_body_json(json!({"error": {
        "code": "STATE_CONFLICT", "message": "m", "reason": "grouped_unavailable",
        "retryable": false,
    }}));
    s.harness.mount("POST", &format!("/v1/transfers/{T1}/grouped"), vec![refused]).await;
    let history = json!({"data": [], "has_more": false, "next_cursor": null});
    s.harness.mount("GET", "/v1/transfers", vec![ok(history)]).await;
    let intent = Arc::new(Mutex::new(intent));
    let created = Arc::clone(&intent);
    Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/transfers"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let mut row = created.lock().unwrap();
            for (field, value) in body.as_object().unwrap() {
                row[field] = value.clone();
            }
            row["then"]["chain_id"] = json!(deployments::ASTER.id);
            ok(row.clone())
        })
        .mount(&s.harness.server)
        .await;
    Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(format!("/v1/transfers/{T1}")))
        .respond_with(move |_: &Request| ok(intent.lock().unwrap().clone()))
        .mount(&s.harness.server)
        .await;
    s.edit(|api| api.transfers = vec![json!({"id": T1, "final": true})]);
    s
}

/// The fill reserved, nothing signed.
fn reserved(fill: &mut Value) {
    fill["state"] = json!("RESERVED");
    fill["payment_leg"] = json!("NONE");
    fill["maker_leg"] = json!("NONE");
    fill["transactions"] = json!([]);
    for field in
        ["signed_at", "maker_claimed_at", "maker_destination", "delivery_hash", "payment_locked_at"]
    {
        fill[field] = Value::Null;
    }
}

/// The unallocated amount the move closed with.
fn unallocated(s: &Scenario) -> Value {
    s.closed().unwrap()["unallocated"].clone()
}

#[tokio::test]
async fn a_route_from_lighter_through_gmx_is_signed_at_once_and_needs_no_sender() {
    let s = through("gmx", Some("closed"), |_| ()).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    closed(session.move_funds(&s.request).await);
    closed(session.move_funds(&s.request).await);
    let posted = s.harness.bodies("POST", "/v1/transfers").await;
    assert!(posted.iter().all(|body| body.get("previous_transfer_id").is_none()), "{posted:?}");
    assert_eq!(unallocated(&s), "0");
}

#[tokio::test]
async fn through_gmx_a_route_lamarge_cannot_group_releases_its_take_and_ends_unpaid() {
    let s = through("gmx", None, reserved).await;
    closed(s.run().await);
    assert_eq!(s.count("POST", &format!("/v1/transfers/{T1}/grouped")).await, 1);
    assert_eq!(s.count("DELETE", &format!("/v1/takes/{}", TAKES[0])).await, 1);
    assert!(s.sent().is_empty(), "never the payer's own transferOut");
    assert_eq!(s.harness.flow_signatures(), 0);
    assert_eq!(unallocated(&s), HUNDRED.to_string());
}

#[tokio::test]
async fn a_route_lamarge_cannot_group_goes_leg_by_leg_through_hyperliquid_or_once_signed_alone() {
    for via in ["hyperliquid", "gmx"] {
        let s = through(via, None, |_| ()).await;
        // Its first take was paid: nothing is left to do but follow it, on both runs.
        closed(s.run().await);
        closed(s.run().await);
        assert_eq!(s.count("POST", &format!("/v1/transfers/{T1}/grouped")).await, 1, "{via}");
        assert_eq!(s.count("DELETE", &format!("/v1/takes/{}", TAKES[0])).await, 0, "{via}");
        assert_eq!(unallocated(&s), "0", "{via}");
    }
}

#[tokio::test]
async fn a_move_already_running_leg_by_leg_goes_on_so() {
    let s = through("gmx", None, |_| ()).await;
    let session = s.harness.session_with(s.journal.clone()).await;
    let pointer = TransferPointer { intent: T1.parse().unwrap() };
    let key = session.record_key(&format!("transfer:{MOVE}.t"));
    records::save(&s.journal, &key, &pointer, false).await.unwrap();
    closed(s.run().await);
    assert_eq!(s.count("POST", &format!("/v1/transfers/{T1}/grouped")).await, 0);
    assert_eq!(unallocated(&s), "0");
}

#[tokio::test]
async fn a_route_signed_at_once_whose_first_take_was_never_paid_frees_its_share() {
    let s = through("gmx", Some("closed"), |fill| {
        reserved(fill);
        fill["state"] = json!("EXPIRED");
        fill["maker_leg"] = json!("ABANDONED");
        fill["signed_at"] = json!(time(-60));
    })
    .await;
    closed(s.run().await);
    assert_eq!(unallocated(&s), HUNDRED.to_string());
}
