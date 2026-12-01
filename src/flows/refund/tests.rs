use std::sync::Mutex;

use alloy_sol_types::SolValue;
use serde_json::{Value, json};
use wiremock::ResponseTemplate;

use super::*;
use crate::{
    ChainCallFuture,
    error::{VerificationError, VerificationKind},
    testing::{
        FILL, NOW, OTHER, at,
        fixtures::{ESCROW_HL, fill, model},
        harness::*,
        time,
    },
};

const PREPARE: &str = "/v1/fills/0192f0a1-b2c3-7d4e-8f90-a1b2c3d4e5f6/refund/prepare";
const SUBMIT: &str = "/v1/fills/0192f0a1-b2c3-7d4e-8f90-a1b2c3d4e5f6/refund";

/// The escrow's answers: the payment lock in `state` and the consent's digest, every call
/// recorded; or no answer at all.
struct Escrow {
    state: Option<u8>,
    fill: Fill,
    calls: Mutex<Vec<(u64, Address, BlockTag)>>,
}

impl Escrow {
    fn new(fill: &Fill, state: Option<u8>) -> Self {
        Self { state, fill: fill.clone(), calls: Mutex::default() }
    }
}

impl ChainReader for Escrow {
    fn call(&self, call: ChainCall) -> ChainCallFuture<'_> {
        self.calls.lock().unwrap().push((call.chain_id, call.to, call.block));
        let answer: Result<Vec<u8>, crate::HostError> =
            self.state.ok_or_else(|| "no RPC for this chain".into()).map(|state| {
                if call.data[..4] == escrow::locksCall::SELECTOR {
                    let refund_at = u64::try_from(self.fill.t2.timestamp()).unwrap();
                    let lock = (
                        self.fill.amount_in.get(),
                        self.fill.hashlock,
                        self.fill.maker_recipient,
                        refund_at,
                        U256::from(state),
                        0u32,
                    );
                    lock.abi_encode_params()
                } else {
                    vec![0xdd; 32]
                }
            });
        Box::pin(async move { answer })
    }
}

/// A maker's fill abandoned inside Lighter, its payment locked on Hyperliquid's escrow, the
/// harness's signer its beneficiary.
fn abandoned(harness: &Harness) -> Value {
    let mut payment = fill("hyperliquid", "lighter", "1000000", "1000000");
    let patch = json!({
        "role": "maker", "maker_leg": "ABANDONED", "payment_leg": "LOCKED",
        "maker_recipient": harness.address(), "maker_owner": harness.address(), "payer": OTHER,
        "deliver_by": time(0), "delivery_hash": null,
    });
    payment.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
    payment
}

fn consent(harness: &Harness, escrow: &str) -> Value {
    let deadline = NOW + 600;
    let payment: Fill = model(&abandoned(harness));
    json!({
        "deadline": deadline,
        "to_sign": [{
            "kind": "refund_payment", "fill_id": FILL, "signer": harness.address(),
            "typed_data": {
                "types": {
                    "EIP712Domain": [
                        {"name": "name", "type": "string"}, {"name": "version", "type": "string"},
                        {"name": "chainId", "type": "uint256"},
                        {"name": "verifyingContract", "type": "address"},
                    ],
                    "RefundPayment": [
                        {"name": "payer", "type": "address"}, {"name": "swapId", "type": "bytes32"},
                        {"name": "deadline", "type": "uint256"},
                    ],
                },
                "primaryType": "RefundPayment",
                "domain": {"name": "LaMarge", "version": "1", "chainId": 999, "verifyingContract": escrow},
                "message": {"payer": OTHER, "swapId": payment.swap_id, "deadline": deadline.to_string()},
            },
        }],
    })
}

async fn refunder(escrow: &str) -> (Harness, Session) {
    let harness = Harness::new().await;
    let session = harness.session().await;
    harness.mount("POST", PREPARE, vec![ok(consent(&harness, escrow))]).await;
    harness.mount("POST", SUBMIT, vec![ResponseTemplate::new(204)]).await;
    (harness, session)
}

fn refused(error: &Error) -> VerificationError {
    match error {
        Error::Verification(error) => *error,
        other => panic!("not a verification failure: {other:?}"),
    }
}

