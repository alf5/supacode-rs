//! `AgentPresenceOSC` — the OSC 3008 presence/notify wire protocol.
//!
//! Ported from `AgentPresenceOSC.swift` (port spec §2.3–§2.5, §3.1). This is the
//! single source of truth for the escape-sequence framing, the field keys, the
//! anti-splice duplicate rejection, the positive-pid guard, and the
//! truncation-tolerant notify base64/JSON decode loop.
//!
//! Agents emit an OSC sequence into the PTY stream:
//! ```text
//! ESC ] 3008 ; <action>=<agent> ; <metadata> ESC \
//! ```
//! The terminal splits the payload-after-`3008;` into `(id, metadata)`: the
//! `<action>=<agent>` segment up to the first `;` yields the action (descriptive,
//! dropped) and the **id** (= the agent context id); `metadata` is the rest.

use std::collections::HashMap;

use base64::Engine;

use crate::hook_event::HookEvent;

/// Emit gate: a hook only emits when this env var is set (present only on a
/// Supacode surface).
pub const SURFACE_ENV_VAR: &str = "SUPACODE_SURFACE_ID";
/// Present only locally; gates the `;pid=$PPID` suffix.
pub const SOCKET_PATH_ENV_VAR: &str = "SUPACODE_SOCKET_PATH";

pub const EVENT_FIELD: &str = "event";
pub const PID_FIELD: &str = "pid";
pub const KIND_FIELD: &str = "kind";
pub const TITLE_FIELD: &str = "title";
pub const BODY_FIELD: &str = "body";

pub const NOTIFY_KIND: &str = "notify";

/// Notify body source keys, in precedence order (first non-empty wins).
pub const NOTIFY_BODY_KEYS: [&str; 3] =
    ["message", "last_assistant_message", "assistant_response"];

pub const NOTIFY_BODY_BYTE_BUDGET: usize = 1000;
pub const NOTIFY_TITLE_BYTE_BUDGET: usize = 160;

/// Keys that must NOT appear twice (anti-splice): a duplicate makes the whole
/// metadata parse fail.
pub const DEDUPED_FIELDS: [&str; 2] = [EVENT_FIELD, KIND_FIELD];

/// The OSC number Supacode owns.
pub const OSC_NUMBER: u32 = 3008;
/// `ESC ] 3008 ;`
pub const OSC_OPENER: &str = "\u{1b}]3008;";
/// `ST` = `ESC \`
pub const OSC_TERMINATOR: &str = "\u{1b}\\";

/// A parsed presence signal (port spec §2.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    /// The context id (= `SkillAgent` raw value, stored as a raw `String`).
    pub agent: String,
    /// A known [`HookEvent`] raw value (parse rejects unknown).
    pub event_raw_value: String,
    /// Local agent pid; only positive values are accepted.
    pub pid: Option<i32>,
}

/// A parsed notify signal (port spec §2.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifySignal {
    pub agent: String,
    /// `None` on empty; the caller falls back to the agent name.
    pub title: Option<String>,
    pub body: Option<String>,
    /// Raw byte count of the `body=` field before decode. `>0` with
    /// `body == None` ⇒ a truncation worth logging.
    pub wire_body_byte_count: usize,
}

/// `action(for:)` → `"end"` when the event is `session_end`, else `"start"`.
/// Descriptive only; the app derives the event from the `event=` field.
pub fn action_for(event: HookEvent) -> &'static str {
    if event == HookEvent::SessionEnd {
        "end"
    } else {
        "start"
    }
}

/// Split a raw OSC-3008 payload (the bytes after `3008;`) into
/// `(action, id, metadata)`. The first `;`-delimited segment is the
/// `action=agent` pair; everything after the first `;` is the metadata.
///
/// This mirrors `GhosttySurfaceBridge.onContextSignal` and is the function an
/// xterm.js custom OSC-3008 handler should feed.
pub fn split_context_signal(payload: &str) -> (String, String, String) {
    let (head, metadata) = match payload.find(';') {
        Some(i) => (&payload[..i], &payload[i + 1..]),
        None => (payload, ""),
    };
    let (action, id) = match head.find('=') {
        Some(i) => (&head[..i], &head[i + 1..]),
        None => ("", head),
    };
    (action.to_string(), id.to_string(), metadata.to_string())
}

