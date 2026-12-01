use alloy_primitives::{U256, address};
use serde_json::{Value, json};

use super::*;
use crate::{
    error::VerificationKind,
    model::SignRequestKind,
    protocol::{
        aster::{self, Transfer},
        check_setup_kind,
        checks::LighterOwners,
    },
    testing::{FILL, MAKER, NOW, OTHER, OWNER, at, edited, fixtures, sample, time},
    types::{FillId, SetupStepKind},
};

const PINS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/pins.json"));

fn pins() -> Value {
    serde_json::from_str(PINS).unwrap()
}

fn address_of(value: &Value) -> Address {
    value.as_str().unwrap().parse().unwrap()
}

fn venue(name: &str) -> VenueId {
    name.parse().unwrap()
}

/// `pins.json` holds the TypeScript SDK's `RELAY`, `VENUE_DEPOSITS` and `ACCOUNT_MINIMUMS`.
#[test]
fn relay_tables_equal_the_typescript_pins() {
    let relay = &pins()["relay"];
    assert_eq!(RELAY.depository, address_of(&relay["depository"]));
    assert_eq!(RELAY.hyperliquid_depository, address_of(&relay["hyperliquid_depository"]));
    assert_eq!(RELAY.router, address_of(&relay["router"]));
    assert_eq!(RELAY.solver, address_of(&relay["solver"]));
    assert_eq!(RELAY.solver_chain_id, relay["solver_chain_id"].as_str().unwrap());
    let deposits = &relay["venue_deposits"];
    assert_eq!(VENUE_DEPOSITS.gmx, address_of(&deposits["gmx"]));
    assert_eq!(VENUE_DEPOSITS.gmx_vault, address_of(&deposits["gmx_vault"]));
    assert_eq!(VENUE_DEPOSITS.relay_credit, address_of(&deposits["relay_credit"]));
    let minimums = relay["account_minimums"].as_object().unwrap();
    assert_eq!(minimums.len(), relay::ACCOUNT_MINIMUMS.len());
    for (venue, minimum) in &relay::ACCOUNT_MINIMUMS {
        let pinned: U256 = minimums[venue.as_str()].as_str().unwrap().parse().unwrap();
        assert_eq!(*minimum, pinned, "{venue}");
    }
}

/// `pins.json` holds the TypeScript SDK's Lighter constants.
#[test]
fn lighter_constants_equal_the_typescript_pins() {
    let pins = pins();
    let slots = &pins["environment_slots"];
    assert_eq!(
        u64::from(TAKER_API_KEY),
        slots["production"]["lighter_key_index"].as_u64().unwrap()
    );
    assert_eq!(
        TAKER_API_KEYS.map(u64::from),
        [
            slots["production"]["lighter_key_index"].as_u64().unwrap(),
            slots["development"]["lighter_key_index"].as_u64().unwrap(),
        ]
    );
    assert_eq!(LIGHTER_CHAIN_ID, pins["chains"]["lighter"]["id"].as_u64().unwrap());
    assert_eq!(LIGHTER_API, pins["constants"]["lighter_api"].as_str().unwrap());
}

#[test]
fn decimals_of_reads_the_pins() {
    assert_eq!(decimals_of(&VenueId::Aster), Ok(18));
    assert_eq!(decimals_of(&VenueId::Hyperliquid), Ok(6));
    assert_eq!(decimals_of(&venue("dydx")), Err(unsupported(details::VENUE)));
}

/// `deployments.test.ts` "each environment's pinned escrow may be named, on its own chain; a venue
/// settled inside itself keeps its one domain".
#[test]
fn an_escrow_is_pinned_on_its_chain_or_a_venue_domain() {
    let development = address!("948e65c40442d935d4ee990bdbd01bdd825c4873");
    assert!(is_pinned_escrow(&VenueId::Hyperliquid, deployments::ESCROW));
    assert!(is_pinned_escrow(&VenueId::Hyperliquid, development));
    // A development escrow of another chain, a retired proxy, an unknown venue.
    assert!(!is_pinned_escrow(&VenueId::Polymarket, development));
    let retired = address!("ea5ba9e1c0f5dde572bc08f3af6a3e8b9db73734");
    assert!(!is_pinned_escrow(&VenueId::Hyperliquid, retired));
    assert!(!is_pinned_escrow(&venue("dydx"), deployments::ESCROW));
    // A venue settled inside itself names only its own signing domain.
    let aster = deployments::venue_contract(&VenueId::Aster).unwrap();
    assert!(is_pinned_escrow(&VenueId::Aster, aster));
    assert!(!is_pinned_escrow(&VenueId::Lighter, aster));
    assert!(!is_pinned_escrow(&VenueId::Aster, deployments::ESCROW));
}

