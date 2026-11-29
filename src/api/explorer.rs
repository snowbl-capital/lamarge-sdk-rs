//! Explorer reads: transfers and trades, pending and settled.

use futures_core::Stream;
use serde::Deserialize;

use super::{
    Explorer, PageRequest,
    page::{every, limit_query, page_query},
};
use crate::{
    Result,
    model::{ExplorerTransfer, Page, PendingTrade, TradeHistoryRow},
    transport::{Call, ops},
    types::{TakeId, VenueId},
};

/// `call` narrowed to the session's own items when `mine`.
fn scoped(call: Call<'_>, mine: bool) -> Call<'_> {
    if mine { call.query("scope", "mine") } else { call }
}

/// A list answer `{"data": [...]}`.
#[derive(Deserialize)]
struct Data<T> {
    data: Vec<T>,
}

impl<'a> Explorer<'a> {
    /// Narrows a call to the session's own items when the handle has one.
    fn scoped(&self, call: Call<'a>) -> Call<'a> {
        scoped(call, self.auth.is_some())
    }

    /// One page of transfers, newest first (`GET /v1/explorer/transfers`).
    pub async fn transfers(&self, page: &PageRequest) -> Result<Page<ExplorerTransfer>> {
        let call = page_query(self.scoped(Call::new(&ops::GET_EXPLORER_TRANSFERS)), page);
        self.inner.send(call, self.auth).await
    }

    /// Every transfer, newest first, reading pages of `page_size` (clamped to `1..=500`) as
    /// consumed. The stream owns what it needs, so it outlives the handle.
    pub fn transfers_stream(
        &self,
        page_size: u16,
    ) -> impl Stream<Item = Result<ExplorerTransfer>> + Send + Unpin + 'static {
        let mine = self.auth.is_some();
        every(self.inner, self.auth, PageRequest::first(page_size), move || {
            scoped(Call::new(&ops::GET_EXPLORER_TRANSFERS), mine)
        })
    }

    /// Transfers with an execution in flight, newest first, at most `limit` (1 to 500; server
    /// default 100) (`GET /v1/explorer/transfers/pending`).
    pub async fn pending_transfers(&self, limit: Option<u16>) -> Result<Vec<ExplorerTransfer>> {
        let call = limit_query(self.scoped(Call::new(&ops::GET_EXPLORER_PENDING_TRANSFERS)), limit);
        let list: Data<ExplorerTransfer> = self.inner.send(call, self.auth).await?;
        Ok(list.data)
    }

    /// A transfer's public receipt, by its first take (`GET /v1/explorer/transfers/{id}`).
    pub async fn transfer(&self, id: TakeId) -> Result<ExplorerTransfer> {
        let call = Call::new(&ops::GET_EXPLORER_TRANSFER).segment(id);
        self.inner.send(call, None).await
    }

    /// One page of settled trades, newest first, of every pair or only between the venues of
    /// `pair` in either direction (`GET /v1/trades/history`).
    pub async fn trades(
        &self,
        page: &PageRequest,
        pair: Option<(&VenueId, &VenueId)>,
    ) -> Result<Page<TradeHistoryRow>> {
        let mut call = page_query(self.scoped(Call::new(&ops::GET_TRADE_HISTORY)), page);
        if let Some((a, b)) = pair {
            call = call.query("a", a).query("b", b);
        }
        self.inner.send(call, self.auth).await
    }

    /// Signed trades not yet final, newest first, at most `limit` (1 to 500; server default
    /// 100) (`GET /v1/trades/pending`).
    pub async fn pending_trades(&self, limit: Option<u16>) -> Result<Vec<PendingTrade>> {
        let call = limit_query(self.scoped(Call::new(&ops::GET_PENDING_TRADES)), limit);
        let list: Data<PendingTrade> = self.inner.send(call, self.auth).await?;
        Ok(list.data)
    }
}

#[cfg(test)]
mod tests;
