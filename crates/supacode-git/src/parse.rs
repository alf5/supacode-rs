//! Pure output parsers (no shell, no filesystem) for the git CLI surface.
//!
//! Keeping these as free functions over `&str` is what makes the bulk of the
//! subsystem unit-testable without a real repo or network.

use std::path::Path;

use crate::error::GitClientError;

/// One row of `git worktree list --porcelain`. `branch` has any
/// `refs/heads/` prefix stripped (§3.3).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct WorktreePorcelainRow {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub is_bare: bool,
    pub is_detached: bool,
}

impl WorktreePorcelainRow {
    /// The working dir is attached iff it has a branch and is not a detached HEAD.
    pub fn is_attached(&self) -> bool {
        self.branch.is_some() && !self.is_detached
    }

    /// Display name: branch when attached, else the path basename.
    pub fn display_name(&self) -> String {
        if self.is_attached() {
            self.branch.clone().unwrap_or_default()
        } else {
            basename(&self.path)
        }
    }
}

/// Parse `git worktree list --porcelain` into rows. Blocks are separated by a
/// blank line; each block starts with a `worktree <path>` line. A duplicate
/// `worktree` path is reported as a [`GitClientError`] (§4.2 — corrupt admin
/// state).
pub fn parse_worktree_porcelain(output: &str) -> Result<Vec<WorktreePorcelainRow>, GitClientError> {
    let mut rows: Vec<WorktreePorcelainRow> = Vec::new();
    let mut current: Option<WorktreePorcelainRow> = None;

    let flush = |current: &mut Option<WorktreePorcelainRow>, rows: &mut Vec<WorktreePorcelainRow>| {
        if let Some(row) = current.take() {
            if !row.path.is_empty() {
                rows.push(row);
            }
        }
    };

    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty() {
            flush(&mut current, &mut rows);
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            flush(&mut current, &mut rows);
            current = Some(WorktreePorcelainRow {
                path: path.trim().to_string(),
                ..Default::default()
            });
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            if let Some(row) = current.as_mut() {
                row.head = Some(head.trim().to_string());
            }
        } else if let Some(branch) = line.strip_prefix("branch ") {
            if let Some(row) = current.as_mut() {
                let b = branch.trim();
                let b = b.strip_prefix("refs/heads/").unwrap_or(b);
                row.branch = Some(b.to_string());
            }
        } else if line == "bare" {
            if let Some(row) = current.as_mut() {
                row.is_bare = true;
            }
        } else if line == "detached" {
            if let Some(row) = current.as_mut() {
                row.is_detached = true;
            }
        }
        // Unknown keys (e.g. `locked`, `prunable`) are ignored.
    }
    flush(&mut current, &mut rows);

    // Detect a duplicate working-directory entry (corrupt bookkeeping).
    let mut seen: Vec<&str> = Vec::new();
    for row in &rows {
        if seen.contains(&row.path.as_str()) {
            return Err(GitClientError::command_failed(
                "git worktree list --porcelain",
                format!("duplicate worktree entry: {}", row.path),
            ));
        }
        seen.push(&row.path);
    }

    Ok(rows)
}

/// Sum a `git diff --numstat` output into `(added, removed)`. Each line is
/// `<added>\t<removed>\t<path>`; a binary file shows `-` for both counts and
/// contributes `0`. Empty input → `(0, 0)`.
pub fn sum_numstat(output: &str) -> (u64, u64) {
    let mut added = 0_u64;
    let mut removed = 0_u64;
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split('\t');
        let a = cols.next().unwrap_or("-");
        let r = cols.next().unwrap_or("-");
        added += a.trim().parse::<u64>().unwrap_or(0);
        removed += r.trim().parse::<u64>().unwrap_or(0);
    }
    (added, removed)
}

