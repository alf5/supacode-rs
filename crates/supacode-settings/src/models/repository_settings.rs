//! `RepositorySettings`, ported from `RepositorySettings.swift`.
//!
//! Per-repository overrides. Both decode and encode are custom:
//! - `scripts` migrates the legacy single `runScript` string into a one-element
//!   array when the new key is absent.
//! - On encode, `runScript` is **derived** from the first `run` script's
//!   command (or `""`) — deliberately *not* the stored legacy value, so older
//!   clients see run-script removal.
//! - `copy*OnWorktreeCreate` and `pullRequestMergeStrategy` are `Option` (a
//!   3-state inherit-from-global), unlike the non-optional global versions.

use serde::de::{self, Deserialize, Deserializer};
use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::Value;

use crate::decode::{opt_bool, opt_str, str_or};
use crate::models::enums::PullRequestMergeStrategy;
use crate::models::lossy::decode_lossy_array;
use crate::models::script::{primary_script, ScriptDefinition, ScriptKind};

/// Per-repository settings, stored either in the global `repositories` map or in
/// a repo-local `supacode.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositorySettings {
    pub setup_script: String,
    pub archive_script: String,
    pub delete_script: String,
    pub scripts: Vec<ScriptDefinition>,
    pub open_action_id: String,
    pub worktree_base_ref: Option<String>,
    pub worktree_base_directory_path: Option<String>,
    /// `None` ⇒ inherit the global `copyIgnoredOnWorktreeCreate`.
    pub copy_ignored_on_worktree_create: Option<bool>,
    /// `None` ⇒ inherit the global `copyUntrackedOnWorktreeCreate`.
    pub copy_untracked_on_worktree_create: Option<bool>,
    /// `None` ⇒ inherit the global `pullRequestMergeStrategy`.
    pub pull_request_merge_strategy: Option<PullRequestMergeStrategy>,
}

impl Default for RepositorySettings {
    fn default() -> Self {
        RepositorySettings {
            setup_script: String::new(),
            archive_script: String::new(),
            delete_script: String::new(),
            scripts: Vec::new(),
            open_action_id: "auto".to_owned(),
            worktree_base_ref: None,
            worktree_base_directory_path: None,
            copy_ignored_on_worktree_create: None,
            copy_untracked_on_worktree_create: None,
            pull_request_merge_strategy: None,
        }
    }
}

impl RepositorySettings {
    /// The legacy `runScript` value written on encode: the first `run` script's
    /// command, or `""`. Falls back to empty (not the stored legacy value) so
    /// removing all run scripts signals removal to older clients.
    pub fn derived_run_script(&self) -> String {
        primary_script(&self.scripts)
            .map(|s| s.command.clone())
            .unwrap_or_default()
    }

    /// Resolve `copyIgnoredOnWorktreeCreate` against the global default.
    pub fn resolved_copy_ignored(&self, global_default: bool) -> bool {
        self.copy_ignored_on_worktree_create.unwrap_or(global_default)
    }

    /// Resolve `copyUntrackedOnWorktreeCreate` against the global default.
    pub fn resolved_copy_untracked(&self, global_default: bool) -> bool {
        self.copy_untracked_on_worktree_create.unwrap_or(global_default)
    }

    /// Resolve `pullRequestMergeStrategy` against the global default.
    pub fn resolved_pull_request_merge_strategy(
        &self,
        global_default: PullRequestMergeStrategy,
    ) -> PullRequestMergeStrategy {
        self.pull_request_merge_strategy.unwrap_or(global_default)
    }

    pub(crate) fn from_json(value: &Value) -> Result<Self, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "expected an object for RepositorySettings".to_owned())?;

        let legacy_run_script = str_or(obj, "runScript", "");

        // scripts: lossy with legacy migration.
        let scripts = match decode_lossy_array::<ScriptDefinition>(obj, "scripts") {
            // Key absent ⇒ migrate the legacy single command, if any.
            None => {
                if legacy_run_script.is_empty() {
                    Vec::new()
                } else {
                    vec![ScriptDefinition::new(ScriptKind::Run, legacy_run_script)]
                }
            }
            // Key present (possibly corrupt ⇒ empty).
            Some(decoded) => decoded,
        };

        Ok(RepositorySettings {
            setup_script: str_or(obj, "setupScript", ""),
            archive_script: str_or(obj, "archiveScript", ""),
            delete_script: str_or(obj, "deleteScript", ""),
            scripts,
            open_action_id: str_or(obj, "openActionID", "auto"),
            worktree_base_ref: opt_str(obj, "worktreeBaseRef"),
            worktree_base_directory_path: opt_str(obj, "worktreeBaseDirectoryPath"),
            copy_ignored_on_worktree_create: opt_bool(obj, "copyIgnoredOnWorktreeCreate"),
            copy_untracked_on_worktree_create: opt_bool(obj, "copyUntrackedOnWorktreeCreate"),
            pull_request_merge_strategy: obj
                .get("pullRequestMergeStrategy")
                .and_then(|v| PullRequestMergeStrategy::deserialize(v).ok()),
        })
    }
}

