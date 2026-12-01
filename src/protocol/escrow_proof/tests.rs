use alloy_primitives::address;
use serde_json::json;

use super::*;
use crate::{error::VerificationKind, testing::sample};

/// "retired v5 deployments remain provable but cannot receive new funding".
#[test]
fn retired_deployments_remain_provable_but_are_never_pinned() {
    for retired in RETIRED_V5_DEPLOYMENTS {
        assert!(ESCROW_PROOF_DEPLOYMENTS.contains(&retired));
        assert!(deployments::escrow_environment(retired.chain_id, retired.address).is_none());
    }
    for active in deployments::ESCROWS {
        let proof = ProofDeployment {
            chain_id: active.chain_id,
            address: active.address,
            environment: Some(active.environment),
        };
        assert!(ESCROW_PROOF_DEPLOYMENTS.contains(&proof));
    }
}

#[test]
fn a_proof_under_a_retired_or_active_escrow_names_its_deployment() {
    let retired = address!("ea5ba9e1c0f5dde572bc08f3af6a3e8b9db73734");
    let cases = [
        ("quote_set", VenueId::Hyperliquid, RETIRED_V5_DEPLOYMENTS[1]),
        ("fund_offer", VenueId::Polymarket, RETIRED_V5_DEPLOYMENTS[2]),
        ("pay_take", VenueId::Hyperliquid, RETIRED_V5_DEPLOYMENTS[1]),
    ];
    for (name, venue, proof) in cases {
        let typed = sample(name);
        let active = check_escrow_proof_typed(&typed, &venue).unwrap();
        assert_eq!(active.environment, Some(EscrowEnvironment::Production), "{name}");
        let mut old = typed.clone();
        old["domain"]["verifyingContract"] = json!(retired);
        assert_eq!(check_escrow_proof_typed(&old, &venue), Ok(proof), "{name}");
        // Another chain's venue, or an unpinned proxy, proves nothing.
        assert_eq!(
            check_escrow_proof_typed(&old, &VenueId::Gmx).unwrap_err().kind,
            VerificationKind::Deployment
        );
        old["domain"]["verifyingContract"] = json!("0x5000000000000000000000000000000000000001");
        assert_eq!(check_escrow_proof_typed(&old, &venue), Err(deployment(details::ESCROW)));
    }
}

#[test]
fn only_signed_agreements_are_proofs() {
    for name in ["permit", "close_orders", "send_asset_withdrawal"] {
        assert_eq!(
            check_escrow_proof_typed(&sample(name), &VenueId::Hyperliquid),
            Err(differs(details::PRIMARY_TYPE)),
            "{name}"
        );
    }
    let mut extra = sample("quote_set");
    extra["message"]["extra"] = json!(1);
    assert!(check_escrow_proof_typed(&extra, &VenueId::Hyperliquid).is_err());
}
