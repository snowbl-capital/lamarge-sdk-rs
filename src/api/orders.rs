//! Order reads, order history and per-order quote cancellation.

use futures_core::Stream;

use super::{
    Orders, PageRequest,
    page::{every, history},
};
use crate::{
    Result,
    model::{Order, OrderHistoryRow, Page, QuoteCancellation},
    transport::{Call, ops},
    types::{ClientId, OrderId},
};

impl Orders<'_> {
    /// Pools, open and funded orders plus the latest 50 closed or failed, oldest first; with
    /// `client_order_id`, that one. Over 1000 the server answers `SNAPSHOT_TOO_LARGE`: use
    /// [`history`](Self::history).
    pub async fn list(&self, client_order_id: Option<&ClientId>) -> Result<Vec<Order>> {
        let call = Call::new(&ops::GET_ORDERS).query_opt("client_order_id", client_order_id);
        self.inner.send(call, self.auth).await
    }

    /// One order.
    pub async fn get(&self, id: OrderId) -> Result<Order> {
        self.inner.send(Call::new(&ops::GET_ORDER).segment(id), self.auth).await
    }

    /// Removes the order from admission; advances its `cancel_epoch` on every call.
    pub async fn cancel_quotes(&self, id: OrderId) -> Result<QuoteCancellation> {
        self.inner.send(Call::new(&ops::DELETE_QUOTES).segment(id), self.auth).await
    }

    /// One page of order history, newest first.
    pub async fn history(&self, page: &PageRequest) -> Result<Page<OrderHistoryRow>> {
        history(self.inner, self.auth, &ops::GET_ORDER_HISTORY, page).await
    }

    /// Every order, newest first, in pages of `page_size` (clamped to `1..=500`).
    pub fn history_stream(
        &self,
        page_size: u16,
    ) -> impl Stream<Item = Result<OrderHistoryRow>> + Send + Unpin + 'static {
        every(self.inner, self.auth, PageRequest::first(page_size), || {
            Call::new(&ops::GET_ORDER_HISTORY)
        })
    }
}

#[cfg(test)]
mod tests;
