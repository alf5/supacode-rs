//! The persisted settings value types (the JSON contracts).
//!
//! `RepositoryColor`, `SkillAgent` and `RemoteHost` are *not* redefined here —
//! they live in `supacode-core` and are re-exported from the crate root.

pub mod enums;
pub mod global_settings;
pub mod lossy;
pub mod repository_settings;
pub mod script;
pub mod settings_file;
pub mod shortcut;

pub use enums::{
    ActionSource, AppearanceMode, AutoDeletePeriod, AutomatedActionPolicy, ConfirmQuitMode,
    MergedWorktreeAction, PullRequestMergeStrategy, UpdateChannel,
};
pub use global_settings::GlobalSettings;
pub use repository_settings::RepositorySettings;
pub use script::{
    has_running_run_script, merged_scripts, primary_script, ScriptDefinition, ScriptKind,
    ScriptScope,
};
pub use settings_file::SettingsFile;
pub use shortcut::{AppShortcutId, AppShortcutOverride, ModifierFlags};
