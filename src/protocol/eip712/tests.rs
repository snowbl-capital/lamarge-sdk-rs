use alloy_primitives::{address, b256};
use serde_json::json;

use super::*;
use crate::{
    error::VerificationKind,
    protocol::{
        aster,
        hyperliquid::{self, SendAsset},
        polymarket,
    },
    testing::{edited, sample},
    types::{EscrowEnvironment, VenueId},
};

const SERVER: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/server-typed-data.json"));
const DIGESTS: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/eip712.json"));

fn vectors() -> (Map<String, Value>, Map<String, Value>) {
    let server: Value = serde_json::from_str(SERVER).unwrap();
    let digests: Value = serde_json::from_str(DIGESTS).unwrap();
    (server.as_object().unwrap().clone(), digests.as_object().unwrap().clone())
}

fn escrow(venue: &VenueId) -> Eip712Domain {
    let chain = deployments::chain(venue).unwrap();
    lamarge_domain(chain.id, deployments::escrow(chain.id, EscrowEnvironment::Production).unwrap())
}

/// Parses a vector, checks the server digest against viem's, and rebuilds it from the pins.
fn rebuilds<T: Schema + SolStruct + Serialize>(
    raw: &Value,
    viem: B256,
    pinned: &Eip712Domain,
) -> Parsed<T> {
    let parsed = parse_in::<T>(raw, pinned).unwrap();
    assert_eq!(parsed.digest, viem);
    let rebuilt = typed(&parsed.message, pinned.clone());
    assert_eq!(rebuilt.eip712_signing_hash().unwrap(), viem);
    parsed
}

/// The server's own builders wrote `server-typed-data.json` (`server/src/eip712.rs`
/// `sdk_typed_data`); viem, an independent implementation, hashed it into `eip712.json`.
#[test]
fn server_typed_data_parses_and_rebuilds_from_the_pins() {
    let (server, digests) = vectors();
    assert_eq!(
        server.keys().collect::<Vec<_>>(),
        digests.keys().collect::<Vec<_>>(),
        "refresh tests/vectors from LaMarge (CONTRIBUTING.md)"
    );
    let mut seen = 0;
    for (name, raw) in &server {
        let viem: B256 = digests[name].as_str().unwrap().parse().unwrap();
        match name.as_str() {
            "pay_take" => {
                let parsed = rebuilds::<PayTake>(raw, viem, &escrow(&VenueId::Hyperliquid));
                assert_eq!(parsed.message.payments.len(), 2);
                assert_eq!(parsed.message.payments[1].dex, u32::MAX);
            }
            "fund_offer" => {
                rebuilds::<FundOffer>(raw, viem, &escrow(&VenueId::Polymarket));
            }
            "close_orders" => {
                rebuilds::<CloseOrders>(raw, viem, &escrow(&VenueId::Hyperliquid));
            }
            "quote_set" => {
                rebuilds::<QuoteSet>(raw, viem, &escrow(&VenueId::Hyperliquid));
            }
            "quote_set_lighter" => {
                rebuilds::<QuoteSet>(
                    raw,
                    viem,
                    &lamarge_domain(
                        deployments::LIGHTER.id,
                        deployments::venue_contract(&VenueId::Lighter).unwrap(),
                    ),
                );
            }
            "permit" => {
                let domain = permit_domain(&deployments::HYPERLIQUID).unwrap();
                let parsed = rebuilds::<Permit>(raw, viem, &domain);
                assert_eq!(parsed.message.value, deployments::UNLIMITED_ALLOWANCE);
            }
            "polymarket_withdraw" => {
                rebuilds::<Withdraw>(raw, viem, &polymarket::withdraw_domain());
            }
            "polymarket_internal_transfer" => {
                let (parsed, op) = parse_operation(raw, &polymarket::operation_domain()).unwrap();
                assert_eq!(parsed.digest, viem);
                let op = polymarket::InternalTransfer::read(op).unwrap();
                assert_eq!(op.hash(), Some(parsed.message.data));
                let rebuilt = typed(&parsed.message, polymarket::operation_domain());
                assert_eq!(rebuilt.eip712_signing_hash().unwrap(), viem);
            }
            "aster_transfer" => {
                rebuilds::<Message>(raw, viem, &aster::domain(aster::TRANSFER_CHAIN_ID));
            }
            "aster_approval" => {
                rebuilds::<Message>(raw, viem, &aster::domain(aster::CHAIN_ID));
            }
            "send_asset_withdrawal" | "send_asset_send" => {
                let parsed = parse_in::<SendAsset>(raw, &hyperliquid::domain()).unwrap();
                assert_eq!(parsed.digest, viem);
                assert_eq!(parsed.message.typed_data().eip712_signing_hash().unwrap(), viem);
            }
            other => unreachable!("vector {other} has no schema in this test"),
        }
        seen += 1;
    }
    assert_eq!(seen, 12);
}

