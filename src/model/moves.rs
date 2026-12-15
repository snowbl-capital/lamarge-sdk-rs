//! Move models: a move's plan, its record and its bridges.

use alloy_primitives::{Address, B256};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::Route;
use crate::{
    Error, Result,
    types::{
        Amount, Bps, BridgeId, ClientId, HyperliquidNonce, MoveId, VenueId, WithdrawalId, open_enum,
    },
};

open_enum! {
    /// What a move or bridge endpoint is: a venue account, or a wallet token.
    pub enum MoveVenue {
        /// A Hyperliquid account (perps USDC).
        Hyperliquid = "hyperliquid",
        /// A Polymarket account.
        Polymarket = "polymarket",
        /// A GMX account.
        Gmx = "gmx",
        /// An Aster account.
        Aster = "aster",
        /// A Lighter account.
        Lighter = "lighter",
        /// A wallet token on a chain.
        Wallet = "wallet",
    }
}

/// An endpoint of a move or bridge: a venue account, or a wallet token on a chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MoveEndpoint {
    /// The account's venue, or [`MoveVenue::Wallet`].
    pub venue: MoveVenue,
    /// A wallet's chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_id: Option<u64>,
    /// A wallet's token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Address>,
}

impl MoveEndpoint {
    /// The account on `venue`.
    pub fn account(venue: &VenueId) -> Self {
        let Ok(venue) = venue.as_str().parse();
        Self { venue, chain_id: None, token: None }
    }

    /// `token` in a wallet on `chain_id`.
    pub fn wallet(chain_id: u64, token: Address) -> Self {
        Self { venue: MoveVenue::Wallet, chain_id: Some(chain_id), token: Some(token) }
    }
}

open_enum! {
    /// Why LaMarge's makers take no part of a move.
    pub enum LamargeUnavailable {
        /// No route between the endpoints.
        NoRoute = "no_route",
        /// No maker fills at the floor rate.
        NoLiquidity = "no_liquidity",
        /// The destination account cannot receive yet.
        NoDeposit = "no_deposit",
        /// The account is not admitted.
        NotAdmitted = "not_admitted",
        /// A venue or chain is unhealthy.
        Unhealthy = "unhealthy",
        /// The pair's fee is above `max_fee_bps`.
        FeeConsent = "fee_consent",
    }
}

open_enum! {
    /// Why no bridge carries the rest of a move.
    pub enum BridgeUnavailable {
        /// The provider lacks the liquidity.
        InsufficientLiquidity = "insufficient_liquidity",
        /// Below the provider's or the venue's minimum.
        BelowMinimum = "below_minimum",
        /// No bridge for these endpoints.
        Unsupported = "unsupported",
        /// A portfolio-margin Hyperliquid account, or one in an unsupported mode, cannot be the
        /// origin.
        HyperliquidMode = "hyperliquid_mode",
        /// The provider's guaranteed output misses the part's floor.
        Slippage = "slippage",
        /// The provider did not answer in time.
        ProviderUnavailable = "provider_unavailable",
        /// The deployment has no bridge provider.
        Disabled = "disabled",
        /// From Aster, the payer holds too little BNB on BSC for the bridge's approval and
        /// deposit.
        GasShort = "gas_short",
        /// Only routes the fast mode leaves out carry it.
        Slow = "slow",
    }
}

open_enum! {
    /// An external bridge provider.
    pub enum BridgeProvider {
        /// Relay (relay.link).
        Relay = "relay",
        /// Circle's CCTP V2, attested at confirmation, minted by Circle's forwarding service.
        CctpFast = "cctp_fast",
        /// Circle's CCTP V2, attested at hard finality, minted by Circle's forwarding service.
        CctpStandard = "cctp_standard",
    }
}

open_enum! {
    /// Why a failed bridge debited nothing.
    pub enum BridgeFailure {
        /// Reported unsent: the wallet refused before broadcasting.
        Unsent = "unsent",
        /// Every reported deposit's finalized receipt reverted.
        Reverted = "reverted",
        /// A `HyperCore` send never made.
        Refused = "refused",
    }
}

