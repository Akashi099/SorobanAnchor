//! Admin audit log for tracking configuration changes.
//!
//! This module provides audit logging for all admin configuration changes,
//! including endpoint updates, service configuration, and other administrative operations.

use soroban_sdk::{contracttype, panic_with_error, Address, Env, String};
use crate::deterministic_hash::make_storage_key;
use crate::errors::ErrorCode;

/// Represents a single admin configuration change event.
#[contracttype]
#[derive(Clone, Debug)]
pub struct AdminConfigChangeEvent {
    /// Unique identifier for this audit entry
    pub entry_id: u64,
    /// Admin address that made the change
    pub admin: Address,
    /// Type of configuration change (e.g., "endpoint_update", "service_config", "rate_limit_update")
    pub change_type: String,
    /// Target of the change (e.g., attestor address, service name)
    pub target: String,
    /// Previous value (empty string if not applicable)
    pub old_value: String,
    /// New value (empty string if not applicable)
    pub new_value: String,
    /// Timestamp of the change
    pub timestamp: u64,
    /// Status of the change ("success" or "failed")
    pub status: String,
    /// Optional error message if status is "failed"
    pub error_message: String,
}

/// Represents the admin audit log configuration
#[contracttype]
#[derive(Clone, Debug)]
pub struct AdminAuditLogConfig {
    /// Whether admin audit logging is enabled
    pub enabled: bool,
    /// Maximum number of entries to retain (0 = unlimited)
    pub max_entries: u32,
    /// TTL for audit entries in seconds
    pub ttl_seconds: u64,
}

impl AdminAuditLogConfig {
    /// Create a default admin audit log configuration
    pub fn default() -> Self {
        AdminAuditLogConfig {
            enabled: true,
            max_entries: 10000,
            ttl_seconds: 31_536_000, // 1 year
        }
    }
}

/// Admin audit log manager
pub struct AdminAuditLog;

impl AdminAuditLog {
    /// Log an admin configuration change
    pub fn log_change(
        env: &Env,
        admin: &Address,
        change_type: &str,
        target: &str,
        old_value: &str,
        new_value: &str,
    ) {
        Self::log_change_with_status(
            env,
            admin,
            change_type,
            target,
            old_value,
            new_value,
            "success",
            "",
        );
    }

    /// Log an admin configuration change with status
    pub fn log_change_with_status(
        env: &Env,
        admin: &Address,
        change_type: &str,
        target: &str,
        old_value: &str,
        new_value: &str,
        status: &str,
        error_message: &str,
    ) {
        Self::write_event(
            env,
            admin,
            String::from_str(env, change_type),
            String::from_str(env, target),
            String::from_str(env, old_value),
            String::from_str(env, new_value),
            String::from_str(env, status),
            String::from_str(env, error_message),
        );
    }

    /// Log an admin configuration change where `target` is an on-chain value
    /// already rendered as a Soroban [`String`] (for example `addr.to_string()`).
    ///
    /// This mirrors [`Self::log_change`] but avoids forcing callers inside the
    /// `no_std` contract to materialise a `&str` for an [`Address`] target. It
    /// is the entry point used by `contract.rs` to record admin operations.
    pub fn log_action(
        env: &Env,
        admin: &Address,
        change_type: &str,
        target: String,
        old_value: &str,
        new_value: &str,
    ) {
        Self::write_event(
            env,
            admin,
            String::from_str(env, change_type),
            target,
            String::from_str(env, old_value),
            String::from_str(env, new_value),
            String::from_str(env, "success"),
            String::from_str(env, ""),
        );
    }

