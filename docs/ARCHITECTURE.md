# Architecture overview

This project intentionally separates the on-chain Soroban contract from the native host/runtime tooling that loads configs, validates responses, and exercises parser logic during tests. The canonical module map still lives in [README.md](../README.md) and the source tree; this page is a short map for contributors rather than a duplicate of the detailed protocol guides.

## High-level structure

- `src/contract.rs` — the Soroban contract entry points, state handling, and contract-facing logic.
- `src/lib.rs` — the public Rust API surface that re-exports the native and WASM library modules.
- `src/sep6.rs`, `src/sep10_jwt.rs`, `src/sep24.rs`, and `src/sep38.rs` — protocol parsers and normalization layers for Stellar ecosystem formats.
- `src/domain_validator.rs`, `src/response_validator.rs`, and `src/rate_limiter.rs` — validation, policy checks, and runtime guard rails.
- `src/retry.rs`, `src/multi_asset_routing.rs`, and related modules — host-side behavior for retries, routing, and transaction tracking.
- `tests/` and `test_snapshots/` — integration and regression coverage, including parser and snapshot fixtures.

## Native vs. WASM split

The project is built in two modes with intentionally different feature sets:

- Native builds include the CLI, runtime helpers, config loading, and HTTP-facing components needed for local tooling and validation.
- WASM builds compile the `no_std` contract logic for Soroban with the host-only pieces removed.

For the current supported matrix and commands, see [README.md](../README.md) and [docs/build-matrix.md](build-matrix.md). The design rationale is captured in [docs/adr/ADR-0002-dual-build-strategy.md](adr/ADR-0002-dual-build-strategy.md).

### Responsibility matrix

This matrix shows how representative modules fall into three groups. It is a
guide, not a complete module inventory. The authoritative gates are the
`#[cfg(...)]` attributes in [`src/lib.rs`](../src/lib.rs) and the feature
definitions in [`Cargo.toml`](../Cargo.toml).

| Group | Compiled when | Representative modules | Gate in `src/lib.rs` |
|-------|---------------|------------------------|----------------------|
| Native-only (host) | `wasm` feature is off | `http_client`, `webhook`, `sep6`, `sep24`, `stellar_toml`, `metrics` | `#[cfg(not(feature = "wasm"))]` |
| Std-only (host) | `std` feature is on (default) | `config`, `env_fingerprint` | `#[cfg(feature = "std")]` |
| Shared (both builds) | Always | `contract`, `errors`, `deterministic_hash`, `domain_validator`, `rate_limiter`, `migration` | No gate |

How to read the matrix:

- **Native-only** and **std-only** modules are removed from the WASM build.
  They handle network calls, filesystem access, and local configuration. They
  never become part of the Soroban contract binary.
- **Shared** modules compile in both builds. Being shared does not mean every
  function in the module runs on-chain. Check the module's own documentation
  for which entry points the contract calls.
- The contract entry point lives in `src/contract.rs`. It is compiled in both
  modes.

For the rationale behind this split, see
[ADR-0002](adr/ADR-0002-dual-build-strategy.md). For the exact build commands
and feature combinations, see [`docs/build-matrix.md`](build-matrix.md).

## Cryptographic boundary

The contract **verifies** signatures; it never **holds** the keys that make
them. Signature verification (checking a signature against a registered
public key) happens on-chain. Key custody (generating, storing, protecting,
and using private keys or shared secrets) happens off-chain and is the
operator's responsibility.

| Material | Where it lives | Call sites |
|----------|----------------|------------|
| Ed25519 public keys | Contract storage (public ledger state) | Stored by `set_sep10_jwt_verifying_key`, `rotate_sep10_key`, and `register_attestor` in `src/contract.rs` |
| Signatures | Contract arguments (public ledger state) | Checked with `env.crypto().ed25519_verify` in `sep10_jwt::verify_sep10_jwt` (`src/sep10_jwt.rs`) and `verify_attestation_signature` (`src/contract.rs`) |
| Hashes | Computed in both builds | `env.crypto().sha256` in `src/deterministic_hash.rs` and for SEP-10 `jti` replay keys; `sha2` in host-side modules |
| Stellar secret keys (`S...`) | Off-chain only, in operator custody | CLI signing in `src/main.rs` (`compute_ed25519_signature_hex`, via `ed25519-dalek`) |
| HMAC signing keys | Off-chain only | Webhook and request signing in `src/webhook.rs` and `src/http_client.rs` (non-`wasm` builds) |
| Keystore passwords | Off-chain only | Local credential store in `src/main.rs` (`aes-gcm`, `argon2`, `rpassword`; `std` feature only) |

Rules for contributors:

- **Never put private secrets on-chain.** Contract arguments and storage are
  public. No contract entry point takes a private key, seed, HMAC key, or
  password, and new entry points must not add one. The `signing_key` field of
  the contract's `StellarToml` type is the anchor's _public_ `SIGNING_KEY`
  from `stellar.toml`, not a secret.
