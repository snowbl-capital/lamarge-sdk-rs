# Changelog

All notable changes to this crate are documented here. The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html): before 1.0, a minor version may break.

## [Unreleased]

## [0.9.3] - 2026-12-08

### Fixed

- A sweep no longer leaves part of the payment unpaid when the best level, drawn to its capacity, leaves less than every later level's `min_fill`: that level gives up what a later level's smallest part costs, and the later level takes the rest, as the server now matches. `Book::check` refused such an amount (`no price meets the minimum`), which kept a route's second take waiting while the book held enough.

## [0.9.2] - 2026-12-07

### Fixed

- From a Polymarket or GMX origin, a LaMarge part that ends unpaid no longer has the rest of its share withdrawn to the wallet for a bridge no quote priced: that rest stays at the origin, unallocated as `lamarge_unpaid`. LaMarge could refuse such a bridge once the funds had left (`slippage`), leaving them in the wallet. A withdrawal an earlier version already counted keeps its amount.

## [0.9.1] - 2026-12-07

### Fixed

- An Aster withdrawal to Arbitrum or Ethereum is signed at that chain's id, as is its envelope (`signatureChainId` included): signed at BSC's, Aster refused each one to Ethereum as an invalid signature. `Session::withdraw`, `protocol::venues::aster_withdrawal` and `read_venue_transfer` follow the chain. A withdrawal to BSC is unchanged.

## [0.9.0] - 2026-12-03

### Added

