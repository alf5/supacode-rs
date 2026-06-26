//! `ScriptKind`, `ScriptScope` and `ScriptDefinition`, ported from
//! `SupacodeSettingsShared/Models/ScriptDefinition.swift`.
//!
//! A `ScriptDefinition` is a user-defined command (run/test/deploy/…) attached
//! to a repository or to the global settings. The JSON contract is
//! deliberately lossy on its two optional fields and emits the `id` UUID
//! **uppercased** to match Swift's `JSONEncoder`.

use std::collections::HashSet;

use serde::de::{self, Deserializer};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use supacode_core::RepositoryColor;
use uuid::Uuid;

/// The category a script belongs to. Drives default name/icon/tint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptKind {
    Run,
    Test,
    Deploy,
    Lint,
    Format,
    Custom,
}

impl ScriptKind {
    pub const ALL: [ScriptKind; 6] = [
        ScriptKind::Run,
        ScriptKind::Test,
        ScriptKind::Deploy,
        ScriptKind::Lint,
        ScriptKind::Format,
        ScriptKind::Custom,
    ];

    /// Default display name (also the fallback when a script's `name` is empty).
    pub fn default_name(self) -> &'static str {
        match self {
            ScriptKind::Run => "Run",
            ScriptKind::Test => "Test",
            ScriptKind::Deploy => "Deploy",
            ScriptKind::Lint => "Lint",
            ScriptKind::Format => "Format",
            ScriptKind::Custom => "Custom",
        }
    }

    /// The persisted icon string. These are macOS SF Symbol names kept verbatim
    /// for on-disk compatibility; the UI layer maps them to web icons.
    pub fn default_system_image(self) -> &'static str {
        match self {
            ScriptKind::Run => "play",
            ScriptKind::Test => "play.diamond",
            ScriptKind::Deploy => "arrowshape.turn.up.forward",
            ScriptKind::Lint => "exclamationmark.triangle",
            ScriptKind::Format => "circle.dotted.circle",
            ScriptKind::Custom => "text.alignleft",
        }
    }

    pub fn default_tint_color(self) -> RepositoryColor {
        match self {
            ScriptKind::Run => RepositoryColor::Green,
            ScriptKind::Test => RepositoryColor::Yellow,
            ScriptKind::Deploy => RepositoryColor::Red,
            ScriptKind::Lint => RepositoryColor::Blue,
            ScriptKind::Format => RepositoryColor::Teal,
            ScriptKind::Custom => RepositoryColor::Purple,
        }
    }
}

/// Where a script is owned. Not persisted in the settings files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptScope {
    Repo,
    Global,
}

/// A single user-defined script.
///
/// Encoding contract:
/// - `id` is emitted as an **uppercase** UUID string.
/// - `systemImage` / `tintColor` are omitted when `None`.
///
/// Decoding contract (lossy): a malformed `systemImage`/`tintColor` drops to
/// `None` while keeping the entry; `id`/`kind`/`name`/`command` are required.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ScriptDefinition {
    pub id: Uuid,
    pub kind: ScriptKind,
    pub name: String,
    pub command: String,
    pub system_image: Option<String>,
    pub tint_color: Option<RepositoryColor>,
}

impl ScriptDefinition {
    /// Mirror of the Swift `init`: a fresh UUID, name defaulted to the kind's
    /// default name, and the given command.
    pub fn new(kind: ScriptKind, command: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            kind,
            name: kind.default_name().to_owned(),
            command: command.into(),
            system_image: None,
            tint_color: None,
        }
    }

    /// `displayName`: a custom script shows its `name`; everything else shows
    /// the kind's default name.
    pub fn display_name(&self) -> String {
        if self.kind == ScriptKind::Custom {
            self.name.clone()
        } else {
            self.kind.default_name().to_owned()
        }
    }

    /// `resolvedSystemImage`: custom kinds honour the override (falling back to
    /// the kind default), other kinds always use the kind default.
    pub fn resolved_system_image(&self) -> String {
        if self.kind == ScriptKind::Custom {
            self.system_image
                .clone()
                .unwrap_or_else(|| self.kind.default_system_image().to_owned())
        } else {
            self.kind.default_system_image().to_owned()
        }
    }

    /// `resolvedTintColor`: analogous to [`resolved_system_image`](Self::resolved_system_image).
    pub fn resolved_tint_color(&self) -> RepositoryColor {
        if self.kind == ScriptKind::Custom {
            self.tint_color
                .clone()
                .unwrap_or_else(|| self.kind.default_tint_color())
        } else {
            self.kind.default_tint_color()
        }
    }
}

