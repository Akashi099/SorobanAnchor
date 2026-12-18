//! Shared parsing path for fuzzing and deterministic seed replay.

/// Parse exactly the bytes supplied by the fuzzer; reject invalid UTF-8/JSON.
/// Successful values must survive a JSON serialization round trip.
pub fn parse_json_response(data: &[u8]) -> Option<serde_json::Value> {
    let text = std::str::from_utf8(data).ok()?;
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let serialized = serde_json::to_vec(&value).expect("JSON values must serialize");
    let reparsed: serde_json::Value = serde_json::from_slice(&serialized)
        .expect("serialized JSON must parse");
    assert_eq!(value, reparsed);
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::parse_json_response;

    #[test]
    fn response_seed_reproduces_parsed_fields() {
        let seed = include_bytes!("../corpus/fuzz_target_json_response_parsing/response.json");
        let parsed = parse_json_response(seed).expect("valid response seed");
        assert_eq!(parsed, serde_json::json!({
            "transaction_id": "synthetic-seed-001",
            "status": "pending_external",
            "message": "line one\nline two", "amount_fee": null
        }));
    }

    #[test]
    fn truncated_seed_is_rejected() {
        assert!(parse_json_response(include_bytes!(
            "../corpus/fuzz_target_json_response_parsing/truncated.json"
        )).is_none());
    }

    #[test]
    fn invalid_utf8_seed_is_rejected() {
        assert!(parse_json_response(include_bytes!(
            "../corpus/fuzz_target_json_response_parsing/invalid-utf8"
        )).is_none());
    }
}