- `protocol::venues`, as the TypeScript SDK's venue transfers: `hyperliquid_send_asset`, `polymarket_withdrawal`, `polymarket_send`, `aster_withdrawal` and `aster_send` build each venue's own transfer out of an account without LaMarge's server, paying the recipient their caller names (a contract wallet included), as typed data in JSON, the TypeScript SDK's shape (`tests/vectors/venues.json` holds the two equal, digests included). As in TypeScript, a salt, timestamp or Hyperliquid nonce is 2^53 − 1 at most, so a JSON number keeps it exactly. `read_venue_transfer(raw, venue)` reads one back as a `VenueTransfer` (`TransferKind`, account, recipient, chain id, amount, cost, `source_dex`, Aster's `clientTranId`, signing time), refusing any field, domain, token or chain the venue would not move as asked. `decimal_text` and `HYPERLIQUID_BRIDGE` are public.

## [0.8.0] - 2026-12-03

### Added

- `Session::withdraw` withdraws from Aster to the signer (`VenueId::Aster`, `WithdrawTo::Signer`), on BSC or on the chain `WithdrawalRequest::chain` names (42161 Arbitrum, 1 Ethereum). It checks the prepared `Action` (that chain, Aster's fee at most 2 USDT on top of the amount), signs and journals it, then relays it in an envelope the session signs too, fresh at each submission (the server ignores it on an exact retry it recorded).
- `Withdrawals::chains(venue)` (`GET /v1/withdrawals/chains`): the chains the session's Aster account can withdraw to, each with what may leave its margin there and Aster's fee (`WithdrawalChains`, `WithdrawalChain`). Aster limits each chain on its own. `protocol::check_withdrawal` still accepts only BSC.

## [0.7.0] - 2026-12-01

### Changed

- GMX's current `MultichainTransferRouter`, `0xc993ef170859dae0241a3c12b8186e456fa1c1b0`: GMX retired `0x3f6772b95423fc03264adf90efb8a9922b6c8c6e` on 2026-11-27, and it refuses every call since. A transfer, route or move from GMX sends `transferOut` to the new router with GMX's six-field `BridgeOutParams`, no bridge provider and a zero bridge fee (selector `0x794778ef`); older versions send the retired router's call, which reverts. A bridge into a GMX account calls the new router, so this version refuses the orders an older server asks for, and older versions refuse the new ones.

## [0.6.0] - 2026-12-01

### Added

- Direct deposits, as the TypeScript SDK's `directTransfer`: `DirectRequest::deposit` from a wallet into its own chain's escrow venue (Hyperliquid, Polymarket, GMX), the venue's token whole or, into Polymarket, Polygon's native USDC converted to at least its `conversion_minimum` of pUSD; `Session::direct_transfer(&request, sender)` runs it, or a `DirectRequest::gmx_withdrawal`, journalled under the TypeScript SDK's record names (`direct:{id}:request`, `:identity`, `:sent`, `:approval`) in this crate's record format. It checks the operation against the request and the pins, the venue's `direct_deposit` (or `direct_withdrawal`) capability and Polygon's conversion, reads the funds fresh, sends an `approve` only when the allowance is short, then the deposit or `transferOut` rebuilt from the terms, fenced first and never asked again while its outcome is unknown. A deposit the sender did not send is asked again under its same nonce; a GMX withdrawal never. `DirectOutcome::Waiting(DirectWait)` says what it waits for.
- `flows::inspect_direct_transaction`, as `inspectDirectTransaction`: an isolated signer accepts only an `approve` of a pinned escrow, an escrow deposit crediting the request's recipient, Polygon's conversion or GMX's `transferOut`, and reads its terms (`DirectInspection`). `check_direct_amounts`, `conversion_minimum`, `check_conversion_capability`, `POLYGON_USDC` and `POLYGON_FUNDING_CONVERTER` are public.
- `lamarge::protocol`: the protocol's pins and checks are public, named as the TypeScript SDK's `@lamarge/sdk/protocol` names them, in snake case, with the behaviour the flows already had. Pins: `CHAINS`, `ESCROW`, `ESCROW_DEPLOYMENTS`, `VENUE_DOMAINS`, `ENVIRONMENT_SLOTS`, `RELAY`, `RELAY_WALLETS`, `VENUE_DEPOSITS`, `ACCOUNT_MINIMUMS`, the fee tags and `MAX_FEE_BPS`, Lighter's and Aster's constants, the protocol's windows. Checks: escrow typed data, permits, registry, deadlines and signing domains (`check_escrow_typed`, `is_pinned_escrow`, `check_permit`, `check_registry`, `check_deadline`, `require_signing_domains`); sends and withdrawals (`check_send`, `check_withdrawal`, `check_transfer`, `signed_at`, `withdrawal_cost`); takes (`check_take_intent`, `check_lighter_take_intent`, `check_aster_take_intent`, `check_minimum_received`, `signable_until`, `take_payment_kind`, `check_route_intent`); Relay (`check_bridge_order`, `check_bridge_nonce`, `bridge_expectation`, `bridge_authorization`, `bridge_send_asset`, `bridge_transactions`, `relay_order_id`, `destination_calls`); Aster (`check_aster_request`, `check_aster_approval`, `aster_transfer`, `check_aster_transfer`, `aster_request`, `aster_amount`, `aster_client_id`); Lighter (`transfer_message`, `registration_message`, `fill_memo`); consents (`check_login_challenge`, `check_link_challenge`, `check_setup_kind`, `check_funding_plan`); maker (`check_maker_intent`, `check_prepared_quote`, `check_signed_quote`, `check_close_orders`, `check_prepared_lines`). A check returns the `Verified` payload to sign (`typed_data`, `message`, `digest`, `signer`, `not_after`) or the `VerificationError` it refused with.
- `protocol::check_withdrawal` and `protocol::withdrawal_cost` are the TypeScript SDK's `checkWithdrawal` and `withdrawalCost`: they also accept Aster's withdrawal (`Action`) to the signer's own address on BSC, its fee at most 2 USDT, and `signed_at` reads its nonce. The flows keep their own stricter check: `Session::withdraw`, transfers and maker capital still refuse an Aster withdrawal and sign nothing new.
- `Client::lighter_account_owner`: the owner Lighter's public API reports for an account.
- `alloy_dyn_abi` and `alloy_sol_types` are re-exported, as the protocol's payloads and domains are their types: their major version is part of this crate's API.
- `model::QuoteLineDraft` and `model::QuoteLinesPreparation` are public (`#[non_exhaustive]`), as `check_prepared_quote` and `check_prepared_lines` take them; the host's chain reads go through `ChainReader`, `ChainCall` and `BlockTag`.
- What the TypeScript SDK did alone:
  - `attestation`: `verify_attestation` checks LaMarge's attestation of a request about to be signed (a take's terms, or a setup step) against `ATTESTERS`, its digest computed here (`request_digest`, `SignRequest`), refused from the take's `payBy` on.
  - `protocol::check_escrow_proof_typed` checks a signed quote set, funding or payment against `ESCROW_PROOF_DEPLOYMENTS`, the active proxies and `RETIRED_V5_DEPLOYMENTS`, each a `ProofDeployment` (its environment `None` once retired), not `EscrowDeployment`, which lists only the active proxies new signatures go to.
  - `protocol::{check_escrow_withdrawal, check_payment_refund, can_refund_payment, check_refund_locks}` with `EscrowLock`, `EscrowWithdrawalPreparation` and `PaymentRefundPreparation`, as `@lamarge/sdk/protocol`'s consents. `Session::refund_payment` gives a taker's payment back early for a fill its maker abandoned inside its venue, once the host's `ChainReader` read the lock from the escrow the consent names (`flows::check_escrow_locks`).
  - `WithdrawalRequest::dex(Dex::Xyz)`: a standard Hyperliquid account's trade.xyz balance pays a withdrawal or send; the signed `sourceDex` must be `xyz`, and is never `xyz` otherwise. `protocol::check_withdrawal`, `check_send` and `check_transfer` take the same `dex: Option<&Dex>` last, as the TypeScript SDK's: `check_withdrawal` covers trade.xyz and Aster's withdrawal, and refuses a dex anywhere but on Hyperliquid.
  - `protocol::{transfer_hash, hash_to_fp5, read_transfer_tx_info}`, checked against Lighter's vectors. `protocol::LighterTransfer` is the whole transfer as its API key signs it (with `expired_at`), as the TypeScript SDK's; `protocol::transfer_message` takes it.
  - `funds`: `fresh`/`FRESH_MS`, `prefunded`, `sweepable` and `withdrawal_budget` of a balance row.
  - Maker deliveries inside a venue: `delivery::VenueDeliverer` (a venue's transfers implement `delivery::DeliveryVenue`, their persisted records `delivery::DeliveryRecord`, not to be confused with `protocol::Delivery`, a take's) with `aster::AsterDeliverer` and `lighter::LighterDeliverer`, their deliveries journalled before they are sent and never signed again for the same fill. Lighter's API key stays with the host (`LighterSigner`); venue requests go through the host's `HttpExchange`. `Fills::accept` and `Fills::deliver` report to LaMarge, `delivery::FillSource` for a `Quoter` or the host's feed.

### Changed

- An address the checks read from a payload (typed data, an Aster request, an attestation's terms, a delivery's recipient) in mixed case must carry its EIP-55 checksum, stricter than the TypeScript SDK's protocol checks; all lowercase or all uppercase is still read. It applies to what LaMarge's server, Lighter (`l1_address`) and Relay (order fields) answer, each of which writes lowercase or checksummed addresses.
- A move's GMX withdrawal runs on the direct flow `Session::direct_transfer` runs, under the same journal records and transaction id: a move journalled by 0.5.1 resumes.
- `verify_attestation` refuses typed data whose declared `EIP712Domain` is not the type its `domain` gives, field for field: a wallet hashes the declared one.

## [0.5.1] - 2026-11-29

### Fixed

- A route through GMX taken leg by leg, as `move_funds` runs LaMarge's part, pays its second take with the route's sender, which sends GMX's `transferOut`: it no longer ends in `TransactionSenderRequired` after its first take paid, leaving the funds on GMX. Without a sender for the session paying on GMX, the route is refused with `TransactionSenderRequired` before any request, as the TypeScript SDK refuses it.

## [0.5.0] - 2026-11-24

### Changed

- A bridge into a Polymarket, GMX or Aster account credits it the whole output, not only the part's floor: nothing is left in the recipient's wallet. The router's calls are checked against the new ones (`RelayCredit` on Polygon and BSC, the whole balance to GMX's vault on Arbitrum), so this version refuses the orders an older server asks for, and older versions refuse the new ones. `account_credit` is the least credited, `wallet_surplus` zero.