/// `server/src/quote_set.rs`'s vector, also checked by `contracts/test/LaMargeEscrow.t.sol`:
/// signed by viem, recovered by the escrow.
#[test]
fn the_escrows_quote_set_vector_parses_and_recovers() {
    let offer = format!("0x6c0f{}01", "00".repeat(29));
    let raw = json!({
        "types": {
            "EIP712Domain": [
                {"name": "name", "type": "string"}, {"name": "version", "type": "string"},
                {"name": "chainId", "type": "uint256"}, {"name": "verifyingContract", "type": "address"}
            ],
            "QuoteSet": [
                {"name": "owner", "type": "address"}, {"name": "offerId", "type": "bytes32"},
                {"name": "sequence", "type": "uint64"}, {"name": "expiresAt", "type": "uint64"},
                {"name": "quotes", "type": "Quote[]"}
            ],
            "Quote": [
                {"name": "venue", "type": "string"}, {"name": "chainId", "type": "uint256"},
                {"name": "token", "type": "address"}, {"name": "recipient", "type": "address"},
                {"name": "supply", "type": "uint256"}, {"name": "receive", "type": "uint256"},
                {"name": "minFill", "type": "uint256"}
            ]
        },
        "primaryType": "QuoteSet",
        "domain": {"name": "LaMarge", "version": "1", "chainId": 137,
                   "verifyingContract": "0xe5c0000000000000000000000000000000000001"},
        "message": {
            "owner": "0x84026d3beff123aab7dff957574d1362d6f880a5", "offerId": offer,
            "sequence": 1, "expiresAt": 1_790_500_000u64,
            "quotes": [{
                "venue": "hyperliquid", "chainId": 999,
                "token": "0xb88339cb7199b77e23db6e890353e22632ba630f",
                "recipient": "0x84026d3beff123aab7dff957574d1362d6f880a5",
                "supply": "500000000", "receive": "500250000", "minFill": "10000000"
            }]
        }
    });
    let digest = b256!("eaafbf7e8e5381f876288d5136db26cdb30b19d82ab6ef7d29245f5a972a36ef");
    let domain = lamarge_domain(137, address!("e5c0000000000000000000000000000000000001"));
    let parsed = rebuilds::<QuoteSet>(&raw, digest, &domain);
    assert_eq!(parsed.message.quotes[0].receive, U256::from(500_250_000u64));
    let signature: alloy_primitives::Signature = "0xd81d15f02e5cbfd4695138a5cb1a5ce6b52dce8c7d072a9d8b8536684adb0f51443a771a6b41d88d76e1ec0d28b802663a4ec4f4e84b487f40f93bcbb9d34e831b"
        .parse()
        .unwrap();
    assert_eq!(
        signature.recover_address_from_prehash(&parsed.digest).unwrap(),
        address!("2c7536e3605d9c16a7a3d7b1898e529396a65c23")
    );
    assert_eq!(
        QuoteSet::eip712_encode_type(),
        "QuoteSet(address owner,bytes32 offerId,uint64 sequence,uint64 expiresAt,Quote[] quotes)Quote(string venue,uint256 chainId,address token,address recipient,uint256 supply,uint256 receive,uint256 minFill)"
    );
}

