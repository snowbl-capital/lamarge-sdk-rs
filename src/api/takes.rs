//! Take reads, cancellation and take history.

use futures_core::Stream;

use super::{
    PageRequest, Takes,
    page::{every, history},
};
use crate::{
    Result,
    model::{Page, TakeHistoryRow, TakePreparation},
    transport::{Call, ops},
    types::TakeId,
};

/// The most takes a take history page returns.
const TAKE_PAGE_MAX: u16 = 100;

impl Takes<'_> {
    /// A take and what it still needs signed.
    pub async fn get(&self, id: TakeId) -> Result<TakePreparation> {
        self.inner.send(Call::new(&ops::GET_TAKE).segment(id), self.auth).await
    }

    /// Cancels a take until its signature is accepted: its unsigned fills expire, releasing
    /// their inventory. Repeats succeed.
    pub async fn cancel(&self, id: TakeId) -> Result<()> {
        self.inner.send(Call::new(&ops::DELETE_TAKE).segment(id), self.auth).await
    }

    /// One page of the session's takes, newest first; at most 100 per page (a larger limit is
    /// lowered).
    pub async fn history(&self, page: &PageRequest) -> Result<Page<TakeHistoryRow>> {
        history(self.inner, self.auth, &ops::GET_TAKE_HISTORY, &capped(page)).await
    }

    /// Every take, newest first, in pages of `page_size` (clamped to `1..=100`).
    pub fn history_stream(
        &self,
        page_size: u16,
    ) -> impl Stream<Item = Result<TakeHistoryRow>> + Send + Unpin + 'static {
        let first = PageRequest::first(page_size.min(TAKE_PAGE_MAX));
        every(self.inner, self.auth, first, || Call::new(&ops::GET_TAKE_HISTORY))
    }
}

/// `page` with its limit lowered to what take history allows.
fn capped(page: &PageRequest) -> PageRequest {
    let limit = page.limit.map(|limit| limit.min(TAKE_PAGE_MAX));
    PageRequest { after: page.after.clone(), limit }
}

#[cfg(test)]
mod tests;
