//! Response models of the API operations the SDK maps.
//!
//! Structs are `#[non_exhaustive]`; unknown fields are ignored and unknown enum values land in
//! `Unknown`. `typed_data` is kept as served: the SDK checks it before signing.

mod account;
pub(crate) mod credential;
mod event;
mod explorer;
mod fill;
mod history;
mod info;
mod maker;
mod market;
mod moves;
mod order;
mod page;
mod quote;
mod setup;
mod take;
mod transfer;
mod wallet;
mod withdrawal;

#[cfg(test)]
pub(crate) mod conformance;

pub use account::*;
pub use credential::{CredentialCreated, CredentialRotated, CredentialScope};
pub(crate) use credential::{CredentialInput, RotationBody, expires_at};
pub use event::*;
pub use explorer::*;
pub use fill::*;
pub use history::*;
pub use info::*;
pub use maker::*;
pub use market::*;
pub use moves::*;
pub use order::*;
pub use page::*;
pub use quote::*;
pub use setup::*;
pub use take::*;
pub use transfer::*;
pub use wallet::*;
pub use withdrawal::*;

use serde::{Deserialize, Deserializer};

/// For a required, nullable `Option` field: refuses a missing key, reads `null` as `None`.
pub(crate) fn required<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}
