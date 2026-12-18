# Release Checklist

This document describes the automated release checklist and how maintainers run it before every release.

## Quick start

```bash
./scripts/release-checklist.sh <version>
```

Example:

```bash
./scripts/release-checklist.sh 0.3.0
```

The script will walk through every prerequisite, report pass/fail for each step, and exit non-zero if any check fails. Fix all failures before tagging the release.

---

## What the checklist covers

| Step | Check |
|------|-------|
| Git state | Working tree is clean (no uncommitted changes) |
| Branch | On `main` and up to date with `origin/main` |
| Version | `Cargo.toml` version matches the supplied version argument |
| Changelog | `CHANGELOG.md` contains an entry for the new version |
| Formatting | `cargo fmt --all -- --check` passes |
| Linting | `cargo clippy --all-targets --all-features -- -D warnings` passes |
| Tests | `cargo test` passes |
| WASM build | `cargo build --target wasm32-unknown-unknown` succeeds |
| Dependency audit | `cargo audit` reports no vulnerabilities |
| API snapshot | No unexpected diff in `api_snapshots/` |

---

## Running individual steps

If you need to re-run a single step after fixing an issue:

```bash
# Format check only
cargo fmt --all -- --check

# Lint only
cargo clippy --all-targets --all-features -- -D warnings

# Tests only
cargo test

# WASM build only
cargo build --target wasm32-unknown-unknown

# Dependency audit only
cargo audit

# API snapshot diff only
./scripts/diff_api_snapshot.sh
```

---

## After the checklist passes

1. Tag the release:

   ```bash
   git tag -s v<version> -m "Release v<version>"
   git push origin v<version>
   ```

2. Package the release artifacts:

   ```bash
   ./scripts/package_release.sh
   ```

   **Optional tooling:** The packaging script uses `wasm-opt` from binaryen to optimize the WASM artifact. If `wasm-opt` is not found on the system PATH, the script prints a warning and continues with the unoptimized WASM artifact. The release bundle is still produced and all required files are present — the only difference is WASM file size. To install binaryen:

   ```bash
   # Debian/Ubuntu
   sudo apt-get install -y binaryen
   
   # macOS
   brew install binaryen
   
   # Or build from source: https://github.com/WebAssembly/binaryen
   ```

   The script reports both the raw and optimized WASM sizes when `wasm-opt` is available. If absent, only the raw size is shown. All release artifact checksums and validations still pass without `wasm-opt`.

3. Sign and verify artifacts:

   ```bash
   ./scripts/sign_release.sh
   ./scripts/verify_release.sh
   ```

4. Publish the GitHub Release with the changelog entry and attach the signed artifacts.

For the full signing and verification process, see [release-signing.md](release-signing.md).

For reproducible build verification, see [REPRODUCIBLE_BUILDS.md](REPRODUCIBLE_BUILDS.md).

---

## Release roles and handoffs

A release passes between three roles. Each stage ends with a handoff, and the
evidence column lists what the next role needs before it starts.

- **Maintainer**: prepares, tags, signs, and publishes the release. Only
  maintainers hold the signing key. See
  [Governance Roles](governance-and-security.md#governance-roles) and
  [Custody boundaries](release-signing.md#custody-boundaries).
- **Reviewer**: a maintainer who is not the owner of the stage under review.
  A Security Reviewer also approves security-sensitive changes.
- **Operator**: deploys or upgrades the contract on a network using the admin
  address that maintainers control, then validates the deployment.

| Stage | Owner | Hands off to | Evidence at handoff |
| --- | --- | --- | --- |
| Prepare the release pull request | Maintainer | Reviewer | Version bumped in `Cargo.toml`, `CHANGELOG.md` entry (see [changelog-generation.md](changelog-generation.md)), and the API snapshot diff if exports changed |
| Review and merge | Reviewer | Maintainer | Approvals required by [Decision-making](governance-and-security.md#decision-making): one maintainer, or two and a 48-hour window for breaking API changes and contract upgrades |
| Run the checklist | Maintainer | Maintainer | `./scripts/release-checklist.sh <version>` passes on an up-to-date `main` |
| Tag, package, and sign | Maintainer | Reviewer | Signed tag `v<version>`, the `dist/` bundle with `CHECKSUMS.sha256`, and the signature files |
| Verify artifacts | Reviewer | Maintainer | `./scripts/verify_release.sh` passes on the artifacts to be published |
| Publish the GitHub Release | Maintainer | Operator | Release notes with the changelog entry, the signed artifacts, and the WASM SHA-256 checksum |
| Deploy or upgrade | Operator | Reviewer | Upgrade transaction built offline; both parties confirm the WASM checksum matches the published artifact before broadcast (see [Upgrade procedure](governance-and-security.md#upgrade-procedure) and [upgrade-playbook.md](upgrade-playbook.md)) |
| Validate the deployment | Operator | Maintainer | Contract ID, deployment ledger, WASM checksum, and admin address recorded as in [Record Deployment Details](RUNBOOK.md#record-deployment-details); [post-deployment checks](RUNBOOK.md#post-deployment-validation) pass |

A stage is not complete until the next role has the evidence. If a check fails
after a handoff, return the release to the owner of the failed stage instead of
fixing it downstream. For differences found after deployment, follow
[deployment-drift-guide.md](deployment-drift-guide.md).

---

## Troubleshooting

### `cargo audit` reports a vulnerability

Update the affected crate (`cargo update -p <crate>`) or add a temporary advisory ignore with justification in `deny.toml`. Do not release with unacknowledged vulnerabilities.

### API snapshot diff is unexpected

Review `api_snapshots/` with `./scripts/diff_api_snapshot.sh`. If the change is intentional, update the snapshot with `./scripts/snapshot_api.sh` and document the change in `CHANGELOG.md`.

### WASM build fails

Check that no `std`-only dependencies were introduced. Run `./scripts/validate_no_std_compliance.sh` for details.
