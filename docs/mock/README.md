# Mock Fixture Catalog

This page inventories every fixture exported by the `mock` module in
[`src/mock.rs`](../../src/mock.rs), gated behind the `mock-only` feature flag.
Fixtures are synthetic only: they use the reserved `example.com` domain, mock
transaction IDs, and a fabricated Stellar address. They contain no credentials,
no real user identifiers, and no endpoint that implies live network use. Mock
code never performs I/O.

Enable the fixtures with:

```bash
cargo test --features mock-only
```

The feature flag matrix, including `std,mock-only`, is documented in
[build-matrix.md](../build-matrix.md).

## Sentinel values

All fixtures derive their repeated values from these exported constants, so
tests can assert against them instead of literals.

| Constant | Value | Used by |
|---|---|---|
| `MOCK_ANCHOR_URL` | `https://mock-anchor.example.com` | SEP-24 interactive URLs, `more_info_url` fields, capabilities |
| `MOCK_ASSET_CODE` | `USDC` | Deposit, withdrawal, quote, and price fixtures |
| `MOCK_TXN_ID` | `mock-txn-001` | SEP-6 fixtures |
| `MOCK_TXN_ID_24` | `mock-txn-24-001` | SEP-24 fixtures |
| `MOCK_EXPIRES_AT` | `1705276800` (2024-01-15 UTC) | SEP-38 quote expiry |
| `MOCK_ACCOUNT_ID` | Fabricated `G...` strkey | SEP-6 withdrawal `account_id` |

When testing SEP-38 expiry logic, pass a `current_timestamp` below
`MOCK_EXPIRES_AT` for valid quotes and one above it for expired quotes.

## SEP-6 deposit fixtures

| Fixture | Shape | Notes |
|---|---|---|
| `mock_deposit_response()` | `RawDepositResponse` | Fully populated valid baseline; memo pair `text` |
| `mock_deposit_response_minimal()` | `RawDepositResponse` | Only required fields; optional fields `None` |
| `mock_deposit_response_full()` | `RawDepositResponse` | All optional fields set; memo type `hash` |
| `mock_deposit_response_anchor_a()` | `RawDepositResponse` | Multi-anchor comparison, lower limits |
| `mock_deposit_response_anchor_b()` | `RawDepositResponse` | Multi-anchor comparison, higher limits, clawback enabled |

Pass any of these to `initiate_deposit`. Field-level normalization rules are
documented in [sep6-field-mapping.md](../sep6-field-mapping.md).

## SEP-6 withdrawal fixtures

| Fixture | Shape | Notes |
|---|---|---|
| `mock_withdrawal_response()` | `RawWithdrawalResponse` | Valid baseline with `text` memo pair |
| `mock_withdrawal_response_minimal()` | `RawWithdrawalResponse` | Only required fields |
| `mock_withdrawal_response_full()` | `RawWithdrawalResponse` | All optional fields set |
| `mock_withdrawal_response_large_limits()` | `RawWithdrawalResponse` | Large min/max bounds |
| `mock_withdrawal_response_completed()` | `RawWithdrawalResponse` | Status `completed` |

Pass any of these to `initiate_withdrawal`.

## SEP-6 transaction fixtures

Each fixture returns a `RawTransactionResponse` for `fetch_transaction_status`
and polling scenarios. Status values round-trip through the canonical
`TransactionStatus` enum (see [sep6-status-normalization.md](../sep6-status-normalization.md)).

| Fixture | Status | Notes |
|---|---|---|
| `mock_transaction_response_pending()` | `pending_external` | Deposit, amounts present |
| `mock_transaction_response_completed()` | `completed` | Deposit, amounts present |
| `mock_transaction_response_failed()` | `error` | Carries a failure `message` |
| `mock_transaction_response_pending_anchor()` | `pending_anchor` | Withdrawal kind |
| `mock_transaction_response_pending_user_transfer_complete()` | `pending_user_transfer_complete` | Deposit kind, `amount_out` absent |
| `mock_transaction_response_expired()` | `expired` | Amounts absent |

## SEP-24 fixtures