fn request(kind: &str, chain_id: u64, contract: Address) -> ToSign {
    fixtures::model(&json!({
        "kind": kind, "signer": OWNER,
        "typed_data": {"domain": {"chainId": chain_id, "verifyingContract": contract}},
    }))
}

/// `deployments.test.ts` "a signing bundle is refused whole when one quote set, funding or payment
/// names an unpinned domain".
#[test]
fn escrow_requests_are_signed_in_pinned_domains() {
    let lighter = deployments::venue_contract(&VenueId::Lighter).unwrap();
    let development = address!("a3fca394739ec4b984e908bd7a3c3b72d0ed77d1");
    let pinned = vec![
        request("quote_set", 304, lighter),
        request("fund", 137, deployments::ESCROW),
        request("pay_take", 137, development),
        // Not an escrow request: not looked at.
        request("permit", 1, OTHER),
    ];
    assert_eq!(require_signing_domains(&pinned), Ok(()));
    for kind in ["fund", "pay_take"] {
        let items = [pinned.clone(), vec![request(kind, 304, lighter)]].concat();
        assert_eq!(
            require_signing_domains(&items),
            Err(details::at(deployment(details::ESCROW), 4))
        );
    }
    let retired = address!("ea5ba9e1c0f5dde572bc08f3af6a3e8b9db73734");
    for kind in ["quote_set", "fund", "pay_take"] {
        let items = [pinned.clone(), vec![request(kind, 999, retired)]].concat();
        assert_eq!(
            require_signing_domains(&items),
            Err(details::at(deployment(details::ESCROW), 4))
        );
    }
}

/// `aster.test.ts` "Aster signs only quote sets, in its own domain", with the pinned environment's
/// escrow on the other venues.
#[test]
fn escrow_typed_data_is_pinned_before_any_prompt() {
    let production = EscrowEnvironment::Production;
    let check = |name: &str, venue: VenueId| check_escrow_typed(&sample(name), &venue, production);
    assert_eq!(check("quote_set", VenueId::Hyperliquid), Ok(()));
    assert_eq!(check("quote_set_lighter", VenueId::Lighter), Ok(()));
    assert_eq!(check("fund_offer", VenueId::Polymarket), Ok(()));
    assert_eq!(check("pay_take", VenueId::Hyperliquid), Ok(()));
    assert_eq!(check("close_orders", VenueId::Hyperliquid), Ok(()));
    assert_eq!(check("permit", VenueId::Hyperliquid), Ok(()));
    // Another environment's escrow, another chain, another primary type.
    let development = EscrowEnvironment::Development;
    assert!(check_escrow_typed(&sample("quote_set"), &VenueId::Hyperliquid, development).is_err());
    assert!(check("quote_set", VenueId::Polymarket).is_err());
    assert_eq!(check("aster_transfer", VenueId::Aster), Err(differs(details::PRIMARY_TYPE)));
    // A venue settled inside itself signs quote sets only.
    assert!(check("quote_set_lighter", VenueId::Aster).is_err());
    let funding = edited(sample("fund_offer"), |typed| {
        typed["domain"]["chainId"] = json!(304);
        typed["domain"]["verifyingContract"] =
            json!(deployments::venue_contract(&VenueId::Lighter));
    });
    assert!(check_escrow_typed(&funding, &VenueId::Lighter, production).is_err());
    // A permit to anyone but the escrow.
    let permit = edited(sample("permit"), |typed| typed["message"]["spender"] = json!(OTHER));
    assert_eq!(
        check_escrow_typed(&permit, &VenueId::Hyperliquid, production),
        Err(differs(details::SPENDER))
    );
}

#[test]
fn a_deadline_is_ahead_within_its_window() {
    let check = |offset: i64| check_deadline(U256::from(NOW + offset), 600, at(0));
    assert_eq!(check(1), Ok(()));
    assert_eq!(check(600), Ok(()));
    assert_eq!(check(0), Err(stale(details::DEADLINE)));
    assert_eq!(check(1000), Err(stale(details::DEADLINE)));
}

#[test]
fn a_pay_take_names_one_to_eight_whole_payments() {
    let typed = sample("pay_take");
    assert_eq!(take_payments(&typed).unwrap().len(), 2);
    let none = edited(typed.clone(), |typed| typed["message"]["payments"] = json!([]));
    assert_eq!(take_payments(&none), Err(differs(details::PAYMENTS)));
    let extra = edited(typed, |typed| typed["message"]["payments"][1]["extra"] = json!(1));
    assert_eq!(take_payments(&extra), Err(differs(details::PAYMENTS)));
}

