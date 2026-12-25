# Changelog

All notable changes to this crate are documented here. The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html): before 1.0, a minor version may break.

## [Unreleased]

## [0.11.0] - 2026-12-25

### Added

- Moves from the payer's USDC wallet on Base (8453) or Ethereum (1), by Relay to every venue account and by CCTP to Hyperliquid: `RELAY_WALLETS` pins both tokens, now eight. Every quote naming a provider also names `from_base` and `from_ethereum`; a server plans a bridge from those chains only to a client naming them, so earlier versions are never planned one. The `TransactionSender` pays the approval and the deposit in ETH on that chain.
- Moves to the payer's own USDC wallet on Base or Ethereum, from every origin a bridge leaves, by Relay and, from USDC on another chain, by CCTP. With them the payer's stablecoins go between any two of Ethereum, Arbitrum, Base, Polygon and HyperEVM (USDC) and BSC (USDT). On Base and Ethereum only the payer's own address receives: a move to another is `Verification(Differs)`, `bridge recipient` before anything is asked or signed. Every quote naming a provider also names `to_base` and `to_ethereum`, without which a server plans no bridge there.

## [0.10.7] - 2026-12-25

### Changed

- `move_funds` signs a two-take route from Lighter or Aster at once (`RouteRequest::grouped`): the first take's delivery stays in LaMarge's escrow, which pays the second, so the payer's wallet sends nothing. Through GMX the second take needed the payer's own `transferOut`, and so gas on Arbitrum. One LaMarge cannot group goes take by take as before, except through GMX: its take is released and the part ends unpaid. A route already running take by take goes on so.
- `RouteRequest::keep_floor` on a grouped route: a second take delivering less than `then.min_out` ends in `Error::RouteNotCommitted` with nothing signed, and a continuation asks for that floor less what the route's own second take delivered, not for all of it again.

### Fixed

- A continuation of a grouped route through GMX, paid from the escrow, no longer needs a `TransactionSender`.

## [0.10.6] - 2026-12-22

### Fixed

- `move_funds` from Aster withdraws at most what Aster's BSC chain shows withdrawable. Aster pays each of LaMarge's makers in whole millionths of USDT, rounded up, so what a move of a whole Aster balance leaves after its makers could exceed what Aster still lets go by a few millionths, the more so when its `amount_in` kept the balance's decimals past the sixth: the whole part was refused, unallocated as `withdrawal_refused`, and stayed on Aster. The withdrawal is now the part, at most the withdrawable, less Aster's fee, floored to a millionth; what it and the fee leave of the part, a millionth or more, is unallocated as `withdrawal_refused`. A run resuming one that stopped before signing decides again and sends what it signs on every later run. A resumed run gives that rest, and a sub-millionth remainder, the first run's reason: it said `lamarge_unpaid`. A withdrawable that leaves less than the part's floor still withdraws nothing.

## [0.10.5] - 2026-12-21

### Added

- `MoveStep::gain`: what a take delivers beyond what it takes, at par, in the destination token's base units, its `fee` then 0. A route through another venue may cost on one leg and gain on the next: each step showed only its cost, so a candidate's steps could add up to more than its `fees.lamarge`, which nets them. `None` on other steps, and from a server before it.

## [0.10.4] - 2026-12-21

### Fixed

- `move_funds` from Aster floors the part it withdraws to BSC, less Aster's fee, to a millionth of USDT, the six decimals the withdrawal's own check reads, instead of Aster's eight payout decimals. A part with more decimals, as what LaMarge's makers leave of a move almost always is, was prepared by the server with them, and the check refused to sign it (`Verification(Differs)`, `amount`): the move failed after its makers' part had paid and delivered, the rest staying on Aster. What is below a millionth stays on Aster, unallocated as `below_minimum`.

## [0.10.3] - 2026-12-15

### Added

