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
    /// The chains `venue` (Aster) can withdraw to, each with its limit and fee, read now.
    pub async fn chains(&self, venue: &VenueId) -> Result<WithdrawalChains> {
        let call = Call::new(&ops::GET_WITHDRAWAL_CHAINS).query("venue", venue);
        self.inner.send(call, self.auth).await
    }

    /// One page of the session's withdrawals and sends, newest first.
    pub async fn history(&self, page: &PageRequest) -> Result<Page<WithdrawalHistoryRow>> {
        history(self.inner, self.auth, &ops::GET_WITHDRAWAL_HISTORY, page).await
    }

    /// Every withdrawal, newest first, in pages of `page_size` (clamped to `1..=500`).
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
