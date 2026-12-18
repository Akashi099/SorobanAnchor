//! Synthetic health probes (issue #687).
//!
//! Synthetic probes provide early warning of service degradation even when
//! real user traffic is low or absent.  Rather than waiting for a genuine
//! request to fail, the monitoring workflow periodically issues artificial
//! "probes" against each anchor's well-known endpoints and records the result
//! as a health observation.
//!
//! # Probe types
//!
//! | Type | What is checked |
//! |------|----------------|
//! | `Ping` | Round-trip latency and basic connectivity to the anchor root URL |
//! | `StellarToml` | Fetch and parse `/.well-known/stellar.toml` |
//! | `Sep6Info` | Fetch the SEP-6 `/info` endpoint and check the response shape |
//! | `Custom` | Arbitrary operator-supplied label (e.g. a deep-health URL) |
//!
//! # Running probes
//!
//! [`SyntheticProbeRunner`] accepts a list of [`ProbeConfig`]s and a
//! `probe_fn` closure, executes them in order, and returns a
//! [`ProbeReport`] for each one.  The `probe_fn` is injected so the runner is
//! fully testable without a live network.
//!
//! # Integration with health scoring
//!
//! Probe results can be converted into [`HealthWindow`](crate::anchor_health::HealthWindow)
//! observations via [`probe_results_to_health_window`], feeding directly into
//! the existing composite health-scoring pipeline.
//!
//! # Example
//!
//! ```rust
//! use anchorkit::synthetic_probe::{
//!     ProbeConfig, ProbeKind, ProbeResult, SyntheticProbeRunner,
//! };
//!
//! let probes = alloc::vec![
//!     ProbeConfig::new(1, ProbeKind::Ping, "https://anchor.example.com").unwrap(),
//!     ProbeConfig::new(2, ProbeKind::StellarToml, "https://anchor.example.com/.well-known/stellar.toml").unwrap(),
//! ];
//!
//! let mut runner = SyntheticProbeRunner::new(probes);
//!
//! let reports = runner.run_all(
//!     |config| {
//!         // Simulate a successful probe.
//!         Ok(ProbeResult::success(config.id, 42))
//!     },
//!     || 1_000_000,
//! );
//!
//! assert_eq!(reports.len(), 2);
//! assert!(reports.iter().all(|r| r.result.is_ok()));
//! ```

extern crate alloc;

use crate::anchor_health::{EndpointOutcome, HealthWindow};
use crate::domain_validator::validate_anchor_domain;
use crate::errors::AnchorKitError;
use alloc::string::String;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// ProbeKind
// ---------------------------------------------------------------------------

/// The type of synthetic probe to execute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeKind {
    /// Basic connectivity and latency check against the anchor root URL.
    Ping,
    /// Fetch and validate `/.well-known/stellar.toml`.
    StellarToml,
    /// Fetch the SEP-6 `/info` endpoint and verify the response shape.
    Sep6Info,
    /// Fetch the SEP-24 `/info` endpoint and verify the response shape.
    Sep24Info,
    /// Operator-defined probe with a custom label.
    Custom(String),
}

impl ProbeKind {
    /// Human-readable label.
    pub fn label(&self) -> &str {
        match self {
            ProbeKind::Ping => "ping",
            ProbeKind::StellarToml => "stellar_toml",
            ProbeKind::Sep6Info => "sep6_info",
            ProbeKind::Sep24Info => "sep24_info",
            ProbeKind::Custom(l) => l.as_str(),
        }
    }
}

// ---------------------------------------------------------------------------
// ProbeConfig
// ---------------------------------------------------------------------------

/// Configuration for one synthetic probe.
#[derive(Clone, Debug)]
pub struct ProbeConfig {
    /// Unique identifier for this probe (used to correlate results).
    pub id: u64,
    /// Kind of probe to execute.
    pub kind: ProbeKind,
    /// Target URL or identifier for this probe.
    pub target: String,
    /// Maximum allowed latency in milliseconds.
    /// A successful probe that exceeds this threshold is classified as a
    /// [`ProbeOutcome::SlowSuccess`] rather than a full success.
    pub latency_threshold_ms: u64,
}