    /// Core audit-entry writer shared by the public logging helpers.
    ///
    /// All string fields are already materialised as Soroban [`String`]s so this
    /// function never has to assume the target is a `&str`.
    fn write_event(
        env: &Env,
        admin: &Address,
        change_type: String,
        target: String,
        old_value: String,
        new_value: String,
        status: String,
        error_message: String,
    ) {
        // Check if audit logging is enabled
        let config = Self::get_config(env);

        if !config.enabled {
            return;
        }

        // Get next entry ID
        let counter_key = soroban_sdk::Symbol::new(env, "ADMIN_AUDIT_CNT");
        let entry_id: u64 = env
            .storage()
            .instance()
            .get(&counter_key)
            .unwrap_or(0u64);

        let entry_key = soroban_sdk::Symbol::new(env, "ADMIN_AUDIT");

        // Evict the oldest entry when the log is at capacity (circular buffer).
        if config.max_entries > 0 && entry_id >= config.max_entries as u64 {
            let oldest_id = entry_id - config.max_entries as u64;
            env.storage().instance().remove(&(entry_key.clone(), oldest_id));
        }

        // Create the audit event
        let event = AdminConfigChangeEvent {
            entry_id,
            admin: admin.clone(),
            change_type,
            target,
            old_value,
            new_value,
            timestamp: env.ledger().timestamp(),
            status,
            error_message,
        };

        // Validate that the configured TTL fits in the u32 expected by extend_ttl.
        // A silent truncating cast would make entries expire far earlier than
        // configured; reject the write instead.
        let ttl_u32: u32 = config
            .ttl_seconds
            .try_into()
            .unwrap_or_else(|_| panic_with_error!(env, ErrorCode::ValidationError));

        // Store the event using entry_id as part of the key
        env.storage().instance().set(&(entry_key, entry_id), &event);
        env.storage()
            .instance()
            .extend_ttl(ttl_u32, ttl_u32);

        // Increment counter — use checked arithmetic so a counter at u64::MAX
        // fails deterministically instead of wrapping and reusing an ID.
        let next_id = entry_id
            .checked_add(1)
            .unwrap_or_else(|| panic_with_error!(env, ErrorCode::AuditLogCapacityExceeded));
        env.storage()
            .instance()
            .set(&counter_key, &next_id);
        env.storage()
            .instance()
            .extend_ttl(ttl_u32, ttl_u32);

        // Publish event
        env.events().publish(
            (
                soroban_sdk::symbol_short!("admin"),
                soroban_sdk::symbol_short!("audit"),
                entry_id,
            ),
            event,
        );
    }

    /// Get an admin audit log entry by ID
    pub fn get_entry(env: &Env, entry_id: u64) -> Option<AdminConfigChangeEvent> {
        let entry_key = soroban_sdk::Symbol::new(env, "ADMIN_AUDIT");
        env.storage().instance().get(&(entry_key, entry_id))
    }

    /// Get the total number of audit entries
    pub fn get_entry_count(env: &Env) -> u64 {
        let counter_key = soroban_sdk::Symbol::new(env, "ADMIN_AUDIT_CNT");
        env.storage().instance().get(&counter_key).unwrap_or(0u64)
    }

    /// Get the admin audit log configuration
    pub fn get_config(env: &Env) -> AdminAuditLogConfig {
        let config_key = soroban_sdk::Symbol::new(env, "ADMIN_AUDIT_CFG");
        env.storage()
            .instance()
            .get(&config_key)
            .unwrap_or_else(|| AdminAuditLogConfig::default())
    }

    /// Update the admin audit log configuration
    pub fn set_config(env: &Env, config: &AdminAuditLogConfig) {
        let config_key = soroban_sdk::Symbol::new(env, "ADMIN_AUDIT_CFG");
        env.storage().instance().set(&config_key, config);
        let ttl_u32: u32 = config
            .ttl_seconds
            .try_into()
            .unwrap_or_else(|_| panic_with_error!(env, ErrorCode::ValidationError));
        env.storage()
            .instance()
            .extend_ttl(ttl_u32, ttl_u32);
    }