Interactive initiation fixtures return the raw response pair consumed by
`initiate_interactive_deposit` / `initiate_interactive_withdrawal`; the URL uses
the mock anchor domain and a synthetic token query parameter.

| Fixture | Shape |
|---|---|
| `mock_interactive_deposit_response()` | `RawInteractiveDepositResponse` |
| `mock_interactive_withdrawal_response()` | `RawInteractiveWithdrawalResponse` |

Transaction-status fixtures return `RawSep24TransactionResponse` for
`fetch_sep24_transaction_status`:

| Fixture | Status |
|---|---|
| `mock_sep24_transaction_pending()` | `pending_user_transfer_start` |
| `mock_sep24_transaction_completed()` | `completed` |
| `mock_sep24_transaction_minimal()` | `pending_user_transfer_start`, optional fields `None` |
| `mock_sep24_transaction_full()` | `completed`, all optional fields set |
| `mock_sep24_transaction_pending_anchor()` | `pending_anchor` |
| `mock_sep24_transaction_pending_user_transfer_complete()` | `pending_user_transfer_complete` |
| `mock_sep24_transaction_expired()` | `expired` |
| `mock_sep24_transaction_refunded()` | `refunded` |

## SEP-38 price and quote fixtures

Price fixtures return `RawPrice` for `fetch_prices`; quote fixtures return
`RawFirmQuote` for `request_firm_quote(raw, current_timestamp)`. The quote
lifecycle, including the expiry boundary, is documented in
[sep38-quote-lifecycle.md](../sep38-quote-lifecycle.md).

| Fixture | Shape | Notes |
|---|---|---|
| `mock_price()` | `RawPrice` | XLM → USDC at `1.02` |
| `mock_price_alternative()` | `RawPrice` | USD → EUR fiat pair |
| `mock_price_crypto_pair()` | `RawPrice` | ETH → BTC crypto pair |
| `mock_firm_quote()` | `RawFirmQuote` | Valid baseline; expires at `MOCK_EXPIRES_AT` |
| `mock_firm_quote_minimal()` | `RawFirmQuote` | Minimal valid amounts (`1.0` price) |
| `mock_firm_quote_high_precision()` | `RawFirmQuote` | High-precision decimal strings |
| `mock_firm_quote_expired()` | `RawFirmQuote` | Past expiry (2021-01-01); use a later `current_timestamp` to assert rejection |
| `mock_firm_quote_large_amounts()` | `RawFirmQuote` | Very large amount strings |
| `mock_firm_quote_small_amounts()` | `RawFirmQuote` | Sub-unit amount strings (`0.01`) |
| `mock_firm_quote_anchor_a()` | `RawFirmQuote` | Multi-anchor comparison, `1.01` price |
| `mock_firm_quote_anchor_b()` | `RawFirmQuote` | Multi-anchor comparison, better `1.005` price |

## Capability fixture

| Fixture | Shape | Fields |
|---|---|---|
| `mock_anchor_capabilities()` | `MockAnchorCapabilities` | `anchor_url`, `asset_code`, `supports_sep6`, `supports_sep24`, `supports_sep38` — all three SEP flags are `true` |

Use it when a test needs a stand-in for anchor discovery output such as a
parsed `stellar.toml` capabilities record.

## Related tests and examples

| Target | Covers |
|---|---|
| [`tests/sep_fixtures_tests.rs`](../../tests/sep_fixtures_tests.rs) | Every fixture family above, normalization assertions, malformed-input error codes |
| [`tests/mock_only_tests.rs`](../../tests/mock_only_tests.rs) | Feature gating, retry mock jitter, deposit baseline |
| [`tests/feature_gate_tests.rs`](../../tests/feature_gate_tests.rs) | `mock-only` compilation and capability fixture fields |
| [`examples/mock_mode_example.sh`](../../examples/mock_mode_example.sh) | CLI flows exercised without a live anchor |

To extend the catalog, add the fixture in `src/mock.rs`, list it in the
`mock-only` feature comment in `Cargo.toml`, add a row here, and cover it in
`tests/sep_fixtures_tests.rs`. Documentation standards and the validation
command are described in [CONTRIBUTING.md](../CONTRIBUTING.md).

Return to the [documentation index](../README.md).