impl ProbeConfig {
    /// Create a probe configuration with a default latency threshold of 2 000 ms.
    ///
    /// The `target` is validated with the shared repository domain validator
    /// ([`validate_anchor_domain`]) so malformed schemes, embedded credentials,
    /// and control characters (including CR/LF) are rejected before any network
    /// work begins.  Valid endpoints are accepted unchanged.
    ///
    /// Returns `Err` if `target` is blank (empty or whitespace-only) or fails
    /// domain validation, using the same
    /// [`AnchorKitError::invalid_endpoint_format`] error returned by the shared
    /// domain validator so callers see a consistent error type.
    pub fn new(
        id: u64,
        kind: ProbeKind,
        target: impl Into<String>,
    ) -> Result<Self, AnchorKitError> {
        let target = target.into();
        if target.trim().is_empty() {
            return Err(AnchorKitError::invalid_endpoint_format());
        }
        // Probe targets are endpoints; validate the origin portion only.
        let after_scheme = target
            .strip_prefix("https://")
            .ok_or_else(AnchorKitError::invalid_endpoint_format)?;
        let authority = match after_scheme.find(|c: char| c == '/' || c == '?' || c == '#') {
            Some(pos) => &after_scheme[..pos],
            None => after_scheme,
        };
        if authority.is_empty() {
            return Err(AnchorKitError::invalid_endpoint_format());
        }
        validate_anchor_domain(&alloc::format!("https://{}", authority))
            .map_err(|_| AnchorKitError::invalid_endpoint_format())?;
        Ok(ProbeConfig {
            id,
            kind,
            target,
            latency_threshold_ms: 2_000,
        })
    }

    /// Set the latency threshold (builder-style).
    ///
    /// Returns `Err(AnchorKitError::validation_error)` when `ms` is zero
    /// (a zero threshold immediately classifies every probe as slow) or when
    /// `ms` exceeds [`MAX_PROBE_TIMEOUT_MS`] (prevents silent overflow when
    /// the value is later converted to a `std::time::Duration`).
    pub fn with_latency_threshold(mut self, ms: u64) -> Result<Self, AnchorKitError> {
        if ms == 0 {
            return Err(AnchorKitError::validation_error(
                "probe latency threshold must be greater than zero",
            ));
        }
        if ms > MAX_PROBE_TIMEOUT_MS {
            return Err(AnchorKitError::validation_error(&alloc::format!(
                "probe latency threshold {ms} ms exceeds maximum {MAX_PROBE_TIMEOUT_MS} ms"
            )));
        }
        self.latency_threshold_ms = ms;
        Ok(self)
    }
}

/// Maximum allowed probe latency threshold in milliseconds (1 hour).
///
/// Values above this are rejected by [`ProbeConfig::with_latency_threshold`]
/// to prevent silent overflow when the threshold is converted to a
/// `std::time::Duration` or compared against a `u32` timer register.
pub const MAX_PROBE_TIMEOUT_MS: u64 = 3_600_000;

// ---------------------------------------------------------------------------
// ProbeOutcome
// ---------------------------------------------------------------------------

/// Fine-grained outcome of a probe execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// Probe succeeded within the latency threshold.
    Success,
    /// Probe succeeded but took longer than `latency_threshold_ms`.
    SlowSuccess,
    /// Probe failed (network error, unexpected response, timeout, etc.).
    Failure(String),
    /// Probe failed and also took longer than `latency_threshold_ms`.
    /// Carries the underlying failure reason.
    SlowFailure(String),
}

impl ProbeOutcome {
    /// Returns `true` for `Success` and `SlowSuccess`.
    pub fn is_ok(&self) -> bool {
        matches!(self, ProbeOutcome::Success | ProbeOutcome::SlowSuccess)
    }