impl Serialize for ScriptDefinition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut len = 4;
        if self.system_image.is_some() {
            len += 1;
        }
        if self.tint_color.is_some() {
            len += 1;
        }
        let mut map = serializer.serialize_map(Some(len))?;
        // Swift's JSONEncoder writes UUIDs uppercased; match it byte-for-byte.
        map.serialize_entry("id", &self.id.hyphenated().to_string().to_uppercase())?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("command", &self.command)?;
        if let Some(image) = &self.system_image {
            map.serialize_entry("systemImage", image)?;
        }
        if let Some(tint) = &self.tint_color {
            map.serialize_entry("tintColor", tint)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for ScriptDefinition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let obj = value
            .as_object()
            .ok_or_else(|| de::Error::custom("expected a ScriptDefinition object"))?;

        let id_str = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| de::Error::custom("ScriptDefinition is missing `id`"))?;
        // Accept either case on the way in.
        let id = Uuid::parse_str(id_str)
            .map_err(|_| de::Error::custom("ScriptDefinition `id` is not a UUID"))?;

        let kind = obj
            .get("kind")
            .and_then(|v| ScriptKind::deserialize(v).ok())
            .ok_or_else(|| de::Error::custom("ScriptDefinition is missing/invalid `kind`"))?;

        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| de::Error::custom("ScriptDefinition is missing `name`"))?
            .to_owned();

        let command = obj
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| de::Error::custom("ScriptDefinition is missing `command`"))?
            .to_owned();

        // `try?` semantics: a malformed optional drops to None, keeping the entry.
        let system_image = obj.get("systemImage").and_then(Value::as_str).map(str::to_owned);
        let tint_color = obj
            .get("tintColor")
            .and_then(|v| RepositoryColor::deserialize(v).ok());

        Ok(ScriptDefinition {
            id,
            kind,
            name,
            command,
            system_image,
            tint_color,
        })
    }
}

/// `[ScriptDefinition].primaryScript` — the first `run` script, if any.
pub fn primary_script(scripts: &[ScriptDefinition]) -> Option<&ScriptDefinition> {
    scripts.iter().find(|s| s.kind == ScriptKind::Run)
}

/// `hasRunningRunScript(in:)` — any `run` script whose id is currently running.
pub fn has_running_run_script(scripts: &[ScriptDefinition], running_ids: &HashSet<Uuid>) -> bool {
    scripts
        .iter()
        .any(|s| s.kind == ScriptKind::Run && running_ids.contains(&s.id))
}

/// `merged(repo:global:)` — repo scripts followed by global scripts whose id is
/// not already present (repo wins on id collision).
pub fn merged_scripts(repo: &[ScriptDefinition], global: &[ScriptDefinition]) -> Vec<ScriptDefinition> {
    let repo_ids: HashSet<Uuid> = repo.iter().map(|s| s.id).collect();
    let mut out = repo.to_vec();
    out.extend(
        global
            .iter()
            .filter(|s| !repo_ids.contains(&s.id))
            .cloned(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_serializes_uppercase() {
        let id = Uuid::parse_str("e621e1f8-c36c-495a-93fc-0c247a3e6e5f").unwrap();
        let script = ScriptDefinition {
            id,
            kind: ScriptKind::Run,
            name: "Run".into(),
            command: "make".into(),
            system_image: None,
            tint_color: None,
        };
        let json = serde_json::to_value(&script).unwrap();
        assert_eq!(json["id"], Value::String("E621E1F8-C36C-495A-93FC-0C247A3E6E5F".into()));
        // No optional keys when None.
        assert!(json.get("systemImage").is_none());
        assert!(json.get("tintColor").is_none());
    }

    #[test]
    fn id_parses_either_case_round_trip() {
        let script = ScriptDefinition::new(ScriptKind::Test, "cargo test");
        let json = serde_json::to_string(&script).unwrap();
        let back: ScriptDefinition = serde_json::from_str(&json).unwrap();
        assert_eq!(script, back);
    }

    #[test]
    fn malformed_optionals_drop_but_keep_entry() {
        // systemImage is a number, tintColor is not a known color → both None.
        let json = r#"{"id":"E621E1F8-C36C-495A-93FC-0C247A3E6E5F","kind":"custom","name":"x","command":"c","systemImage":42,"tintColor":"notacolor"}"#;
        let script: ScriptDefinition = serde_json::from_str(json).unwrap();
        assert_eq!(script.system_image, None);
        assert_eq!(script.tint_color, None);
        assert_eq!(script.name, "x");
    }

    #[test]
    fn merged_prefers_repo_on_collision() {
        let mut a = ScriptDefinition::new(ScriptKind::Run, "repo");
        a.id = Uuid::from_u128(1);
        let mut b = ScriptDefinition::new(ScriptKind::Custom, "global-dup");
        b.id = Uuid::from_u128(1); // same id as `a`
        let mut c = ScriptDefinition::new(ScriptKind::Custom, "global-new");
        c.id = Uuid::from_u128(2);

        let merged = merged_scripts(&[a.clone()], &[b, c.clone()]);
        assert_eq!(merged, vec![a, c]);
    }
}
