//! The stable `detail` of every [`VerificationError`]: one constant each, so the set is
//! reviewable and each is covered by a tamper test.

use crate::error::{VerificationError, VerificationKind};

/// The typed data is not an object with exactly `types`, `primaryType`, `domain` and `message`.
pub(crate) const TYPED_DATA: &str = "typed_data";
pub(crate) const DOMAIN: &str = "domain";
pub(crate) const PRIMARY_TYPE: &str = "primaryType";
pub(crate) const TYPES: &str = "types";
pub(crate) const MESSAGE: &str = "message";
pub(crate) const OP: &str = "op";
pub(crate) const SIGNER: &str = "signer";
/// The payload rebuilt from the checked terms hashes differently from the server's.
pub(crate) const DIGEST: &str = "digest";
/// The clock is past the latest moment the checks allowed signing.
pub(crate) const SIGNING_WINDOW: &str = "signing window";
pub(crate) const CHALLENGE: &str = "challenge";
/// The sign-in challenge is issued too late, expired or valid too long.
pub(crate) const CHALLENGE_WINDOW: &str = "challenge window";
pub(crate) const FILLS_TAKER_FEE: &str = "fills.taker_fee";
/// A fill's swap id is another fill's, is of another kind than its delivery (wallet or venue), or
/// takes its fee on the other side than its payment says.
pub(crate) const FILLS_SWAP_ID: &str = "fills.swap_id";
/// The book is unusable for book math: a zero price term or an overflow.
pub(crate) const BOOK: &str = "book";
/// A fill's fee is above what the taker accepted.
pub(crate) const FEE_ABOVE_ACCEPTED: &str = "fee above accepted";

// Deployment and registry.
/// A listed chain differs from the pinned one: id, token, decimals, permit domain or wallet token.
pub(crate) const REGISTRY: &str = "registry";
pub(crate) const ESCROW: &str = "escrow";
pub(crate) const SETTLEMENT: &str = "settlement";
/// The listed escrows belong to several environments, or not to the one the client names.
pub(crate) const ENVIRONMENT: &str = "environment";
pub(crate) const NO_ESCROW_VENUE: &str = "no escrow venue";
pub(crate) const VENUE: &str = "venue";

// Requests to sign.
pub(crate) const TO_SIGN: &str = "to_sign";
pub(crate) const TO_SIGN_KIND: &str = "to_sign.kind";
pub(crate) const TO_SIGN_SIGNER: &str = "to_sign.signer";
pub(crate) const KIND: &str = "kind";

// Setup.
pub(crate) const SETUP_STEP: &str = "step";
pub(crate) const SETUP_KIND: &str = "step.kind";
pub(crate) const OWNER: &str = "owner";
pub(crate) const SPENDER: &str = "spender";
pub(crate) const VALUE: &str = "value";
pub(crate) const DEADLINE: &str = "deadline";
pub(crate) const AGENT_APPROVAL: &str = "agent approval";
pub(crate) const AGENT_USER: &str = "agent approval.user";
/// The agent approval's nonce is not the prepared one or not within a minute.
pub(crate) const AGENT_NONCE: &str = "agent approval.nonce";
/// The approved agent is not the environment's LaMarge agent at another address.
pub(crate) const AGENT: &str = "agent approval.agent";
/// The agent approval does not expire a year after its nonce.
pub(crate) const AGENT_EXPIRY: &str = "agent approval.expired";
/// The agent may do more than trade perps.
pub(crate) const AGENT_PERMISSIONS: &str = "agent approval.permissions";
/// The agent may be used from too many addresses or too wide a range.
pub(crate) const AGENT_ADDRESSES: &str = "agent approval.ipWhitelist";
/// The Lighter key registration is not Lighter's message for LaMarge's key on the account.
pub(crate) const LIGHTER_REGISTRATION: &str = "lighter registration";
pub(crate) const LIGHTER_OWNER: &str = "lighter registration.owner";
pub(crate) const LINKED_ACCOUNT: &str = "linked account";

