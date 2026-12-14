//! Moves: a plan, then the record every part of a move attaches to.

use alloy_primitives::Address;
use serde::{Deserialize, Serialize};

use super::Moves;
use crate::{
    Result,
    model::{BridgeProvider, Move, MoveEndpoint, MoveMode, MoveQuote},
    transport::{Call, ops},
    types::{Amount, Bps, ClientId, MoveId},
};

/// Who a move or bridge delivers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MoveRecipient {
    /// An address: a venue account's owner, or a wallet.
    Address(Address),
    /// A Lighter account and the owner Lighter's public API must report for it, read before
    /// anything is signed or sent to it.
    LighterAccount {
        /// The account index.
        index: u64,
        /// Its expected owner.
        owner: Address,
    },
}

impl MoveRecipient {
    /// As the API writes it: an address, or a Lighter account index.
    pub(crate) fn wire(&self) -> String {
        match self {
            Self::Address(address) => format!("{address:#x}"),
            Self::LighterAccount { index, .. } => index.to_string(),
        }
    }
}

/// What [`Moves::quote`] plans: `amount_in` from `from` to `to`, at least `min_out` over all
/// parts. Reserves nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveQuery {
    from: MoveEndpoint,
    to: MoveEndpoint,
    amount_in: Amount,
    min_out: Amount,
    recipient: MoveRecipient,
    payer: Option<Address>,
    max_fee_bps: Option<Bps>,
    mode: MoveMode,
    providers: Option<Vec<BridgeProvider>>,
}

impl MoveQuery {
    /// Plans `amount_in` (in `from`'s token base units) for at least `min_out` (in `to`'s) to
    /// `recipient`.
    pub fn new(
        from: MoveEndpoint,
        to: MoveEndpoint,
        amount_in: Amount,
        min_out: Amount,
        recipient: MoveRecipient,
    ) -> Self {
        Self {
            from,
            to,
            amount_in,
            min_out,
            recipient,
            payer: None,
            max_fee_bps: None,
            mode: MoveMode::Fast,
            providers: None,
        }
    }

    /// The paying address; the server's default is the master address.
    #[must_use]
    pub fn payer(mut self, payer: Address) -> Self {
        self.payer = Some(payer);
        self
    }

    /// The highest taker fee LaMarge's part accepts; unset, it pays no fee.
    #[must_use]
    pub fn max_fee_bps(mut self, bps: Bps) -> Self {
        self.max_fee_bps = Some(bps);
        self
    }

    /// How the plan ranks LaMarge's makers and bridges: [`MoveMode::Fast`] unless set, the mode
    /// [`Session::move_funds`](crate::Session::move_funds) plans with by default, so a preview
    /// shows the plan a run executes.
    #[must_use]
    pub fn mode(mut self, mode: MoveMode) -> Self {
        self.mode = mode;
        self
    }

    /// Narrows the bridge providers the plan may take to `providers`, among those this crate
    /// carries out ([`BridgeProvider::Relay`], [`BridgeProvider::CctpFast`],
    /// [`BridgeProvider::CctpStandard`]), every one unless set. None leaves LaMarge's makers
    /// alone: the rest is unallocated, [`BridgeUnavailable::Unsupported`]. The venue origins,
    /// Aster and Lighter, extend Relay and are named only with it.
    ///
    /// [`BridgeUnavailable::Unsupported`]: crate::model::BridgeUnavailable::Unsupported
    #[must_use]
    pub fn providers(mut self, providers: impl IntoIterator<Item = BridgeProvider>) -> Self {
        self.providers = Some(providers.into_iter().collect());
        self
    }
}

/// `POST /v1/moves`: a move's terms, the one id every part attaches to.
///
/// Persist it before the first call: the same `client_move_id` and terms return the move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveRequest {
    pub(crate) client_move_id: ClientId,
    pub(crate) from: MoveEndpoint,
    pub(crate) to: MoveEndpoint,
    pub(crate) amount_in: Amount,
    pub(crate) min_out: Amount,
    pub(crate) payer: Address,
    pub(crate) recipient: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) max_fee_bps: Option<Bps>,
}

