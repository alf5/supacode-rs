//! `HookEvent` (the OSC lifecycle enum), the legacy `AgentHookEvent` JSON
//! envelope + OSC-synthesized value object, and the `EventName` discriminant.
//!
//! Ported from `AgentHookSettingsCommand.swift` (`HookEvent`) and
//! `AgentHookSocketServer.swift` (`AgentHookEvent`). See port spec §2.2 and §2.13.

use chrono::{DateTime, Utc};
use serde::de::{self, Deserializer};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use uuid::Uuid;

/// Lifecycle events that go in the OSC `event=` field. The raw value is the
/// snake_case on-wire token (a protocol contract). Note: this enum has **no**
/// `notification` case — notify rides a disjoint `kind=notify` metadata shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookEvent {
    SessionStart,
    SessionEnd,
    Busy,
    AwaitingInput,
    Idle,
}

impl HookEvent {
    pub const ALL: [HookEvent; 5] = [
        HookEvent::SessionStart,
        HookEvent::SessionEnd,
        HookEvent::Busy,
        HookEvent::AwaitingInput,
        HookEvent::Idle,
    ];

    /// The on-wire raw value (`event=` token).
    pub fn raw(self) -> &'static str {
        match self {
            HookEvent::SessionStart => "session_start",
            HookEvent::SessionEnd => "session_end",
            HookEvent::Busy => "busy",
            HookEvent::AwaitingInput => "awaiting_input",
            HookEvent::Idle => "idle",
        }
    }

    pub fn from_raw(raw: &str) -> Option<HookEvent> {
        HookEvent::ALL.into_iter().find(|e| e.raw() == raw)
    }
}

/// The legacy socket-JSON / in-app envelope discriminant. Same as [`HookEvent`]
/// plus a `notification` case (port spec §2.13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventName {
    SessionStart,
    SessionEnd,
    Busy,
    AwaitingInput,
    Idle,
    Notification,
}

impl EventName {
    pub fn raw(self) -> &'static str {
        match self {
            EventName::SessionStart => "session_start",
            EventName::SessionEnd => "session_end",
            EventName::Busy => "busy",
            EventName::AwaitingInput => "awaiting_input",
            EventName::Idle => "idle",
            EventName::Notification => "notification",
        }
    }

    pub fn from_raw(raw: &str) -> Option<EventName> {
        match raw {
            "session_start" => Some(EventName::SessionStart),
            "session_end" => Some(EventName::SessionEnd),
            "busy" => Some(EventName::Busy),
            "awaiting_input" => Some(EventName::AwaitingInput),
            "idle" => Some(EventName::Idle),
            "notification" => Some(EventName::Notification),
            _ => None,
        }
    }
}

/// The in-app value object the presence reducer consumes. Constructed two ways:
/// memberwise from a parsed OSC [`crate::osc::Signal`], or `Deserialize`d from
/// the legacy JSON envelope (tests + remote-hook compatibility).
///
/// JSON contract (port spec §2.13): `event` (required, non-empty), `v`
/// (default 1), `agent` (default `"unknown"`), `surface_id` (required UUID),
/// `pid` (if present must be positive, else decode error), `ts` (ISO-8601;
/// parse failure → `None`, not an error), `data` (opaque).
#[derive(Clone, Debug, PartialEq)]
pub struct AgentHookEvent {
    pub event: String,
    pub version: i32,
    pub agent: String,
    pub surface_id: Uuid,
    pub pid: Option<i32>,
    pub timestamp: Option<DateTime<Utc>>,
    pub data: Option<serde_json::Value>,
}

impl AgentHookEvent {
    /// Memberwise constructor. Clamps a non-positive `pid` to `None` (with a
    /// warning), matching the Swift memberwise init.
    pub fn new(
        agent: impl Into<String>,
        event: impl Into<String>,
        surface_id: Uuid,
        pid: Option<i32>,
    ) -> Self {
        let pid = match pid {
            Some(p) if p > 0 => Some(p),
            Some(bad) => {
                tracing::warn!(target: "agents", "dropping non-positive pid {bad}");
                None
            }
            None => None,
        };
        AgentHookEvent {
            event: event.into(),
            version: 1,
            agent: agent.into(),
            surface_id,
            pid,
            timestamp: None,
            data: None,
        }
    }

    /// Synthesize from a parsed presence OSC signal attributed to `surface_id`.
    pub fn from_signal(signal: &crate::osc::Signal, surface_id: Uuid) -> Self {
        AgentHookEvent::new(
            signal.agent.clone(),
            signal.event_raw_value.clone(),
            surface_id,
            signal.pid,
        )
    }

    pub fn event_name(&self) -> Option<EventName> {
        EventName::from_raw(&self.event)
    }

    /// Re-encode `data` then decode into `T` (`decodeData<T>()`). Logs + `None`
    /// on a type mismatch or absent data.
    pub fn decode_data<T: serde::de::DeserializeOwned>(&self) -> Option<T> {
        let data = self.data.as_ref()?;
        match serde_json::from_value::<T>(data.clone()) {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!(target: "agents", "decode_data mismatch: {e}");
                None
            }
        }
    }
}