impl BridgeProvider {
    /// The providers this crate checks and carries out a bridge of: a move's quote names them,
    /// and the server plans no other.
    pub(crate) const CARRIED: [Self; 3] = [Self::Relay, Self::CctpFast, Self::CctpStandard];

    /// The venue origins this crate carries a Relay bridge from through the venue's own step,
    /// named in a move's quote beside the providers: an Aster withdrawal to the session's BSC
    /// wallet, then that wallet's deposit; a Lighter transfer to Relay's account, which the
    /// session signs once and LaMarge's key sends.
    pub(crate) const ORIGINS: [&str; 2] = ["relay_from_aster", "relay_from_lighter"];

    /// `providers` in [`Self::CARRIED`]'s order, each once: a move's narrowing as sent and
    /// journalled.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] naming a provider this crate does not carry out.
    pub(crate) fn narrowing(providers: &[Self]) -> Result<Vec<Self>> {
        if let Some(other) = providers.iter().find(|provider| !Self::CARRIED.contains(provider)) {
            let message = format!("bridge provider {other} is not one this crate carries out");
            return Err(Error::InvalidRequest(message.into()));
        }
        Ok(Self::CARRIED.into_iter().filter(|provider| providers.contains(provider)).collect())
    }

    /// Whether a move narrowed to `narrowed`, every carried provider without it, may bridge
    /// through this provider.
    pub(crate) fn allowed(&self, narrowed: Option<&[Self]>) -> bool {
        Self::CARRIED.contains(self) && narrowed.is_none_or(|list| list.contains(self))
    }

    /// A move quote's `providers`: the carried providers `narrowed` allows, then the venue
    /// origins, which extend Relay, when it allows Relay.
    pub(crate) fn query(narrowed: Option<&[Self]>) -> String {
        let allowed = Self::CARRIED.iter().filter(|provider| provider.allowed(narrowed));
        let mut names: Vec<&str> = allowed.map(Self::as_str).collect();
        if Self::Relay.allowed(narrowed) {
            names.extend(Self::ORIGINS);
        }
        names.join(",")
    }
}

open_enum! {
    /// Why a move's plan cannot take a candidate: LaMarge's makers' reason
    /// ([`LamargeUnavailable`]) or a provider's ([`BridgeUnavailable`]).
    pub enum CandidateUnavailable {
        /// No LaMarge route between the endpoints.
        NoRoute = "no_route",
        /// No maker fills at the floor rate.
        NoLiquidity = "no_liquidity",
        /// The destination account cannot receive yet.
        NoDeposit = "no_deposit",
        /// The account is not admitted.
        NotAdmitted = "not_admitted",
        /// A venue or chain is unhealthy.
        Unhealthy = "unhealthy",
        /// The pair's fee is above `max_fee_bps`.
        FeeConsent = "fee_consent",
        /// The provider lacks the liquidity.
        InsufficientLiquidity = "insufficient_liquidity",
        /// Below the provider's or the venue's minimum.
        BelowMinimum = "below_minimum",
        /// No such bridge for these endpoints.
        Unsupported = "unsupported",
        /// A portfolio-margin Hyperliquid account, or one in an unsupported mode, cannot be the
        /// origin.
        HyperliquidMode = "hyperliquid_mode",
        /// The provider did not answer in time.
        ProviderUnavailable = "provider_unavailable",
        /// The provider's guaranteed output misses the part's floor.
        Slippage = "slippage",
        /// The deployment has no such provider.
        Disabled = "disabled",
        /// Over five minutes, which the fast mode leaves out: its figures are kept.
        Slow = "slow",
        /// From Aster, the payer holds too little BNB on BSC for the bridge's approval and
        /// deposit.
        GasShort = "gas_short",
    }
}