// Takes.
pub(crate) const FUNDING: &str = "funding";
pub(crate) const DESTINATION: &str = "destination";
/// A wallet take's least received is not the escrow's floor for all it delivers, or a venue
/// take names one.
pub(crate) const MINIMUM_RECEIVED: &str = "minimum_received";
pub(crate) const DESTINATION_OWNER: &str = "delivery_to.owner";
pub(crate) const WALLET_FUNDS: &str = "wallet funds";
/// The wallet funds were not observed within two minutes.
pub(crate) const WALLET_FUNDS_OBSERVED_AT: &str = "wallet funds.observed_at";
pub(crate) const FILLS: &str = "fills";
pub(crate) const FILLS_ID: &str = "fills.id";
pub(crate) const FILLS_ROLE: &str = "fills.role";
pub(crate) const FILLS_FROM_VENUE: &str = "fills.from_venue";
pub(crate) const FILLS_TO_VENUE: &str = "fills.to_venue";
pub(crate) const FILLS_PAYER: &str = "fills.payer";
pub(crate) const FILLS_TAKER_RECIPIENT: &str = "fills.taker_recipient";
pub(crate) const FILLS_DESTINATION: &str = "fills.destination";
pub(crate) const FILLS_AMOUNT_IN: &str = "fills.amount_in";
pub(crate) const FILLS_AMOUNT_OUT: &str = "fills.amount_out";
/// A fill delivers inside a venue to another account than the recipient's, or through an
/// escrow to an account.
pub(crate) const FILLS_DELIVERY_TO: &str = "fills.delivery_to";
pub(crate) const FILLS_PAY_BY: &str = "fills.pay_by";
pub(crate) const FILLS_T1: &str = "fills.t1";
pub(crate) const FILLS_T2: &str = "fills.t2";
pub(crate) const AMOUNT_IN: &str = "amount_in";
pub(crate) const AMOUNT_OUT: &str = "amount_out";
pub(crate) const PAYER: &str = "payer";
pub(crate) const FILL_ID: &str = "fill_id";
pub(crate) const PAYMENTS: &str = "payments";
pub(crate) const PAYMENTS_SWAP_ID: &str = "payments.swapId";
pub(crate) const PAYMENTS_PAYER: &str = "payments.payer";
pub(crate) const PAYMENTS_RECIPIENT: &str = "payments.recipient";
pub(crate) const PAYMENTS_HASHLOCK: &str = "payments.hashlock";
pub(crate) const PAYMENTS_AMOUNT: &str = "payments.amount";
pub(crate) const PAYMENTS_REFUND_AT: &str = "payments.refundAt";
pub(crate) const PAYMENTS_DEADLINE: &str = "payments.deadline";
/// A payment leaves another balance than the venue's perps (or Hyperliquid's spot).
pub(crate) const PAYMENTS_DEX: &str = "payments.dex";
pub(crate) const PAYMENTS_ORDER_ID: &str = "payments.orderId";
pub(crate) const PAYMENTS_SEQUENCE: &str = "payments.sequence";
pub(crate) const PAYMENTS_AMOUNT_OUT: &str = "payments.amountOut";
pub(crate) const PAYMENTS_RECEIVE_RECIPIENT: &str = "payments.receiveRecipient";
pub(crate) const PAYMENTS_RECEIVE: &str = "payments.receive";
pub(crate) const DEPOSIT: &str = "deposit";
pub(crate) const LIGHTER_TRANSFER: &str = "lighter transfer";
pub(crate) const LIGHTER_KEY: &str = "lighter transfer.api_key_index";
/// Lighter's fee on the transfer is above 1 USDC.
pub(crate) const LIGHTER_FEE: &str = "lighter transfer.usdc_fee";
pub(crate) const LIGHTER_MAKER_ACCOUNT: &str = "lighter transfer.to_account_index";
pub(crate) const LIGHTER_PAYER_ACCOUNT: &str = "lighter transfer.from_account_index";
pub(crate) const ASTER_TRANSFER: &str = "aster transfer";
/// The Aster transfer's nonce is not within the window LaMarge relays it in.
pub(crate) const ASTER_NONCE: &str = "aster transfer.nonce";

// Transfers.
pub(crate) const FUNDING_PLAN: &str = "funding_plan";
/// The funding plan withdraws otherwise than its amount says, or from a wallet-funded transfer.
pub(crate) const FUNDING_WITHDRAWAL: &str = "funding_plan.withdrawal_to";
/// The funding plan was not observed within two minutes.
pub(crate) const FUNDING_OBSERVED_AT: &str = "funding_plan.observed_at";
pub(crate) const FUNDING_REQUESTS: &str = "funding_plan.requests";
pub(crate) const WALLET_FUNDING: &str = "wallet_funding";

