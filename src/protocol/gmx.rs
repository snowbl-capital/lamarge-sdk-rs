//! GMX's own withdrawal: funds leave a GMX Account only by its owner's `transferOut` on GMX's
//! `MultichainTransferRouter`, which LaMarge never relays. The SDK rebuilds the call from the
//! amount alone, never from calldata the API supplies.

use alloy_primitives::{Bytes, U256};
use alloy_sol_types::SolCall;

use super::relay::GMX_ROUTER;
use crate::deployments;

alloy_sol_types::sol! {
    /// GMX's `BridgeOutParams`.
    struct BridgeOutParams {
        address token;
        uint256 amount;
        uint256 minAmountOut;
        address provider;
        bytes data;
    }

    function transferOut(BridgeOutParams params);
}

/// GMX's `MultichainTransferRouter` on Arbitrum.
pub(crate) const TRANSFER_ROUTER: alloy_primitives::Address = GMX_ROUTER;

/// `transferOut((token, amount, 0, 0x0, 0x))`: `amount` of Arbitrum USDC from the sender's GMX
/// Account to the sender's own address, never elsewhere.
pub(crate) fn transfer_out(amount: U256) -> Bytes {
    let params = BridgeOutParams {
        token: deployments::GMX.token,
        amount,
        minAmountOut: U256::ZERO,
        provider: alloy_primitives::Address::ZERO,
        data: Bytes::new(),
    };
    transferOutCall { params }.abi_encode().into()
}

#[cfg(test)]
mod tests;
