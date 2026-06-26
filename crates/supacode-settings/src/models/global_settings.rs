//! `GlobalSettings`, ported from `GlobalSettings.swift`.
//!
//! Encoding is the auto-synthesized Swift behaviour: every field by name, the
//! three `Option` fields omitted when `None`. Decoding is **manual** to
//! reproduce per-field `decodeIfPresent ?? default`, the
//! `terminalThemeSyncEnabled` missing⇒`false` quirk, the `AutoDeletePeriod`
//! integer mapping, the lossy `globalScripts` array, and the three legacy bool
//! migrations.

use std::collections::BTreeMap;

use serde::de::{self, Deserialize, Deserializer};
use serde::Serialize;
use serde_json::Value;

use crate::decode::{bool_or, require_bool, str_or};
use crate::models::enums::{
    AppearanceMode, AutoDeletePeriod, AutomatedActionPolicy, ConfirmQuitMode, MergedWorktreeAction,
    PullRequestMergeStrategy, UpdateChannel,
};
use crate::models::lossy::decode_lossy_array;
use crate::models::script::{ScriptDefinition, ScriptKind};
use crate::models::shortcut::{AppShortcutId, AppShortcutOverride};

/// App-wide preferences. The JSON keys equal the field names (no custom
/// CodingKeys in Swift); we rename each Rust field accordingly.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GlobalSettings {
    #[serde(rename = "appearanceMode")]
    pub appearance_mode: AppearanceMode,
    #[serde(rename = "defaultEditorID")]
    pub default_editor_id: String,
    #[serde(rename = "updateChannel")]
    pub update_channel: UpdateChannel,
    #[serde(rename = "updatesAutomaticallyCheckForUpdates")]
    pub updates_automatically_check_for_updates: bool,
    #[serde(rename = "updatesAutomaticallyDownloadUpdates")]
    pub updates_automatically_download_updates: bool,
    #[serde(rename = "inAppNotificationsEnabled")]
    pub in_app_notifications_enabled: bool,
    #[serde(rename = "notificationSoundEnabled")]
    pub notification_sound_enabled: bool,
    #[serde(rename = "systemNotificationsEnabled")]
    pub system_notifications_enabled: bool,
    #[serde(rename = "moveNotifiedWorktreeToTop")]
    pub move_notified_worktree_to_top: bool,
    #[serde(rename = "analyticsEnabled")]
    pub analytics_enabled: bool,
    #[serde(rename = "crashReportsEnabled")]
    pub crash_reports_enabled: bool,
    #[serde(rename = "githubIntegrationEnabled")]
    pub github_integration_enabled: bool,
    #[serde(rename = "deleteBranchOnDeleteWorktree")]
    pub delete_branch_on_delete_worktree: bool,
    #[serde(rename = "mergedWorktreeAction", skip_serializing_if = "Option::is_none")]
    pub merged_worktree_action: Option<MergedWorktreeAction>,
    #[serde(rename = "promptForWorktreeCreation")]
    pub prompt_for_worktree_creation: bool,
    #[serde(rename = "fetchOriginBeforeWorktreeCreation")]
    pub fetch_origin_before_worktree_creation: bool,
    #[serde(
        rename = "defaultWorktreeBaseDirectoryPath",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_worktree_base_directory_path: Option<String>,
    #[serde(rename = "copyIgnoredOnWorktreeCreate")]
    pub copy_ignored_on_worktree_create: bool,
    #[serde(rename = "copyUntrackedOnWorktreeCreate")]
    pub copy_untracked_on_worktree_create: bool,
    #[serde(rename = "pullRequestMergeStrategy")]
    pub pull_request_merge_strategy: PullRequestMergeStrategy,
    #[serde(rename = "terminalThemeSyncEnabled")]
    pub terminal_theme_sync_enabled: bool,
    #[serde(rename = "hideSingleTabBar")]
    pub hide_single_tab_bar: bool,
    #[serde(rename = "automatedActionPolicy")]
    pub automated_action_policy: AutomatedActionPolicy,
    #[serde(
        rename = "autoDeleteArchivedWorktreesAfterDays",
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_delete_archived_worktrees_after_days: Option<AutoDeletePeriod>,
    #[serde(rename = "shortcutOverrides")]
    pub shortcut_overrides: BTreeMap<AppShortcutId, AppShortcutOverride>,
    #[serde(rename = "globalScripts")]
    pub global_scripts: Vec<ScriptDefinition>,
    #[serde(rename = "richAgentNotificationsEnabled")]
    pub rich_agent_notifications_enabled: bool,
    #[serde(rename = "agentPresenceBadgesEnabled")]
    pub agent_presence_badges_enabled: bool,
    #[serde(rename = "autoUpdateAgentIntegrationsEnabled")]
    pub auto_update_agent_integrations_enabled: bool,
    #[serde(rename = "confirmQuitMode")]
    pub confirm_quit_mode: ConfirmQuitMode,
    #[serde(rename = "terminateSessionsOnQuit")]
    pub terminate_sessions_on_quit: bool,
}

