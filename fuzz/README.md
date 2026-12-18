# AnchorKit Fuzzing Suite

This directory contains fuzzing harnesses for the AnchorKit parser and validator modules. Fuzzing helps uncover edge cases and security issues by feeding randomized input to critical parsing functions.

## Fuzz Targets

### `json_response_parsing`
Tests the robustness of JSON parsing for API responses (SEP-6, SEP-24, SEP-38).
Feeds arbitrary byte sequences and verifies the parser doesn't panic or produce invalid state.

### `config_parsing`
Tests configuration file parsing (JSON and TOML formats).
Ensures the runtime configuration loader handles malformed input gracefully.

### `jwt_parsing`
Tests JWT component parsing and base64url decoding.
Critical for SEP-10 authentication flows where untrusted JWTs are processed.

### `domain_validation`
Tests domain validation logic against arbitrary input.
Ensures domain validators reject invalid input without panicking.

## Running Fuzzing

### Prerequisites
Install `cargo-fuzz`:
```bash
cargo install cargo-fuzz
```

### Run All Fuzz Targets
```bash
# Run fuzzing with default settings (interactive, until interrupted)
cd fuzz
cargo fuzz run fuzz_target_json_response_parsing

cargo fuzz run fuzz_target_config_parsing

cargo fuzz run fuzz_target_jwt_parsing

cargo fuzz run fuzz_target_domain_validation
```

### Run with Options
```bash
# Run for a fixed number of iterations
cargo fuzz run fuzz_target_json_response_parsing -- -max_len=4096 -runs=10000

# Smoke test: quick build/start check for one target with a fixed bound
cd fuzz
cargo fuzz run fuzz_target_json_response_parsing -- -max_len=1024 -runs=100

# Run with a corpus seed
cargo fuzz run fuzz_target_json_response_parsing -- corpus/

# Run in debug mode (slower, more information)
RUSTFLAGS="-g" cargo fuzz run fuzz_target_json_response_parsing
```

This short smoke run is intended to confirm the target builds and starts cleanly. It is not a security audit, coverage guarantee, or a substitute for a longer fuzz campaign.

### Continuous Integration
Add to your CI pipeline to run fuzzing periodically:
```bash
cd fuzz
for target in fuzz_target_*; do
    echo "Fuzzing $target..."
    cargo fuzz run "$target" -- -max_len=8192 -runs=100000
    if [ $? -ne 0 ]; then
        echo "Fuzzing failure in $target"
        exit 1
    fi
done
```

## Interpreting Results

### Crash Artifacts
When a crash is found, libfuzzer saves the input to `fuzz/artifacts/`:
- Examine the crashing input
- Add it as a regression test in the test suite
- Fix the underlying parsing bug

### Corpus Building
libfuzzer automatically maintains a corpus of interesting inputs:
- Located in `fuzz/corpus/fuzz_target_*/`
- Commit the corpus to git to preserve coverage gains
- Share across team members for faster fuzzing runs

## References
- [cargo-fuzz Guide](https://rust-fuzz.github.io/book/cargo-fuzz.html)
- [libfuzzer Documentation](https://llvm.org/docs/LibFuzzer/)
- [Rust Security Guidelines](https://anssi-fr.github.io/rust-guide/)

## Deterministic seed reproduction

The JSON target and ordinary library tests share `parse_json_response`.
Committed seeds cover a valid synthetic response with an escaped newline and
null field, truncated JSON, and invalid UTF-8. The tests assert the parsed
fields or rejection and exercise the same serialization round trip as fuzzing.

Replay without a fuzz campaign using `cargo test --manifest-path fuzz/Cargo.toml --lib`.
Use `cargo fuzz run fuzz_target_json_response_parsing corpus/fuzz_target_json_response_parsing`
from the fuzz directory to start a campaign with these seeds.

These checks were added without execution, as requested.