open_enum! {
    /// Why a move's plan took its candidate over the others its mode allows.
    pub enum ChosenBecause {
        /// No other is valued as much.
        DeliversMost = "delivers_most",
        /// A bridge is valued as much: LaMarge's makers stay, whatever the ETA.
        MakersOnTie = "makers_on_tie",
        /// Another bridge is valued as much, and is slower.
        SoonerOnTie = "sooner_on_tie",
        /// No other is allowed.
        OnlyRoute = "only_route",
    }
}

open_enum! {
    /// What a step of a candidate's path does.
    pub enum MoveStepKind {
        /// A Polygon native-USDC wallet's conversion into pUSD before LaMarge's take.
        Conversion = "conversion",
        /// A take of LaMarge's makers.
        Take = "take",
        /// The origin account's withdrawal to the payer's wallet the bridge leaves from.
        Withdrawal = "withdrawal",
        /// The provider's bridge.
        Bridge = "bridge",
        /// The deposit into the destination account by the bridge's own calls.
        Deposit = "deposit",
    }
}

open_enum! {
    /// How a move's plan ranks LaMarge's makers and bridges.
    pub enum MoveMode {
        /// Leaves out routes expected to take over five minutes, then takes what delivers the
        /// most. The server's default.
        Fast = "fast",
        /// Takes what delivers the most, slow routes included.
        Cheapest = "cheapest",
    }
}

open_enum! {
    /// A move's lifecycle.
    pub enum MoveState {
        /// Parts may still be added.
        Open = "open",
        /// Closed, with a part still running.
        Settling = "settling",
        /// Closed, every part final.
        Final = "final",
    }
}

open_enum! {
    /// A bridge's lifecycle.
    pub enum BridgeState {
        /// Quoted, nothing signed.
        Prepared = "prepared",
        /// Signatures received, or the deposit prompt fenced.
        Submitting = "submitting",
        /// The provider saw the deposit.
        Pending = "pending",
        /// Delivered.
        Completed = "completed",
        /// Refunded (`Bridge::refund` says what and where).
        Refunded = "refunded",
        /// Debited, neither filled nor refunded: contact the provider with `request_id`.
        Stuck = "stuck",
        /// Nothing debited.
        Failed = "failed",
        /// Nothing signed or fenced in time.
        Expired = "expired",
    }
}

/// A move's plan: what LaMarge fills now, what a bridge would carry of the rest. Reserves
/// nothing; each part is quoted again before signing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MoveQuote {
    /// The mode the plan was ranked under; `None` for a request naming none, which gets the plan
    /// from before modes (LaMarge first, Relay for the rest).
    #[serde(deserialize_with = "super::required")]
    pub mode: Option<MoveMode>,
    /// LaMarge's part; also `None`, without `lamarge_unavailable`, when one bridge of the whole
    /// amount delivers more under the mode.
    #[serde(deserialize_with = "super::required")]
    pub lamarge: Option<LamargePart>,
    /// Why LaMarge takes no part.
    #[serde(deserialize_with = "super::required")]
    pub lamarge_unavailable: Option<LamargeUnavailable>,
    /// The bridge's part, an estimate.
    #[serde(deserialize_with = "super::required")]
    pub bridge: Option<BridgeQuote>,
    /// Why no bridge carries the rest.
    #[serde(deserialize_with = "super::required")]
    pub bridge_unavailable: Option<BridgeUnavailable>,
    /// What neither part carries, in the origin token's base units.
    pub unallocated: Amount,
    /// Why.
    #[serde(deserialize_with = "super::required")]
    pub unallocated_reason: Option<String>,
    /// What the plan is expected to deliver, in the destination token's base units.
    pub amount_out: Amount,
    /// When the plan is expected to deliver: its slowest part.
    pub eta_seconds: u64,
    /// Each mode's plan, to show what one gains on the other; `None` without a mode.
    #[serde(deserialize_with = "super::required")]
    pub modes: Option<MovePlans>,
    /// Every option the mode's plan ranked, its own marked: LaMarge's makers with the best
    /// bridge of what they leave, then each provider's bridge of the whole amount. `None`
    /// without a mode, from a server before it, and where they don't read as this version
    /// knows them.
    #[serde(default, deserialize_with = "candidates_or_none")]
    pub candidates: Option<Vec<MoveCandidate>>,
}

