//! Keyboard-shortcut overrides, ported from `AppShortcutID.swift` and
//! `AppShortcutOverride.swift`.
//!
//! Only the persisted contract lives here: the stable string keys of
//! [`AppShortcutId`], and the `{ keyCode, modifiers, isEnabled }` body of
//! [`AppShortcutOverride`]. All the macOS keyboard plumbing (UCKeyTranslate,
//! SF-symbol display strings, Ghostty keybind emission, symbolic-hotkey
//! reading) is out of scope for persistence.
//!
//! ⚠ `keyCode` is a macOS Carbon virtual key code and is not portable to
//! Linux input stacks (see the spec's Risks). It is stored opaquely here so old
//! files round-trip; translating it to a Linux key is a UI-layer concern.

use bitflags::bitflags;
use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};

bitflags! {
    /// The modifier bit set persisted as `AppShortcutOverride.modifiers`.
    /// Bit layout matches the Swift `OptionSet` raw value.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ModifierFlags: u32 {
        const COMMAND = 1 << 0;
        const OPTION = 1 << 1;
        const CONTROL = 1 << 2;
        const SHIFT = 1 << 3;
    }
}

impl Default for ModifierFlags {
    fn default() -> Self {
        ModifierFlags::empty()
    }
}

impl Serialize for ModifierFlags {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Persisted as the integer raw value, like the Swift `OptionSet`.
        serializer.serialize_u32(self.bits())
    }
}

impl<'de> Deserialize<'de> for ModifierFlags {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = i64::deserialize(deserializer)?;
        Ok(ModifierFlags::from_bits_truncate(raw as u32))
    }
}

fn default_true() -> bool {
    true
}

/// The value stored against a shortcut id in `shortcutOverrides`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppShortcutOverride {
    /// macOS Carbon virtual key code (`kVK_*`). Opaque on Linux.
    #[serde(default, rename = "keyCode")]
    pub key_code: u16,
    #[serde(default, rename = "modifiers")]
    pub modifiers: ModifierFlags,
    #[serde(default = "default_true", rename = "isEnabled")]
    pub is_enabled: bool,
}

impl AppShortcutOverride {
    /// The sentinel that disables a shortcut entirely.
    pub fn disabled() -> Self {
        Self {
            key_code: 0,
            modifiers: ModifierFlags::empty(),
            is_enabled: false,
        }
    }
}

/// The closed set of overridable app shortcuts. Serialized as a stable string
/// (the JSON object key in `shortcutOverrides`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AppShortcutId {
    CommandPalette,
    OpenSettings,
    CheckForUpdates,
    ShowMainWindow,
    ToggleLeftSidebar,
    RevealInSidebar,
    NewWorktree,
    RefreshWorktrees,
    ArchivedWorktrees,
    ArchiveWorktree,
    DeleteWorktree,
    ConfirmWorktreeAction,
    SelectNextWorktree,
    SelectPreviousWorktree,
    WorktreeHistoryBack,
    WorktreeHistoryForward,
    OpenWorktree,
    RevealInFinder,
    OpenRepository,
    AddRemoteRepository,
    OpenPullRequest,
    CopyPath,
    RunScript,
    StopRunScript,
    JumpToLatestUnread,
    /// Parametric: jump to the Nth worktree (`selectWorktree<n>`).
    SelectWorktree(i32),
}

