//! # supacode-settings
//!
//! The settings + persistence subsystem ported from `SupacodeSettingsShared`.
//! It owns the on-disk JSON contracts for Supacode:
//!
//! - `~/.supacode/settings.json` — the global [`SettingsFile`] (app preferences,
//!   per-repository overrides, tracked roots, pinned worktrees).
//! - `<repoRoot>/supacode.json` — an optional per-repository override file.
//!
//! Because these files are read and written across app versions (and may be
//! hand-edited or symlinked into a dotfiles repo), the JSON field names,
//! defaults, optionality, legacy-key migrations, and lossy decode rules are
//! **compatibility contracts** reproduced faithfully here.
//!
//! `RepositoryColor`, `SkillAgent` and `RemoteHost` are reused from
//! `supacode-core` (re-exported below), never redefined.

mod decode;

pub mod atomic_write;
pub mod models;
pub mod normalizer;
pub mod paths;
pub mod storage;
pub mod store;

// Reused core value types (do not redefine).
pub use supacode_core::{RemoteHost, RepositoryColor, RepositoryLocation, SkillAgent};

// Models.
pub use models::{
    has_running_run_script, merged_scripts, primary_script, ActionSource, AppShortcutId,
    AppShortcutOverride, AppearanceMode, AutoDeletePeriod, AutomatedActionPolicy, ConfirmQuitMode,
    GlobalSettings, MergedWorktreeAction, ModifierFlags, PullRequestMergeStrategy,
    RepositorySettings, ScriptDefinition, ScriptKind, ScriptScope, SettingsFile, UpdateChannel,
};

// Persistence.
pub use atomic_write::{
    plain_atomic_write, resolve_symlink_target, symlink_preserving_write, AtomicWriteError,
    MAX_FOLLOWED_SYMBOLIC_LINKS,
};
pub use normalizer::RepositoryPathNormalizer;
pub use paths::{home_directory, normalized_worktree_base_directory_path, standardize_path, SupacodePaths};
pub use storage::{
    InMemoryStorage, LiveRepositoryLocalSettingsStorage, LiveSettingsFileStorage,
    RepositoryLocalSettingsStorage, SettingsFileStorage,
};
pub use store::{to_canonical_json, RepositorySettingsService, SettingsStore};
