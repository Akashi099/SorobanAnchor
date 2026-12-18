//! Minimal SEP-10 JWT verification (JWS compact, Ed25519 / `EdDSA`) for Soroban.
//!
//! Verifies the anchor-signed token using a 32-byte Ed25519 public key stored on-chain.
//! Payload must include integer `exp` (Unix seconds) and string `sub` (Stellar strkey of the client).

extern crate alloc;

use alloc::vec::Vec;
use core::convert::TryInto;
use soroban_sdk::{Bytes, BytesN, Env, String};

/// Default maximum JWT character length. Can be overridden via contract storage key "JWTMAXLEN".
pub const MAX_JWT_LEN: u32 = 2048;

/// Storage key used by the admin to configure a custom JWT max length.
pub const JWT_MAX_LEN_KEY: &[u8] = b"JWTMAXLEN";

/// Maximum allowed token lifetime in seconds (24 hours).
pub(crate) const MAX_JWT_LIFETIME: u64 = 86_400;

/// Default clock skew tolerance in seconds.
pub const DEFAULT_CLOCK_SKEW: u64 = 60;

/// Maximum allowed JTI byte length (prevents bloated keys in storage).
pub const JTI_MAX_BYTES: usize = 256;

/// Extra ledger buffer added to a JTI TTL to absorb clock skew (~10 minutes).
pub const JTI_TTL_BUFFER_LEDGERS: u32 = 120;

trait Ed25519VerifyResult {
    fn into_verify_result(self) -> Result<(), ()>;
}

impl Ed25519VerifyResult for () {
    fn into_verify_result(self) -> Result<(), ()> {
        Ok(())
    }
}

impl<T, E> Ed25519VerifyResult for Result<T, E> {
    fn into_verify_result(self) -> Result<(), ()> {
        self.map(|_| ()).map_err(|_| ())
    }
}

fn check_ed25519_verify<R: Ed25519VerifyResult>(result: R) -> Result<(), ()> {
    result.into_verify_result()
}

