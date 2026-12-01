//! MongoDB URI and duration parsing used by CLI commands.

use kryptondb_core::engine::validate_db_name;

/// Parse durations like "2h", "5m", "30s", "1d" into seconds.
pub(super) fn parse_ttl(s: &str) -> Option<std::time::Duration> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (num, unit): (String, &str) = if s.ends_with('d') || s.ends_with('D') {
        (s[..s.len() - 1].to_string(), "d")
    } else if s.ends_with('h') || s.ends_with('H') {
        (s[..s.len() - 1].to_string(), "h")
    } else if s.ends_with('m') || s.ends_with('M') {
        (s[..s.len() - 1].to_string(), "m")
    } else if s.ends_with('s') || s.ends_with('S') {
        (s[..s.len() - 1].to_string(), "s")
    } else {
        return None;
    };
    let n: u64 = num.trim().parse().ok()?;
    let secs = match unit {
        "d" => n.checked_mul(86400)?,
        "h" => n.checked_mul(3600)?,
        "m" => n.checked_mul(60)?,
        _ => n,
    };
    if secs == 0 {
        return None;
    }
    let ttl = std::time::Duration::from_secs(secs);
    // ttlMillis is serialized as a signed BSON integer in forkDatabase.
    // Reject values that cannot be represented instead of wrapping on cast.
    (ttl.as_millis() <= i64::MAX as u128).then_some(ttl)
}

/// Build a MongoDB URI for a database while preserving the authority and
/// connection options from the input URI. The database occupies the URI path,
/// before the query string; it is never appended as an option.
pub(super) fn uri_with_database(uri: &str, db_name: &str) -> Result<String, String> {
    validate_db_name(db_name).map_err(|e| format!("invalid database name '{db_name}': {e}"))?;

    let (scheme, rest) = uri
        .split_once("://")
        .ok_or_else(|| "URI must include mongodb:// or mongodb+srv://".to_string())?;
    if !scheme.eq_ignore_ascii_case("mongodb") && !scheme.eq_ignore_ascii_case("mongodb+srv") {
        return Err(format!("unsupported MongoDB URI scheme '{scheme}'"));
    }

    let (location, options) = match rest.split_once('?') {
        Some((location, query)) => (location, Some(query)),
        None => (rest, None),
    };
    let (authority, existing_path) = match location.split_once('/') {
        Some((authority, path)) => (authority, Some(path)),
        None => (location, None),
    };
    if authority.is_empty() {
        return Err("MongoDB URI must include a host".to_string());
    }
    if let Some(path) = existing_path {
        if path.contains('/') {
            return Err("MongoDB URI may contain at most one database path segment".to_string());
        }
    }

    let mut result = format!("{scheme}://{authority}/{db_name}");
    if let Some(query) = options {
        result.push('?');
        result.push_str(query);
    }
    Ok(result)
}

#[cfg(test)]
mod cli_contract_tests {
    use super::{parse_ttl, uri_with_database};
    use std::time::Duration;

    #[test]
    fn database_uri_replaces_path_and_preserves_options() {
        assert_eq!(
            uri_with_database(
                "mongodb://user:pass@localhost:27017/template?authSource=admin&directConnection=true",
                "agent-1"
            )
            .unwrap(),
            "mongodb://user:pass@localhost:27017/agent-1?authSource=admin&directConnection=true"
        );
        assert_eq!(
            uri_with_database("mongodb://localhost:27017/?retryWrites=false", "agent_2").unwrap(),
            "mongodb://localhost:27017/agent_2?retryWrites=false"
        );
        assert_eq!(
            uri_with_database("mongodb+srv://cluster.example.com", "agent3").unwrap(),
            "mongodb+srv://cluster.example.com/agent3"
        );
    }

    #[test]
    fn database_uri_rejects_ambiguous_or_invalid_inputs() {
        assert!(uri_with_database("http://localhost", "branch").is_err());
        assert!(uri_with_database("mongodb:///branch", "target").is_err());
        assert!(uri_with_database("mongodb://localhost/a/b", "target").is_err());
        assert!(uri_with_database("mongodb://localhost", "a.b").is_err());
    }

    #[test]
    fn ttl_parser_rejects_zero_overflow_and_unrepresentable_milliseconds() {
        assert_eq!(parse_ttl("2h"), Some(Duration::from_secs(7200)));
        assert_eq!(parse_ttl(""), None);
        assert_eq!(parse_ttl("0s"), None);
        assert_eq!(parse_ttl("18446744073709551615d"), None);
        assert_eq!(parse_ttl("9223372036854776s"), None);
    }
}