/// Non-parametric (id, stable-key) table.
const SIMPLE_KEYS: &[(AppShortcutId, &str)] = &[
    (AppShortcutId::CommandPalette, "commandPalette"),
    (AppShortcutId::OpenSettings, "openSettings"),
    (AppShortcutId::CheckForUpdates, "checkForUpdates"),
    (AppShortcutId::ShowMainWindow, "showMainWindow"),
    (AppShortcutId::ToggleLeftSidebar, "toggleLeftSidebar"),
    (AppShortcutId::RevealInSidebar, "revealInSidebar"),
    (AppShortcutId::NewWorktree, "newWorktree"),
    (AppShortcutId::RefreshWorktrees, "refreshWorktrees"),
    (AppShortcutId::ArchivedWorktrees, "archivedWorktrees"),
    (AppShortcutId::ArchiveWorktree, "archiveWorktree"),
    (AppShortcutId::DeleteWorktree, "deleteWorktree"),
    (AppShortcutId::ConfirmWorktreeAction, "confirmWorktreeAction"),
    (AppShortcutId::SelectNextWorktree, "selectNextWorktree"),
    (AppShortcutId::SelectPreviousWorktree, "selectPreviousWorktree"),
    (AppShortcutId::WorktreeHistoryBack, "worktreeHistoryBack"),
    (AppShortcutId::WorktreeHistoryForward, "worktreeHistoryForward"),
    (AppShortcutId::OpenWorktree, "openWorktree"),
    (AppShortcutId::RevealInFinder, "revealInFinder"),
    (AppShortcutId::OpenRepository, "openRepository"),
    (AppShortcutId::AddRemoteRepository, "addRemoteRepository"),
    (AppShortcutId::OpenPullRequest, "openPullRequest"),
    (AppShortcutId::CopyPath, "copyPath"),
    (AppShortcutId::RunScript, "runScript"),
    (AppShortcutId::StopRunScript, "stopRunScript"),
    (AppShortcutId::JumpToLatestUnread, "jumpToLatestUnread"),
];

impl AppShortcutId {
    /// The stable string used as the JSON object key.
    pub fn stable_key(&self) -> String {
        if let AppShortcutId::SelectWorktree(n) = self {
            return format!("selectWorktree{n}");
        }
        for (id, key) in SIMPLE_KEYS {
            if id == self {
                return (*key).to_owned();
            }
        }
        // Unreachable: every non-parametric variant is in `SIMPLE_KEYS`.
        unreachable!("missing stable key for {self:?}")
    }

    /// Decode a stable key. Returns `None` for unknown keys (the entry is then
    /// dropped). Honours the `selectWorktree<n>` parametric form and the legacy
    /// `openFinder` alias for [`OpenWorktree`](AppShortcutId::OpenWorktree).
    pub fn from_stable_key(key: &str) -> Option<Self> {
        if let Some(rest) = key.strip_prefix("selectWorktree") {
            if let Ok(n) = rest.parse::<i32>() {
                return Some(AppShortcutId::SelectWorktree(n));
            }
            // Not an integer suffix → fall through (will be unknown).
        }
        if key == "openFinder" {
            // Legacy alias from before the rename.
            return Some(AppShortcutId::OpenWorktree);
        }
        SIMPLE_KEYS
            .iter()
            .find(|(_, k)| *k == key)
            .map(|(id, _)| id.clone())
    }
}

impl Serialize for AppShortcutId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.stable_key())
    }
}

impl<'de> Deserialize<'de> for AppShortcutId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let key = String::deserialize(deserializer)?;
        AppShortcutId::from_stable_key(&key)
            .ok_or_else(|| de::Error::custom(format!("unknown AppShortcutID key: {key:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parametric_select_worktree_round_trips() {
        let id = AppShortcutId::SelectWorktree(3);
        assert_eq!(id.stable_key(), "selectWorktree3");
        assert_eq!(AppShortcutId::from_stable_key("selectWorktree3"), Some(id));
    }

    #[test]
    fn legacy_open_finder_alias() {
        assert_eq!(
            AppShortcutId::from_stable_key("openFinder"),
            Some(AppShortcutId::OpenWorktree)
        );
    }

    #[test]
    fn unknown_key_is_none() {
        assert_eq!(AppShortcutId::from_stable_key("totallyUnknown"), None);
        assert_eq!(AppShortcutId::from_stable_key("selectWorktreeX"), None);
    }

    #[test]
    fn modifiers_serialize_as_integer() {
        let flags = ModifierFlags::COMMAND | ModifierFlags::SHIFT; // 1 + 8 = 9
        assert_eq!(serde_json::to_string(&flags).unwrap(), "9");
        let back: ModifierFlags = serde_json::from_str("9").unwrap();
        assert_eq!(back, flags);
    }

    #[test]
    fn override_defaults_is_enabled_true() {
        let ov: AppShortcutOverride = serde_json::from_str(r#"{"keyCode":12,"modifiers":1}"#).unwrap();
        assert!(ov.is_enabled);
        assert_eq!(ov.key_code, 12);
        assert_eq!(ov.modifiers, ModifierFlags::COMMAND);
    }
}