/// "a refund is signed only once the escrow its consent names confirms the payment lock".
#[tokio::test]
async fn a_refund_is_signed_only_once_its_escrow_confirms_the_lock() {
    let (harness, session) = refunder(ESCROW_HL).await;
    let payment: Fill = model(&abandoned(&harness));
    let unread = session.refund_payment(&payment, &Escrow::new(&payment, None)).await.unwrap_err();
    assert!(matches!(unread, Error::Transport(_)), "{unread:?}");
    let claimed =
        session.refund_payment(&payment, &Escrow::new(&payment, Some(2))).await.unwrap_err();
    assert_eq!(refused(&claimed), changed(details::PAYMENT_LOCK));
    let mut delivered = payment.clone();
    delivered.delivery_hash = Some("1234".to_owned());
    let error =
        session.refund_payment(&delivered, &Escrow::new(&payment, Some(1))).await.unwrap_err();
    assert_eq!(refused(&error), changed(details::DELIVERY_HASH));
    let mut escrowed = payment.clone();
    escrowed.to_venue = VenueId::Polymarket;
    escrowed.deliver_by = None;
    let error =
        session.refund_payment(&escrowed, &Escrow::new(&payment, Some(1))).await.unwrap_err();
    assert_eq!(refused(&error), changed(details::REFUNDABLE));
    assert_eq!(harness.flow_signatures(), 0);
    assert!(harness.requests("POST", SUBMIT).await.is_empty());

    let escrow = Escrow::new(&payment, Some(1));
    session.refund_payment(&payment, &escrow).await.unwrap();
    assert_eq!(harness.flow_signatures(), 1);
    let pinned: Address = ESCROW_HL.parse().unwrap();
    let calls = escrow.calls.lock().unwrap().clone();
    // Read before and after signing: the lock at finality, the digest at the head.
    assert_eq!(calls.len(), 4);
    assert!(calls.iter().all(|(chain, to, _)| (*chain, *to) == (999, pinned)));
    assert_eq!(calls[0].2, BlockTag::Finalized);
    assert_eq!(calls[1].2, BlockTag::Latest);
    let submitted = harness.bodies("POST", SUBMIT).await;
    assert_eq!(submitted.len(), 1);
    assert_eq!(submitted[0]["deadline"], json!(NOW + 600));
    assert!(submitted[0]["signature"].as_str().is_some());
}

#[tokio::test]
async fn a_consent_naming_an_unpinned_escrow_signs_nothing() {
    let (harness, session) = refunder(&format!("{OTHER:#x}")).await;
    let payment: Fill = model(&abandoned(&harness));
    let error =
        session.refund_payment(&payment, &Escrow::new(&payment, Some(1))).await.unwrap_err();
    assert_eq!(refused(&error).kind, VerificationKind::Deployment);
    assert_eq!(harness.flow_signatures(), 0);
}

/// "an escrow destination is never refunded by consent, and the escrow read is pinned".
#[tokio::test]
async fn an_escrow_destination_is_never_refunded_by_consent_and_the_read_is_pinned() {
    let harness = Harness::bare().await;
    let payment: Fill = model(&abandoned(&harness));
    let escrow: Address = ESCROW_HL.parse().unwrap();
    let reader = Escrow::new(&payment, Some(1));
    let deadline = u64::try_from(at(600).timestamp()).unwrap();
    check_escrow_locks(&payment, deadline, &reader, escrow).await.unwrap();
    let mut escrowed = payment.clone();
    escrowed.deliver_by = None;
    let error = check_escrow_locks(&escrowed, deadline, &reader, escrow).await.unwrap_err();
    assert_eq!(refused(&error), unsupported(details::DELIVER_BY));
    let error = check_escrow_locks(&payment, deadline, &reader, OTHER).await.unwrap_err();
    assert_eq!(refused(&error), details::deployment(details::ESCROW));
    let mut settled = payment.clone();
    settled.from_venue = VenueId::Lighter;
    let error = check_escrow_locks(&settled, deadline, &reader, escrow).await.unwrap_err();
    assert_eq!(refused(&error), details::deployment(details::ESCROW));
}