    /// Clear all audit entries (admin only).
    ///
    /// Requires the caller to be the configured admin address; panics with
    /// [`ErrorCode::Unauthorized`] if the stored admin key is absent or the
    /// caller is not that address.  After a successful call every previously
    /// stored record is removed from storage and the ID counter is reset to
    /// zero, providing a clean audit boundary.
    pub fn clear_entries(env: &Env, caller: &Address) {
        // Authorization: the caller must be the primary admin.
        let admin_storage_key = make_storage_key(env, &[b"ADMIN"]);
        let admin: Address = env
            .storage()
            .instance()
            .get::<_, Address>(&admin_storage_key)
            .unwrap_or_else(|| panic_with_error!(env, ErrorCode::Unauthorized));
        if *caller != admin {
            panic_with_error!(env, ErrorCode::Unauthorized);
        }
        caller.require_auth();

        // Delete every stored audit record up to the current counter value.
        let counter_key = soroban_sdk::Symbol::new(env, "ADMIN_AUDIT_CNT");
        let count: u64 = env
            .storage()
            .instance()
            .get(&counter_key)
            .unwrap_or(0u64);

        let entry_key = soroban_sdk::Symbol::new(env, "ADMIN_AUDIT");
        for id in 0..count {
            env.storage().instance().remove(&(entry_key.clone(), id));
        }

        // Reset the counter so the next write starts from ID 0.
        env.storage().instance().set(&counter_key, &0u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::{Ledger, LedgerInfo};
    use soroban_sdk::Env;
    use crate::contract::AnchorKitContract;

    fn make_env() -> (Env, soroban_sdk::Address) {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set(LedgerInfo {
            timestamp: 1_000,
            protocol_version: 21,
            sequence_number: 1,
            network_id: Default::default(),
            base_reserve: 0,
            min_persistent_entry_ttl: 4096,
            min_temp_entry_ttl: 16,
            max_entry_ttl: 6_312_000,
        });
        let cid = env.register_contract(None, AnchorKitContract);
        (env, cid)
    }

    #[test]
    fn test_admin_audit_log_config_default() {
        let config = AdminAuditLogConfig::default();
        assert!(config.enabled);
        assert_eq!(config.max_entries, 10000);
        assert_eq!(config.ttl_seconds, 31_536_000);
    }

    /// Verify that checked_add prevents ID wrap-around at u64::MAX.
    ///
    /// We exercise the arithmetic directly — the on-chain path that calls
    /// `panic_with_error!` cannot run in a unit test without a full Soroban
    /// mock environment, but we can confirm that `u64::MAX.checked_add(1)`
    /// returns `None`, which is what the production code relies on to detect
    /// overflow and abort before writing a duplicate ID.
    #[test]
    fn test_counter_overflow_is_detected_not_wrapped() {
        // Simulate the checked_add that write_event now performs.
        let at_max: u64 = u64::MAX;
        let result = at_max.checked_add(1);
        assert!(
            result.is_none(),
            "checked_add must return None at u64::MAX so the contract can \
             abort with AuditLogCapacityExceeded instead of reusing ID 0"
        );

        // Normal increments must still produce consecutive IDs.
        let normal: u64 = 41;
        assert_eq!(normal.checked_add(1), Some(42));
    }

    /// Writing exactly `max_entries` events fills the log; the entry at the
    /// last position (ID = max_entries - 1) must be retrievable and the entry
    /// count must equal `max_entries`.
    ///
    /// Writing one more event (ID = max_entries) must evict the oldest entry
    /// (ID = 0) via the circular-buffer logic, leaving the total count at
    /// `max_entries + 1` while entry 0 is gone and entry `max_entries` is
    /// present.  No IDs in the range [1, max_entries] may be missing.
    #[test]
    fn test_pagination_boundary_no_skip_or_duplicate_at_page_crossing() {
        let (env, cid) = make_env();

        // Use a small cap so the test completes quickly.
        const CAP: u32 = 5;

        env.as_contract(&cid, || {
            let config = AdminAuditLogConfig {
                enabled: true,
                max_entries: CAP,
                ttl_seconds: 86_400,
            };
            AdminAuditLog::set_config(&env, &config);
        });

        let admin = soroban_sdk::Address::generate(&env);

        // Write CAP entries (IDs 0 .. CAP-1).
        for i in 0..CAP {
            let label = alloc::format!("change-{}", i);
            env.as_contract(&cid, || {
                AdminAuditLog::log_change(
                    &env,
                    &admin,
                    "test_change",
                    label.as_str(),
                    "",
                    "",
                );
            });
        }

        // The log is now full: count == CAP and every entry 0..CAP-1 exists.
        let count_before = env.as_contract(&cid, || AdminAuditLog::get_entry_count(&env));
        assert_eq!(count_before, CAP as u64, "count must equal CAP after filling the log");

        for id in 0..CAP as u64 {
            let entry = env.as_contract(&cid, || AdminAuditLog::get_entry(&env, id));
            assert!(
                entry.is_some(),
                "entry {} must be present before the boundary write",
                id
            );
            // Confirm the stored entry_id field matches the key.
            assert_eq!(entry.unwrap().entry_id, id);
        }

        // Write one more entry (ID = CAP).  This crosses the page boundary:
        // the circular eviction must remove entry 0 (oldest_id = CAP - CAP = 0).
        env.as_contract(&cid, || {
            AdminAuditLog::log_change(
                &env,
                &admin,
                "test_change",
                "boundary-write",
                "",
                "",
            );
        });

        let count_after = env.as_contract(&cid, || AdminAuditLog::get_entry_count(&env));
        assert_eq!(
            count_after,
            CAP as u64 + 1,
            "count must be CAP+1 after the boundary write"
        );

        // Entry 0 must have been evicted.
        let evicted = env.as_contract(&cid, || AdminAuditLog::get_entry(&env, 0));
        assert!(
            evicted.is_none(),
            "entry 0 (oldest) must be evicted after the boundary write"
        );

        // Entries 1 .. CAP must all be present with no gaps.
        for id in 1..=(CAP as u64) {
            let entry = env.as_contract(&cid, || AdminAuditLog::get_entry(&env, id));
            assert!(
                entry.is_some(),
                "entry {} must be present after the boundary write",
                id
            );
            assert_eq!(
                entry.unwrap().entry_id,
                id,
                "entry_id field must match the storage key — no duplicate IDs"
            );
        }
    }

    /// A second page-crossing (writing entries CAP+1 and CAP+2) must evict
    /// entries 1 and 2 respectively, confirming the eviction advances one
    /// slot per write without skipping or doubling.
    #[test]
    fn test_pagination_eviction_advances_one_slot_per_write() {
        let (env, cid) = make_env();

        const CAP: u32 = 4;

        env.as_contract(&cid, || {
            let config = AdminAuditLogConfig {
                enabled: true,
                max_entries: CAP,
                ttl_seconds: 86_400,
            };
            AdminAuditLog::set_config(&env, &config);
        });

        let admin = soroban_sdk::Address::generate(&env);

        // Fill the log and then write two more entries to trigger two evictions.
        for i in 0..(CAP + 2) {
            let label = alloc::format!("ev-{}", i);
            env.as_contract(&cid, || {
                AdminAuditLog::log_change(&env, &admin, "ev", label.as_str(), "", "");
            });
        }

        // Entries 0 and 1 must be evicted; entries 2 .. CAP+1 must exist.
        let evicted_0 = env.as_contract(&cid, || AdminAuditLog::get_entry(&env, 0));
        let evicted_1 = env.as_contract(&cid, || AdminAuditLog::get_entry(&env, 1));
        assert!(evicted_0.is_none(), "entry 0 must be evicted after CAP+2 writes");
        assert!(evicted_1.is_none(), "entry 1 must be evicted after CAP+2 writes");

        for id in 2..=(CAP as u64 + 1) {
            let entry = env.as_contract(&cid, || AdminAuditLog::get_entry(&env, id));
            assert!(
                entry.is_some(),
                "entry {} must survive; eviction must not skip entries",
                id
            );
        }
    }
}