/// Strip the `ESC ] 3008 ;` opener and `ST` terminator from a full sequence and
/// return `(action, id, metadata)`. Used for round-tripping the emitted bytes.
pub fn extract_context_signal(sequence: &str) -> Option<(String, String, String)> {
    let body = sequence.strip_prefix(OSC_OPENER)?;
    let body = body.strip_suffix(OSC_TERMINATOR).unwrap_or(body);
    Some(split_context_signal(body))
}

/// `parseFields(metadata)` (port spec §3.1):
/// 1. split on `;` (drop empty pieces);
/// 2. for each piece, key = before first `=`, value = everything after;
/// 3. a duplicate key in [`DEDUPED_FIELDS`] ⇒ `None` (anti-splice). Other
///    duplicates: last-write-wins.
pub fn parse_fields(metadata: &str) -> Option<HashMap<String, String>> {
    let mut fields: HashMap<String, String> = HashMap::new();
    for piece in metadata.split(';') {
        if piece.is_empty() {
            continue;
        }
        let eq = match piece.find('=') {
            Some(i) => i,
            None => continue,
        };
        let key = &piece[..eq];
        let value = &piece[eq + 1..];
        if fields.contains_key(key) && DEDUPED_FIELDS.contains(&key) {
            return None;
        }
        fields.insert(key.to_string(), value.to_string());
    }
    Some(fields)
}

/// `parsePid` — numeric and strictly positive, else `None`. Rejecting `0`/
/// negatives is security-critical (`kill(0,…)`/`kill(-N,…)` hit process groups).
pub fn parse_pid(raw: Option<&String>) -> Option<i32> {
    let raw = raw?;
    match raw.parse::<i32>() {
        Ok(p) if p > 0 => Some(p),
        _ => None,
    }
}

/// `parse(id, metadata) -> Option<Signal>` (port spec §3.1).
pub fn parse(id: &str, metadata: &str) -> Option<Signal> {
    if id.is_empty() {
        return None;
    }
    let fields = parse_fields(metadata)?;
    let event = fields.get(EVENT_FIELD)?;
    if HookEvent::from_raw(event).is_none() {
        return None;
    }
    let pid = parse_pid(fields.get(PID_FIELD));
    Some(Signal {
        agent: id.to_string(),
        event_raw_value: event.clone(),
        pid,
    })
}

/// `isNotifyMetadata` — uses the *parsed* `kind` field (not a substring) so a
/// base64 body containing `kind=notify` cannot misroute.
pub fn is_notify_metadata(metadata: &str) -> bool {
    parse_fields(metadata)
        .and_then(|f| f.get(KIND_FIELD).cloned())
        .as_deref()
        == Some(NOTIFY_KIND)
}

/// `parseNotify(id, metadata) -> Option<NotifySignal>` (port spec §3.1).
pub fn parse_notify(id: &str, metadata: &str) -> Option<NotifySignal> {
    if id.is_empty() {
        return None;
    }
    let fields = parse_fields(metadata)?;
    if fields.get(KIND_FIELD).map(String::as_str) != Some(NOTIFY_KIND) {
        return None;
    }
    let title = fields
        .get(TITLE_FIELD)
        .and_then(|s| decode_notify_value(s))
        .filter(|s| !s.is_empty());
    let raw_body = fields.get(BODY_FIELD);
    let wire_body_byte_count = raw_body.map(|s| s.len()).unwrap_or(0);
    let body = raw_body
        .and_then(|s| decode_notify_value(s))
        .filter(|s| !s.is_empty());
    Some(NotifySignal {
        agent: id.to_string(),
        title,
        body,
        wire_body_byte_count,
    })
}