    /// Convert to the coarser [`EndpointOutcome`] used by health scoring.
    pub fn to_endpoint_outcome(&self) -> EndpointOutcome {
        match self {
            ProbeOutcome::Success | ProbeOutcome::SlowSuccess => EndpointOutcome::Success,
            ProbeOutcome::Failure(r) | ProbeOutcome::SlowFailure(r) => {
                EndpointOutcome::Failure(r.clone())
            },
        }
    }
}

// ---------------------------------------------------------------------------
// ProbeResult
// ---------------------------------------------------------------------------

/// The measured result of executing one probe.
#[derive(Clone, Debug)]
pub struct ProbeResult {
    /// ID of the probe this result belongs to.
    pub probe_id: u64,
    /// Outcome of the probe.
    pub outcome: ProbeOutcome,
    /// Observed round-trip latency in milliseconds.
    pub latency_ms: u64,
}

impl ProbeResult {
    /// Convenience constructor for a successful probe.
    pub fn success(probe_id: u64, latency_ms: u64) -> Self {
        ProbeResult {
            probe_id,
            outcome: ProbeOutcome::Success,
            latency_ms,
        }
    }

    /// Convenience constructor for a failed probe.
    pub fn failure(probe_id: u64, latency_ms: u64, reason: impl Into<String>) -> Self {
        ProbeResult {
            probe_id,
            outcome: ProbeOutcome::Failure(reason.into()),
            latency_ms,
        }
    }

    /// Returns `true` when the outcome is `Success` or `SlowSuccess`.
    pub fn is_ok(&self) -> bool {
        self.outcome.is_ok()
    }

    /// Classify this result against `config`, upgrading plain outcomes to
    /// their slow variants when the observed latency exceeded the threshold.
    fn classify_against(mut self, config: &ProbeConfig) -> Self {
        if self.latency_ms > MAX_PROBE_TIMEOUT_MS {
            self.outcome = ProbeOutcome::Failure(alloc::format!(
                "probe exceeded MAX_PROBE_TIMEOUT_MS ({MAX_PROBE_TIMEOUT_MS} ms)"
            ));
            return self;
        }
        if self.latency_ms > config.latency_threshold_ms {
            self.outcome = match self.outcome {
                ProbeOutcome::Success => ProbeOutcome::SlowSuccess,
                ProbeOutcome::Failure(r) => ProbeOutcome::SlowFailure(r),
                other => other,
            };
        }
        self
    }
}

// ---------------------------------------------------------------------------
// ProbeReport
// ---------------------------------------------------------------------------

/// The outcome of one executed probe, paired with its configuration context.
#[derive(Clone, Debug)]
pub struct ProbeReport {
    /// ID of the probe that produced this report.
    pub probe_id: u64,
    /// Human-readable probe kind label (see [`ProbeKind::label`]).
    pub kind: String,
    /// Target endpoint the probe was issued against.
    pub target: String,
    /// Measured result after threshold classification.
    pub result: ProbeResult,
    /// Timestamp supplied by the caller's `now_fn` when the probe ran.
    pub probed_at: u64,
}

// ---------------------------------------------------------------------------
// SyntheticProbeRunner
// ---------------------------------------------------------------------------

/// Executes a fixed list of probe configurations against an injected probe
/// function, producing one [`ProbeReport`] per configuration.
///
/// The runner performs no I/O itself.  Callers supply:
/// - `probe_fn`, which receives each [`ProbeConfig`] and returns either a
///   measured [`ProbeResult`] or an [`AnchorKitError`].
/// - `now_fn`, which supplies the timestamp stamped onto each report so tests
///   can run deterministically without a clock.
pub struct SyntheticProbeRunner {
    configs: Vec<ProbeConfig>,
}

impl SyntheticProbeRunner {
    /// Build a runner over `configs`, preserving their order.
    pub fn new(configs: Vec<ProbeConfig>) -> Self {
        SyntheticProbeRunner { configs }
    }

    /// Number of configured probes.
    pub fn len(&self) -> usize {
        self.configs.len()
    }

    /// Returns `true` when no probes are configured.
    pub fn is_empty(&self) -> bool {
        self.configs.is_empty()
    }