- `MoveQuote::candidates`: every option a quote's plan ranked under its mode (`MoveCandidate`), LaMarge's makers with the best bridge of what they leave, then each provider's bridge of the whole amount: what each is expected to deliver (`amount_out`, and `value`, what it is ranked by), `eta_seconds`, `fees` (`MoveCandidateFees`), what it leaves `unallocated`, its path (`steps`, each a `MoveStep` of a `MoveStepKind` with its own fee and ETA where known), or why the plan cannot take it (`CandidateUnavailable`, `Slow` keeping its figures); the plan's own is `chosen`, with `ChosenBecause`. `None` without a mode, from a server before it, and where they don't read as this version knows them: a warning is logged, and neither the quote nor a journalled plan is ever refused for them. `MovePlan::candidates` keeps the first quote's in the journal; a plan journalled before has none.

### Fixed

- A run resuming a move already planned logs its warning about another narrowing of the bridge providers only when it names one (`providers`) that differs from the journalled one. A run leaving it unset, as a caller letting the journalled narrowing win does, keeps the journalled plan silently; before, it warned on every resumed run.

## [0.10.2] - 2026-12-14

### Added

- Binance-Peg USDC on BSC (`0x8ac76a51cc950d9822d68b83fe1ad97b32cd580d`, 18 decimals) as a Relay wallet token (`WALLETS`): a move may deliver to a wallet in it, which only a bridge reaches, as an exchange crediting USDC on BSC takes it. Needs a LaMarge server that accepts it as a wallet endpoint.

## [0.10.1] - 2026-12-14

### Added

- `MoveFundsRequest::providers` and `MoveQuery::providers` narrow a move to the bridge providers the caller can carry out for it, among those this crate carries out (`Relay`, `CctpFast`, `CctpStandard`); unset, every one, as before. A provider this crate does not carry out is refused before any request (`Error::InvalidRequest`). The quote names the narrowed providers only, in this crate's order, and the venue origins (`relay_from_aster`, `relay_from_lighter`) only with Relay; a quote taking another is refused (`Verification(Differs)`, `move plan`) before anything is journalled or created. An empty narrowing (`providers=`) leaves the move to LaMarge's makers: the rest is unallocated as `unsupported`, and no bridge is created, a freed LaMarge share included, never through Relay by default. `MovePlan::providers` journals the narrowing, and a move already planned keeps its journalled one whatever a later run names, a warning logged when they differ: a plan journalled before narrowings keeps its plan and provider (Relay for older plans), never refused. A bridge outside the journalled narrowing is refused before creation (`Verification(Unsupported)`, `bridge provider`). Without the plan's provider (a passing refusal at plan time), a narrowed move tries each provider its narrowing allows in turn, in this crate's order, the first under the leg's own client id, the next as `<leg>.<provider>`: the next only once the last answered `unsupported` at creation, nothing created through it, journalled first and never asked again; the rest is unallocated only once every one refused. An un-narrowed plan without a provider still bridges through Relay alone. A narrowed plan without a provider is journalled with the provider `none`, which 0.10.0, resuming it from a shared journal, refuses before any bridge request (`Verification(Unsupported)`; it may still have run LaMarge's part and withdrawn the origin to the wallet, where the funds wait for a newer version) instead of bridging through Relay; this version reads it back as none. Un-narrowed plans are journalled as before.

## [0.10.0] - 2026-12-14

Requires a LaMarge server that accepts `mode` and `providers` on move quotes: an earlier one refuses them, and every move quote now sends both. Routes through GMX also need one that accepts `withdraw` on transfers and records their `transferOut`.

### Added