/// A quote's or a plan's `candidates`, which only say what the plan compared and steer nothing:
/// a shape this version doesn't read is `None`, with a warning, never a quote or a journalled
/// plan refused for it.
pub(crate) fn candidates_or_none<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<MoveCandidate>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let Some(read) = Option::<Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    match serde_json::from_value(read) {
        Ok(candidates) => Ok(Some(candidates)),
        Err(error) => {
            tracing::warn!(%error, "a move plan's candidates don't read: left out");
            Ok(None)
        }
    }
}

/// An option a move's plan ranked under its mode. Amounts but `unallocated` are in the
/// destination token's base units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MoveCandidate {
    /// Whether LaMarge's makers take part.
    pub lamarge: bool,
    /// The bridge it takes: of what LaMarge's makers leave beside them, else of the whole
    /// amount; `None` for the makers alone.
    #[serde(deserialize_with = "super::required")]
    pub provider: Option<BridgeProvider>,
    /// Expected; `None` when it delivers nothing.
    #[serde(deserialize_with = "super::required")]
    pub amount_out: Option<Amount>,
    /// What the plan ranks it by: `amount_out` less the payer's own gas where priced.
    #[serde(deserialize_with = "super::required")]
    pub value: Option<Amount>,
    /// Its slowest part's estimate, in seconds.
    #[serde(deserialize_with = "super::required")]
    pub eta_seconds: Option<u64>,
    /// What each party keeps.
    #[serde(deserialize_with = "super::required")]
    pub fees: Option<MoveCandidateFees>,
    /// What it leaves at the origin, in the origin token's base units.
    pub unallocated: Amount,
    /// Why.
    #[serde(deserialize_with = "super::required")]
    pub unallocated_reason: Option<String>,
    /// Its path in order, LaMarge's takes before the bridge of what they leave.
    pub steps: Vec<MoveStep>,
    /// Why the plan cannot take it.
    #[serde(deserialize_with = "super::required")]
    pub unavailable: Option<CandidateUnavailable>,
    /// The plan's own.
    pub chosen: bool,
    /// Why the plan took it, on the chosen one.
    #[serde(deserialize_with = "super::required")]
    pub chosen_because: Option<ChosenBecause>,
}

/// What each party keeps of a [`MoveCandidate`], in the destination token's base units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MoveCandidateFees {
    /// LaMarge's makers' part: what it takes, valued at par, less what it delivers.
    pub lamarge: Amount,
    /// The bridge's provider.
    pub provider: Amount,
    /// The payer's own transactions on the origin chain; `None` without a bridge, or when not
    /// priced.
    #[serde(deserialize_with = "super::required")]
    pub gas: Option<Amount>,
    /// The origin, before the bridge.
    pub origin: Amount,
}

/// A step of a [`MoveCandidate`]'s path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MoveStep {
    /// What it does.
    pub kind: MoveStepKind,
    /// Where it starts.
    pub from: MoveEndpoint,
    /// Where it ends.
    pub to: MoveEndpoint,
    /// A bridge's provider.
    #[serde(deserialize_with = "super::required")]
    pub provider: Option<BridgeProvider>,
    /// What it keeps, in the destination token's base units; `None` for a step whose cost is
    /// its bridge's.
    #[serde(deserialize_with = "super::required")]
    pub fee: Option<Amount>,
    /// Its own estimate, in seconds; `None` where it is part of the bridge's, or not known.
    #[serde(deserialize_with = "super::required")]
    pub eta_seconds: Option<u64>,
}

/// Each mode's plan of a [`MoveQuote`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MovePlans {
    /// Under [`MoveMode::Fast`]; `None` when it delivers nothing.
    #[serde(deserialize_with = "super::required")]
    pub fast: Option<MovePlanSummary>,
    /// Under [`MoveMode::Cheapest`]; `None` when it delivers nothing.
    #[serde(deserialize_with = "super::required")]
    pub cheapest: Option<MovePlanSummary>,
}

