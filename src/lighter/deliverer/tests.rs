use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use alloy_signer_local::PrivateKeySigner;
use serde_json::json;

use super::*;
use crate::{
    delivery::testing::{Clock, Fills, Received, Venue, due},
    store::{Journal, MemoryStore},
};

/// Lighter's Go vectors (`tests/vectors/lighter.json`): their first transfer.
const VECTORS: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/lighter.json"));
/// The fill whose memo is the vector's: bytes 0 to 15, then zeros.
const FILL: &str = "00010203-0405-0607-0809-0a0b0c0d0e0f";

fn vector() -> Value {
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    vectors["transfers"][0].clone()
}

/// Signs as Lighter's signer would, the vector's transfer whatever it is asked; `message`
/// replaces the owner message it returns, `hash` its hash.
struct Signs {
    message: Option<String>,
    hash: Option<String>,
}

impl LighterSigner for Signs {
    fn auth_token(&self) -> LighterSignerFuture<'_, String> {
        Box::pin(async { Ok("token:1".to_owned()) })
    }

    fn sign_transfer(
        &self,
        params: LighterTransferParams,
    ) -> LighterSignerFuture<'_, SignedLighterTransfer> {
        let case = vector();
        let memo = hex::decode(case["memo"].as_str().unwrap()).unwrap();
        let info = json!({
            "FromAccountIndex": params.account_index, "ApiKeyIndex": params.api_key_index,
            "ToAccountIndex": params.to_account_index, "AssetIndex": params.asset_id,
            "FromRouteType": 0, "ToRouteType": 0, "Amount": params.usdc_amount,
            "USDCFee": params.fee, "Memo": memo, "ExpiredAt": case["expired_at"],
            "Nonce": params.nonce, "Sig": "c2ln",
        });
        let message =
            self.message.clone().unwrap_or_else(|| case["l1_body"].as_str().unwrap().to_owned());
        let signed = SignedLighterTransfer::new(
            12,
            info.to_string(),
            self.hash.clone().unwrap_or_else(|| case["hash"].as_str().unwrap().to_owned()),
            Some(message),
        );
        Box::pin(async move { Ok(signed) })
    }
}

/// Lighter's API: the fee and nonce of the vector, a transaction unknown until sent, then
/// executed.
fn lighter() -> Arc<Venue> {
    let sent = Arc::new(AtomicBool::new(false));
    Venue::new(move |request: &Received| {
        let path = request.url.split('?').next().unwrap_or_default();
        Ok(match path.rsplit('/').next().unwrap_or_default() {
            "transferFeeInfo" => (200, json!({"code": 200, "transfer_fee_usdc": 0})),
            "nextNonce" => (200, json!({"code": 200, "nonce": 7})),
            "tx" if sent.load(Ordering::SeqCst) => (200, json!({"code": 200, "status": 2})),
            "tx" => (404, json!({"code": 21_500, "message": "transaction not found"})),
            "sendTx" => {
                sent.store(true, Ordering::SeqCst);
                (200, json!({"code": 200, "tx_hash": vector()["hash"]}))
            }
            _ => (500, json!({})),
        })
    })
}

fn deliverer(
    venue: &Arc<Venue>,
    owner: &PrivateKeySigner,
    message: Option<String>,
    clock: &Clock,
) -> LighterDeliverer {
    signing(venue, owner, Signs { message, hash: None }, clock)
}

fn signing(
    venue: &Arc<Venue>,
    owner: &PrivateKeySigner,
    signs: Signs,
    clock: &Clock,
) -> LighterDeliverer {
    let config = LighterConfig::new(731_033, 4).api("http://lighter.test");
    let lighter = LighterVenue::new(config, signs, owner.clone(), Arc::clone(venue));
    VenueDeliverer::new(lighter, Journal::new(MemoryStore::new())).clock(clock.reader())
}