/// `decodeNotifyValue(base64)` (port spec §3.1):
/// 1. STANDARD base64 decode → bytes (`None` only when not valid base64);
/// 2. the field was JSON-escaped text (no quotes) then base64'd, byte-capped at
///    emit, so it may end mid-escape / mid-UTF-8. Recover by trying to
///    JSON-decode `"` + bytes + `"`, dropping the last byte up to 12 times.
///    Never decodable ⇒ `Some("")` (treated as absent, not a failure).
pub fn decode_notify_value(b64: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let max_drop = bytes.len().min(12);
    for drop in 0..=max_drop {
        let end = bytes.len() - drop;
        let mut quoted = Vec::with_capacity(end + 2);
        quoted.push(b'"');
        quoted.extend_from_slice(&bytes[..end]);
        quoted.push(b'"');
        if let Ok(s) = serde_json::from_slice::<String>(&quoted) {
            return Some(s);
        }
    }
    Some(String::new())
}

/// Encode a notify field the way the emit side does: JSON-escape the text
/// (without surrounding quotes), byte-cap to `budget`, then STANDARD base64.
/// Used for tests + the in-process emit helpers.
pub fn encode_notify_value(text: &str, budget: usize) -> String {
    let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    // Drop the surrounding quotes the same way the awk extractor copies the
    // raw escaped value up to (not including) the closing quote.
    let inner = &escaped[1..escaped.len() - 1];
    let mut bytes = inner.as_bytes().to_vec();
    if bytes.len() > budget {
        bytes.truncate(budget);
    }
    base64::engine::general_purpose::STANDARD.encode(&bytes)
}

/// Build the full runtime presence sequence (the bytes a hook prints).
/// Equivalent to what `emitShell`'s `printf` produces at runtime.
pub fn format_presence_osc(agent: &str, event: HookEvent, pid: Option<i32>) -> String {
    let pid_suffix = pid.map(|p| format!(";pid={p}")).unwrap_or_default();
    format!(
        "{opener}{action}={agent};event={event}{pid}{term}",
        opener = OSC_OPENER,
        action = action_for(event),
        agent = agent,
        event = event.raw(),
        pid = pid_suffix,
        term = OSC_TERMINATOR,
    )
}