impl Default for GlobalSettings {
    fn default() -> Self {
        GlobalSettings {
            appearance_mode: AppearanceMode::Dark,
            default_editor_id: "auto".to_owned(),
            update_channel: UpdateChannel::Stable,
            updates_automatically_check_for_updates: true,
            updates_automatically_download_updates: false,
            in_app_notifications_enabled: true,
            notification_sound_enabled: true,
            system_notifications_enabled: false,
            move_notified_worktree_to_top: true,
            analytics_enabled: true,
            crash_reports_enabled: true,
            github_integration_enabled: true,
            delete_branch_on_delete_worktree: true,
            merged_worktree_action: None,
            prompt_for_worktree_creation: true,
            fetch_origin_before_worktree_creation: true,
            default_worktree_base_directory_path: None,
            copy_ignored_on_worktree_create: false,
            copy_untracked_on_worktree_create: false,
            pull_request_merge_strategy: PullRequestMergeStrategy::Merge,
            // The struct default is `true`, but a *missing* key decodes to
            // `false` (see `from_json`). Fresh installs get `true`.
            terminal_theme_sync_enabled: true,
            hide_single_tab_bar: false,
            automated_action_policy: AutomatedActionPolicy::CliOnly,
            auto_delete_archived_worktrees_after_days: None,
            shortcut_overrides: BTreeMap::new(),
            global_scripts: Vec::new(),
            rich_agent_notifications_enabled: true,
            agent_presence_badges_enabled: true,
            auto_update_agent_integrations_enabled: true,
            confirm_quit_mode: ConfirmQuitMode::Auto,
            terminate_sessions_on_quit: false,
        }
    }
}