    /// Run every configured probe through `probe_fn`.
    ///
    /// Each returned [`ProbeResult`] is classified against the probe's
    /// `latency_threshold_ms` before being recorded, so a success slower than
    /// the threshold becomes `SlowSuccess` and a slow failure becomes
    /// `SlowFailure`.  A probe function that returns `Err` is recorded as a
    /// `Failure` carrying the error's message.  Latency at or above
    /// [`MAX_PROBE_TIMEOUT_MS`] is always recorded as a failure, matching the
    /// documented runner bound.
    pub fn run_all<P, N>(&self, mut probe_fn: P, mut now_fn: N) -> Vec<ProbeReport>
    where
        P: FnMut(&ProbeConfig) -> Result<ProbeResult, AnchorKitError>,
        N: FnMut() -> u64,
    {
        let mut reports = Vec::new();
        for config in &self.configs {
            let result = match probe_fn(config) {
                Ok(res) => res.classify_against(config),
                Err(err) => ProbeResult::failure(config.id, 0, err.message),
            };
            reports.push(ProbeReport {
                probe_id: config.id,
                kind: config.kind.label().to_string(),
                target: config.target.clone(),
                result,
                probed_at: now_fn(),
            });
        }
        reports
    }
}

// ---------------------------------------------------------------------------
// Health-window integration
// ---------------------------------------------------------------------------