fn refused<T: Schema + std::fmt::Debug>(raw: &Value) -> &'static str {
    let error = parse::<T>(raw).unwrap_err();
    assert_eq!(error.kind, VerificationKind::Differs);
    error.detail
}

/// A change to a vector's raw JSON.
type Edit = fn(&mut Value);

#[test]
fn extra_or_missing_top_level_keys_are_refused() {
    let extra = edited(sample("pay_take"), |raw| raw["extra"] = json!(1));
    assert_eq!(refused::<PayTake>(&extra), details::TYPED_DATA);
    let missing = edited(sample("pay_take"), |raw| {
        raw.as_object_mut().unwrap().remove("message");
    });
    assert_eq!(refused::<PayTake>(&missing), details::TYPED_DATA);
    assert_eq!(refused::<PayTake>(&json!("typed data")), details::TYPED_DATA);
    // `op` belongs to Polymarket operations only.
    let op = edited(sample("pay_take"), |raw| raw["op"] = json!({}));
    assert_eq!(refused::<PayTake>(&op), details::TYPED_DATA);
}

#[test]
fn a_salt_or_any_other_domain_key_is_refused() {
    let salt = edited(sample("pay_take"), |raw| {
        raw["domain"]["salt"] = json!(format!("0x{}", "00".repeat(32)));
    });
    assert_eq!(refused::<PayTake>(&salt), details::DOMAIN);
    let extra = edited(sample("fund_offer"), |raw| raw["domain"]["chain"] = json!("hyperevm"));
    assert_eq!(refused::<FundOffer>(&extra), details::DOMAIN);
    let missing = edited(sample("fund_offer"), |raw| {
        raw["domain"].as_object_mut().unwrap().remove("verifyingContract");
    });
    assert_eq!(refused::<FundOffer>(&missing), details::DOMAIN);
}

#[test]
fn an_operation_domain_has_no_contract_and_needs_its_op() {
    let raw = sample("polymarket_internal_transfer");
    let domain = polymarket::operation_domain();
    let contract = edited(sample("polymarket_internal_transfer"), |raw| {
        raw["domain"]["verifyingContract"] = json!("0xdca4af75705dbb50f62437045aff9921947917d2");
    });
    assert_eq!(parse_operation(&contract, &domain).unwrap_err().detail, details::DOMAIN);
    let no_op = edited(sample("polymarket_internal_transfer"), |raw| {
        raw.as_object_mut().unwrap().remove("op");
    });
    assert_eq!(parse_operation(&no_op, &domain).unwrap_err().detail, details::OP);
    // Read as a plain schema, its `op` is an extra key.
    assert_eq!(refused::<Op>(&raw), details::TYPED_DATA);
    assert!(parse_operation(&raw, &domain).is_ok());
    // Signed in another domain.
    let withdraw = polymarket::withdraw_domain();
    assert_eq!(parse_operation(&raw, &withdraw).unwrap_err().detail, details::DOMAIN);
}

#[test]
fn another_primary_type_is_refused() {
    let raw = sample("fund_offer");
    assert_eq!(refused::<PayTake>(&raw), details::PRIMARY_TYPE);
    let renamed = edited(sample("fund_offer"), |raw| raw["primaryType"] = json!("PayTake"));
    assert_eq!(refused::<FundOffer>(&renamed), details::PRIMARY_TYPE);
}