impl Serialize for RepositorySettings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let derived_run_script = self.derived_run_script();

        let mut len = 6; // setupScript, archiveScript, deleteScript, runScript, scripts, openActionID
        if self.worktree_base_ref.is_some() {
            len += 1;
        }
        if self.worktree_base_directory_path.is_some() {
            len += 1;
        }
        if self.copy_ignored_on_worktree_create.is_some() {
            len += 1;
        }
        if self.copy_untracked_on_worktree_create.is_some() {
            len += 1;
        }
        if self.pull_request_merge_strategy.is_some() {
            len += 1;
        }

        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry("setupScript", &self.setup_script)?;
        map.serialize_entry("archiveScript", &self.archive_script)?;
        map.serialize_entry("deleteScript", &self.delete_script)?;
        map.serialize_entry("runScript", &derived_run_script)?;
        map.serialize_entry("scripts", &self.scripts)?;
        map.serialize_entry("openActionID", &self.open_action_id)?;
        if let Some(v) = &self.worktree_base_ref {
            map.serialize_entry("worktreeBaseRef", v)?;
        }
        if let Some(v) = &self.worktree_base_directory_path {
            map.serialize_entry("worktreeBaseDirectoryPath", v)?;
        }
        if let Some(v) = &self.copy_ignored_on_worktree_create {
            map.serialize_entry("copyIgnoredOnWorktreeCreate", v)?;
        }
        if let Some(v) = &self.copy_untracked_on_worktree_create {
            map.serialize_entry("copyUntrackedOnWorktreeCreate", v)?;
        }
        if let Some(v) = &self.pull_request_merge_strategy {
            map.serialize_entry("pullRequestMergeStrategy", v)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for RepositorySettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        RepositorySettings::from_json(&value).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_run_script_migrates_when_scripts_absent() {
        let v = serde_json::json!({ "runScript": "make build" });
        let rs = RepositorySettings::from_json(&v).unwrap();
        assert_eq!(rs.scripts.len(), 1);
        assert_eq!(rs.scripts[0].kind, ScriptKind::Run);
        assert_eq!(rs.scripts[0].command, "make build");
    }

    #[test]
    fn corrupt_scripts_yields_empty_no_migration() {
        let v = serde_json::json!({ "runScript": "make build", "scripts": 7 });
        let rs = RepositorySettings::from_json(&v).unwrap();
        assert!(rs.scripts.is_empty());
    }

    #[test]
    fn run_script_is_derived_on_encode() {
        let mut rs = RepositorySettings::default();
        rs.scripts.push(ScriptDefinition::new(ScriptKind::Run, "cargo run"));
        let json = serde_json::to_value(&rs).unwrap();
        assert_eq!(json["runScript"], Value::String("cargo run".into()));

        // No run script ⇒ empty derived value (signals removal to old clients).
        let empty = RepositorySettings::default();
        let json2 = serde_json::to_value(&empty).unwrap();
        assert_eq!(json2["runScript"], Value::String(String::new()));
    }

    #[test]
    fn optional_inheritance_fields_omitted_when_none() {
        let json = serde_json::to_value(&RepositorySettings::default()).unwrap();
        assert!(json.get("copyIgnoredOnWorktreeCreate").is_none());
        assert!(json.get("pullRequestMergeStrategy").is_none());
        assert!(json.get("worktreeBaseRef").is_none());
        // Always-present keys.
        assert!(json.get("setupScript").is_some());
        assert!(json.get("openActionID").is_some());
    }

    #[test]
    fn three_state_resolution() {
        let mut rs = RepositorySettings::default();
        assert!(rs.resolved_copy_ignored(true)); // inherits global true
        rs.copy_ignored_on_worktree_create = Some(false);
        assert!(!rs.resolved_copy_ignored(true)); // overrides
    }

    #[test]
    fn round_trip() {
        let mut rs = RepositorySettings::default();
        rs.setup_script = "setup".into();
        rs.scripts.push(ScriptDefinition::new(ScriptKind::Run, "go"));
        rs.worktree_base_ref = Some("main".into());
        rs.pull_request_merge_strategy = Some(PullRequestMergeStrategy::Squash);
        let json = serde_json::to_value(&rs).unwrap();
        let back = RepositorySettings::from_json(&json).unwrap();
        assert_eq!(rs, back);
    }
}