// Withdrawals and sends.
pub(crate) const AMOUNT: &str = "amount";
pub(crate) const RECIPIENT: &str = "recipient";
pub(crate) const HYPERLIQUID_CHAIN: &str = "hyperliquidChain";
pub(crate) const TOKEN: &str = "token";
pub(crate) const FROM_SUB_ACCOUNT: &str = "fromSubAccount";
pub(crate) const SOURCE_DEX: &str = "sourceDex";
pub(crate) const DESTINATION_DEX: &str = "destinationDex";
/// A nonce is not within a minute of the clock.
pub(crate) const NONCE: &str = "nonce";
/// A timestamp is not within a minute of the clock.
pub(crate) const TS: &str = "ts";
/// A Polymarket salt is larger than a JSON number keeps exactly.
pub(crate) const SALT: &str = "salt";
pub(crate) const ACCOUNT: &str = "account";
pub(crate) const TO: &str = "to";
pub(crate) const FEE: &str = "fee";
pub(crate) const DATA: &str = "data";
pub(crate) const USER: &str = "user";
pub(crate) const TO_ADDRESS: &str = "toAddress";
pub(crate) const CLIENT_TRAN_ID: &str = "clientTranId";
pub(crate) const TYPE: &str = "type";
/// The Aster withdrawal goes to another chain than BSC.
pub(crate) const DESTINATION_CHAIN: &str = "destination Chain";
pub(crate) const ASTER_CHAIN: &str = "aster chain";

// Maker.
pub(crate) const STATE: &str = "state";
pub(crate) const CLIENT_REQUEST_ID: &str = "client_request_id";
pub(crate) const ORDER_OWNER_ADDRESS: &str = "order.owner_address";
pub(crate) const ORDER_QUOTE_SIGNER: &str = "order.quote_signer";
pub(crate) const ORDER_QUOTE_IDENTITY_ID: &str = "order.quote_identity_id";
pub(crate) const INTENT_AMOUNT: &str = "intent.amount";
pub(crate) const INTENT_QUOTE_IDENTITY_ID: &str = "intent.quote_identity_id";
pub(crate) const INTENT_FUNDING_SOURCE: &str = "intent.funding_source";
/// The preparation expects another revision than its order's or the published lines'.
pub(crate) const EXPECTED_REVISION: &str = "expected_revision";
pub(crate) const EXPIRES_AT: &str = "expires_at";
pub(crate) const ORDER_ID: &str = "order.id";
pub(crate) const EXISTING_ORDER: &str = "existing order";
pub(crate) const MAKER_CAPITAL: &str = "maker capital";
pub(crate) const ORDER: &str = "order";
pub(crate) const FUNDING_EXISTING_AVAILABLE: &str = "funding.existing_available";
pub(crate) const FUNDING_IDLE_AMOUNT: &str = "funding.idle_amount";
pub(crate) const FUNDING_WALLET_AMOUNT: &str = "funding.wallet_amount";
pub(crate) const FUNDING_VENUE_AMOUNT: &str = "funding.venue_amount";
/// The deposit is not what the available balance leaves to cover.
pub(crate) const FUNDING_DEPOSIT: &str = "funding.deposit";
pub(crate) const SEQUENCE: &str = "sequence";
pub(crate) const MARGIN_MOVE_SIGNER: &str = "margin_move.signer";
pub(crate) const MARGIN_MOVE_AMOUNT: &str = "margin_move.amount";
pub(crate) const FUND_SIGNER: &str = "fund.signer";
pub(crate) const FUND_OWNER: &str = "fund.owner";
pub(crate) const FUND_OFFER_ID: &str = "fund.offerId";
pub(crate) const FUND_AMOUNT: &str = "fund.amount";
pub(crate) const FUND_DEPOSIT: &str = "fund.deposit";
pub(crate) const FUND_QUOTE_SIGNER: &str = "fund.quoteSigner";
pub(crate) const FUND_OPERATOR: &str = "fund.operator";
/// The funding's quote floor is not above the order's last sequence.
pub(crate) const FUND_MIN_QUOTE_SEQUENCE: &str = "fund.minQuoteSequence";
pub(crate) const OFFER_ID: &str = "offerId";
pub(crate) const QUOTES: &str = "quotes";
pub(crate) const QUOTES_VENUE: &str = "quotes.venue";
pub(crate) const QUOTES_CHAIN_ID: &str = "quotes.chainId";
pub(crate) const QUOTES_TOKEN: &str = "quotes.token";
pub(crate) const QUOTES_RECIPIENT: &str = "quotes.recipient";
pub(crate) const QUOTES_SUPPLY: &str = "quotes.supply";
pub(crate) const QUOTES_RECEIVE: &str = "quotes.receive";
/// A quote's minimum fill is not the one asked, or above its supply.
pub(crate) const QUOTES_MIN_FILL: &str = "quotes.minFill";
pub(crate) const ORDERS: &str = "orders";
pub(crate) const CREDENTIAL_QUOTE_SIGNER: &str = "credential.quote_signer";
pub(crate) const CREDENTIAL_SCOPES: &str = "credential.scopes";