#[test]
fn types_must_be_exactly_the_schema() {
    let cases: [(&str, Edit); 8] = [
        ("extra type", |raw| raw["types"]["Extra"] = json!([{"name": "a", "type": "uint256"}])),
        ("reordered field", |raw| {
            raw["types"]["LockPayment"].as_array_mut().unwrap().swap(0, 1);
        }),
        ("renamed field", |raw| raw["types"]["PayTake"][1]["name"] = json!("deposits")),
        ("retyped field", |raw| raw["types"]["LockPayment"][14]["type"] = json!("uint64")),
        ("missing field", |raw| {
            raw["types"]["PayTake"].as_array_mut().unwrap().pop();
        }),
        ("extra field key", |raw| raw["types"]["PayTake"][0]["note"] = json!("x")),
        ("domain type", |raw| raw["types"]["EIP712Domain"].as_array_mut().unwrap().swap(0, 1)),
        ("missing struct", |raw| {
            raw["types"].as_object_mut().unwrap().remove("LockPayment");
        }),
    ];
    for (case, edit) in cases {
        assert_eq!(refused::<PayTake>(&edited(sample("pay_take"), edit)), details::TYPES, "{case}");
    }
}

#[test]
fn message_keys_and_values_must_fit_the_schema() {
    let cases: [(&str, Edit); 10] = [
        ("extra key", |raw| raw["message"]["extra"] = json!("1")),
        ("missing key", |raw| {
            raw["message"].as_object_mut().unwrap().remove("deposit");
        }),
        ("extra nested key", |raw| raw["message"]["payments"][0]["extra"] = json!("1")),
        ("missing nested key", |raw| {
            raw["message"]["payments"][1].as_object_mut().unwrap().remove("dex");
        }),
        ("hex integer", |raw| raw["message"]["deposit"] = json!("0x10")),
        ("negative integer", |raw| raw["message"]["payments"][0]["dex"] = json!(-1)),
        ("integer above its width", |raw| {
            raw["message"]["payments"][0]["dex"] = json!(1u64 << 32);
        }),
        ("short bytes32", |raw| raw["message"]["payments"][0]["swapId"] = json!("0x1234")),
        ("bad address", |raw| raw["message"]["payer"] = json!("0x1234")),
        ("not an array", |raw| raw["message"]["payments"] = json!({})),
    ];
    for (case, edit) in cases {
        assert_eq!(
            refused::<PayTake>(&edited(sample("pay_take"), edit)),
            details::MESSAGE,
            "{case}"
        );
    }
    let float = edited(sample("quote_set"), |raw| raw["message"]["sequence"] = json!(1.5));
    assert_eq!(refused::<QuoteSet>(&float), details::MESSAGE);
    let text = edited(sample("aster_transfer"), |raw| raw["message"]["msg"] = json!(7));
    assert_eq!(refused::<Message>(&text), details::MESSAGE);
}

#[test]
fn integers_as_numbers_or_decimal_strings_hash_alike() {
    let raw = sample("fund_offer");
    let as_numbers = edited(sample("fund_offer"), |raw| {
        raw["message"]["nonce"] =
            json!(raw["message"]["nonce"].as_str().unwrap().parse::<u64>().unwrap());
        raw["message"]["minQuoteSequence"] = json!(raw["message"]["minQuoteSequence"].to_string());
    });
    assert_eq!(parse::<FundOffer>(&raw).unwrap(), parse::<FundOffer>(&as_numbers).unwrap());
}

/// A mixed-case address must carry its EIP-55 checksum, as viem's strict `isAddress` requires.
#[test]
fn a_mixed_case_address_needs_its_checksum() {
    let lower = "0x84026d3beff123aab7dff957574d1362d6f880a5";
    let checksummed = "0x84026D3BefF123AAb7DFF957574D1362d6F880A5";
    let upper = "0x84026D3BEFF123AAB7DFF957574D1362D6F880A5";
    let address = address_text(lower).unwrap();
    assert_eq!(address.to_checksum(None), checksummed);
    assert_eq!(address_text(checksummed), Some(address));
    assert_eq!(address_text(upper), Some(address));
    assert_eq!(address_text("0x84026d3BefF123AAb7DFF957574D1362d6F880A5"), None);
}
