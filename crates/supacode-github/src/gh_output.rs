//! Noisy-stdout JSON extraction (`GithubCLIOutput`, spec §3.3).
//!
//! A login shell sources rc files, so banners/version-manager lines can prepend
//! garbage to stdout and corrupt the JSON. These helpers scan for balanced
//! top-level `{…}` / `[…]` values (skipping stray openers) and decode the
//! **last** decodable span (gh prints JSON after the noise).

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::GithubCliError;

/// Shown when no JSON payload could be found at all.
pub const NO_PAYLOAD_MESSAGE: &str =
    "Could not read GitHub CLI output. Your shell startup files may be printing extra output to stdout.";
/// Shown when valid JSON was found but didn't match the expected schema.
pub const UNDECODABLE_MESSAGE: &str =
    "Could not parse GitHub CLI output. The installed GitHub CLI version may be incompatible.";

/// From the opener byte at `start`, return the exclusive end of the matching
/// balanced value, or `None` if it never balances. String/escape aware; treats
/// `{[` as +1 and `}]` as -1 (well-formed JSON keeps the types consistent).
fn match_span(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth: i32 = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut i = start;
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_string = false;
            }
        } else {
            match c {
                b'"' => in_string = true,
                b'{' | b'[' => depth += 1,
                b'}' | b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i + 1);
                    }
                    if depth < 0 {
                        return None;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Every balanced top-level `{…}` / `[…]` value in `source`, in source order.
///
/// An opener that never balances (stray brace from noise) is skipped, so leading
/// noise can't swallow a real later payload.
pub fn balanced_json_spans(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'{' || c == b'[' {
            if let Some(end) = match_span(bytes, i) {
                // `i` and `end` sit on ASCII delimiters → valid char boundaries.
                spans.push(source[i..end].to_string());
                i = end;
                continue;
            }
            // Never balanced — skip this opener.
        }
        i += 1;
    }
    spans
}

/// Decode `T` from the last decodable span, or `None` when there are **no**
/// spans at all. Errors only when spans exist but none decode: a schema-drift
/// message if some span was valid JSON, otherwise the no-payload message.
pub fn decode_if_present<T: DeserializeOwned>(source: &str) -> Result<Option<T>, GithubCliError> {
    let spans = balanced_json_spans(source);
    if spans.is_empty() {
        return Ok(None);
    }
    let mut saw_valid_json = false;
    for span in spans.iter().rev() {
        match serde_json::from_str::<T>(span) {
            Ok(value) => return Ok(Some(value)),
            Err(_) => {
                if serde_json::from_str::<Value>(span).is_ok() {
                    saw_valid_json = true;
                }
            }
        }
    }
    let snapshot: String = source.chars().take(500).collect();
    tracing::debug!(snapshot = %snapshot, "gh output undecodable");
    if saw_valid_json {
        Err(GithubCliError::CommandFailed(UNDECODABLE_MESSAGE.to_string()))
    } else {
        Err(GithubCliError::CommandFailed(NO_PAYLOAD_MESSAGE.to_string()))
    }
}

/// Like [`decode_if_present`] but the no-payload case is an error.
pub fn decode<T: DeserializeOwned>(source: &str) -> Result<T, GithubCliError> {
    match decode_if_present(source)? {
        Some(value) => Ok(value),
        None => Err(GithubCliError::CommandFailed(NO_PAYLOAD_MESSAGE.to_string())),
    }
}