#[test]
fn a_transfer_is_a_send_or_a_withdrawal() {
    let operation = sample("polymarket_internal_transfer");
    let amount = Amount::from(12_500_000u128);
    let polymarket = VenueId::Polymarket;
    assert_eq!(
        check_transfer(&operation, &polymarket, OWNER, MAKER, amount, true, at(0), None),
        withdrawal::check_send(&operation, &polymarket, OWNER, MAKER, amount, at(0), None)
    );
    assert_eq!(
        check_transfer(&operation, &polymarket, OWNER, OWNER, amount, false, at(0), None),
        Err(unsupported(details::PRIMARY_TYPE))
    );
    let withdraw = sample("send_asset_withdrawal");
    let hyperliquid = VenueId::Hyperliquid;
    assert_eq!(
        check_transfer(&withdraw, &hyperliquid, OWNER, OWNER, amount, false, at(0), None),
        withdrawal::check_withdrawal(&withdraw, &hyperliquid, OWNER, OWNER, amount, at(0), None)
    );
}

/// `aster.test.ts` and `send.test.ts`: Aster's amounts.
#[test]
fn aster_amounts_round_up_to_six_decimals() {
    assert_eq!(aster_amount(U256::from(1_500_000_000_000_000_001u128)).unwrap(), "1.500001");
    assert_eq!(aster_amount(U256::from(2_000_000_000_000_000_000u128)).unwrap(), "2");
    assert_eq!(aster_amount(U256::from(5_000_000_000_000_000_000u128)).unwrap(), "5");
    assert_eq!(aster_amount(U256::from(1u8)).unwrap(), "0.000001");
    assert_eq!(aster_amount(U256::MAX), None);
}

#[test]
fn an_aster_request_is_a_message_in_its_domain() {
    let typed = sample("aster_transfer");
    let msg = check_aster_request(&typed, aster::TRANSFER_CHAIN_ID).unwrap();
    assert!(msg.starts_with("asset=USDT&amount=1.000001&"));
    assert!(check_aster_request(&typed, aster::CHAIN_ID).is_err());
    let digest = eip712::parse_in::<Message>(&typed, &aster::domain(aster::TRANSFER_CHAIN_ID))
        .unwrap()
        .digest;
    let rebuilt = aster_request(&msg, aster::TRANSFER_CHAIN_ID);
    assert_eq!(rebuilt.eip712_signing_hash().unwrap(), digest);

    let transfer = aster_transfer(&typed).unwrap();
    assert_eq!(transfer.amount, U256::from(1_000_001_000_000_000_000u128));
    assert_eq!(transfer.to, MAKER);
    assert_eq!(transfer.user, OWNER);
    assert_eq!(transfer.client_id, "0198f0a21c3d7e4f8a9b0c1d2e3f4a5b");
    let other = edited(typed, |typed| typed["domain"]["chainId"] = json!(aster::CHAIN_ID));
    assert!(aster_transfer(&other).is_err());
}

/// `aster.test.ts`: the transfer pays the fill, as Aster carries it.
#[test]
fn an_aster_transfer_pays_its_fill() {
    let fill: Fill =
        fixtures::model(&fixtures::fill("aster", "hyperliquid", "1500000000000000001", "1000000"));
    let id: FillId = fixtures::model(&json!(FILL));
    assert_eq!(aster::client_id(id), FILL.replace('-', ""));
    let transfer = Transfer {
        amount: U256::from(1_500_001_000_000_000_000u128),
        to: MAKER,
        client_id: FILL.replace('-', ""),
        nonce: 0,
        user: OWNER,
    };
    assert_eq!(check_aster_transfer(&transfer, &fill), Ok(()));
    let refused = Err(differs(details::ASTER_TRANSFER));
    let short = Transfer { amount: U256::from(1_500_000_000_000_000_000u128), ..transfer.clone() };
    assert_eq!(check_aster_transfer(&short, &fill), refused);
    let more = Transfer { amount: U256::from(1_500_002_000_000_000_000u128), ..transfer.clone() };
    assert_eq!(check_aster_transfer(&more, &fill), refused);
    let elsewhere = Transfer { to: OTHER, ..transfer.clone() };
    assert_eq!(check_aster_transfer(&elsewhere, &fill), refused);
    let payer = Transfer { user: OTHER, ..transfer.clone() };
    assert_eq!(check_aster_transfer(&payer, &fill), refused);
    let id = Transfer { client_id: "s".repeat(32), ..transfer };
    assert_eq!(check_aster_transfer(&id, &fill), refused);
}