/// What a mode's plan delivers and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MovePlanSummary {
    /// Expected, in the destination token's base units.
    pub amount_out: Amount,
    /// Expected seconds to delivery.
    pub eta_seconds: u64,
    /// Whether LaMarge's makers take part.
    pub lamarge: bool,
    /// The bridge it takes.
    #[serde(deserialize_with = "super::required")]
    pub provider: Option<BridgeProvider>,
}

/// LaMarge's part of a [`MoveQuote`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LamargePart {
    /// The route that fills it.
    pub route: Route,
    /// What it takes from the origin, in the origin token's base units (a Polygon native-USDC
    /// origin's conversion input).
    pub budget: Amount,
    /// Expected seconds to delivery: an estimate of a minute per take.
    pub eta_seconds: u64,
}

/// A bridge's part of a [`MoveQuote`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BridgeQuote {
    /// The provider.
    pub provider: BridgeProvider,
    /// In the origin token's base units.
    pub amount_in: Amount,
    /// Expected, in the destination token's base units.
    pub amount_out: Amount,
    /// Guaranteed by the provider.
    pub minimum_out: Amount,
    /// The least a Polymarket, GMX or Aster account is credited; it is credited the whole output.
    #[serde(deserialize_with = "super::required")]
    pub account_credit: Option<Amount>,
    /// What reaches the recipient's wallet beside the account, expected: zero.
    #[serde(deserialize_with = "super::required")]
    pub wallet_surplus: Option<Amount>,
    /// What each party keeps, in the destination token's base units.
    pub fees: BridgeFees,
    /// Expected seconds to delivery, the provider's estimate.
    pub eta_seconds: u64,
}

/// What each party keeps of a bridge, in the destination token's base units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BridgeFees {
    /// The provider.
    pub provider: Amount,
    /// The payer's own transactions on the origin chain; `None` when not priced.
    #[serde(deserialize_with = "super::required")]
    pub gas: Option<Amount>,
    /// The origin, before the bridge.
    pub origin: Amount,
}

/// A part attached to a move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MovePart {
    /// The transfer, withdrawal or direct operation.
    pub id: Uuid,
    /// Whether it moves nothing more.
    #[serde(rename = "final")]
    pub is_final: bool,
    /// A move's Aster withdrawal to BSC, not refused: its own arrival in the payer's wallet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrival: Option<WithdrawalArrival>,
}

open_enum! {
    /// Where a move's Aster withdrawal stands on BSC.
    pub enum ArrivalState {
        /// Not seen arriving yet.
        Waiting = "waiting",
        /// Aster's payout of exactly `amount` reached the payer.
        Arrived = "arrived",
        /// Never seen an hour after its relay: its move ends rather than wait.
        Unseen = "unseen",
    }
}

/// A move's Aster withdrawal followed to its own arrival in the payer's BSC wallet: the first USDT
/// transfer to the payer of exactly `amount`, mined after it was recorded, that no other
/// withdrawal holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct WithdrawalArrival {
    /// Where it stands.
    pub state: ArrivalState,
    /// What it delivers on BSC: the amount withdrawn less `fee`.
    pub amount: Amount,
    /// Aster's fee, on top of `amount`.
    pub fee: Amount,
    /// The transfer that arrived.
    #[serde(deserialize_with = "super::required")]
    pub tx_hash: Option<String>,
}

