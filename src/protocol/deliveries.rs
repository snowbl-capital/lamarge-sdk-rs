//! What a maker's deliverer signs inside a venue, built here from the fill it delivers: an Aster
//! request, and the owner message of a Lighter transfer its API key signed.

use alloy_primitives::Address;
use alloy_sol_types::SolStruct;

use super::{aster, eip712, lighter, signing::Verified};
use crate::error::VerificationError;

/// Aster's request `msg`, signed by `signer` as `Message` at Aster's transfer chain.
pub(crate) fn aster_request(msg: &str, signer: Address) -> Result<Verified, VerificationError> {
    let message = eip712::Message { msg: msg.to_owned() };
    let domain = aster::domain(aster::TRANSFER_CHAIN_ID);
    let digest = message.eip712_signing_hash(&domain);
    Verified::typed(eip712::typed(&message, domain), digest, signer, None)
}

/// The text `owner` signs for `transfer` to another owner's Lighter account on `chain_id`.
pub(crate) fn lighter_transfer(
    transfer: &lighter::Transfer,
    chain_id: u64,
    owner: Address,
) -> Verified {
    Verified::text(lighter::transfer_message(transfer, chain_id), owner, None)
}

/// The envelope Aster relays a checked withdrawal in, for its account `signer` to sign second:
/// `Message{msg}` at BSC's chain id, `msg` the withdrawal's chain and fields with its `signature`,
/// `signatureChainId`, then `nonce` (microseconds, now: Aster takes it within a minute) and the
/// account as both `user` and `signer`.
pub(crate) fn aster_withdrawal_envelope(
    typed: &serde_json::Value,
    signature: &crate::types::SignatureBytes,
    nonce: u64,
    signer: Address,
) -> Result<Verified, VerificationError> {
    let parsed = eip712::parse_in::<aster::Withdrawal>(typed, &aster::withdrawal_domain())?;
    let withdrawal = &parsed.message;
    let chain_id = aster::WITHDRAW_CHAINS
        .iter()
        .find(|(_, name)| *name == withdrawal.destination_chain)
        .map(|(id, _)| *id)
        .ok_or(crate::protocol::checks::details::differs(
            crate::protocol::checks::details::DESTINATION_CHAIN,
        ))?;
    let account = withdrawal.destination.to_checksum(None);
    let signature = serde_json::to_value(signature)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let msg = format!(
        "chainId={chain_id}&asset={}&amount={}&fee={}&receiver={account}&userNonce={}&userSignature={signature}&signatureChainId={}&nonce={nonce}&user={account}&signer={account}",
        withdrawal.token,
        withdrawal.amount,
        withdrawal.fee,
        withdrawal.nonce,
        aster::CHAIN_ID,
    );
    let message = eip712::Message { msg };
    let domain = aster::domain(aster::CHAIN_ID);
    let digest = message.eip712_signing_hash(&domain);
    Verified::typed(eip712::typed(&message, domain), digest, signer, None)
}
