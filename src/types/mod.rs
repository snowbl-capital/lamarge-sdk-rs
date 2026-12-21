//! Value types shared by requests, responses and flows: amounts, prices, venues and ids.

/// Serializes `$name` as its `Display` text, and deserializes it from a string by `FromStr`; the
/// caller imports serde's `Serialize`, `Serializer`, `Deserialize`, `Deserializer` and `de`.
macro_rules! string_serde {
    (Serialize for $name:ty) => {
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }
    };
    (Deserialize for $name:ty) => {
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer)?.parse().map_err(de::Error::custom)
            }
        }
    };
    ($name:ty) => {
        string_serde!(Serialize for $name);
        string_serde!(Deserialize for $name);
    };
}

mod amount;
mod ids;
mod numeric;
mod open_enum;
mod venue;

pub use amount::{Amount, ParseAmountError, SignedAmount};
pub use ids::{
    BlockNumber, BridgeId, ClaimSecret, ClientId, CloseId, Cursor, FillId, HyperliquidNonce,
    InvalidClientId, MoveId, OrderId, PageCursor, PortfolioRevision, PreparationId,
    QuoteIdentityId, Revision, SessionId, SignatureBytes, TakeId, TransferId, WithdrawalId,
};
pub use numeric::{Bps, Decimal, MaxParts, ParseDecimalError, ParsePriceError, Price};
pub use open_enum::UnknownValue;
pub(crate) use open_enum::open_enum;
pub use venue::{EscrowEnvironment, SetupStepKind, VenueId};