/// A move: its terms and every part attached to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Move {
    /// The move.
    pub id: MoveId,
    /// The caller's id.
    pub client_move_id: ClientId,
    /// The origin.
    pub from: MoveEndpoint,
    /// The destination.
    pub to: MoveEndpoint,
    /// Everything it takes from the origin, in the origin token's base units.
    pub amount_in: Amount,
    /// The least delivered over all parts, in the destination token's base units.
    pub min_out: Amount,
    /// Who pays.
    pub payer: Address,
    /// An address, or a Lighter account index.
    pub recipient: String,
    /// The highest taker fee LaMarge's part accepts.
    #[serde(deserialize_with = "super::required")]
    pub max_fee_bps: Option<Bps>,
    /// Root transfers (a route's continuation is its root's).
    pub transfers: Vec<MovePart>,
    /// Withdrawals feeding a bridge.
    pub withdrawals: Vec<MovePart>,
    /// GMX direct withdrawals feeding a bridge.
    pub direct: Vec<MovePart>,
    /// Bridges.
    pub bridges: Vec<Bridge>,
    /// When the client declared no more parts.
    #[serde(deserialize_with = "super::required")]
    pub closed_at: Option<DateTime<Utc>>,
    /// What no part carries, as declared on closing.
    #[serde(deserialize_with = "super::required")]
    pub unallocated: Option<Amount>,
    /// Why.
    #[serde(deserialize_with = "super::required")]
    pub unallocated_reason: Option<String>,
    /// Its lifecycle.
    pub state: MoveState,
    /// When it was created.
    pub created_at: DateTime<Utc>,
}

/// An external bridge of part of a move. Check it with
/// [`Session::sign_bridge`](crate::Session::sign_bridge) or
/// [`Session::bridge_deposit`](crate::Session::bridge_deposit) before acting on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Bridge {
    /// The bridge.
    pub id: BridgeId,
    /// Its move.
    pub move_id: MoveId,
    /// The caller's id.
    pub client_bridge_id: ClientId,
    /// The provider.
    pub provider: BridgeProvider,
    /// The provider's request id, for its support.
    pub request_id: B256,
    /// Its lifecycle.
    pub state: BridgeState,
    /// The origin.
    pub from: MoveEndpoint,
    /// The destination.
    pub to: MoveEndpoint,
    /// In the origin token's base units.
    pub amount_in: Amount,
    /// Its floor, in the destination token's base units.
    pub min_out: Amount,
    /// Who pays.
    pub payer: Address,
    /// An address, or a Lighter account index.
    pub recipient: String,
    /// The provider's order, kept as served: the checks derive every payload from it.
    pub order: BridgeOrder,
    /// A `HyperCore` origin's nonce, shared by the nonce mapping and the send.
    #[serde(deserialize_with = "super::required")]
    pub nonce: Option<HyperliquidNonce>,
    /// A `HyperCore` origin's dex, which its send leaves from: `""` (perps) for a standard
    /// account, `spot` for a unified one. Absent from a server before it, which still reads.
    #[serde(default)]
    pub source_dex: Option<String>,
    /// The least a Polymarket, GMX or Aster account is credited; it is credited the whole output.
    #[serde(deserialize_with = "super::required")]
    pub account_credit: Option<Amount>,
    /// What the venue's withdrawal to the wallet the bridge leaves cost on top of `amount_in`, in
    /// the origin token's base units (Aster's fee); its floor covers both. Absent from a server
    /// before it, which still reads.
    #[serde(default)]
    pub origin_fee: Option<Amount>,
    /// A bridge from Lighter: the transfer its payer signs. Absent from a server before it.
    #[serde(default)]
    pub lighter: Option<BridgeLighter>,
    /// Delivered, once completed, in the destination token's base units.
    #[serde(deserialize_with = "super::required")]
    pub amount_out: Option<Amount>,
    /// What reached the recipient's wallet beside the account: zero.
    #[serde(deserialize_with = "super::required")]
    pub wallet_surplus: Option<Amount>,
    /// What the provider refunded, once refunded.
    #[serde(deserialize_with = "super::required")]
    pub refund: Option<BridgeRefund>,
    /// Origin transactions.
    pub origin_txs: Vec<String>,
    /// Destination transactions.
    pub destination_txs: Vec<String>,
    /// Refund transactions.
    pub refund_txs: Vec<String>,
    /// A `HyperCore` origin's send, relayed as a withdrawal.
    #[serde(deserialize_with = "super::required")]
    pub withdrawal_id: Option<WithdrawalId>,
    /// Why it failed.
    #[serde(deserialize_with = "super::required")]
    pub error: Option<String>,
    /// Why a failed bridge debited nothing; `None` in any other state. Absent from a server
    /// before it, which still reads: a failed burn is then never freed.
    #[serde(default)]
    pub failure: Option<BridgeFailure>,
    /// When an unsigned bridge expires.
    pub expires_at: DateTime<Utc>,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// The Lighter transfer of a bridge from Lighter: its payer signs `message`, LaMarge's key sends