/// Split a newline-delimited ref/branch listing into non-empty, trimmed lines
/// (declaration order preserved).
pub fn parse_ref_lines(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Count of non-empty trimmed lines — used for `ls-files` ignored/untracked
/// counts (§3.17).
pub fn count_nonempty_lines(output: &str) -> usize {
    output.lines().filter(|l| !l.trim().is_empty()).count()
}

/// The final path component of a (possibly trailing-slashed) path string.
pub fn basename(path: &str) -> String {
    Path::new(path.trim_end_matches('/'))
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// Repo-root-relative display path via a pure component diff (§3.24). No symlink
/// resolution. Identical paths → `"."`.
pub fn relative_path(base: &Path, target: &Path) -> String {
    let base_comps: Vec<String> = base
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let target_comps: Vec<String> = target
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();

    let mut i = 0;
    while i < base_comps.len() && i < target_comps.len() && base_comps[i] == target_comps[i] {
        i += 1;
    }

    let mut parts: Vec<String> = Vec::new();
    for _ in i..base_comps.len() {
        parts.push("..".to_string());
    }
    for c in target_comps.iter().skip(i) {
        parts.push(c.clone());
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// A faithful pure port of `git check-ref-format --branch` validation (§3.11).
/// Returns `false` for any name git would reject as a branch.
pub fn is_valid_branch_name(name: &str) -> bool {
    if name.is_empty() || name == "@" {
        return false;
    }
    if name.starts_with('-') {
        return false;
    }
    if name.ends_with('/') || name.ends_with('.') || name.ends_with(".lock") {
        return false;
    }
    if name.contains("..") || name.contains("@{") || name.contains("//") {
        return false;
    }
    for c in name.chars() {
        if c.is_control() {
            return false;
        }
        if matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\u{7f}') {
            return false;
        }
    }
    for comp in name.split('/') {
        if comp.is_empty() || comp.starts_with('.') || comp.ends_with(".lock") {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_blocks() {
        let output = "\
worktree /repo/main
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /repo/feature
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feature/login

worktree /repo/detached
HEAD 3333333333333333333333333333333333333333
detached

worktree /repo/.bare
bare
";
        let rows = parse_worktree_porcelain(output).unwrap();
        assert_eq!(rows.len(), 4);

        assert_eq!(rows[0].path, "/repo/main");
        assert_eq!(rows[0].branch.as_deref(), Some("main"));
        assert!(rows[0].is_attached());
        assert_eq!(rows[0].display_name(), "main");

        assert_eq!(rows[1].branch.as_deref(), Some("feature/login"));
        assert!(rows[1].is_attached());

        assert!(rows[2].is_detached);
        assert!(!rows[2].is_attached());
        assert_eq!(rows[2].display_name(), "detached");

        assert!(rows[3].is_bare);
    }

    #[test]
    fn duplicate_worktree_path_is_an_error() {
        let output = "worktree /repo/a\n\nworktree /repo/a\n";
        assert!(parse_worktree_porcelain(output).is_err());
    }

    #[test]
    fn empty_porcelain_is_empty() {
        assert_eq!(parse_worktree_porcelain("").unwrap(), vec![]);
    }

    #[test]
    fn sums_numstat_including_binary() {
        let output = "3\t1\tsrc/a.rs\n10\t0\tsrc/b.rs\n-\t-\tassets/logo.png\n";
        assert_eq!(sum_numstat(output), (13, 1));
        assert_eq!(sum_numstat(""), (0, 0));
    }

    #[test]
    fn ref_lines_drop_blanks() {
        assert_eq!(
            parse_ref_lines("main\n\n  feature \nrelease\n"),
            vec![
                "main".to_string(),
                "feature".to_string(),
                "release".to_string()
            ]
        );
        assert_eq!(count_nonempty_lines("a\n\nb\n"), 2);
    }

    #[test]
    fn relative_path_component_diff() {
        assert_eq!(
            relative_path(Path::new("/repo"), Path::new("/repo/wt/feature")),
            "wt/feature"
        );
        assert_eq!(
            relative_path(Path::new("/repo/main"), Path::new("/repo/other")),
            "../other"
        );
        assert_eq!(relative_path(Path::new("/repo"), Path::new("/repo")), ".");
    }

    #[test]
    fn branch_name_validation() {
        assert!(is_valid_branch_name("main"));
        assert!(is_valid_branch_name("feature/login-2"));
        assert!(!is_valid_branch_name(""));
        assert!(!is_valid_branch_name("-bad"));
        assert!(!is_valid_branch_name("has space"));
        assert!(!is_valid_branch_name("dots.."));
        assert!(!is_valid_branch_name("trailing/"));
        assert!(!is_valid_branch_name("ends.lock"));
        assert!(!is_valid_branch_name("a//b"));
        assert!(!is_valid_branch_name("with~tilde"));
        assert!(!is_valid_branch_name(".hidden"));
    }
}
