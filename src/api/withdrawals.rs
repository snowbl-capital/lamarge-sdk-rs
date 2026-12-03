//! Withdrawal history and chains.

use futures_core::Stream;

use super::{
    PageRequest, Withdrawals,
    page::{every, history},
};
use crate::{
    Result,
    model::{Page, WithdrawalChains, WithdrawalHistoryRow},
    transport::{Call, ops},
    types::VenueId,
};

impl Withdrawals<'_> {
    /// The chains the session's account on `venue` (Aster) can withdraw to, each with its own
    /// limit and fee, read from the venue now (`GET /v1/withdrawals/chains`).
    pub async fn chains(&self, venue: &VenueId) -> Result<WithdrawalChains> {
        let call = Call::new(&ops::GET_WITHDRAWAL_CHAINS).query("venue", venue);
        self.inner.send(call, self.auth).await
    }

    /// One page of the session's withdrawals and sends, newest first.
    pub async fn history(&self, page: &PageRequest) -> Result<Page<WithdrawalHistoryRow>> {
        history(self.inner, self.auth, &ops::GET_WITHDRAWAL_HISTORY, page).await
    }

    /// Every withdrawal, newest first, reading pages of `page_size` (clamped to `1..=500`) as
    /// consumed. The stream owns what it needs, so it outlives the handle.
    pub fn history_stream(
        &self,
        page_size: u16,
    ) -> impl Stream<Item = Result<WithdrawalHistoryRow>> + Send + Unpin + 'static {
        every(self.inner, self.auth, PageRequest::first(page_size), || {
            Call::new(&ops::GET_WITHDRAWAL_HISTORY)
        })
    }
}

#[cfg(test)]
mod tests;
