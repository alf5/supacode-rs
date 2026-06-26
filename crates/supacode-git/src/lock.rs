//! Supacode's worktree lock-file ownership protocol (§2.5–2.6, §3.18–3.21).
//!
//! Supacode stamps `<git-common-dir>/worktrees/<name>/locked` with a JSON
//! `owner: "supacode"` payload so its worktrees survive `git worktree prune`,
//! while never disturbing a user's own `git worktree lock --reason …`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The constant the ownership protocol keys off of.
pub const SUPACODE_LOCK_OWNER: &str = "supacode";

/// The exact literal fallback payload used when JSON encoding fails (§3.18).
pub const FALLBACK_LOCK_PAYLOAD: &str = "{\"owner\":\"supacode\"}";

/// **PERSISTED JSON contract** written to `<admin>/locked`.
///
/// Fields are declared **alphabetically by JSON key** so `serde_json` (which
/// preserves struct field order) emits sorted keys, matching the Swift
/// `.sortedKeys` encoder byte-for-byte. `created_at` keeps its camelCase
/// `createdAt` key deliberately (§2.6).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SupacodeWorktreeLockMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(rename = "createdAt", skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    pub owner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl SupacodeWorktreeLockMetadata {
    /// The payload Supacode writes for a freshly created worktree: owner, this
    /// build's version, and `createdAt = now` (epoch seconds).
    pub fn current() -> Self {
        Self {
            build: None,
            created_at: Some(chrono::Utc::now().timestamp()),
            owner: SUPACODE_LOCK_OWNER.to_string(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }
    }

    pub fn is_supacode_owned(&self) -> bool {
        self.owner == SUPACODE_LOCK_OWNER
    }
}

/// Serialize the current payload with sorted keys, falling back to the literal
/// `{"owner":"supacode"}` on the (practically impossible) encode failure.
pub fn current_supacode_lock_payload() -> String {
    serde_json::to_string(&SupacodeWorktreeLockMetadata::current())
        .unwrap_or_else(|_| FALLBACK_LOCK_PAYLOAD.to_string())
}

/// Parse a `locked` file's contents. Returns `Some` only when it is valid JSON
/// **and** `owner == "supacode"` (§3.19) — a user lock is never matched.
pub fn parse_supacode_lock_metadata(contents: &str) -> Option<SupacodeWorktreeLockMetadata> {
    let parsed: SupacodeWorktreeLockMetadata = serde_json::from_str(contents.trim()).ok()?;
    parsed.is_supacode_owned().then_some(parsed)
}

/// Write the Supacode lock payload to `<admin_dir>/locked`, ignoring any error
/// (§3.18, best-effort).
pub fn write_supacode_lock(admin_dir: &Path) {
    let lock = admin_dir.join("locked");
    let _ = std::fs::write(lock, current_supacode_lock_payload());
}

/// Remove `<admin_dir>/locked` **only** when it parses as a Supacode-owned
/// payload (§3.19). A user's lock reason is preserved.
pub fn remove_supacode_lock(admin_dir: &Path) {
    let lock = admin_dir.join("locked");
    let Ok(contents) = std::fs::read_to_string(&lock) else {
        return;
    };
    if parse_supacode_lock_metadata(&contents).is_some() {
        let _ = std::fs::remove_file(&lock);
    }
}

/// In-memory view of one `<git-common-dir>/worktrees/<name>` admin directory
/// (§2.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeAdminEntry {
    pub admin_directory: PathBuf,
    pub worktree_directory: PathBuf,
    pub lock_reason: Option<String>,
}

/// Resolve the admin directory backing a linked worktree by reading its
/// `<worktree>/.git` pointer file (§3.20). Returns `None` for the main worktree
/// (where `.git` is a directory) or a malformed pointer.
pub fn admin_directory(worktree_dir: &Path) -> Option<PathBuf> {
    let dot_git = worktree_dir.join(".git");
    let meta = std::fs::metadata(&dot_git).ok()?;
    if meta.is_dir() {
        return None; // main worktree — no admin pointer
    }
    let contents = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir = contents
        .lines()
        .find_map(|l| l.trim().strip_prefix("gitdir:"))?
        .trim();
    if gitdir.is_empty() {
        return None;
    }
    Some(resolve_relative(worktree_dir, gitdir))
}

/// Resolve `raw` against `base` when it is relative; absolute paths pass through.
fn resolve_relative(base: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_serializes_with_sorted_keys_and_camel_created_at() {
        let meta = SupacodeWorktreeLockMetadata {
            build: Some("42".into()),
            created_at: Some(1_700_000_000),
            owner: SUPACODE_LOCK_OWNER.to_string(),
            version: Some("1.2.3".into()),
        };
        let json = serde_json::to_string(&meta).unwrap();
        assert_eq!(
            json,
            r#"{"build":"42","createdAt":1700000000,"owner":"supacode","version":"1.2.3"}"#
        );
    }

    #[test]
    fn none_fields_are_omitted_keeping_sorted_order() {
        let meta = SupacodeWorktreeLockMetadata {
            build: None,
            created_at: Some(10),
            owner: SUPACODE_LOCK_OWNER.to_string(),
            version: None,
        };
        let json = serde_json::to_string(&meta).unwrap();
        assert_eq!(json, r#"{"createdAt":10,"owner":"supacode"}"#);
    }

    #[test]
    fn parses_only_supacode_owned() {
        assert!(parse_supacode_lock_metadata(r#"{"owner":"supacode"}"#).is_some());
        assert!(parse_supacode_lock_metadata(r#"{"owner":"someone-else"}"#).is_none());
        // A user `git worktree lock --reason "wip"` writes a non-JSON reason.
        assert!(parse_supacode_lock_metadata("wip do not prune").is_none());
    }

    #[test]
    fn fallback_payload_is_supacode_owned() {
        assert!(parse_supacode_lock_metadata(FALLBACK_LOCK_PAYLOAD).is_some());
    }

    #[test]
    fn write_then_remove_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        write_supacode_lock(dir.path());
        let lock = dir.path().join("locked");
        assert!(lock.exists());
        let body = std::fs::read_to_string(&lock).unwrap();
        assert!(parse_supacode_lock_metadata(&body).is_some());

        remove_supacode_lock(dir.path());
        assert!(!lock.exists());
    }

    #[test]
    fn remove_preserves_user_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("locked");
        std::fs::write(&lock, "user reason, keep me").unwrap();
        remove_supacode_lock(dir.path());
        assert!(lock.exists());
    }

    #[test]
    fn admin_directory_reads_relative_gitdir_pointer() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("feature");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../.bare/worktrees/feature\n").unwrap();
        let admin = admin_directory(&wt).unwrap();
        assert!(admin.ends_with("worktrees/feature"));
    }

    #[test]
    fn admin_directory_none_for_main_worktree() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        assert!(admin_directory(dir.path()).is_none());
    }
}