- `MoveFundsRequest::mode` and `MoveQuery::mode`, `MoveMode::Fast` (sent unless set, by a run and a `MoveQuery` alike, so a preview shows the plan a run executes) or `MoveMode::Cheapest`: the first quote ranks LaMarge's part with a bridge of the rest against one bridge of the whole amount, both valued at what they are expected to deliver, makers first on a tie, `Fast` leaving out routes over five minutes. Earlier versions, which send no mode, keep the plan from before modes. `MovePlan::provider` keeps the bridge's provider (`None`, bridged through Relay, for a plan journalled before); bridges are created with it (`BridgeRequest::provider`, Relay not sent), and one this version cannot check is refused (`Verification(Unsupported)`, `bridge provider`) before any request. Every quote names the bridge providers this version carries out (`providers=relay,cctp_fast,cctp_standard`), so a server offering more never plans one it cannot run. A quote's `BridgeUnavailable::Slow` is lasting: what it leaves is unallocated.
- `MoveQuote`'s `mode` and `modes` (`MovePlans`, each a `MovePlanSummary`), `None` for a request naming no mode, `amount_out`, `eta_seconds`, `LamargePart::eta_seconds`, `BridgeQuote::fees` (`BridgeFees`).
- Moves from Aster: every quote also names `relay_from_aster`, so a server that offers it plans a Relay bridge from Aster through the session's BSC wallet; earlier versions, naming none, are never planned one. `move_funds` reads Aster's BSC fee and limit (`Withdrawals::chains`), withdraws the part less that fee to the session's address on BSC once, attached to the move and never signed with a higher fee, then bridges what arrived from that wallet with its origin fee, the bridge's floor covering the whole part. A fee above the plan's or alone breaking the part's floor (`slippage`), one taking the whole part (`below_minimum`), or a BSC limit short of it (`withdrawal_refused`) withdraws nothing. The deposit waits (`MoveWait::Withdrawal`) until the server shows the funds in the wallet, never on Aster's `relayed`, and never where the server reads no BSC. What a refused bridge leaves in the BSC wallet stays there: the move closes with it unallocated as `left_in_wallet`. With no bridge priced in the plan (a passing refusal), nothing is withdrawn: the part stays on Aster, unallocated as `provider_unavailable`. The bridge waits for the withdrawal's own arrival the move shows (`MovePart::arrival`, `WithdrawalArrival`, `ArrivalState`: Aster's payout of exactly what it delivers), never for a balance funds already in the wallet could make up; one `unseen` closes the move with the part unallocated as `arrival_unseen`. A payer short of BNB on BSC is refused before anything is withdrawn (`BridgeUnavailable::GasShort`, lasting, from the plan or from the server when the withdrawal is recorded; `Reason::GasShort`). The move is read first: an Aster withdrawal it already shows, another store's included, is followed without preparing or signing anything, and after `Reason::WithdrawalRecorded` the move only follows the recorded one, never posting again. `arrival_unseen` is the move's reason whatever came before (the payout may still land in the BSC wallet). The withdrawn amount is floored to the eight decimals Aster pays out, what is below them left unallocated as `below_minimum`. `MovePlan::fees` keeps the plan's bridge fees (`origin`: Aster's fee); `None` for a plan journalled before.
- Moves from Lighter: every quote also names `relay_from_lighter`, so a server that offers it plans a Relay bridge from Lighter. `move_funds` bridges the rest less the plan's Lighter fee straight from the session's linked account, whose owner Lighter names the session; the transfer to Relay's pinned account (731033), rebuilt from the part's terms and the environment's pinned key index, its memo the order's id, is checked against the bridge's `lighter` message (`Bridge::lighter`, `BridgeLighter`), signed once (`personal_sign`, journalled) and submitted as `l1_signature`; the order must refund on Lighter only to the session's account. Lighter's fee is always sent (`BridgeRequest::lighter_fee`, 0 included), so a fee changed since the plan is refused (`slippage`), never taken; above 1 USDC it is refused before signing. Without a priced fee, nothing is sent (`provider_unavailable`). `BridgeTerms::lighter_account`.
- `WithdrawalRequest::max_fee`, on an Aster withdrawal to the signer: one prepared with a higher fee is never signed (`Verification(Differs)`, `fee`).
- `BridgeRequest::origin_fee` and `BridgeTerms::for_move_after_fee`, for a bridge from the wallet a venue's withdrawal filled: what that withdrawal cost on top of `amount_in`, which the floor covers too. `Bridge::origin_fee`, absent from an older server. Funds a venue's withdrawal brings to the wallet are never deposited where the server reads no node of its chain (`MoveWait::Withdrawal`).
- Bridges through Circle's CCTP V2, `BridgeProvider::CctpFast` and `BridgeProvider::CctpStandard`: `move_funds` takes a plan's CCTP provider, and `Session::bridge_deposit` a CCTP bridge, checking its burn with `check_cctp_burn` (`lamarge::protocol`) against the move's own terms and the pins (`CCTP`, `CCTP_DOMAINS`, `CCTP_PROVIDERS`), then asking for the `approve` of Circle's `TokenMessengerV2` when short and the rebuilt `depositForBurnWithHook`, fenced and reported as a wallet deposit. The burn leaves the expected USDC for exactly `amount_in`, its fee within the part's floor; into Hyperliquid it mints to Circle's forwarder, the only caller, for the move's recipient; to a wallet it mints to the recipient, never to one of Circle's contracts. `cctp_burn_data` and `cctp_hook_data` build them (`CctpBurn`); `BridgeTransactions::spender` names the contract the deposit goes to and the allowance is read toward. `Session::sign_bridge` refuses any bridge but Relay's. A burn is never handed out or sent within 30 s of its bridge's `expires_at`, whose fee may then be short (`Verification` `Stale` on `order.deadline` from `bridge_deposit`): `move_funds` leaves the bridge to expire, or ends it unsent once fenced, and asks for another. The sender signs and broadcasts at once, so a burn signed later is still reported and followed, never replaced, with a warning logged: its fee may then be short of Circle's forwarding (`stuck` until Circle mints it). A burn bridge that holds or journals a hash, or whose fence outcome is unknown, is never taken as debiting nothing: a journalled hash is reported before any state is acted on, the part stays counted, and the run waits (`MoveWait::Bridge`) rather than open another, unless the bridge failed as `reverted` holding only the burn it sent, which frees the part. `Bridge::failure` (`BridgeFailure`: `Unsent`, `Reverted`, `Refused`) says why a failed bridge debited nothing; absent from an older server, a failed burn is never freed.
- `Transfers::report_transfer_out`, `Reason::Reverted`, `TransferIntent::withdraw` (`Withdraw::Whole`), `TransferIntent::transfer_out_hash`, `TransferIntent::transfer_out` (`TransferOutReport`, `TransferOutState`), `TransferIntent::cancel_reason` (`CancelReason`) and `TransferIntent::left_in_wallet`; `PlanTerms::whole` and `PlanTerms::transferred_out`, which a `PlanTerms` built by hand now sets.
- `PendingReason::TransferOutUnknown`: a stopover's journalled `transferOut` that Arbitrum never knew, nor a replacement of it (`Reason::UnknownTransaction`), ends the run pending, shown as the transfer's `transfer_out`, and is never sent again by itself. LaMarge looks for its replacement through the blocks since the transfer was created first. If the sender replaced it, report the replacement; if the sender shows it dropped, delete the journal's `transfer_out:{id}` record and run again.

### Fixed

- A route's continuation from a GMX stopover pays from the GMX Account the first take delivered into, no longer from the wallet's own USDC, a GMX bot's free margin for new positions and top-ups, and no longer leaves the delivery there: routes (and `move_funds` through them) create it with `withdraw: whole`, send one `transferOut` of its whole amount whatever the wallet holds, record it (`Transfers::report_transfer_out`, again while it is not final) and take only once the plan withdraws nothing more. A route a grouped route kept in escrow still pays from the available balance. A direct transfer or move from GMX sends nothing new and pays from the wallet margin first, as before. `check_funding_plan` refuses, for a continuation with `withdraw`, a plan withdrawing less than `amount_in` before its `transferOut` is recorded, or anything after. A continuation an earlier version created, without `withdraw`, keeps the plan it had. A run resumed after the `transferOut` (a restart, a failed report, an arrival timeout) reports the journalled hash before reading the plan, which an emptied GMX Account would refuse; a journalled one is never sent again, unless LaMarge answers that it reverted (`Reason::Reverted`). A stopover's replacement (`retry:<id>`) whose original recorded its `transferOut` is taken from what it brought, its funded marker lost or not.
- A stopover's continuation dismissed while it paid from a recorded `transferOut` is followed by the route with a successor on its terms (`renew:<id>`) that takes from what that `transferOut` brought, never asking the GMX Account again; once LaMarge left those funds in the wallet (`left_in_wallet`), nothing follows them. A replacement or successor is followed back to its `transferOut` only within its route, through ids in their hyphenated form, as LaMarge reads them. A journalled `transferOut` answered as reverted is forgotten only while the journal still holds that hash.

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

[Unreleased]: https://github.com/snowbl-capital/lamarge-sdk-rs/compare/v0.10.2...HEAD
[0.10.2]: https://github.com/snowbl-capital/lamarge-sdk-rs/releases/tag/v0.10.2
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
