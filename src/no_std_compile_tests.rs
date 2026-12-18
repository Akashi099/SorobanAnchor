//! Compile-only utility regression checks for issue #1576.
//!
//! Included in the library, rather than the std test harness, so host-only
//! imports and missing alloc imports are checked in the real no_std build.
//! Validate with `cargo check --lib --target wasm32-unknown-unknown
//! --no-default-features --features wasm`.

use crate::{retry_budget::RetryBudget, trace_context::TraceContext};

// Type-check representative allocating utility paths without executing them
// or adding an exported contract function.
const _: fn() = || {
    let trace = TraceContext::root_from_seed("synthetic-no-std-request");
    let child = trace.child_for_attempt(0);
    let _ = TraceContext::parse_traceparent(&child.to_traceparent());

    let mut budget = RetryBudget::new("synthetic-no-std-request", 2);
    let _ = budget.consume();
    let _ = budget.remaining();
};