#[tokio::test]
async fn a_transfer_is_signed_checked_sent_once_and_reported() {
    let venue = lighter();
    let owner = PrivateKeySigner::random();
    let clock = Clock::new();
    let fills = Fills::new(vec![due("lighter", FILL, "2000000", "42", clock.now())]);
    let mut bot = deliverer(&venue, &owner, None, &clock);
    bot.run(&fills).await.unwrap();
    let hash = vector()["hash"].as_str().unwrap().to_owned();
    assert_eq!(
        fills.reported(),
        [(FILL.parse::<uuid::Uuid>().map(FillId::new).unwrap(), hash.clone())]
    );
    let deliveries = bot.deliveries().await.unwrap();
    let delivery = &deliveries[FILL];
    assert_eq!(delivery.outcome, Some(DeliveryOutcome::Reported));
    assert_eq!((delivery.nonce, delivery.to, delivery.tx_hash.as_str()), (7, 42, hash.as_str()));
    // The owner signed the vector's message, carried in the bytes sent.
    let sent = venue.at("/sendTx");
    assert_eq!(sent.len(), 1);
    let body = sent[0].body.clone().unwrap();
    let form = Url::parse(&format!("http://form.test/?{body}")).unwrap();
    let tx_info = form.query_pairs().find(|(name, _)| name == "tx_info").unwrap().1.into_owned();
    let info: Value = serde_json::from_str(&tx_info).unwrap();
    let signature: alloy_primitives::Signature = info["L1Sig"].as_str().unwrap().parse().unwrap();
    let message = vector()["l1_body"].as_str().unwrap().to_owned();
    assert_eq!(signature.recover_address_from_msg(message.as_bytes()).unwrap(), owner.address());
    bot.run(&fills).await.unwrap();
    assert_eq!(venue.at("/sendTx").len(), 1);
}

#[tokio::test]
async fn an_owner_message_unlike_the_transfer_signs_and_sends_nothing() {
    let venue = lighter();
    let owner = PrivateKeySigner::random();
    let clock = Clock::new();
    let fills = Fills::new(vec![due("lighter", FILL, "2000000", "42", clock.now())]);
    let other = Some("Transfer\n\nnonce: 0x0000000000000008".to_owned());
    let error = deliverer(&venue, &owner, other, &clock).run(&fills).await.unwrap_err();
    assert!(matches!(error, DeliveryError::Venue(_)), "{error:?}");
    assert!(venue.at("/sendTx").is_empty());
    // Another amount than the fill's is another transfer.
    let fills = Fills::new(vec![due("lighter", FILL, "2000001", "42", clock.now())]);
    let mut bot = deliverer(&venue, &owner, None, &clock);
    assert!(bot.run(&fills).await.is_err());
    assert!(venue.at("/sendTx").is_empty());
    assert!(bot.deliveries().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_fee_above_max_fee_signs_nothing() {
    let venue = Venue::new(|_: &Received| {
        Ok((200, json!({"code": 200, "transfer_fee_usdc": 1_000, "nonce": 7})))
    });
    let owner = PrivateKeySigner::random();
    let clock = Clock::new();
    let fills = Fills::new(vec![due("lighter", FILL, "2000000", "42", clock.now())]);
    let error = deliverer(&venue, &owner, None, &clock).run(&fills).await.unwrap_err();
    assert!(error.to_string().contains("above max_fee"), "{error}");
}

#[tokio::test]
async fn a_hash_other_than_the_signed_transfers_sends_nothing() {
    let venue = lighter();
    let owner = PrivateKeySigner::random();
    let clock = Clock::new();
    let fills = Fills::new(vec![due("lighter", FILL, "2000000", "42", clock.now())]);
    let signs = Signs { message: None, hash: Some("ab".repeat(40)) };
    let mut bot = signing(&venue, &owner, signs, &clock);
    assert!(matches!(bot.run(&fills).await, Err(DeliveryError::Venue(_))));
    assert!(venue.at("/sendTx").is_empty());
    assert!(bot.deliveries().await.unwrap().is_empty());
}