/// Build the full runtime notify sequence.
pub fn format_notify_osc(agent: &str, title: &str, body: &str) -> String {
    format!(
        "{opener}start={agent};kind=notify;title={t};body={b}{term}",
        opener = OSC_OPENER,
        agent = agent,
        t = encode_notify_value(title, NOTIFY_TITLE_BYTE_BUDGET),
        b = encode_notify_value(body, NOTIFY_BODY_BYTE_BUDGET),
        term = OSC_TERMINATOR,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_seq(seq: &str) -> Option<Signal> {
        let (_, id, metadata) = extract_context_signal(seq)?;
        parse(&id, &metadata)
    }

    #[test]
    fn presence_round_trip_with_pid() {
        let seq = format_presence_osc("claude", HookEvent::Busy, Some(4321));
        let (action, id, metadata) = extract_context_signal(&seq).unwrap();
        assert_eq!(action, "start");
        assert_eq!(id, "claude");
        assert_eq!(metadata, "event=busy;pid=4321");
        let sig = parse(&id, &metadata).unwrap();
        assert_eq!(
            sig,
            Signal {
                agent: "claude".into(),
                event_raw_value: "busy".into(),
                pid: Some(4321),
            }
        );
    }

    #[test]
    fn presence_round_trip_without_pid_over_ssh() {
        let seq = format_presence_osc("codex", HookEvent::Idle, None);
        let sig = parse_seq(&seq).unwrap();
        assert_eq!(sig.agent, "codex");
        assert_eq!(sig.event_raw_value, "idle");
        assert_eq!(sig.pid, None);
    }

    #[test]
    fn session_end_uses_end_action() {
        let seq = format_presence_osc("claude", HookEvent::SessionEnd, None);
        let (action, _, _) = extract_context_signal(&seq).unwrap();
        assert_eq!(action, "end");
        // …but the event still drives parse, ignoring the action.
        let sig = parse_seq(&seq).unwrap();
        assert_eq!(sig.event_raw_value, "session_end");
    }

    #[test]
    fn rejects_unknown_event() {
        assert_eq!(parse("claude", "event=mystery"), None);
    }

    #[test]
    fn rejects_zero_and_negative_pid() {
        assert_eq!(parse("claude", "event=busy;pid=0").unwrap().pid, None);
        assert_eq!(parse("claude", "event=busy;pid=-7").unwrap().pid, None);
        assert_eq!(parse("claude", "event=busy;pid=12").unwrap().pid, Some(12));
    }

    #[test]
    fn rejects_empty_id() {
        assert_eq!(parse("", "event=busy"), None);
    }

    #[test]
    fn anti_splice_duplicate_event_rejected() {
        assert_eq!(parse_fields("event=busy;event=idle"), None);
        // duplicate non-deduped key: last-write-wins.
        let f = parse_fields("pid=1;pid=2").unwrap();
        assert_eq!(f.get("pid").map(String::as_str), Some("2"));
    }

    #[test]
    fn base64_padding_survives_first_equals_split() {
        // a value containing '=' padding must keep its '=' (key = before FIRST '=').
        let f = parse_fields("body=YWJj==;kind=notify").unwrap();
        assert_eq!(f.get("body").map(String::as_str), Some("YWJj=="));
        assert_eq!(f.get("kind").map(String::as_str), Some("notify"));
    }

    #[test]
    fn notify_round_trip() {
        let seq = format_notify_osc("claude", "Done", "All tests passed");
        let (_, id, metadata) = extract_context_signal(&seq).unwrap();
        assert!(is_notify_metadata(&metadata));
        let n = parse_notify(&id, &metadata).unwrap();
        assert_eq!(n.agent, "claude");
        assert_eq!(n.title.as_deref(), Some("Done"));
        assert_eq!(n.body.as_deref(), Some("All tests passed"));
        assert!(n.wire_body_byte_count > 0);
    }

    #[test]
    fn notify_with_escapes_and_unicode() {
        let body = "line1\nline2 \"quoted\" — caf\u{e9}";
        let seq = format_notify_osc("codex", "Tit\tle", body);
        let n = parse_notify(
            &extract_context_signal(&seq).unwrap().1,
            &extract_context_signal(&seq).unwrap().2,
        )
        .unwrap();
        assert_eq!(n.title.as_deref(), Some("Tit\tle"));
        assert_eq!(n.body.as_deref(), Some(body));
    }

    #[test]
    fn decode_notify_value_invalid_base64_is_none() {
        assert_eq!(decode_notify_value("not base64!!!@#"), None);
    }

    #[test]
    fn decode_notify_value_truncated_escape_recovers() {
        // Emit byte-caps BEFORE base64, so the wire base64 is always valid; the
        // decoded bytes may end mid-escape. A trailing lone backslash must be
        // shed, recovering the prefix.
        let enc = base64::engine::general_purpose::STANDARD.encode(b"hello\\");
        assert_eq!(decode_notify_value(&enc).as_deref(), Some("hello"));

        // A mid-UTF-8 truncation (lone leading byte of a 2-byte sequence) also
        // recovers to the valid prefix rather than failing.
        let enc = base64::engine::general_purpose::STANDARD.encode(b"caf\xc3");
        assert_eq!(decode_notify_value(&enc).as_deref(), Some("caf"));
    }

    #[test]
    fn notify_metadata_kind_uses_parsed_field_not_substring() {
        // A presence metadata is not a notify even if a value mentions notify.
        assert!(!is_notify_metadata("event=busy;pid=5"));
        assert!(is_notify_metadata("kind=notify;title=YQ=="));
    }
}
