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
