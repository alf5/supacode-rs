//! Internal helpers for the field-by-field, `serde_json::Value`-driven decoding
//! used by [`GlobalSettings`](crate::GlobalSettings),
//! [`RepositorySettings`](crate::RepositorySettings) and
//! [`SettingsFile`](crate::SettingsFile).
//!
//! The Swift originals use `init(from:)` with `decodeIfPresent ?? default`, a
//! second "legacy" keyspace, lossy arrays, and per-field special cases that a
//! plain `#[derive(Deserialize)]` cannot reproduce. We mirror that by first
//! materialising the document as a [`serde_json::Value`] and then reading each
//! field explicitly.

use serde_json::{Map, Value};

/// A decoded JSON object body.
pub(crate) type Obj = Map<String, Value>;

/// `decodeIfPresent(String)` — returns `None` for a missing key, a `null`, or a
/// non-string value (lenient: a wrong type behaves like "absent").
pub(crate) fn opt_str(obj: &Obj, key: &str) -> Option<String> {
    obj.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// `decodeIfPresent(String) ?? default`.
pub(crate) fn str_or(obj: &Obj, key: &str, default: &str) -> String {
    opt_str(obj, key).unwrap_or_else(|| default.to_owned())
}

/// `decodeIfPresent(Bool)` — `None` for missing/null/non-bool.
pub(crate) fn opt_bool(obj: &Obj, key: &str) -> Option<bool> {
    obj.get(key).and_then(Value::as_bool)
}

/// `decodeIfPresent(Bool) ?? default`.
pub(crate) fn bool_or(obj: &Obj, key: &str, default: bool) -> bool {
    opt_bool(obj, key).unwrap_or(default)
}

/// `decode(Bool)` — a hard requirement (Swift `decode`, not `decodeIfPresent`).
/// Errors when the key is missing or not a boolean.
pub(crate) fn require_bool(obj: &Obj, key: &str) -> Result<bool, String> {
    opt_bool(obj, key).ok_or_else(|| format!("missing required boolean key `{key}`"))
}

/// `decodeIfPresent([String]) ?? []` — drops non-string elements rather than
/// failing the whole decode.
pub(crate) fn str_array(obj: &Obj, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}