/// Each venue's take check refuses a take paid from another venue.
#[test]
fn a_take_is_checked_as_its_paying_venue() {
    let prepared: TakePreparation = fixtures::model(&fixtures::escrow_take());
    let owners = LighterOwners::new();
    let reads = TakeReads { lighter_owners: &owners, wallet_funds: None };
    let environment = EscrowEnvironment::Production;
    let intent = fixtures::escrow_intent();
    let checked = take::check_take(&prepared, &intent, reads, environment, fixtures::now());
    assert!(checked.is_ok());
    assert_eq!(check_take_intent(&prepared, &intent, reads, environment, fixtures::now()), checked);
    let refused = Err(unsupported(details::VENUE));
    let now = fixtures::now();
    assert_eq!(check_lighter_take_intent(&prepared, &intent, reads, environment, now), refused);
    assert_eq!(check_aster_take_intent(&prepared, &intent, reads, environment, now), refused);
    let aster = fixtures::aster_intent();
    assert_eq!(check_take_intent(&prepared, &aster, reads, environment, now), refused);
}

fn link(venue: &str, expires_at: &str) -> String {
    [
        format!("LaMarge: link a {venue} account"),
        String::new(),
        format!("Account: {}", OWNER.to_checksum(None)),
        format!("Master account: {}", MAKER.to_checksum(None)),
        "Nonce: n1".to_owned(),
        format!("Expires: {expires_at}"),
    ]
    .join("\n")
}

/// `consents.test.ts` "a link challenge names the venue asked, the address and the master".
#[test]
fn a_link_challenge_names_the_venue_the_address_and_the_master() {
    let expires = time(300);
    let check = |message: &str, venue: &VenueId, expires: &str| {
        check_link_challenge(message, "n1", expires, OWNER, MAKER, venue, at(0))
    };
    let message = link("Polymarket Perps", &expires);
    let verified = check(&message, &VenueId::Polymarket, &expires).unwrap();
    assert_eq!(verified.message(), Some(message.as_str()));
    assert_eq!(verified.signer(), OWNER);
    assert_eq!(
        check(&link("Hyperliquid", &expires), &VenueId::Polymarket, &expires),
        Err(differs(details::CHALLENGE))
    );
    assert_eq!(check(&message, &venue("dydx"), &expires), Err(unsupported(details::VENUE)));
    let master = message.replace(&MAKER.to_checksum(None), &OTHER.to_checksum(None));
    assert_eq!(check(&master, &VenueId::Polymarket, &expires), Err(differs(details::CHALLENGE)));
    for late in [time(0), time(601)] {
        let message = link("Polymarket Perps", &late);
        assert_eq!(
            check(&message, &VenueId::Polymarket, &late),
            Err(stale(details::CHALLENGE_WINDOW))
        );
    }
}

/// `consents.test.ts` "a setup step asks the one kind of signature it is signed with".
#[test]
fn a_setup_step_asks_its_one_kind_of_signature() {
    let kinds = [
        (SetupStepKind::Permit, SignRequestKind::Permit),
        (SetupStepKind::Agent, SignRequestKind::AsterApproval),
        (SetupStepKind::ApiKey, SignRequestKind::LighterApiKey),
    ];
    for (step, kind) in &kinds {
        assert_eq!(check_setup_kind(step, kind), Ok(()));
    }
    for (step, kind) in [
        (SetupStepKind::Permit, SignRequestKind::AsterApproval),
        (SetupStepKind::Agent, SignRequestKind::Permit),
        (SetupStepKind::ApiKey, SignRequestKind::Permit),
    ] {
        assert_eq!(check_setup_kind(&step, &kind), Err(differs(details::SETUP_KIND)));
    }
    let other: SetupStepKind = "other".parse().unwrap();
    let refused = check_setup_kind(&other, &SignRequestKind::Permit).unwrap_err();
    assert_eq!(refused.kind, VerificationKind::Unsupported);
}

#[test]
fn a_bridge_send_leaves_perps_or_spot() {
    let typed =
        bridge_send_asset(U256::from(5_250_000u32), 1_790_000_000_000, Some("spot")).unwrap();
    assert_eq!(typed.message["sourceDex"], json!("spot"));
    assert_eq!(typed.message["amount"], json!("5.250000"));
    assert_eq!(
        bridge_send_asset(U256::from(1u8), 1, Some("xyz")),
        Err(differs(details::SOURCE_DEX))
    );
    assert_eq!(bridge_send_asset(U256::from(1u8), 1, None), Err(differs(details::SOURCE_DEX)));
}