impl MoveRequest {
    /// A move named `id` of `amount_in` (in `from`'s token base units) from `payer`, delivering
    /// at least `min_out` (in `to`'s) to `recipient` over all its parts.
    pub fn new(
        id: ClientId,
        from: MoveEndpoint,
        to: MoveEndpoint,
        amount_in: Amount,
        min_out: Amount,
        payer: Address,
        recipient: &MoveRecipient,
    ) -> Self {
        Self {
            client_move_id: id,
            from,
            to,
            amount_in,
            min_out,
            payer,
            recipient: recipient.wire(),
            max_fee_bps: None,
        }
    }

    /// The highest taker fee LaMarge's part accepts.
    #[must_use]
    pub fn max_fee_bps(mut self, bps: Bps) -> Self {
        self.max_fee_bps = Some(bps);
        self
    }
}

#[derive(Serialize)]
struct CloseBody<'a> {
    unallocated: Amount,
    #[serde(skip_serializing_if = "Option::is_none")]
    unallocated_reason: Option<&'a str>,
}

impl Moves<'_> {
    /// What LaMarge's makers fill now and what a bridge would carry of the rest, at the floor
    /// rate `min_out / amount_in`, against one bridge of the whole amount: under the query's
    /// mode, the plan that delivers the most, through the bridge providers and from the venue
    /// origins this crate carries out only, as [`MoveQuery::providers`] narrows them. Reserves
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest) before any request when the
    /// query names a provider this crate does not carry out.
    pub async fn quote(&self, query: &MoveQuery) -> Result<MoveQuote> {
        let narrowed = query.providers.as_deref().map(BridgeProvider::narrowing).transpose()?;
        let mut call = Call::new(&ops::QUOTE_MOVE);
        for (venue, chain, token, endpoint) in [
            ("from", "from_chain_id", "from_token", &query.from),
            ("to", "to_chain_id", "to_token", &query.to),
        ] {
            call = call.query(venue, &endpoint.venue);
            if let Some(id) = endpoint.chain_id {
                call = call.query(chain, id);
            }
            if let Some(address) = endpoint.token {
                call = call.query(token, format_args!("{address:#x}"));
            }
        }
        call = call
            .query("amount_in", query.amount_in)
            .query("min_out", query.min_out)
            .query("recipient", query.recipient.wire());
        if let Some(payer) = query.payer {
            call = call.query("payer", format_args!("{payer:#x}"));
        }
        if let Some(bps) = query.max_fee_bps {
            call = call.query("max_fee_bps", bps.get());
        }
        call = call.query("mode", &query.mode);
        call = call.query("providers", BridgeProvider::query(narrowed.as_deref()));
        self.inner.send(call, self.auth).await
    }

    /// Records a move's terms (idempotent by `client_move_id`); reserves and moves nothing.
    pub async fn create(&self, request: &MoveRequest) -> Result<Move> {
        self.inner.send(Call::new(&ops::CREATE_MOVE).json(request)?, self.auth).await
    }

    /// A move and its parts.
    pub async fn get(&self, id: MoveId) -> Result<Move> {
        self.inner.send(Call::new(&ops::GET_MOVE).segment(id), self.auth).await
    }

    /// Declares that no part will be added, with what no part carries (in the origin token's
    /// base units) and why. Idempotent with the same terms; refused while a bridge is prepared.
    pub async fn close(
        &self,
        id: MoveId,
        unallocated: Amount,
        reason: Option<&str>,
    ) -> Result<Move> {
        let body = CloseBody { unallocated, unallocated_reason: reason };
        let call = Call::new(&ops::CLOSE_MOVE).segment(id).json(&body)?;
        self.inner.send(call, self.auth).await
    }
}

#[cfg(test)]
mod tests;
