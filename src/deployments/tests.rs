use serde_json::Value;

use super::*;

const ENVIRONMENTS: [EscrowEnvironment; 2] =
    [EscrowEnvironment::Production, EscrowEnvironment::Development];

const PINS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/pins.json"));

fn venue(name: &str) -> VenueId {
    name.parse().unwrap()
}

fn address_of(value: &Value) -> Option<Address> {
    value.as_str().map(|text| text.parse().unwrap())
}

/// `pins.json` is written from the TypeScript SDK's objects (CONTRIBUTING.md).
#[test]
fn tables_equal_the_typescript_pins() {
    let pins: Value = serde_json::from_str(PINS).unwrap();

    let chains = pins["chains"].as_object().unwrap();
    assert_eq!(chains.len(), 5);
    for (name, pinned) in chains {
        let ours = chain(&venue(name)).expect(name);
        assert_eq!(ours.id, pinned["id"].as_u64().unwrap(), "{name}");
        assert_eq!(Some(ours.token), address_of(&pinned["token"]), "{name}");
        assert_eq!(u64::from(ours.decimals), pinned["decimals"].as_u64().unwrap(), "{name}");
        assert_eq!(Some(ours.decimals), venue(name).decimals(), "{name}");
        let permit = ours.permit.map(|permit| (permit.name, permit.version));
        let pinned_permit = pinned["permit"]
            .as_object()
            .map(|permit| (permit["name"].as_str().unwrap(), permit["version"].as_str().unwrap()));
        assert_eq!(permit, pinned_permit, "{name}");
        assert_eq!(ours.wallet_token, address_of(&pinned["wallet_token"]), "{name}");
    }

    let escrows = pins["escrows"].as_array().unwrap();
    assert_eq!(escrows.len(), ESCROWS.len());
    for (ours, pinned) in ESCROWS.iter().zip(escrows) {
        assert_eq!(ours.chain_id, pinned["chain_id"].as_u64().unwrap());
        assert_eq!(Some(ours.address), address_of(&pinned["address"]));
        assert_eq!(ours.environment.as_str(), pinned["environment"].as_str().unwrap());
    }

    let domains = pins["venue_domains"].as_array().unwrap();
    assert_eq!(domains.len(), 2);
    for pinned in domains {
        let name = pinned["venue"].as_str().unwrap();
        assert_eq!(chain(&venue(name)).unwrap().id, pinned["chain_id"].as_u64().unwrap());
        assert_eq!(venue_contract(&venue(name)), address_of(&pinned["address"]));
        assert!(is_venue_settled(&venue(name)));
    }
    let settled: Vec<&str> =
        pins["venue_settled"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    for name in chains.keys() {
        assert_eq!(is_venue_settled(&venue(name)), settled.contains(&name.as_str()), "{name}");
    }

    let slots_pinned = pins["environment_slots"].as_object().unwrap();
    assert_eq!(slots_pinned.len(), ENVIRONMENTS.len());
    for environment in ENVIRONMENTS {
        let pinned = &slots_pinned[environment.as_str()];
        let ours = slots(environment);
        assert_eq!(ours.aster_agent_name, pinned["aster_agent_name"].as_str().unwrap());
        assert_eq!(
            u64::from(ours.lighter_key_index),
            pinned["lighter_key_index"].as_u64().unwrap()
        );
    }

    let constants = &pins["constants"];
    let number = |name: &str| constants[name].as_u64().unwrap();
    let units = |name: &str| constants[name].as_str().unwrap().parse::<U256>().unwrap();
    assert_eq!(MAKER_TIMEOUT_SECONDS, number("maker_timeout_seconds"));
    assert_eq!(TAKER_TIMEOUT_SECONDS, number("taker_timeout_seconds"));
    assert_eq!(ROUTE_PAY_WINDOW_SECONDS, number("route_pay_window_seconds"));
    assert_eq!(AT_ONCE_SEND_MARGIN_SECONDS, number("at_once_send_margin_seconds"));
    assert_eq!(AT_ONCE_SIGNING_SECONDS, number("at_once_signing_seconds"));
    assert_eq!(u64::from(WALLET_SWAP_MIN_BPS), number("wallet_swap_min_bps"));
    assert_eq!(UNLIMITED_ALLOWANCE, units("unlimited_allowance"));
    assert_eq!(LIGHTER_MAX_TAKER_FEE, units("lighter_max_taker_fee"));
    assert_eq!(crate::transport::LIGHTER_API, constants["lighter_api"].as_str().unwrap());
    assert_eq!(crate::protocol::aster::CHAIN_ID, number("aster_chain_id"));
    assert_eq!(crate::protocol::aster::TRANSFER_CHAIN_ID, number("aster_transfer_chain_id"));
    assert_eq!(u64::from(crate::protocol::lighter::USDC_ASSET), number("lighter_usdc_asset"));
    assert_eq!(
        u64::from(crate::protocol::lighter::COLLATERAL_ROUTE),
        number("lighter_collateral_route")
    );
    assert_eq!(u64::from(crate::protocol::fees::MAX_FEE_BPS), number("max_fee_bps"));
    let tags = constants["fee_tags"].as_object().unwrap();
    for (name, tag) in crate::protocol::fees::TAGS_FOR_PINS {
        let pinned = tags[name].as_str().unwrap();
        assert_eq!(format!("0x{}", alloy_primitives::hex::encode(tag)), pinned, "{name}");
    }
}

#[test]
fn public_tables_name_each_venue_and_environment_once() {
    assert_eq!(CHAINS.len(), 5);
    for (venue, pinned) in &CHAINS {
        assert_eq!(chain(venue), Some(pinned), "{venue}");
        assert_eq!(CHAINS.iter().filter(|(other, _)| other == venue).count(), 1, "{venue}");
    }
    for (environment, pinned) in ENVIRONMENT_SLOTS {
        assert_eq!(slots(environment), pinned, "{environment}");
    }
    assert_ne!(ENVIRONMENT_SLOTS[0].0, ENVIRONMENT_SLOTS[1].0);
    for domain in &VENUE_DOMAINS {
        assert_eq!(chain(&domain.venue).unwrap().id, domain.chain_id);
        assert!(is_venue_settled(&domain.venue));
    }
    assert_eq!(escrow(999, EscrowEnvironment::Production), Some(ESCROW));
    assert_eq!(escrow(137, EscrowEnvironment::Production), Some(ESCROW));
    assert_eq!(venue_step(&VenueId::Aster), Some(ASTER.step()));
    assert_eq!(venue_step(&venue("orderly")), None);
}

#[test]
fn each_environment_has_one_escrow_per_escrow_chain() {
    for environment in ENVIRONMENTS {
        for venue in [VenueId::Hyperliquid, VenueId::Polymarket, VenueId::Gmx] {
            let id = chain(&venue).unwrap().id;
            let address = escrow(id, environment).unwrap();
            assert_eq!(escrow_environment(id, address), Some(environment));
            assert_eq!(contract(&venue, environment), Some(address));
        }
        for venue in [VenueId::Lighter, VenueId::Aster] {
            assert_eq!(escrow(chain(&venue).unwrap().id, environment), None);
            assert_eq!(contract(&venue, environment), venue_contract(&venue));
        }
    }
    // Production's proxy is the same address on HyperEVM and Polygon, never on Arbitrum.
    let production = escrow(999, EscrowEnvironment::Production).unwrap();
    assert_eq!(escrow(137, EscrowEnvironment::Production), Some(production));
    assert_eq!(escrow_environment(42161, production), None);
    // Retired proxies sign nothing new.
    let retired = address!("ea5ba9e1c0f5dde572bc08f3af6a3e8b9db73734");
    assert_eq!(escrow_environment(999, retired), None);
    assert_eq!(escrow_environment(56, production), None);
}

#[test]
fn unknown_venues_are_not_pinned() {
    let orderly = venue("orderly");
    assert!(chain(&orderly).is_none());
    assert!(venue_contract(&orderly).is_none());
    assert!(venue_contract(&VenueId::Hyperliquid).is_none());
    assert!(contract(&orderly, EscrowEnvironment::Production).is_none());
    assert!(!is_venue_settled(&orderly));
    assert_eq!(venue_units(U256::from(1u8), &orderly), None);
}

#[test]
fn venue_units_round_up_to_millionths() {
    let usdt = U256::from(10u8).pow(U256::from(12u8));
    assert_eq!(ASTER.step(), usdt);
    assert_eq!(HYPERLIQUID.step(), U256::from(1u8));
    assert_eq!(venue_units(U256::from(1u8), &VenueId::Aster), Some(usdt));
    assert_eq!(venue_units(usdt, &VenueId::Aster), Some(usdt));
    assert_eq!(venue_units(usdt + U256::from(1u8), &VenueId::Aster), Some(usdt * U256::from(2u8)));
    assert_eq!(venue_units(U256::from(7u8), &VenueId::Polymarket), Some(U256::from(7u8)));
    assert_eq!(venue_units(U256::MAX, &VenueId::Aster), None);
}

#[test]
fn decimal_units_are_exact_with_six_decimals_at_most() {
    assert_eq!(decimal_units("12.5", 6), Some(U256::from(12_500_000u64)));
    assert_eq!(decimal_units("0.000001", 6), Some(U256::from(1u8)));
    assert_eq!(decimal_units("10.11", 18), Some(U256::from(10_110_000_000_000_000_000u128)));
    assert_eq!(decimal_units("7", 6), Some(U256::from(7_000_000u64)));
    assert_eq!(decimal_units("2", 18), Some(U256::from(2_000_000_000_000_000_000u128)));
    assert_eq!(decimal_units("1", 6), Some(LIGHTER_MAX_TAKER_FEE));
    for text in ["", "1.", ".5", "1.0000001", "-1", "1e6", "1,5", " 1", "0x10", "1.2.3"] {
        assert_eq!(decimal_units(text, 18), None, "{text:?}");
    }
}