/// it to Relay's account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BridgeLighter {
    /// The payer's account, which the transfer debits.
    pub account_index: String,
    /// LaMarge's key on that account, which signs the transfer.
    pub api_key_index: u8,
    /// That key's nonce the transfer spends.
    pub nonce: String,
    /// Lighter's L1 message of the transfer, which the payer signs with `personal_sign`.
    #[serde(deserialize_with = "super::required")]
    pub message: Option<String>,
    /// The transfer's Lighter hash once LaMarge's key signed it.
    #[serde(deserialize_with = "super::required")]
    pub tx_hash: Option<String>,
}

/// A bridge's order at its provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BridgeOrder {
    /// The order's id, as the provider hashes it.
    pub id: B256,
    /// Relay's `orderData`, verbatim.
    pub data: Value,
    /// Unix seconds.
    pub deadline: u64,
}

/// A wallet-origin bridge's funds: the payer's token balance and allowance toward the
/// provider's depository, read fresh on the origin chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BridgeFunding {
    /// The payer.
    pub owner: Address,
    /// The origin token.
    pub token: Address,
    /// The provider's depository.
    pub spender: Address,
    /// In the token's base units.
    pub balance: Amount,
    /// Toward `spender`, in the token's base units.
    pub allowance: Amount,
    /// The block read.
    pub block: u64,
    /// When it was read.
    pub observed_at: DateTime<Utc>,
}

/// What a bridge's provider refunded, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BridgeRefund {
    /// The chain.
    pub chain_id: u64,
    /// The token, as the provider names it.
    pub token: String,
    /// Who received it.
    pub recipient: String,
    /// In the token's base units.
    pub amount: Amount,
}

open_enum! {
    /// What a direct operation does.
    pub enum DirectKind {
        /// From the owner's wallet into its venue account.
        Deposit = "deposit",
        /// From the owner's GMX Account to its own address.
        Withdrawal = "withdrawal",
    }
}

open_enum! {
    /// A direct operation's lifecycle.
    pub enum DirectState {
        /// Recorded, nothing sent.
        Prepared = "prepared",
        /// Fenced or sent, not confirmed yet.
        Pending = "pending",
        /// Its transaction confirmed: `received` arrived.
        Confirmed = "confirmed",
        /// Its transaction reverted.
        Failed = "failed",
        /// Nothing confirmed by its deadline.
        Expired = "expired",
    }
}

/// An operation its owner sends itself, recorded and followed by LaMarge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DirectOperation {
    /// The move it feeds a bridge for.
    #[serde(deserialize_with = "super::required")]
    pub move_id: Option<MoveId>,
    /// The operation.
    pub id: Uuid,
    /// The caller's id.
    pub client_operation_id: ClientId,
    /// The venue.
    pub venue: VenueId,
    /// What it does.
    pub kind: DirectKind,
    /// The chain it is sent on.
    pub chain_id: u64,
    /// The venue's escrow there.
    pub escrow: Address,
    /// Who sends it.
    pub owner: Address,
    /// Who receives.
    pub recipient: Address,
    /// The token moved.
    pub token: Address,
    /// In the token's base units.
    pub amount: Amount,
    /// The least received.
    pub min_out: Amount,
    /// Its nonce.
    pub nonce: Amount,
    /// Unix seconds.
    pub deadline: Amount,
    /// Its lifecycle.
    pub state: DirectState,
    /// Transaction hashes reported for it.
    pub attempts: Vec<String>,
    /// The confirmed transaction.
    #[serde(deserialize_with = "super::required")]
    pub tx_hash: Option<B256>,
    /// What it delivered, once confirmed.
    #[serde(deserialize_with = "super::required")]
    pub received: Option<Amount>,
}