#[derive(Deserialize)]
struct RawHookEvent {
    event: String,
    #[serde(default)]
    v: Option<i32>,
    #[serde(default)]
    agent: Option<String>,
    surface_id: Uuid,
    #[serde(default)]
    pid: Option<i32>,
    #[serde(default)]
    ts: Option<String>,
    #[serde(default)]
    data: Option<serde_json::Value>,
}

impl<'de> Deserialize<'de> for AgentHookEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawHookEvent::deserialize(deserializer)?;
        if raw.event.is_empty() {
            return Err(de::Error::custom("event must be non-empty"));
        }
        let pid = match raw.pid {
            Some(p) if p > 0 => Some(p),
            Some(_) => return Err(de::Error::custom("pid must be a positive pid_t")),
            None => None,
        };
        let timestamp = raw.ts.and_then(|s| {
            DateTime::parse_from_rfc3339(&s)
                .ok()
                .map(|dt| dt.with_timezone(&Utc))
        });
        Ok(AgentHookEvent {
            event: raw.event,
            version: raw.v.unwrap_or(1),
            agent: raw.agent.unwrap_or_else(|| "unknown".to_string()),
            surface_id: raw.surface_id,
            pid,
            timestamp,
            data: raw.data,
        })
    }
}

impl Serialize for AgentHookEvent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut s = serializer.serialize_struct("AgentHookEvent", 7)?;
        s.serialize_field("event", &self.event)?;
        s.serialize_field("v", &self.version)?;
        s.serialize_field("agent", &self.agent)?;
        s.serialize_field("surface_id", &self.surface_id)?;
        s.serialize_field("pid", &self.pid)?;
        s.serialize_field(
            "ts",
            &self.timestamp.map(|t| t.to_rfc3339()),
        )?;
        s.serialize_field("data", &self.data)?;
        s.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_event_raw_round_trips() {
        for e in HookEvent::ALL {
            assert_eq!(HookEvent::from_raw(e.raw()), Some(e));
        }
        assert_eq!(HookEvent::from_raw("notification"), None);
    }

    #[test]
    fn decodes_legacy_envelope_with_defaults() {
        let json = r#"{"event":"busy","surface_id":"11111111-1111-1111-1111-111111111111"}"#;
        let ev: AgentHookEvent = serde_json::from_str(json).unwrap();
        assert_eq!(ev.event, "busy");
        assert_eq!(ev.version, 1);
        assert_eq!(ev.agent, "unknown");
        assert_eq!(ev.pid, None);
        assert_eq!(ev.event_name(), Some(EventName::Busy));
    }

    #[test]
    fn decodes_full_envelope() {
        let json = r#"{
            "event":"session_start","v":2,"agent":"claude",
            "surface_id":"22222222-2222-2222-2222-222222222222",
            "pid":4321,"ts":"2024-01-02T03:04:05Z","data":{"k":"v"}
        }"#;
        let ev: AgentHookEvent = serde_json::from_str(json).unwrap();
        assert_eq!(ev.version, 2);
        assert_eq!(ev.agent, "claude");
        assert_eq!(ev.pid, Some(4321));
        assert!(ev.timestamp.is_some());
        assert_eq!(ev.data.unwrap()["k"], serde_json::json!("v"));
    }

    #[test]
    fn rejects_empty_event_and_nonpositive_pid() {
        let empty = r#"{"event":"","surface_id":"11111111-1111-1111-1111-111111111111"}"#;
        assert!(serde_json::from_str::<AgentHookEvent>(empty).is_err());

        let zero = r#"{"event":"busy","pid":0,"surface_id":"11111111-1111-1111-1111-111111111111"}"#;
        assert!(serde_json::from_str::<AgentHookEvent>(zero).is_err());

        let neg = r#"{"event":"busy","pid":-5,"surface_id":"11111111-1111-1111-1111-111111111111"}"#;
        assert!(serde_json::from_str::<AgentHookEvent>(neg).is_err());
    }

    #[test]
    fn bad_timestamp_is_none_not_error() {
        let json = r#"{"event":"idle","ts":"not-a-date","surface_id":"33333333-3333-3333-3333-333333333333"}"#;
        let ev: AgentHookEvent = serde_json::from_str(json).unwrap();
        assert_eq!(ev.timestamp, None);
    }

    #[test]
    fn memberwise_clamps_bad_pid() {
        let id = Uuid::nil();
        assert_eq!(AgentHookEvent::new("claude", "busy", id, Some(0)).pid, None);
        assert_eq!(AgentHookEvent::new("claude", "busy", id, Some(-1)).pid, None);
        assert_eq!(AgentHookEvent::new("claude", "busy", id, Some(9)).pid, Some(9));
    }

    #[test]
    fn serialize_round_trips_through_deserialize() {
        let id = Uuid::new_v4();
        let ev = AgentHookEvent::new("codex", "session_start", id, Some(77));
        let json = serde_json::to_string(&ev).unwrap();
        let back: AgentHookEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ev);
    }
}