## [0.4.0] - 2026-11-22

### Changed

- A unified Hyperliquid account can start a `HyperCore` bridge: `Bridge::source_dex` names the dex its send leaves from (`""` perps, `spot` for a unified account), and `Session::sign_bridge` and `move_funds` sign the `SendAsset` to Relay's depository from it. Any other value, or none, signs nothing (`Verification`, `sourceDex`). Moves still read from a server without `source_dex`; only signing a `HyperCore` bridge needs it.

## [0.3.1] - 2026-11-21

### Fixed

- A move whose LaMarge part fails no longer cancels a transfer whose Polygon conversion is still prepared or sent, which LaMarge refuses: it ends on the error that stopped it (for example a wallet short of the USDC to convert), not on `STATE_CONFLICT`. A cancellation refused or unanswered for any other transfer ends it the same way.

## [0.3.0] - 2026-11-18

### Added

- Moves run to their end, as the TypeScript SDK's `moveFunds`: `Session::move_funds` / `move_funds_with(&MoveFundsRequest, sender)` plan the move once (`Session::move_plan`, journalled under its `client_move_id`), run LaMarge's part first (one take, or a route through a venue between keeping the move's floor), then bridge the rest through Relay, every part attached to the move and counted against its `amount_in` in the journal. A Polymarket origin withdraws the rest to the payer's wallet first, a GMX origin by the payer's own `transferOut`; a LaMarge part that ends unpaid frees its share, what its withdrawal moved being bridged from the wallet. A `HyperCore` bridge's signatures are journalled one by one; a wallet bridge's `approve` and deposit go through the host's `TransactionSender`, the deposit fenced first and never asked again while its outcome is unknown. What no part carries is closed as unallocated with its reason. `MoveOutcome::Closed` or `Pending` with a `MoveWait`.
- `WithdrawalRequest::move_id`: a withdrawal to the signer feeding a move's bridge.
- GMX margin, as the TypeScript SDK: a transfer from GMX's venue account is funded by the payer's own `transferOut` on GMX's `MultichainTransferRouter`, rebuilt from the amount alone and sent through `Session::transfer_with`'s sender (`Session::transfer` refuses it with `Error::TransactionSenderRequired`), journalled before it is asked and never asked again once sent (`PendingReason::TransferOutNotSent` when the sender sent nothing). `Session::directs` (`create`, `get`, `funding`, `fence`, `report_transaction`) and `DirectRequest::gmx_withdrawal` record the same withdrawal as a direct operation, which a move from GMX runs: checked against the pinned GMX deployment, fenced before the sender is asked, sent once.

## [0.2.0] - 2026-11-15

### Added

- `ClientBuilder::http_exchange`: every request to the API goes through the host's `HttpExchange` (an `HttpRequest` in, an `HttpAnswer` out), under the SDK's deadline, retry policy, answer cap and error decoding.
- `ClientBuilder::stream_connector`: the event WebSocket's connection is opened by the host's `StreamConnector`; the SDK runs TLS and the WebSocket over it.
- Polygon wallet conversion: `TransferRequest::conversion(ConversionTerms)` funds a wallet-funded transfer from Polymarket with native USDC converted into pUSD first, run by `Session::transfer_with` and the caller's `TransactionSender` (an `approve` when the allowance is short, then the convert call). Each `Transaction` carries a stable `id`, is journalled before it is asked and with its hash, and is never asked again while its outcome is unknown (`TransactionSender::status`); `SendError::NotSent` and `Unknown` end the run `PendingReason::ConversionNotSent` or `ConversionUnconfirmed`. `Session::transfer` refuses such a request with `Error::TransactionSenderRequired`. `ConversionTerms::covering` gives the most native USDC whose floor is the transfer's amount; `Session::conversion_preview` tells the transactions before any is asked.
- Routes, as the TypeScript SDK's `route()`: `Session::route` / `route_with(&RouteRequest, via, sender)` move from `from` through `via` to `to` in two transfers. The first names the route's end (`then`); the second pays what LaMarge leaves to continue with on `via`, in whole venue steps, for its share of `then.min_out` (or all of it with `keep_floor`), once a read of `via` after the delivery shows it there; a continuation already opened is followed, a cancelled one gets one successor (`renew:<id>`). With `RouteRequest::grouped`, a route whose first take pays inside Lighter or Aster through an escrow venue (`flows::groupable`) is signed at once: both takes checked, signed back to back (each signature journalled, so a restart asks only the rest), committed together before `commit_by`, then followed to its end; one that cannot commit is aborted and ends in `Error::RouteNotCommitted` (`Unavailable`, `Expired`, `Aborted`). `RouteOutcome::Settled` reports both takes' fills and what is left on `via`; `Pending` carries both transfers.

## [0.1.0] - 2026-11-15

### Added

- `Client` for `Environment::Production`, `Development` or `Custom`: public reads (`market`, `explorer`, `events`), `check_deployment` against the pinned escrow deployments, retries with `RetryPolicy`.
- Sign-in with Ethereum through any `alloy_signer::Signer`: `Client::sign_in`, `resume_session` from a `SavedSession`, `Session::renew`, `sign_out` (`Error::SignedOut` afterwards); session reads (`account`, `transfers`, `takes`, `fills`, `orders`, `withdrawals`, `explorer`, `events`) with `history` pages and `history_stream`.
- Venue setup: `Session::link_account`, `set_up_venue` (permit, agent and API key steps), `authorize_wallet`.
- `Session::take`: takes at market from Hyperliquid, Polymarket and GMX (escrow payment), Lighter and Aster (in-venue payment), into an account or a wallet, funded by the venue or the wallet; journalled and resumable.
- `Session::transfer`: a take funded first by a margin withdrawal from Hyperliquid or Polymarket (sequential, or signed at once with the take), by wallet funds with the escrow's permit, or paid directly from Lighter or Aster; stale preparations and expired takes replaced; `TransferOutcome::Filled` or `Pending`.
- Moves and bridges, the manual path: `Session::moves` (`quote`, `create`, `get`, `close`) and `Session::bridges` (`create`, `get`, `fence`, `report_transaction`, `report_unsent`); `Session::sign_bridge` signs a HyperCore-origin Relay bridge and `Session::bridge_deposit` returns a wallet-origin bridge's `approve` and deposit calldata, each after checking the order against the caller's `flows::BridgeTerms` and the pinned Relay contracts (`tests/vectors/pins.json`, live orders in `tests/vectors/relay.json`); `TransferRequest::move_id` attaches a transfer to a move. The caller keeps the move's budget.
- `Session::withdraw`: withdrawals out of Hyperliquid and Polymarket (to the signer, or to the linked venue wallet the caller names), sends to another account on Hyperliquid, Polymarket and Aster; the outcome is kept under the request's id.
- Request types (`TakeRequest`, `TransferRequest`, `WithdrawalRequest`, `CapitalRequest`, `QuoteLinesRequest` and their parts) are `Serialize`/`Deserialize`: persist the whole request to resume it; their JSON changes only in a breaking release.
- Maker capital on Hyperliquid, Polymarket and GMX pools for a delegated quote identity: `credentials().create`, `rotate`, `delete`; `Session::maker(operator)` with `add_capital`, `wait_for_funding`, `wait_for_order`, `preparation`, `cancel_preparation`, `close_orders`.
- `Quoter` for a maker credential and its quote key: `lease`, `publish_lines`, `lines`, `cancel_all`, `exposure`, the identity's orders, fills and private events.
- Event feed as a `Stream` (`events::EventStream`: snapshot, WebSocket, HTTP replay, resync; follows session renewals) and `events::FillTracker`.
- Book math on `model::Book` (`sweep`, `minimum_take`, `limits`, `check`), `book::slippage_minimum`, `book::delivery_floor`.
- Typed amounts and IDs: `Amount`, `SignedAmount`, `Price`, `Bps`, `Decimal`, `ClientId` and per-resource ID newtypes; open enums decode unknown server values as `Unknown`.
- Signature persistence: `store::Journal` over `MemoryStore`, `FileStore` or your own `Store`.
- Features `aws-lc-rs` (default) and `ring` select the rustls provider.
- `ClientBuilder::lighter_reads`: the SDK's reads of Lighter's public API go through the caller's `LighterReads`, from its address and within its rate budget.

[Unreleased]: https://github.com/snowbl-capital/lamarge-sdk-rs/compare/v0.9.0...HEAD
[0.9.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.9.0
[0.8.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.8.0
[0.7.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.7.0
[0.6.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.6.0
[0.5.1]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.5.1
[0.5.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.5.0
[0.4.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.4.0
[0.3.1]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.3.1
[0.3.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.3.0
[0.2.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.2.0
[0.1.0]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.1.0