impl GlobalSettings {
    /// The manual decode that mirrors Swift's `init(from:)`.
    pub(crate) fn from_json(value: &Value) -> Result<Self, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "expected an object for GlobalSettings".to_owned())?;

        // Required (`decode`, not `decodeIfPresent`).
        let appearance_mode = obj
            .get("appearanceMode")
            .and_then(|v| AppearanceMode::deserialize(v).ok())
            .ok_or_else(|| "missing/invalid required key `appearanceMode`".to_owned())?;
        let updates_automatically_check_for_updates =
            require_bool(obj, "updatesAutomaticallyCheckForUpdates")?;
        let updates_automatically_download_updates =
            require_bool(obj, "updatesAutomaticallyDownloadUpdates")?;

        // Legacy migration 1: mergedWorktreeAction.
        let merged_worktree_action = match obj
            .get("mergedWorktreeAction")
            .and_then(|v| MergedWorktreeAction::deserialize(v).ok())
        {
            Some(action) => Some(action),
            None => match obj.get("automaticallyArchiveMergedWorktrees").and_then(Value::as_bool) {
                Some(true) => Some(MergedWorktreeAction::Archive),
                _ => None,
            },
        };

        // Legacy migration 2: automatedActionPolicy.
        let automated_action_policy = match obj
            .get("automatedActionPolicy")
            .and_then(|v| AutomatedActionPolicy::deserialize(v).ok())
        {
            Some(policy) => policy,
            None => match obj.get("allowArbitraryDeeplinkInput").and_then(Value::as_bool) {
                Some(true) => AutomatedActionPolicy::Always,
                Some(false) => AutomatedActionPolicy::Never,
                None => AutomatedActionPolicy::CliOnly,
            },
        };

        // Legacy migration 3: confirmQuitMode.
        let confirm_quit_mode = match obj
            .get("confirmQuitMode")
            .and_then(|v| ConfirmQuitMode::deserialize(v).ok())
        {
            Some(mode) => mode,
            None => match obj.get("confirmBeforeQuit").and_then(Value::as_bool) {
                Some(true) => ConfirmQuitMode::Always,
                Some(false) => ConfirmQuitMode::Never,
                None => ConfirmQuitMode::Auto,
            },
        };

        // AutoDeletePeriod: integer rawValue; unrecognised ⇒ None.
        let auto_delete_archived_worktrees_after_days = obj
            .get("autoDeleteArchivedWorktreesAfterDays")
            .and_then(Value::as_i64)
            .and_then(AutoDeletePeriod::from_raw);

        // shortcutOverrides: drop entries with unknown keys.
        let mut shortcut_overrides = BTreeMap::new();
        if let Some(Value::Object(map)) = obj.get("shortcutOverrides") {
            for (raw_key, raw_value) in map {
                if let Some(id) = AppShortcutId::from_stable_key(raw_key) {
                    if let Ok(over) = AppShortcutOverride::deserialize(raw_value) {
                        shortcut_overrides.insert(id, over);
                    }
                }
            }
        }

        // globalScripts: lossy; force every entry to `custom`, empty name ⇒ "Custom".
        let global_scripts = decode_lossy_array::<ScriptDefinition>(obj, "globalScripts")
            .unwrap_or_default()
            .into_iter()
            .map(|mut script| {
                script.kind = ScriptKind::Custom;
                if script.name.is_empty() {
                    script.name = "Custom".to_owned();
                }
                script
            })
            .collect();

        Ok(GlobalSettings {
            appearance_mode,
            default_editor_id: str_or(obj, "defaultEditorID", "auto"),
            update_channel: obj
                .get("updateChannel")
                .and_then(|v| UpdateChannel::deserialize(v).ok())
                .unwrap_or_default(),
            updates_automatically_check_for_updates,
            updates_automatically_download_updates,
            in_app_notifications_enabled: bool_or(obj, "inAppNotificationsEnabled", true),
            notification_sound_enabled: bool_or(obj, "notificationSoundEnabled", true),
            system_notifications_enabled: bool_or(obj, "systemNotificationsEnabled", false),
            move_notified_worktree_to_top: bool_or(obj, "moveNotifiedWorktreeToTop", true),
            analytics_enabled: bool_or(obj, "analyticsEnabled", true),
            crash_reports_enabled: bool_or(obj, "crashReportsEnabled", true),
            github_integration_enabled: bool_or(obj, "githubIntegrationEnabled", true),
            delete_branch_on_delete_worktree: bool_or(obj, "deleteBranchOnDeleteWorktree", true),
            merged_worktree_action,
            prompt_for_worktree_creation: bool_or(obj, "promptForWorktreeCreation", true),
            fetch_origin_before_worktree_creation: bool_or(
                obj,
                "fetchOriginBeforeWorktreeCreation",
                true,
            ),
            default_worktree_base_directory_path: crate::decode::opt_str(
                obj,
                "defaultWorktreeBaseDirectoryPath",
            ),
            copy_ignored_on_worktree_create: bool_or(obj, "copyIgnoredOnWorktreeCreate", false),
            copy_untracked_on_worktree_create: bool_or(obj, "copyUntrackedOnWorktreeCreate", false),
            pull_request_merge_strategy: obj
                .get("pullRequestMergeStrategy")
                .and_then(|v| PullRequestMergeStrategy::deserialize(v).ok())
                .unwrap_or_default(),
            // ⚠ Quirk: a *missing* key defaults to `false`, not the struct's `true`.
            terminal_theme_sync_enabled: bool_or(obj, "terminalThemeSyncEnabled", false),
            hide_single_tab_bar: bool_or(obj, "hideSingleTabBar", false),
            automated_action_policy,
            auto_delete_archived_worktrees_after_days,
            shortcut_overrides,
            global_scripts,
            rich_agent_notifications_enabled: bool_or(obj, "richAgentNotificationsEnabled", true),
            agent_presence_badges_enabled: bool_or(obj, "agentPresenceBadgesEnabled", true),
            auto_update_agent_integrations_enabled: bool_or(
                obj,
                "autoUpdateAgentIntegrationsEnabled",
                true,
            ),
            confirm_quit_mode,
            terminate_sessions_on_quit: bool_or(obj, "terminateSessionsOnQuit", false),
        })
    }
}