- **Never put private secrets in examples, fixtures, or docs.** Use
  placeholders, or generate throwaway keys at test time (as the
  `#[cfg(test)]` module in `src/sep10_jwt.rs` does with
  `SigningKey::generate`).
- **Keep signing host-side.** Code that touches secret material belongs in
  modules gated by `#[cfg(not(feature = "wasm"))]` or `#[cfg(feature = "std")]`.
  Those modules are excluded from the contract binary.
- **Verification is not custody.** A successful `ed25519_verify` proves only
  that the signature matches the registered public key. It says nothing about
  how that key's private half is stored or who can use it.

This section maps where primitives are used. It is not a statement about
audit status. Changes to these call sites need a Security Reviewer; see the
[Security Review Checklist](SECURITY_REVIEW_CHECKLIST.md#3-cryptographic-flows)
and [Secrets and key management](SECURITY_REVIEW_CHECKLIST.md#9-secrets-and-key-management).
For off-chain custody, see [Admin Key Management](governance-and-security.md#admin-key-management)
and [Secret File Encryption](secret-file-encryption.md). Report suspected
weaknesses privately through [Responsible Disclosure](governance-and-security.md#responsible-disclosure).

## Typical data flow

1. A runtime component reads configuration or a remote response payload.
2. A parser/validator module normalizes the raw data into the library's canonical request/response types.
3. Contract logic enforces schema rules, pending-state checks, and attestation/routing decisions.
4. Integration tests and snapshots verify the parsed values and edge cases without assuming a live deployment topology.

This keeps protocol details in the parser files while the higher-level design remains in the docs and ADRs.

### Data-flow overview

The diagram follows one attestation from host input to contract storage. Read
it from top to bottom. Stages 1 and 2 run in native builds only. Stages 3 to 5
run in the Soroban contract. Module names are files under `src/`.

```text
HOST (native build)
[1] Input
    config file ........ config.rs: schema check, then cross-field checks
    anchor response .... sep6 / sep24 / sep31 / sep38 parsers
        |
        v
[2] Host validation and guards
    response_validator, domain_validator   normalize and check payloads
    host_replay_prevention                 flag a repeated request ID
    request_deduplication                  reuse the first call's result
    retry, retry_budget                    bound transient failures
        |
        |  signed contract invocation
        v
CONTRACT (Soroban, WASM build)
[3] Contract validation
    (a failed check panics with an ErrorCode; the invocation reverts
    and writes nothing)
    issuer.require_auth()
    attestor registered and not revoked
    Ed25519 signature check
    replay key (USED) not present
    rate limit
        |
        v
[4] State tracking (separate entry points)
    transaction records: Pending -> InProgress -> Completed or Failed
    sessions:            Created -> Active -> Closed, Exhausted, or Expired
        |
        v
[5] Contract storage and events
    instance:   admin, policy, cache and capacity config, counters
    persistent: attestations, attestor registry, role grants, quotes,
                replay keys (USED), transaction records
    events:     ("attest", "recorded") for each stored attestation
```

Notes on the diagram:

- Stage 3 lists the checks in `submit_attestation`. Other entry points run
  their own subset, and the order can differ between entry points.
- Stage 4 is not triggered by stage 3. Transaction records change only through
  `create_transaction_record`, `start_transaction_record`,
  `complete_transaction_record`, and `fail_transaction_record`. Sessions change
  through `create_session`, `close_session`, and the `*_with_session` calls.
- The host guards in stage 2 are process-local. They do not replace the
  on-chain replay check in stage 3.

| Stage | Code | Tests | Further reading |
| --- | --- | --- | --- |
| 1 Input | [`config.rs`](../src/config.rs), [`sep6.rs`](../src/sep6.rs), [`sep24.rs`](../src/sep24.rs), [`sep38.rs`](../src/sep38.rs) | [`config_validation_tests.rs`](../tests/config_validation_tests.rs), [`sep_fixtures_tests.rs`](../tests/sep_fixtures_tests.rs) | [config-reference.md](config-reference.md), [sep6-field-mapping.md](sep6-field-mapping.md) |
| 2 Host guards | [`host_replay_prevention.rs`](../src/host_replay_prevention.rs), [`request_deduplication.rs`](../src/request_deduplication.rs), [`domain_validator.rs`](../src/domain_validator.rs) | Unit tests in each module | [request-id-deduplication.md](request-id-deduplication.md), [domain-validation-errors.md](domain-validation-errors.md) |
| 3 Contract validation | `submit_attestation` in [`contract.rs`](../src/contract.rs), [`replay_detection.rs`](../src/replay_detection.rs) | [`attestation_sig_tests.rs`](../tests/attestation_sig_tests.rs), [`replay_protection_tests.rs`](../tests/replay_protection_tests.rs) | [replay-protection-boundaries.md](replay-protection-boundaries.md), [error-codes.md](error-codes.md) |
| 4 State tracking | [`transaction_state_tracker.rs`](../src/transaction_state_tracker.rs), [`session_state_machine.rs`](../src/session_state_machine.rs) | [`transaction_state_tracker_tests.rs`](../tests/transaction_state_tracker_tests.rs), [`session_tests.rs`](../tests/session_tests.rs) | [CONTRACT_FUNCTIONS.md](CONTRACT_FUNCTIONS.md) |
| 5 Storage | [`contract.rs`](../src/contract.rs), [`migration.rs`](../src/migration.rs) | [`migration_tests.rs`](../tests/migration_tests.rs) | [gas-and-storage-costs.md](gas-and-storage-costs.md), [migration-guide.md](migration-guide.md) |

## Terminology

These terms have a specific meaning in this repository. Use them as defined
here in code comments, docs, and issues. General project terms, such as
primary admin, role, and WASM artifact, are in the
[onboarding glossary](ONBOARDING.md#glossary).

| Term | Meaning in this repository | Where to look |
| --- | --- | --- |
| Anchor | The off-chain service that SEP-6, SEP-24, SEP-31, and SEP-38 flows run against. On-chain, an anchor is identified by its `Address`, under which the contract stores its metadata and quotes. | `set_anchor_metadata` and `submit_quote` in [`contract.rs`](../src/contract.rs), [stellar-toml-discovery.md](stellar-toml-discovery.md) |
| Attestation | A signed claim stored on-chain. It holds the issuer (an attestor), the subject, a timestamp, a payload hash, and a signature. Only the hash of the payload is stored, never the payload. | `submit_attestation` in [`contract.rs`](../src/contract.rs), [`deterministic_hash.rs`](../src/deterministic_hash.rs) |
| Attestor | An address registered with `register_attestor` that may submit attestations. Registration needs a SEP-10 token issued for that address and an Ed25519 public key. An attestor can be revoked and reactivated. The `attestors.registry` list in a config file is a host-side setting, not the on-chain registry. | [attestor-roles.md](attestor-roles.md), [sep10-identity-relationships.md](sep10-identity-relationships.md) |
| Corridor | A route that value moves along. In multi-asset routing it is an asset pair keyed `BASE/QUOTE`. Codes are uppercased before comparison, and the same asset on both sides is rejected. In remittance configs it is a `source` and `destination` entry under `remittance.corridors`, and `fee_structure` entries carry a `corridor` label such as `US-MX`. | [`multi_asset_routing.rs`](../src/multi_asset_routing.rs), [multi-asset-routing-guide.md](multi-asset-routing-guide.md), [`config_schema.json`](../config_schema.json) |
| Provenance | A record of where something came from. Three separate types use the word, so name the one you mean. `ProvenanceRecord` traces a request's origin, parent, and ancestors. `AnchorTomlProvenance` records where cached `stellar.toml` data was fetched from and when it was refreshed. `ArtifactProvenance` records the build inputs of a release artifact. | [`request_provenance.rs`](../src/request_provenance.rs), `get_anchor_toml_provenance` in [`contract.rs`](../src/contract.rs), [artifact-provenance.md](artifact-provenance.md) |
| Quote | An anchor's offered `rate` and `fee_percentage` for an asset pair, with minimum and maximum amounts and a `valid_until` expiry. | `submit_quote` in [`contract.rs`](../src/contract.rs), [sep38-quote-lifecycle.md](sep38-quote-lifecycle.md) |
| Replay detection | Rejecting a submission that was already accepted. On-chain, attestation entry points store a `USED` key for each issuer and payload hash, and reject a repeat with `ReplayAttack`. `get_replay_metrics` reports the counts. On the host, `HostReplayGuard` flags a request ID seen again within its time window, in one process only. Deduplication is different: `DeduplicationStore` returns the first call's cached result instead of rejecting. | [`replay_detection.rs`](../src/replay_detection.rs), [replay-protection-boundaries.md](replay-protection-boundaries.md), [request-id-deduplication.md](request-id-deduplication.md) |
| Schema version | The version of the on-chain data layout, read with `get_schema_version` and advanced by `migrate`. It is not the software version from `get_version`. Config files have no schema version. | [migration-guide.md](migration-guide.md) |
| Session | A group of contract operations that share an audit trail, opened with `create_session`. Its states are Created, Active, Exhausted, Closed, and Expired; the last three are terminal. | [`session_state_machine.rs`](../src/session_state_machine.rs), [`session_tests.rs`](../tests/session_tests.rs) |

## Related documentation

- [README.md](../README.md) — current project overview and build commands
- [docs/ONBOARDING.md](ONBOARDING.md) — local setup and contributor workflow
- [docs/CONTRIBUTING.md](CONTRIBUTING.md) — PR and validation guidance
- [docs/error-codes.md](error-codes.md) — stable contract error definitions
- [docs/CONTRACT_FUNCTIONS.md](CONTRACT_FUNCTIONS.md) — contract-level function reference

The architecture should stay high-level: it explains the separation of responsibilities and points readers to the protocol-specific docs and code, rather than duplicating every implementation detail.