// Quote lines.
pub(crate) const QUOTE_IDENTITY_ID: &str = "quote_identity_id";
pub(crate) const VALID_UNTIL: &str = "valid_until";
pub(crate) const LINES: &str = "lines";
pub(crate) const DRAFTS: &str = "drafts";
pub(crate) const DRAFTS_ORDER_ID: &str = "drafts.order_id";
pub(crate) const DRAFTS_VENUE: &str = "drafts.venue";
pub(crate) const DRAFTS_QUOTES: &str = "drafts.quotes";
/// A draft's quote receives where the caller does not buy, or as no direct pair.
pub(crate) const DRAFTS_QUOTES_VENUE: &str = "drafts.quotes.venue";
pub(crate) const DRAFTS_QUOTES_RECIPIENT: &str = "drafts.quotes.recipient";
pub(crate) const DRAFTS_QUOTES_SUPPLY: &str = "drafts.quotes.supply";
pub(crate) const DRAFTS_QUOTES_RECEIVE: &str = "drafts.quotes.receive";
pub(crate) const DRAFTS_QUOTES_MIN_FILL: &str = "drafts.quotes.min_fill";
pub(crate) const QUOTE_SIZE: &str = "quote_size";
pub(crate) const POOL_STATE: &str = "pool.state";
pub(crate) const POOL_QUOTE_SIGNER: &str = "pool.quote_signer";
pub(crate) const CANCELS: &str = "cancels";

// Moves and bridges.
pub(crate) const MOVE_ID: &str = "move_id";
pub(crate) const MOVE: &str = "move";
/// The move's quote does not add up to its `amount_in`, or LaMarge's part is not the move's.
pub(crate) const MOVE_PLAN: &str = "move plan";
/// The bridge is answered with other terms than its part's, or another identity than the one
/// first journalled.
pub(crate) const BRIDGE: &str = "bridge";
/// The direct operation is answered with other terms than its request's or the pins, or another
/// identity than the one first journalled.
pub(crate) const DIRECT: &str = "direct operation";
pub(crate) const DIRECT_FUNDING: &str = "direct funding";
/// A direct amount or minimum is zero, a minimum differs from the amount of the venue's own
/// token, or a converted deposit is under one cent or its floor.
pub(crate) const DIRECT_AMOUNT: &str = "direct amount";
/// A direct operation moves a token other than the venue's, or than Polygon's native USDC
/// deposited into Polymarket.
pub(crate) const DIRECT_TOKEN: &str = "direct token";
pub(crate) const DIRECT_RECIPIENT: &str = "direct recipient";
/// A transaction is none of the direct calls (`approve`, deposit, convert, GMX `transferOut`),
/// or one encoded otherwise than the SDK builds it.
pub(crate) const DIRECT_TRANSACTION: &str = "direct transaction";
pub(crate) const BRIDGE_WALLET: &str = "bridge wallet";
pub(crate) const BRIDGE_RECIPIENT: &str = "bridge recipient";
/// The bridge's origin is not one a bridge debits (`HyperCore` or a wallet), or not the one the
/// call signs or sends from.
pub(crate) const BRIDGE_ORIGIN: &str = "bridge origin";
pub(crate) const BRIDGE_VENUE: &str = "bridge venue";
pub(crate) const BRIDGE_PROVIDER: &str = "bridge provider";
/// The bridge's funds are read for another owner, token or spender than the payer, the origin
/// token and the provider's pinned contract (Relay's depository, CCTP's `TokenMessengerV2`).
pub(crate) const BRIDGE_FUNDING: &str = "bridge funding";
pub(crate) const BRIDGE_ORDER: &str = "order.data";
pub(crate) const ORDER_VERSION: &str = "order.version";
pub(crate) const ORDER_SOLVER: &str = "order.solver";
pub(crate) const ORDER_FEES: &str = "order.fees";
pub(crate) const ORDER_INPUTS: &str = "order.inputs";
pub(crate) const ORDER_INPUT: &str = "order.inputs.payment";
pub(crate) const ORDER_AMOUNT: &str = "order.inputs.payment.amount";
/// A refund goes to someone else than the payer (or the recipient, on the destination chain),
/// or to another chain than the move's.
pub(crate) const ORDER_REFUND: &str = "order.inputs.refunds";
pub(crate) const ORDER_REFUND_EXTRA: &str = "order.inputs.refunds.extraData";
pub(crate) const ORDER_OUTPUT_CHAIN: &str = "order.output.chainId";
pub(crate) const ORDER_OUTPUT_EXTRA: &str = "order.output.extraData";
pub(crate) const ORDER_DEADLINE: &str = "order.output.deadline";
pub(crate) const BRIDGE_DEADLINE: &str = "order.deadline";
pub(crate) const ORDER_PAYMENTS: &str = "order.output.payments";
pub(crate) const ORDER_CURRENCY: &str = "order.output.payments.currency";
pub(crate) const ORDER_MINIMUM: &str = "order.output.payments.minimumAmount";
/// The payment goes to someone else than the recipient (or the router, for an account credited
/// through calls).
pub(crate) const ORDER_RECIPIENT: &str = "order.output.payments.recipient";
/// The account credit is missing, below the floor or above the guaranteed output.
pub(crate) const ACCOUNT_CREDIT: &str = "account credit";
/// The router's calls are not exactly the whole-output credit and sweep the terms rebuild, or a plain
/// payout has calls.
pub(crate) const ORDER_CALLS: &str = "order.output.calls";
pub(crate) const BURN_DOMAIN: &str = "order.data.destination_domain";
pub(crate) const BURN_MESSENGER: &str = "order.data.messenger";
pub(crate) const BURN_THRESHOLD: &str = "order.data.min_finality_threshold";
pub(crate) const BURN_AMOUNT: &str = "order.data.amount";
/// A burn's `maxFee` takes the whole amount, or leaves less than the part's floor.
pub(crate) const BURN_MAX_FEE: &str = "order.data.max_fee";
/// A burn credits someone else than the move's recipient, or mints to zero, the token or one of
/// Circle's contracts.
pub(crate) const BURN_RECIPIENT: &str = "order.data.recipient";
/// A `HyperCore` burn's dex is neither perps nor spot, or a wallet burn names one.
pub(crate) const BURN_DEX: &str = "order.data.hypercore_dex";
pub(crate) const BURN_TRANSACTIONS: &str = "order.data.transactions";
pub(crate) const BURN_APPROVE: &str = "order.data.transactions.approve";
pub(crate) const BURN: &str = "order.data.transactions.burn";
pub(crate) const BURN_HOOK: &str = "order.data.hook_data";
/// A burn's mint recipient or caller is not its destination's: the forwarder into `HyperCore`,
/// else the recipient and anyone.
pub(crate) const BURN_MINT: &str = "order.data.mint_recipient";