impl<'de> Deserialize<'de> for GlobalSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        GlobalSettings::from_json(&value).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal-but-valid object that supplies just the three required keys.
    fn minimal() -> Value {
        serde_json::json!({
            "appearanceMode": "dark",
            "updatesAutomaticallyCheckForUpdates": true,
            "updatesAutomaticallyDownloadUpdates": false
        })
    }

    #[test]
    fn default_values() {
        let d = GlobalSettings::default();
        assert_eq!(d.appearance_mode, AppearanceMode::Dark);
        assert_eq!(d.default_editor_id, "auto");
        assert_eq!(d.update_channel, UpdateChannel::Stable);
        assert!(d.updates_automatically_check_for_updates);
        assert!(!d.updates_automatically_download_updates);
        assert!(d.delete_branch_on_delete_worktree);
        assert_eq!(d.merged_worktree_action, None);
        assert_eq!(d.pull_request_merge_strategy, PullRequestMergeStrategy::Merge);
        assert_eq!(d.automated_action_policy, AutomatedActionPolicy::CliOnly);
        assert_eq!(d.confirm_quit_mode, ConfirmQuitMode::Auto);
        // Struct default is `true` (fresh installs).
        assert!(d.terminal_theme_sync_enabled);
        assert!(d.global_scripts.is_empty());
        assert!(d.shortcut_overrides.is_empty());
    }

    #[test]
    fn terminal_theme_sync_missing_decodes_to_false() {
        // Present file without the key ⇒ false (existing users stay opted out)…
        let g = GlobalSettings::from_json(&minimal()).unwrap();
        assert!(!g.terminal_theme_sync_enabled);

        // …but present ⇒ honoured.
        let mut with_key = minimal();
        with_key["terminalThemeSyncEnabled"] = Value::Bool(true);
        let g2 = GlobalSettings::from_json(&with_key).unwrap();
        assert!(g2.terminal_theme_sync_enabled);
    }

    #[test]
    fn required_keys_are_required() {
        let empty = serde_json::json!({});
        assert!(GlobalSettings::from_json(&empty).is_err());
    }

    #[test]
    fn legacy_merged_worktree_action_migration() {
        let mut v = minimal();
        v["automaticallyArchiveMergedWorktrees"] = Value::Bool(true);
        let g = GlobalSettings::from_json(&v).unwrap();
        assert_eq!(g.merged_worktree_action, Some(MergedWorktreeAction::Archive));

        let mut v2 = minimal();
        v2["automaticallyArchiveMergedWorktrees"] = Value::Bool(false);
        let g2 = GlobalSettings::from_json(&v2).unwrap();
        assert_eq!(g2.merged_worktree_action, None);

        // New key wins over the legacy bool.
        let mut v3 = minimal();
        v3["mergedWorktreeAction"] = Value::String("delete".into());
        v3["automaticallyArchiveMergedWorktrees"] = Value::Bool(true);
        let g3 = GlobalSettings::from_json(&v3).unwrap();
        assert_eq!(g3.merged_worktree_action, Some(MergedWorktreeAction::Delete));
    }

    #[test]
    fn legacy_automated_action_policy_migration() {
        let mut v = minimal();
        v["allowArbitraryDeeplinkInput"] = Value::Bool(true);
        assert_eq!(
            GlobalSettings::from_json(&v).unwrap().automated_action_policy,
            AutomatedActionPolicy::Always
        );

        let mut v2 = minimal();
        v2["allowArbitraryDeeplinkInput"] = Value::Bool(false);
        assert_eq!(
            GlobalSettings::from_json(&v2).unwrap().automated_action_policy,
            AutomatedActionPolicy::Never
        );

        // Absent ⇒ cliOnly.
        assert_eq!(
            GlobalSettings::from_json(&minimal()).unwrap().automated_action_policy,
            AutomatedActionPolicy::CliOnly
        );
    }

    #[test]
    fn legacy_confirm_quit_migration() {
        let mut v = minimal();
        v["confirmBeforeQuit"] = Value::Bool(true);
        assert_eq!(
            GlobalSettings::from_json(&v).unwrap().confirm_quit_mode,
            ConfirmQuitMode::Always
        );

        let mut v2 = minimal();
        v2["confirmBeforeQuit"] = Value::Bool(false);
        assert_eq!(
            GlobalSettings::from_json(&v2).unwrap().confirm_quit_mode,
            ConfirmQuitMode::Never
        );

        // Unrecognised new value falls back to the legacy bool.
        let mut v3 = minimal();
        v3["confirmQuitMode"] = Value::String("bogus".into());
        v3["confirmBeforeQuit"] = Value::Bool(true);
        assert_eq!(
            GlobalSettings::from_json(&v3).unwrap().confirm_quit_mode,
            ConfirmQuitMode::Always
        );
    }

    #[test]
    fn auto_delete_period_int_mapping() {
        let mut v = minimal();
        v["autoDeleteArchivedWorktreesAfterDays"] = Value::from(7);
        assert_eq!(
            GlobalSettings::from_json(&v).unwrap().auto_delete_archived_worktrees_after_days,
            Some(AutoDeletePeriod::SevenDays)
        );

        // Unrecognised ⇒ None.
        let mut v2 = minimal();
        v2["autoDeleteArchivedWorktreesAfterDays"] = Value::from(99);
        assert_eq!(
            GlobalSettings::from_json(&v2).unwrap().auto_delete_archived_worktrees_after_days,
            None
        );
    }

    #[test]
    fn global_scripts_forced_custom_with_default_name() {
        let mut v = minimal();
        v["globalScripts"] = serde_json::json!([
            { "id": "E621E1F8-C36C-495A-93FC-0C247A3E6E5F", "kind": "run", "name": "", "command": "x" }
        ]);
        let g = GlobalSettings::from_json(&v).unwrap();
        assert_eq!(g.global_scripts.len(), 1);
        assert_eq!(g.global_scripts[0].kind, ScriptKind::Custom);
        assert_eq!(g.global_scripts[0].name, "Custom");
    }

    #[test]
    fn full_round_trip_through_canonical_json() {
        let mut original = GlobalSettings::default();
        original.appearance_mode = AppearanceMode::Light;
        original.merged_worktree_action = Some(MergedWorktreeAction::Archive);
        original.auto_delete_archived_worktrees_after_days = Some(AutoDeletePeriod::ThirtyDays);
        original.default_worktree_base_directory_path = Some("~/code".into());
        original.terminal_theme_sync_enabled = true;
        original
            .shortcut_overrides
            .insert(AppShortcutId::CommandPalette, AppShortcutOverride::disabled());
        original.global_scripts.push({
            let mut s = ScriptDefinition::new(ScriptKind::Custom, "echo hi");
            s.name = "Custom".into();
            s
        });

        let json = serde_json::to_value(&original).unwrap();
        let back = GlobalSettings::from_json(&json).unwrap();
        assert_eq!(original, back);
    }
}