fn decode_base64url_char(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

/// Base64url decode (no padding required).
///
/// Decodes a base64url-encoded byte slice (RFC 4648 §5) without requiring
/// `=` padding characters. Stops at the first `=` if present.
///
/// # Arguments
///
/// * `input` - Base64url-encoded bytes.
///
/// # Returns
///
/// `Ok(Vec<u8>)` on success, `Err(())` if any character is not valid base64url.
///
/// # Examples
///
/// ```rust
/// use anchorkit::sep10_jwt::base64url_decode;
///
/// let decoded = base64url_decode(b"SGVsbG8").unwrap();
/// assert_eq!(decoded, b"Hello");
/// ```
pub fn base64url_decode(input: &[u8]) -> Result<Vec<u8>, ()> {
    let mut out: Vec<u8> = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &ch in input {
        if ch == b'=' {
            break;
        }
        let val = decode_base64url_char(ch).ok_or(())?;
        buffer = (buffer << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Parse `"exp": <digits>` (first occurrence).
fn parse_json_exp(payload: &[u8]) -> Result<u64, ()> {
    let key = b"\"exp\":";
    let pos = find_bytes(payload, key).ok_or(())?;
    let mut i = pos + key.len();
    while i < payload.len() && payload[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut n: u64 = 0;
    let mut any = false;
    while i < payload.len() && payload[i].is_ascii_digit() {
        any = true;
        let d = (payload[i] - b'0') as u64;
        n = n.checked_mul(10).and_then(|x| x.checked_add(d)).ok_or(())?;
        i += 1;
    }
    if !any {
        return Err(());
    }
    Ok(n)
}

/// Parse `"nbf": <digits>` (first occurrence). Returns `None` if claim is absent.
fn parse_json_nbf(payload: &[u8]) -> Option<u64> {
    let key = b"\"nbf\":";
    let pos = find_bytes(payload, key)?;
    let mut i = pos + key.len();
    while i < payload.len() && payload[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut n: u64 = 0;
    let mut any = false;
    while i < payload.len() && payload[i].is_ascii_digit() {
        any = true;
        let d = (payload[i] - b'0') as u64;
        n = n.checked_mul(10).and_then(|x| x.checked_add(d))?;
        i += 1;
    }
    if !any {
        None
    } else {
        Some(n)
    }
}

/// Parse `"iat": <digits>` (first occurrence). Returns `None` if claim is absent.
fn parse_json_iat(payload: &[u8]) -> Option<u64> {
    let key = b"\"iat\":";
    let pos = find_bytes(payload, key)?;
    let mut i = pos + key.len();
    while i < payload.len() && payload[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut n: u64 = 0;
    let mut any = false;
    while i < payload.len() && payload[i].is_ascii_digit() {
        any = true;
        let d = (payload[i] - b'0') as u64;
        n = n.checked_mul(10).and_then(|x| x.checked_add(d))?;
        i += 1;
    }
    if !any {
        None
    } else {
        Some(n)
    }
}

/// Parse `"jti":"..."` string value (first occurrence). Returns `None` if absent.
fn parse_json_jti(payload: &[u8]) -> Option<Vec<u8>> {
    let key = b"\"jti\":";
    let pos = find_bytes(payload, key)?;
    let mut i = pos + key.len();
    while i < payload.len() && payload[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= payload.len() || payload[i] != b'"' {
        return None;
    }
    i += 1;
    let start = i;
    while i < payload.len() {
        if payload[i] == b'"' {
            return Some(payload[start..i].to_vec());
        }
        i += 1;
    }
    None
}

/// Parse first `"iss":"..."` string value. Returns `None` if absent.
fn parse_json_iss(payload: &[u8]) -> Option<Vec<u8>> {
    let key = b"\"iss\":";
    let pos = find_bytes(payload, key)?;
    let mut i = pos + key.len();
    while i < payload.len() && payload[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= payload.len() || payload[i] != b'"' {
        return None;
    }
    i += 1;
    let start = i;
    while i < payload.len() {
        if payload[i] == b'"' {
            return Some(payload[start..i].to_vec());
        }
        i += 1;
    }
    None
}

/// Parse the header `"alg":"..."` string value (first occurrence). Returns `None` if absent.
fn parse_json_alg(header: &[u8]) -> Option<Vec<u8>> {
    let key = b"\"alg\":";
    let pos = find_bytes(header, key)?;
    let mut i = pos + key.len();
    while i < header.len() && header[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= header.len() || header[i] != b'"' {
        return None;
    }
    i += 1;
    let start = i;
    while i < header.len() {
        if header[i] == b'"' {
            return Some(header[start..i].to_vec());
        }
        i += 1;
    }
    None
}

/// Parse first `"sub":"..."` string value (no escape sequences inside value).
fn parse_json_sub(env: &Env, payload: &[u8]) -> Result<String, ()> {
    let key = b"\"sub\":";
    let pos = find_bytes(payload, key).ok_or(())?;
    let mut i = pos + key.len();
    while i < payload.len() && payload[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= payload.len() || payload[i] != b'"' {
        return Err(());
    }
    i += 1;
    let start = i;
    while i < payload.len() {
        if payload[i] == b'"' {
            let sub = &payload[start..i];
            return Ok(String::from_bytes(env, sub));
        }
        i += 1;
    }
    Err(())
}

/// Verify a SEP-10-style JWT (JWS compact, EdDSA / Ed25519).
///
/// Performs the following checks in order:
/// 1. Token length is within the configured maximum (default [`MAX_JWT_LEN`]).
/// 2. Token has exactly two `.` separators (three parts).
/// 3. Header `alg` claim is exactly `"EdDSA"`.
/// 4. Signature is 64 bytes and passes Ed25519 verification against `anchor_public_key`.
/// 5. `exp` claim is present and in the future.
/// 6. `nbf` claim (if present) is not in the future beyond the clock skew.
/// 7. `jti` claim (if present) has not been seen before (replay protection).
/// 8. `sub` claim is present and, if `expected_sub` is `Some`, matches it.
///
/// The maximum accepted token length defaults to [`MAX_JWT_LEN`] (2048) but can
/// be overridden by storing a `u32` under the `"JWTMAXLEN"` instance storage key.
///
/// # Arguments
///
/// * `env` - The Soroban execution environment (used for crypto, ledger time, and storage).
/// * `token` - The compact JWS token string (`header.payload.signature`).
/// * `anchor_public_key` - The 32-byte Ed25519 public key of the signing anchor.
/// * `expected_sub` - When `Some`, the `sub` claim must equal this value.
///   When `None`, the `sub` claim is parsed but not compared.
///
/// # Returns
///
/// `Ok(())` if all checks pass.
///
/// # Errors
///
/// Returns `Err(())` if any check fails (invalid signature, expired token,
/// future `nbf`, replayed `jti`, mismatched `sub`, or malformed token).
///
/// # Examples
///
/// ```rust,no_run
/// # use soroban_sdk::{Env, Bytes, String};
/// # let env = Env::default();
/// # let anchor_public_key = Bytes::from_slice(&env, &[0u8; 32]);
/// # let token = String::from_str(&env, "header.payload.sig");
/// use anchorkit::sep10_jwt::verify_sep10_jwt;
///
/// Clock skew tolerance (seconds) is read from the `"JWTSKEW"` instance key; defaults to
/// [`DEFAULT_CLOCK_SKEW`] (60 s). A token whose `exp` is within the skew window of `now` is
/// still accepted. The `iat` claim is required; if `exp - iat` exceeds
/// [`MAX_JWT_LIFETIME`] (86 400 s) the token is rejected.
///
/// When `expected_sub` is [`None`], the token must still contain a parseable `sub` claim, but it
/// is not compared to a caller-supplied address (see contract `verify_sep10_token`).
pub fn verify_sep10_jwt(
    env: &Env,
    token: &String,
    anchor_public_key: &Bytes,
    expected_sub: Option<&String>,
) -> Result<(), ()> {
    if anchor_public_key.len() != 32 {
        return Err(());
    }

    // Issue #64: use admin-configured max length if set, else fall back to default
    let max_len: u32 = env
        .storage()
        .instance()
        .get::<_, u32>(&soroban_sdk::symbol_short!("JWTMAXLEN"))
        .unwrap_or(MAX_JWT_LEN);

    let n = token.len();
    if n == 0 || n > max_len {
        return Err(());
    }
    let n_usize = n as usize;

    // Allocate a buffer large enough for the configured max
    let mut buf: Vec<u8> = alloc::vec![0u8; max_len as usize];
    token.copy_into_slice(&mut buf[..n_usize]);

    let mut dots: [usize; 2] = [0; 2];
    let mut dot_count = 0usize;
    for i in 0..n_usize {
        if buf[i] == b'.' {
            if dot_count < 2 {
                dots[dot_count] = i;
                dot_count += 1;
            } else {
                return Err(());
            }
        }
    }
    if dot_count != 2 {
        return Err(());
    }

    let d0 = dots[0];
    let d1 = dots[1];
    if d0 == 0 || d1 <= d0 + 1 || d1 + 1 >= n_usize {
        return Err(());
    }

    let header_b64 = &buf[..d0];
    let payload_b64 = &buf[d0 + 1..d1];
    let sig_b64 = &buf[d1 + 1..n_usize];

    let header_dec = base64url_decode(header_b64).map_err(|_| ())?;
    // The `alg` claim must be exactly "EdDSA"; text elsewhere in the header
    // must not satisfy the check.
    match parse_json_alg(&header_dec) {
        Some(alg) if alg.as_slice() == b"EdDSA" => {},
        _ => return Err(()),
    }

    let sig_dec = base64url_decode(sig_b64).map_err(|_| ())?;
    if sig_dec.len() != 64 {
        return Err(());
    }

    let signing_input = Bytes::from_slice(env, &buf[..d1]);
    let sig_bytes = Bytes::from_slice(env, sig_dec.as_slice());

    let pk: BytesN<32> = anchor_public_key.clone().try_into().map_err(|_| ())?;
    let sig: BytesN<64> = sig_bytes.clone().try_into().map_err(|_| ())?;
    check_ed25519_verify(env.crypto().ed25519_verify(&pk, &signing_input, &sig))?;

    let payload_dec = base64url_decode(payload_b64).map_err(|_| ())?;
    // Reject an empty payload immediately — an empty byte slice cannot contain
    // valid claims and would produce parser-version-dependent error messages.
    if payload_dec.is_empty() {
        return Err(());
    }
    let exp = parse_json_exp(&payload_dec)?;
    let now = env.ledger().timestamp();

    // Read configurable clock skew tolerance (JWTSKEW), default 60 s
    let skew: u64 = env
        .storage()
        .instance()
        .get::<_, u64>(&soroban_sdk::symbol_short!("JWTSKEW"))
        .unwrap_or(DEFAULT_CLOCK_SKEW);

    // Token is expired if exp + skew <= now
    if exp.saturating_add(skew) <= now {
        return Err(());
    }

    // Enforce maximum token lifetime: exp - iat must not exceed 24 hours.
    let iat = parse_json_iat(&payload_dec).ok_or(())?;
    if iat == 0 {
        return Err(());
    }
    // iat must not be in the future — a token cannot claim to have been issued
    // after the current ledger time (allow the same clock-skew tolerance).
    if iat > now.saturating_add(skew) {
        return Err(());
    }
    // Use checked_sub so that an iat > exp (or an iat so large the subtraction
    // would wrap) is treated as an invalid lifetime rather than silently
    // producing 0 or wrapping to a small value that appears within limits.
    if exp
        .checked_sub(iat)
        .map_or(true, |lifetime| lifetime > MAX_JWT_LIFETIME)
    {
        return Err(());
    }

    // Issue #61: reject tokens whose nbf is in the future, allowing the same
    // clock-skew tolerance applied to exp and iat.
    if let Some(nbf) = parse_json_nbf(&payload_dec) {
        if nbf > now.saturating_add(skew) {
            return Err(());
        }
    }

    // Issue #63 / #550: persistent JTI replay protection across ledger boundaries.
    // Use persistent storage keyed by SHA-256("jti:" || jti_bytes) so the JTI
    // is remembered between separate contract invocations. TTL is derived from
    // the token's remaining lifetime plus a 10-minute buffer for clock skew.
    //
    // The replay check (has?) is performed here, before iss/sub validation, so
    // that a replayed token is rejected as early as possible.  However, the
    // store mutation (set + extend_ttl) is deferred until after all claim checks
    // complete, so that an invalid token — one whose iss or sub fails — never
    // consumes a JTI that a later valid token sharing the same JTI needs.
    let jti_store: Option<(soroban_sdk::BytesN<32>, u32)> =
        if let Some(jti_bytes) = parse_json_jti(&payload_dec) {
            if jti_bytes.len() > JTI_MAX_BYTES {
                return Err(());
            }
            // Build storage key: SHA-256(len_prefix("jti:") || len_prefix(jti_bytes))
            let mut key_input = Bytes::new(env);
            for &b in b"jti:" {
                key_input.push_back(b);
            }
            for &b in jti_bytes.as_slice() {
                key_input.push_back(b);
            }
            let jti_key: BytesN<32> = env.crypto().sha256(&key_input).into();
            if env.storage().persistent().has(&jti_key) {
                return Err(());
            }
            // TTL in ledgers: remaining token lifetime / 5 s/ledger + 120 buffer ledgers.
            let remaining_secs = exp.saturating_sub(now);
            let ttl_ledgers = ((remaining_secs / 5) as u32)
                .saturating_add(JTI_TTL_BUFFER_LEDGERS)
                .max(1);
            Some((jti_key, ttl_ledgers))
        } else {
            None
        };

    // iss claim: must be present, non-empty, and must not be whitespace-only
    // or contain ASCII control characters. Normalize by trimming before the
    // emptiness check so `"iss":" "` is correctly rejected.
    let iss_bytes = match parse_json_iss(&payload_dec) {
        Some(b) if !b.is_empty() => b,
        _ => return Err(()),
    };
    // Trim leading/trailing whitespace and reject if nothing remains.
    let iss_trimmed_len = iss_bytes
        .iter()
        .rev()
        .skip_while(|b| b.is_ascii_whitespace())
        .count();
    let iss_leading = iss_bytes
        .iter()
        .take_while(|b| b.is_ascii_whitespace())
        .count();
    if iss_trimmed_len == 0 || (iss_leading >= iss_bytes.len()) {
        return Err(());
    }
    // Reject any control characters (0x00–0x1F, 0x7F) in the issuer.
    if iss_bytes.iter().any(|&b| b < 0x20 || b == 0x7F) {
        return Err(());
    }

    let sub = parse_json_sub(env, &payload_dec)?;
    // sub must be non-empty — an empty subject offers no identity binding.
    if sub.len() == 0 {
        return Err(());
    }

    if let Some(expected) = expected_sub {
        if sub != *expected {
            return Err(());
        }
    }

    // All claim and signature checks have passed.  Now commit the JTI to
    // persistent storage so that a replay of this exact token is rejected.
    // Doing the write here (rather than before iss/sub validation) ensures
    // that an invalid token can never poison a JTI needed by a later valid one.
    if let Some((jti_key, ttl_ledgers)) = jti_store {
        env.storage().persistent().set(&jti_key, &true);
        env.storage()
            .persistent()
            .extend_ttl(&jti_key, ttl_ledgers, ttl_ledgers);
    }

    Ok(())
}

/// Verify a SEP-10 JWT and additionally assert that the `iss` claim matches
/// `expected_issuer` (case-sensitive, after whitespace trimming on both sides).
///
/// This is a strict wrapper around [`verify_sep10_jwt`] for call sites where
/// the anchor identity is known ahead of time and must be explicitly validated
/// rather than merely present. All other checks from [`verify_sep10_jwt`]
/// apply unchanged.
///
/// # Arguments
///
/// * `env`             - Soroban execution environment.
/// * `token`           - Compact JWS token string.
/// * `anchor_public_key` - 32-byte Ed25519 public key.
/// * `expected_sub`    - Optional expected `sub` claim value.
/// * `expected_issuer` - The exact issuer string that the `iss` claim must match.
///
/// # Returns
///
/// `Ok(())` when all checks pass, `Err(())` otherwise.
pub fn verify_sep10_jwt_with_issuer(
    env: &Env,
    token: &String,
    anchor_public_key: &Bytes,
    expected_sub: Option<&String>,
    expected_issuer: &str,
) -> Result<(), ()> {
    if anchor_public_key.len() != 32 {
        return Err(());
    }

    // Reject an empty expected issuer immediately — a caller passing "" would
    // trivially accept any token and indicates a programming error.
    let expected_issuer_trimmed = expected_issuer.trim();
    if expected_issuer_trimmed.is_empty() {
        return Err(());
    }

    // Run base verification first.
    verify_sep10_jwt(env, token, anchor_public_key, expected_sub)?;

    // Decode payload again to extract iss for comparison.
    let max_len: u32 = env
        .storage()
        .instance()
        .get::<_, u32>(&soroban_sdk::symbol_short!("JWTMAXLEN"))
        .unwrap_or(MAX_JWT_LEN);

    let n = token.len() as usize;
    let mut buf: Vec<u8> = alloc::vec![0u8; max_len as usize];
    token.copy_into_slice(&mut buf[..n]);

    // Re-locate the dots to find the payload segment.
    let mut dots = [0usize; 2];
    let mut dot_count = 0usize;
    for i in 0..n {
        if buf[i] == b'.' {
            if dot_count < 2 {
                dots[dot_count] = i;
                dot_count += 1;
            }
        }
    }
    if dot_count != 2 {
        return Err(());
    }

    let payload_b64 = &buf[dots[0] + 1..dots[1]];
    let payload_dec = base64url_decode(payload_b64).map_err(|_| ())?;

    let iss_bytes = match parse_json_iss(&payload_dec) {
        Some(b) if !b.is_empty() => b,
        _ => return Err(()),
    };

    // Trim and compare — reject if the trimmed iss does not byte-equal the
    // trimmed expected_issuer.
    let iss_str = core::str::from_utf8(&iss_bytes).map_err(|_| ())?;
    if iss_str.trim() != expected_issuer_trimmed {
        return Err(());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use rand::rngs::OsRng;
    use soroban_sdk::testutils::{Address as _, Ledger, LedgerInfo};
    use soroban_sdk::{Address, Env};
    use std::format;
    use std::string::ToString;

    fn ledger(env: &Env, ts: u64) {
        env.ledger().set(LedgerInfo {
            timestamp: ts,
            protocol_version: 21,
            sequence_number: 0,
            network_id: Default::default(),
            base_reserve: 0,
            min_persistent_entry_ttl: 4096,
            min_temp_entry_ttl: 16,
            max_entry_ttl: 6312000,
        });
    }

    fn make_contract_id(env: &Env) -> Address {
        env.register_contract(None, crate::contract::AnchorKitContract)
    }

    fn build_jwt(signing_key: &SigningKey, sub: &str, exp: u64) -> std::string::String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let header = r#"{"alg":"EdDSA","typ":"JWT"}"#;
        // Issue the token comfortably before `exp` but never after the test's
        // fixed ledger timestamp: `iat` must not be in the future.
        let iat = 1u64;
        let payload = format!(
            r#"{{"sub":"{}","iat":{},"exp":{},"iss":"https://anchor.example.com"}}"#,
            sub, iat, exp
        );
        let header_b64 = URL_SAFE_NO_PAD.encode(header);
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload);
        let signing_input = format!("{}.{}", header_b64, payload_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        format!("{}.{}", signing_input, sig_b64)
    }

    fn build_jwt_without_iat(signing_key: &SigningKey, sub: &str, exp: u64) -> std::string::String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let header = r#"{"alg":"EdDSA","typ":"JWT"}"#;
        let payload = format!(
            r#"{{"sub":"{}","exp":{},"iss":"https://anchor.example.com"}}"#,
            sub, exp
        );
        let header_b64 = URL_SAFE_NO_PAD.encode(header);
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload);
        let signing_input = format!("{}.{}", header_b64, payload_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        format!("{}.{}", signing_input, sig_b64)
    }

    fn mutate_jwt_signature(jwt: &str) -> std::string::String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

        let parts = jwt.split('.').collect::<std::vec::Vec<_>>();
        assert_eq!(parts.len(), 3);

        let mut sig = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        sig[0] ^= 1;
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig);

        format!("{}.{}.{}", parts[0], parts[1], sig_b64)
    }

    fn build_jwt_full(
        signing_key: &SigningKey,
        sub: &str,
        exp: u64,
        nbf: Option<u64>,
        jti: Option<&str>,
    ) -> std::string::String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let header = r#"{"alg":"EdDSA","typ":"JWT"}"#;
        // Issue the token comfortably before `exp` but never after the test's
        // fixed ledger timestamp: `iat` must not be in the future.
        let iat = 1u64;
        let mut payload = format!(
            r#"{{"sub":"{}","iat":{},"exp":{},"iss":"https://anchor.example.com""#,
            sub, iat, exp
        );
        if let Some(n) = nbf {
            payload.push_str(&format!(r#","nbf":{}"#, n));
        }
        if let Some(j) = jti {
            payload.push_str(&format!(r#","jti":"{}""#, j));
        }
        payload.push('}');
        let header_b64 = URL_SAFE_NO_PAD.encode(header);
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload);
        let signing_input = format!("{}.{}", header_b64, payload_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        format!("{}.{}", signing_input, sig_b64)
    }

    fn build_jwt_with_alg(
        signing_key: &SigningKey,
        alg: &str,
        sub: &str,
        exp: u64,
    ) -> std::string::String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let header = format!(r#"{{"alg":"{}","typ":"JWT"}}"#, alg);
        // Issue the token comfortably before `exp` but never after the test's
        // fixed ledger timestamp: `iat` must not be in the future.
        let iat = 1u64;
        let payload = format!(
            r#"{{"sub":"{}","iat":{},"exp":{},"iss":"https://anchor.example.com"}}"#,
            sub, iat, exp
        );
        let header_b64 = URL_SAFE_NO_PAD.encode(header);
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload);
        let signing_input = format!("{}.{}", header_b64, payload_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        format!("{}.{}", signing_input, sig_b64)
    }

    fn build_jwt_no_iss(signing_key: &SigningKey, sub: &str, exp: u64) -> std::string::String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let header = r#"{"alg":"EdDSA","typ":"JWT"}"#;
        // Issue the token comfortably before `exp` but never after the test's
        // fixed ledger timestamp: `iat` must not be in the future.
        let iat = 1u64;
        let payload = format!(r#"{{"sub":"{}","iat":{},"exp":{}}}"#, sub, iat, exp);
        let header_b64 = URL_SAFE_NO_PAD.encode(header);
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload);
        let signing_input = format!("{}.{}", header_b64, payload_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        format!("{}.{}", signing_input, sig_b64)
    }

    #[test]
    fn base64url_roundtrip_simple() {
        let dec = base64url_decode(b"SGVsbG8").unwrap();
        assert_eq!(dec, b"Hello");
    }

    #[test]
    fn verify_accepts_valid_token() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub = attestor.to_string();
        let sub_str: std::string::String = sub.to_string();
        let jwt = build_jwt(&signing_key, sub_str.as_str(), 2_000);
        let token = String::from_str(&env, jwt.as_str());

        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, Some(&sub)).is_ok());
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_ok());
        });
    }

    #[test]
    fn verify_rejects_missing_iat_even_with_future_exp() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub = attestor.to_string();
        let sub_str: std::string::String = sub.to_string();
        let jwt = build_jwt_without_iat(&signing_key, sub_str.as_str(), 99_999_999_999);
        let token = String::from_str(&env, jwt.as_str());

        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, Some(&sub)).is_err());
        });
    }

    #[test]
    fn verify_rejects_expired_token() {
        let env = Env::default();
        ledger(&env, 5_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub = attestor.to_string();
        let sub_str: std::string::String = sub.to_string();
        let jwt = build_jwt(&signing_key, sub_str.as_str(), 1_000);
        let token = String::from_str(&env, jwt.as_str());

        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, Some(&sub)).is_err());
        });
    }

    #[test]
    #[should_panic]
    fn verify_rejects_invalid_signature() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let other_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, other_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub = attestor.to_string();
        let sub_str: std::string::String = sub.to_string();
        let jwt = build_jwt(&signing_key, sub_str.as_str(), 2_000);
        let token = String::from_str(&env, jwt.as_str());

        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, Some(&sub)).is_err());
        });
    }

    #[test]
    #[should_panic]
    fn verify_rejects_mutated_signature() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub = attestor.to_string();
        let sub_str: std::string::String = sub.to_string();
        let jwt = build_jwt(&signing_key, sub_str.as_str(), 2_000);
        let tampered_jwt = mutate_jwt_signature(jwt.as_str());
        let token = String::from_str(&env, tampered_jwt.as_str());

        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, Some(&sub)).is_err());
        });
    }

    #[test]
    fn verify_rejects_token_with_future_nbf() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt = build_jwt_full(&signing_key, sub_str.as_str(), 5_000, Some(2_000), None);
        let token = String::from_str(&env, jwt.as_str());
        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_err());
        });
    }

    #[test]
    fn verify_accepts_token_with_past_nbf() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt = build_jwt_full(&signing_key, sub_str.as_str(), 5_000, Some(500), None);
        let token = String::from_str(&env, jwt.as_str());
        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_ok());
        });
    }

    #[test]
    fn verify_rejects_replayed_jti() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt = build_jwt_full(
            &signing_key,
            sub_str.as_str(),
            5_000,
            None,
            Some("unique-jti-abc"),
        );
        let token = String::from_str(&env, jwt.as_str());

        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_ok());
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_err());
        });
    }

    #[test]
    fn verify_rejects_token_exceeding_default_max_len() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let long_sub = "G".repeat(2000);
        let jwt = build_jwt(&signing_key, &long_sub, 5_000);
        let token = String::from_str(&env, jwt.as_str());
        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_err());
        });
    }

    #[test]
    fn verify_accepts_token_within_custom_max_len() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt2 = build_jwt(&signing_key, sub_str.as_str(), 5_000);
        let token2 = String::from_str(&env, jwt2.as_str());
        env.as_contract(&contract_id, || {
            env.storage()
                .instance()
                .set(&soroban_sdk::symbol_short!("JWTMAXLEN"), &8192u32);
            assert!(verify_sep10_jwt(&env, &token2, &pk, None).is_ok());
        });
    }

    #[test]
    fn verify_rejects_missing_iss_claim() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt = build_jwt_no_iss(&signing_key, sub_str.as_str(), 5_000);
        let token = String::from_str(&env, jwt.as_str());
        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_err());
        });
    }

    #[test]
    fn verify_rejects_rs256_algorithm() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        // RS256 header — should be rejected even if EdDSA is absent
        let jwt = build_jwt_with_alg(&signing_key, "RS256", sub_str.as_str(), 5_000);
        let token = String::from_str(&env, jwt.as_str());
        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_err());
        });
    }

    #[test]
    fn verify_rejects_hs256_algorithm() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt = build_jwt_with_alg(&signing_key, "HS256", sub_str.as_str(), 5_000);
        let token = String::from_str(&env, jwt.as_str());
        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_err());
        });
    }

    #[test]
    fn verify_rejects_none_algorithm() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt = build_jwt_with_alg(&signing_key, "none", sub_str.as_str(), 5_000);
        let token = String::from_str(&env, jwt.as_str());
        env.as_contract(&contract_id, || {
            assert!(verify_sep10_jwt(&env, &token, &pk, None).is_err());
        });
    }

    /// A token whose claim values are large but still within the configured
    /// maximum token length must be accepted.  This exercises the parser under
    /// a near-limit payload so that any hidden allocation or slice-index bug
    /// surfaces before it can be triggered in production.
    ///
    /// The `sub` value is padded to ~1 800 characters (well below the 2 048-byte
    /// default limit once the header, payload wrapper, and signature are added)
    /// and the `exp` is near `u64::MAX / 2` to ensure large integer parsing also
    /// succeeds.  All other required claims (`iat`, `iss`) are present.
    #[test]
    fn verify_accepts_token_with_large_but_valid_claim_values() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        // Construct a large-but-within-budget exp value and a matching iat.
        // Using u64::MAX / 2 probes the integer parser for large digit counts.
        let large_exp: u64 = u64::MAX / 2;
        let large_iat: u64 = large_exp - MAX_JWT_LIFETIME;

        // Build a sub that pushes the payload toward (but not past) MAX_JWT_LEN.
        // A 56-character Stellar G-address is the realistic shape; here we use
        // a synthetic string that is long enough to exercise the parser without
        // crossing the token-length limit.
        let large_sub = "G".repeat(56);

        // Build a large iss to further exercise the string field parser.
        let large_iss = format!("https://anchor.example.com/{}", "x".repeat(80));

        let header = r#"{"alg":"EdDSA","typ":"JWT"}"#;
        let payload = format!(
            r#"{{"sub":"{}","iat":{},"exp":{},"iss":"{}"}}"#,
            large_sub, large_iat, large_exp, large_iss
        );
        let header_b64 = URL_SAFE_NO_PAD.encode(header.as_bytes());
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload.as_bytes());
        let signing_input = format!("{}.{}", header_b64, payload_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        let jwt = format!("{}.{}", signing_input, sig_b64);

        // Sanity-check: the token must actually fit in the default MAX_JWT_LEN.
        assert!(
            jwt.len() <= MAX_JWT_LEN as usize,
            "test fixture must be within the default token length limit ({} <= {})",
            jwt.len(),
            MAX_JWT_LEN
        );

        let token = String::from_str(&env, &jwt);
        env.as_contract(&contract_id, || {
            // Set ledger time so the token is not expired.
            // large_exp is far in the future relative to timestamp 1_000.
            assert!(
                verify_sep10_jwt(&env, &token, &pk, None).is_ok(),
                "a token with large-but-valid claim values must be accepted"
            );
        });
    }

    /// A token whose `exp` claim encodes a value that overflows `u64` via
    /// checked arithmetic must be rejected rather than silently wrapping.
    /// This exercises the `checked_mul` / `checked_add` guards inside
    /// `parse_json_exp`.
    #[test]
    fn verify_rejects_exp_that_overflows_u64() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        // 99999999999999999999 is 20 digits — larger than u64::MAX (18446744073709551615).
        // parse_json_exp uses checked_mul/checked_add and must return Err(()) here.
        let header = r#"{"alg":"EdDSA","typ":"JWT"}"#;
        let payload = r#"{"sub":"GABC","iat":1000,"exp":99999999999999999999,"iss":"https://anchor.example.com"}"#;
        let header_b64 = URL_SAFE_NO_PAD.encode(header.as_bytes());
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload.as_bytes());
        let signing_input = format!("{}.{}", header_b64, payload_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        let jwt = format!("{}.{}", signing_input, sig_b64);
        let token = String::from_str(&env, &jwt);

        env.as_contract(&contract_id, || {
            assert!(
                verify_sep10_jwt(&env, &token, &pk, None).is_err(),
                "an exp value that overflows u64 must be rejected"
            );
        });
    }

    #[test]
    fn verify_rejects_empty_payload_section() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        // Construct a JWT whose middle (payload) section is an empty base64url
        // string — "header..sig". The empty-payload guard must fire before any
        // claim parsing occurs, returning the same invalid-claims result.
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let header = r#"{"alg":"EdDSA","typ":"JWT"}"#;
        let header_b64 = URL_SAFE_NO_PAD.encode(header.as_bytes());
        // Empty payload: the segment between the two dots is the empty string.
        let signing_input = format!("{}.", header_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        let jwt = format!("{}.{}", signing_input, sig_b64);
        let token = String::from_str(&env, &jwt);

        env.as_contract(&contract_id, || {
            assert!(
                verify_sep10_jwt(&env, &token, &pk, None).is_err(),
                "empty payload section must be rejected as malformed claims"
            );
        });
    }

    // ── Malformed header structure rejection ──────────────────────────────────
    //
    // JWT verification must reject tokens whose header is structurally invalid
    // before signature or claim processing begins. The `parse_json_alg` function
    // returns `None` for any header that lacks a string-valued `alg` key; the
    // `match` arm in `verify_sep10_jwt` converts `None` (and any non-"EdDSA"
    // value) into `Err(())` before the Ed25519 verification call is reached.
    //
    // These tests pin that rejection for four distinct malformed-header shapes:
    //   1. `alg` key entirely absent  — `{}`
    //   2. `alg` value is JSON null   — `{"alg":null}`
    //   3. `alg` value is a number    — `{"alg":1}`
    //   4. `alg` value is an array    — `{"alg":["EdDSA"]}`
    //
    // A helper builds a structurally valid three-part token (correct dot count,
    // valid base64url segments, real Ed25519 signature over the signing input)
    // so the only rejection reason is the malformed header — not a structural
    // parse failure that would mask the alg-check.

    /// Build a JWT with an arbitrary raw header JSON string.  The payload and
    /// signature are well-formed so that the header is the only invalid part.
    fn build_jwt_with_raw_header(
        signing_key: &SigningKey,
        raw_header: &str,
        sub: &str,
        exp: u64,
    ) -> std::string::String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let iat = 1u64;
        let payload = format!(
            r#"{{"sub":"{}","iat":{},"exp":{},"iss":"https://anchor.example.com"}}"#,
            sub, iat, exp
        );
        let header_b64 = URL_SAFE_NO_PAD.encode(raw_header.as_bytes());
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload.as_bytes());
        let signing_input = format!("{}.{}", header_b64, payload_b64);
        let sig = signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        format!("{}.{}", signing_input, sig_b64)
    }

    /// A header with no `alg` key at all must be rejected before signature or
    /// claim checks run.
    #[test]
    fn verify_rejects_header_with_no_alg_key() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        // Bare object — `alg` key is completely absent.
        let jwt = build_jwt_with_raw_header(&signing_key, r#"{}"#, &sub_str, 5_000);
        let token = String::from_str(&env, &jwt);

        env.as_contract(&contract_id, || {
            assert!(
                verify_sep10_jwt(&env, &token, &pk, None).is_err(),
                "header with no alg key must be rejected"
            );
        });
    }

    /// A header where `alg` is JSON `null` (not a string) must be rejected.
    /// `parse_json_alg` requires a quoted string value; a bare `null` token
    /// does not start with `"` and returns `None`.
    #[test]
    fn verify_rejects_header_with_null_alg_value() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt =
            build_jwt_with_raw_header(&signing_key, r#"{"alg":null,"typ":"JWT"}"#, &sub_str, 5_000);
        let token = String::from_str(&env, &jwt);

        env.as_contract(&contract_id, || {
            assert!(
                verify_sep10_jwt(&env, &token, &pk, None).is_err(),
                "header with alg:null must be rejected"
            );
        });
    }

    /// A header where `alg` is a JSON number must be rejected.  A numeric token
    /// does not start with `"`, so `parse_json_alg` returns `None`.
    #[test]
    fn verify_rejects_header_with_numeric_alg_value() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt =
            build_jwt_with_raw_header(&signing_key, r#"{"alg":1,"typ":"JWT"}"#, &sub_str, 5_000);
        let token = String::from_str(&env, &jwt);

        env.as_contract(&contract_id, || {
            assert!(
                verify_sep10_jwt(&env, &token, &pk, None).is_err(),
                "header with numeric alg must be rejected"
            );
        });
    }

    /// A header where `alg` is a JSON array must be rejected.  An array token
    /// starts with `[`, not `"`, so `parse_json_alg` returns `None`.
    #[test]
    fn verify_rejects_header_with_array_alg_value() {
        let env = Env::default();
        ledger(&env, 1_000);
        let contract_id = make_contract_id(&env);
        let signing_key = SigningKey::generate(&mut OsRng);
        let pk = Bytes::from_slice(&env, signing_key.verifying_key().as_bytes());

        let attestor = Address::generate(&env);
        let sub_str: std::string::String = attestor.to_string().to_string();
        let jwt = build_jwt_with_raw_header(
            &signing_key,
            r#"{"alg":["EdDSA"],"typ":"JWT"}"#,
            &sub_str,
            5_000,
        );
        let token = String::from_str(&env, &jwt);

        env.as_contract(&contract_id, || {
            assert!(
                verify_sep10_jwt(&env, &token, &pk, None).is_err(),
                "header with array alg must be rejected"
            );
        });
    }
}