// Escrow withdrawals and payment refunds.

pub(crate) const TO_MARGIN: &str = "toMargin";
pub(crate) const DEX: &str = "dex";
pub(crate) const SWAP_ID: &str = "swapId";
/// The fill is not a maker's abandoned inside its venue with its payment locked before `t2`.
pub(crate) const REFUNDABLE: &str = "fill.refundable";
/// The fill was not delivered inside a venue: its escrow refunds it, not a consent.
pub(crate) const DELIVER_BY: &str = "fill.deliver_by";
pub(crate) const DELIVERY_HASH: &str = "fill.delivery_hash";
pub(crate) const PAYMENT_LOCK: &str = "locks";
/// The escrow does not answer the refund consent's digest: not the consent's contract.
pub(crate) const REFUND_DIGEST: &str = "refundPaymentDigest";

pub(crate) const fn differs(detail: &'static str) -> VerificationError {
    VerificationError { kind: VerificationKind::Differs, detail, index: None }
}

pub(crate) const fn stale(detail: &'static str) -> VerificationError {
    VerificationError { kind: VerificationKind::Stale, detail, index: None }
}

pub(crate) const fn changed(detail: &'static str) -> VerificationError {
    VerificationError { kind: VerificationKind::Changed, detail, index: None }
}

pub(crate) const fn deployment(detail: &'static str) -> VerificationError {
    VerificationError { kind: VerificationKind::Deployment, detail, index: None }
}

pub(crate) const fn unsupported(detail: &'static str) -> VerificationError {
    VerificationError { kind: VerificationKind::Unsupported, detail, index: None }
}

pub(crate) const fn at(error: VerificationError, index: usize) -> VerificationError {
    match error.index {
        Some(_) => error,
        None => VerificationError { index: Some(index), ..error },
    }
}

#[cfg(test)]
mod tests;
