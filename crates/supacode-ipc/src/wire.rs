//! Wire messages for the CLI control socket (spec §2.1).
//!
//! The socket carries a single JSON **object** in each direction. The shapes are
//! a file/protocol-compatibility contract shared by the `supacode` CLI and the
//! Tauri-side listener, so the (de)serialisation here is hand-written rather than
//! derived: the request is a *flat* object whose discriminator (`deeplink` vs
//! `query`) sits alongside arbitrary string-valued `params`.
//!
//! Framing: there is **no length framing**. The request/response boundary is the
//! socket half-close / EOF (see [`crate::transport`]). This module only deals
//! with the payload bytes.

use serde::de::{self, Deserialize, Deserializer};
use serde::ser::{Serialize, SerializeMap, Serializer};
use std::collections::BTreeMap;

/// A request read off the socket.
///
/// JSON shapes:
/// - Command: `{ "deeplink": "supacode://…", <…string params…> }`
/// - Query:   `{ "query": "tabs", "worktreeID": "…", <…> }`
///
/// Precedence matches the Swift `SocketCommandRequest.init`: if both `query` and
/// `deeplink` are present it is parsed as a **query** (`query` is checked first).
/// Non-string top-level values are dropped. A `params` map never contains the
/// reserved `query`/`deeplink` keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketRequest {
    /// A mutating command, encoded as a `supacode://` deeplink URL.
    Command {
        deeplink: String,
        params: BTreeMap<String, String>,
    },
    /// A read-only query for tabular data. `resource` is one of `repos`,
    /// `worktrees`, `tabs`, `surfaces`, `scripts`.
    Query {
        resource: String,
        params: BTreeMap<String, String>,
    },
}

impl SocketRequest {
    /// Construct a bare command with no extra params.
    pub fn command(deeplink: impl Into<String>) -> Self {
        SocketRequest::Command {
            deeplink: deeplink.into(),
            params: BTreeMap::new(),
        }
    }

    /// Construct a query with no params.
    pub fn query(resource: impl Into<String>) -> Self {
        SocketRequest::Query {
            resource: resource.into(),
            params: BTreeMap::new(),
        }
    }

    /// Borrow the params map regardless of variant.
    pub fn params(&self) -> &BTreeMap<String, String> {
        match self {
            SocketRequest::Command { params, .. } => params,
            SocketRequest::Query { params, .. } => params,
        }
    }

    /// Insert/replace a single param, returning `self` for chaining.
    pub fn with_param(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let (key, value) = (key.into(), value.into());
        match &mut self {
            SocketRequest::Command { params, .. } | SocketRequest::Query { params, .. } => {
                params.insert(key, value);
            }
        }
        self
    }
}

impl Serialize for SocketRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SocketRequest::Command { deeplink, params } => {
                let mut map = serializer.serialize_map(Some(1 + params.len()))?;
                map.serialize_entry("deeplink", deeplink)?;
                for (k, v) in params {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
            SocketRequest::Query { resource, params } => {
                let mut map = serializer.serialize_map(Some(1 + params.len()))?;
                map.serialize_entry("query", resource)?;
                for (k, v) in params {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for SocketRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut map: BTreeMap<String, serde_json::Value> = BTreeMap::deserialize(deserializer)?;
        // Pull the reserved discriminator keys out so they never leak into params.
        let query = map.remove("query");
        let deeplink = map.remove("deeplink");

        let mut params = BTreeMap::new();
        for (k, v) in map {
            if let serde_json::Value::String(s) = v {
                params.insert(k, s);
            }
            // Non-string top-level values are dropped (spec §2.1).
        }

        // Precedence: query first.
        if let Some(serde_json::Value::String(resource)) = query {
            return Ok(SocketRequest::Query { resource, params });
        }
        if let Some(serde_json::Value::String(deeplink)) = deeplink {
            return Ok(SocketRequest::Command { deeplink, params });
        }
        Err(de::Error::custom(
            "request object has neither a string 'query' nor 'deeplink'",
        ))
    }
}

/// The literal bytes the Swift server falls back to when response serialisation
/// fails. Mirrored so [`SocketResponse::to_json_bytes`] never panics.
pub const INTERNAL_ENCODING_ERROR: &[u8] = br#"{"ok":false,"error":"Internal encoding error."}"#;

/// A response written back over the socket (spec §2.1).
///
/// JSON shapes:
/// - Command result: `{ "ok": true }` or `{ "ok": false, "error": "…" }`
///   (`error` is emitted only when `ok == false` and a message is present).
/// - Query result:   `{ "ok": true, "data": [ {String:String}, … ] }`.
///
/// A query that fails validation (missing param / not-found) is replied to with
/// the *command* error shape, not a query-shaped error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketResponse {
    /// Result of a mutating command.
    CommandResult {
        ok: bool,
        error: Option<String>,
    },
    /// Tabular result of a query (`ok` is always `true` for this variant).
    QueryResult {
        ok: bool,
        data: Vec<BTreeMap<String, String>>,
    },
}

impl SocketResponse {
    /// Successful command (`{"ok":true}`).
    pub fn ok() -> Self {
        SocketResponse::CommandResult {
            ok: true,
            error: None,
        }
    }

    /// Failed command (`{"ok":false,"error":<msg>}`).
    pub fn err(message: impl Into<String>) -> Self {
        SocketResponse::CommandResult {
            ok: false,
            error: Some(message.into()),
        }
    }