/// Aggregate a batch of probe reports into one [`HealthWindow`] observation.
///
/// Success-shaped outcomes (`Success` and `SlowSuccess`) increment
/// `success_count`; every other outcome increments `failure_count`.  The
/// window bounds are the minimum and maximum `probed_at` values, and
/// `p50_latency_ms` is the median latency of the successful probes (zero when
/// none succeeded).  Routing counters and recovery time are left at zero:
/// synthetic probes observe endpoints, not routing attempts or outages.
pub fn probe_results_to_health_window(reports: &[ProbeReport]) -> HealthWindow {
    let mut window = HealthWindow {
        started_at: 0,
        ended_at: 0,
        success_count: 0,
        failure_count: 0,
        p50_latency_ms: 0.0,
        routing_failure_count: 0,
        routing_attempt_count: 0,
        recovery_time_seconds: 0,
    };

    let mut success_latencies: Vec<u64> = Vec::new();
    for (index, report) in reports.iter().enumerate() {
        let at = report.probed_at;
        if index == 0 || at < window.started_at {
            window.started_at = at;
        }
        if index == 0 || at > window.ended_at {
            window.ended_at = at;
        }
        if report.result.is_ok() {
            window.success_count += 1;
            success_latencies.push(report.result.latency_ms);
        } else {
            window.failure_count += 1;
        }
    }

    if !success_latencies.is_empty() {
        success_latencies.sort_unstable();
        let mid = success_latencies.len() / 2;
        window.p50_latency_ms = if success_latencies.len() % 2 == 1 {
            success_latencies[mid] as f64
        } else {
            (success_latencies[mid - 1] as f64 + success_latencies[mid] as f64) / 2.0
        };
    }

    window
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anchor_health::classify_http_status;

    fn config(id: u64, kind: ProbeKind, target: &str) -> ProbeConfig {
        ProbeConfig::new(id, kind, target).expect("synthetic target must be valid")
    }

    #[test]
    fn probe_config_rejects_blank_target() {
        assert!(ProbeConfig::new(1, ProbeKind::Ping, "   ").is_err());
    }

    #[test]
    fn probe_config_rejects_invalid_scheme() {
        assert!(ProbeConfig::new(1, ProbeKind::Ping, "ftp://anchor.example.com").is_err());
    }

    #[test]
    fn latency_threshold_zero_and_overflow_rejected() {
        let cfg = config(1, ProbeKind::Ping, "https://anchor.example.com");
        assert!(cfg.clone().with_latency_threshold(0).is_err());
        assert!(cfg
            .with_latency_threshold(MAX_PROBE_TIMEOUT_MS + 1)
            .is_err());
    }

    #[test]
    fn run_all_classifies_slow_success_and_failure() {
        let mut configs = Vec::new();
        configs.push(config(1, ProbeKind::Ping, "https://anchor.example.com"));
        configs.push(config(
            2,
            ProbeKind::Custom("deep".into()),
            "https://anchor.example.com/deep",
        ));
        let runner = SyntheticProbeRunner::new(configs);

        let reports = runner.run_all(
            |cfg| {
                if cfg.id == 1 {
                    Ok(ProbeResult::success(cfg.id, cfg.latency_threshold_ms + 1))
                } else {
                    Ok(ProbeResult::failure(cfg.id, 10, "HTTP 503"))
                }
            },
            || 1_000,
        );

        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].result.outcome, ProbeOutcome::SlowSuccess);
        assert!(reports[0].result.is_ok());
        assert_eq!(
            reports[1].result.outcome,
            ProbeOutcome::Failure("HTTP 503".into())
        );
        assert_eq!(reports[1].kind, "deep");
    }

    #[test]
    fn run_all_records_probe_error_as_failure() {
        let runner = SyntheticProbeRunner::new(alloc::vec![config(
            7,
            ProbeKind::Ping,
            "https://anchor.example.com",
        )]);
        let reports = runner.run_all(|_| Err(AnchorKitError::services_not_configured()), || 42);
        assert_eq!(reports.len(), 1);
        assert!(matches!(
            reports[0].result.outcome,
            ProbeOutcome::Failure(ref r) if r.contains("configured")
        ));
    }

    #[test]
    fn latency_at_max_timeout_is_failure() {
        let cfg = config(1, ProbeKind::Ping, "https://anchor.example.com");
        let runner = SyntheticProbeRunner::new(alloc::vec![cfg]);
        let reports = runner.run_all(
            |cfg| Ok(ProbeResult::success(cfg.id, MAX_PROBE_TIMEOUT_MS + 1)),
            || 0,
        );
        assert!(matches!(
            reports[0].result.outcome,
            ProbeOutcome::Failure(_)
        ));
    }

    #[test]
    fn health_window_aggregates_counts_and_median_latency() {
        let mut configs = Vec::new();
        configs.push(config(1, ProbeKind::Ping, "https://anchor.example.com"));
        configs.push(config(2, ProbeKind::Ping, "https://anchor.example.com"));
        configs.push(config(3, ProbeKind::Ping, "https://anchor.example.com"));
        let runner = SyntheticProbeRunner::new(configs);

        let reports = runner.run_all(
            |cfg| {
                let latency = match cfg.id {
                    1 => 100,
                    2 => 300,
                    _ => 0,
                };
                if cfg.id == 3 {
                    Ok(ProbeResult::failure(cfg.id, 5, "HTTP 500"))
                } else {
                    Ok(ProbeResult::success(cfg.id, latency))
                }
            },
            || 2_000,
        );

        let window = probe_results_to_health_window(&reports);
        assert_eq!(window.success_count, 2);
        assert_eq!(window.failure_count, 1);
        assert_eq!(window.started_at, 2_000);
        assert_eq!(window.ended_at, 2_000);
        assert_eq!(window.p50_latency_ms, 200.0);
        assert_eq!(window.routing_attempt_count, 0);
    }

    #[test]
    fn health_window_empty_reports_is_zeroed() {
        let window = probe_results_to_health_window(&[]);
        assert_eq!(window.success_count, 0);
        assert_eq!(window.failure_count, 0);
        assert_eq!(window.p50_latency_ms, 0.0);
        assert_eq!(window.started_at, 0);
        assert_eq!(window.ended_at, 0);
    }

    #[test]
    fn endpoint_outcome_conversion_preserves_failure_reason() {
        assert!(ProbeOutcome::Success.to_endpoint_outcome().is_success());
        let failure = ProbeOutcome::Failure("timeout".into()).to_endpoint_outcome();
        assert_eq!(failure.failure_reason(), "timeout");
        let classified = classify_http_status(503);
        assert!(matches!(classified, EndpointOutcome::Failure(_)));
    }
}
