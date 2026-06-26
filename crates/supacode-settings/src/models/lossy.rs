//! The `Lossy<T>` array decode helper, ported from
//! `decodeLossyArrayIfPresent(forKey:)`.
//!
//! Semantics (distinguishes three outcomes for the caller):
//! - key **absent** ⇒ `None` (lets the caller run a legacy migration).
//! - key **present but not an array** ⇒ `Some(vec![])` (+ a sanitized warning).
//! - key **present and an array** ⇒ `Some(values)` with element decode failures
//!   dropped (`compactMap`).
//!
//! ⚠ Warnings must never include the raw element value — these arrays hold user
//! script names/commands. We log only the key name (a fixed field identifier).

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Decode an optional, element-lossy array from a JSON object body.
pub(crate) fn decode_lossy_array<T: DeserializeOwned>(obj: &Map<String, Value>, key: &str) -> Option<Vec<T>> {
    match obj.get(key) {
        None => None,
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .filter_map(|item| match serde_json::from_value::<T>(item.clone()) {
                    Ok(value) => Some(value),
                    Err(_) => {
                        tracing::warn!(
                            target: "supacode::settings",
                            key,
                            "dropping a malformed element while decoding a lossy array"
                        );
                        None
                    }
                })
                .collect(),
        ),
        Some(_) => {
            tracing::warn!(
                target: "supacode::settings",
                key,
                "expected an array; treating the value as empty"
            );
            Some(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(json: &str) -> Map<String, Value> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn missing_key_returns_none() {
        let m = obj(r#"{}"#);
        assert_eq!(decode_lossy_array::<i64>(&m, "xs"), None);
    }

    #[test]
    fn corrupt_non_array_returns_empty() {
        let m = obj(r#"{"xs": 7}"#);
        assert_eq!(decode_lossy_array::<i64>(&m, "xs"), Some(vec![]));
    }

    #[test]
    fn valid_array_drops_bad_elements() {
        let m = obj(r#"{"xs": [1, "two", 3]}"#);
        assert_eq!(decode_lossy_array::<i64>(&m, "xs"), Some(vec![1, 3]));
    }
}