    /// Successful query carrying tabular rows.
    pub fn query(rows: Vec<BTreeMap<String, String>>) -> Self {
        SocketResponse::QueryResult {
            ok: true,
            data: rows,
        }
    }

    /// Whether the response reports success.
    pub fn is_ok(&self) -> bool {
        match self {
            SocketResponse::CommandResult { ok, .. } => *ok,
            SocketResponse::QueryResult { ok, .. } => *ok,
        }
    }

    /// Serialise to JSON bytes, falling back to [`INTERNAL_ENCODING_ERROR`] (the
    /// same literal the Swift server uses) if serialisation somehow fails.
    pub fn to_json_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_else(|_| INTERNAL_ENCODING_ERROR.to_vec())
    }
}

impl Serialize for SocketResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SocketResponse::CommandResult { ok, error } => {
                let len = 1 + usize::from(error.is_some());
                let mut map = serializer.serialize_map(Some(len))?;
                map.serialize_entry("ok", ok)?;
                if let Some(e) = error {
                    map.serialize_entry("error", e)?;
                }
                map.end()
            }
            SocketResponse::QueryResult { ok, data } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("ok", ok)?;
                map.serialize_entry("data", data)?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for SocketResponse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let mut obj = match value {
            serde_json::Value::Object(m) => m,
            _ => return Err(de::Error::custom("response is not a JSON object")),
        };

        let ok = match obj.get("ok") {
            Some(serde_json::Value::Bool(b)) => *b,
            _ => return Err(de::Error::custom("response missing boolean 'ok'")),
        };

        // Presence of `data` distinguishes a query result from a command result.
        if let Some(data_value) = obj.remove("data") {
            let data: Vec<BTreeMap<String, String>> =
                serde_json::from_value(data_value).map_err(de::Error::custom)?;
            return Ok(SocketResponse::QueryResult { ok, data });
        }

        let error = match obj.remove("error") {
            Some(serde_json::Value::String(s)) => Some(s),
            _ => None,
        };
        Ok(SocketResponse::CommandResult { ok, error })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn request_command_round_trip() {
        let req = SocketRequest::command("supacode://worktree/x/run");
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(json, r#"{"deeplink":"supacode://worktree/x/run"}"#);
        let back: SocketRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn request_query_round_trip_with_params() {
        let req = SocketRequest::query("tabs").with_param("worktreeID", "%2Fhome%2Fme");
        let json = serde_json::to_string(&req).unwrap();
        let back: SocketRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, req);
        // params do not include the reserved discriminator key
        assert!(!back.params().contains_key("query"));
    }

    #[test]
    fn query_takes_precedence_over_deeplink() {
        // Both keys present → parsed as a query.
        let json = r#"{"query":"tabs","deeplink":"supacode://x","worktreeID":"w"}"#;
        let req: SocketRequest = serde_json::from_str(json).unwrap();
        match req {
            SocketRequest::Query { resource, params } => {
                assert_eq!(resource, "tabs");
                assert_eq!(params.get("worktreeID").map(String::as_str), Some("w"));
                // deeplink must not appear in params (it is a reserved key).
                assert!(!params.contains_key("deeplink"));
            }
            other => panic!("expected query, got {other:?}"),
        }
    }

    #[test]
    fn request_non_string_params_dropped() {
        let json = r#"{"deeplink":"supacode://","keep":"yes","drop":5,"also_drop":true}"#;
        let req: SocketRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.params(), &map(&[("keep", "yes")]));
    }

    #[test]
    fn request_missing_discriminator_is_error() {
        let json = r#"{"worktreeID":"w"}"#;
        assert!(serde_json::from_str::<SocketRequest>(json).is_err());
    }

    #[test]
    fn response_command_ok_round_trip() {
        let json = serde_json::to_string(&SocketResponse::ok()).unwrap();
        assert_eq!(json, r#"{"ok":true}"#);
        let back: SocketResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back, SocketResponse::ok());
    }

    #[test]
    fn response_command_error_round_trip() {
        let resp = SocketResponse::err("Worktree not found: x");
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(json, r#"{"ok":false,"error":"Worktree not found: x"}"#);
        let back: SocketResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back, resp);
    }

    #[test]
    fn response_error_omitted_when_none() {
        // ok=false with no message still must not emit an `error` key as null.
        let resp = SocketResponse::CommandResult {
            ok: false,
            error: None,
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(json, r#"{"ok":false}"#);
    }

    #[test]
    fn response_query_round_trip() {
        let resp = SocketResponse::query(vec![
            map(&[("id", "a"), ("focused", "1")]),
            map(&[("id", "b")]),
        ]);
        let json = serde_json::to_string(&resp).unwrap();
        let back: SocketResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back, resp);
    }

    #[test]
    fn query_validation_error_decodes_as_command_result() {
        // The server replies to a bad query with the command error shape.
        let json = r#"{"ok":false,"error":"Unknown resource: foo"}"#;
        let resp: SocketResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp, SocketResponse::err("Unknown resource: foo"));
    }

    #[test]
    fn response_non_object_is_error() {
        assert!(serde_json::from_str::<SocketResponse>("[]").is_err());
        assert!(serde_json::from_str::<SocketResponse>("\"x\"").is_err());
        // missing ok
        assert!(serde_json::from_str::<SocketResponse>(r#"{"data":[]}"#).is_err());
    }
}
