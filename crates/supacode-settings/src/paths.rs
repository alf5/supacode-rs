//! `SupacodePaths` — the on-disk layout under `~/.supacode/`, plus the
//! macOS-`standardizedFileURL`-equivalent path cleanup used by the normalizer.
//!
//! We deliberately do **not** use `Path::canonicalize` (it resolves symlinks and
//! requires the path to exist, changing the id strings used as map keys).
//! Instead [`standardize_path`] collapses `.`/`..` purely lexically.

use std::path::{Component, Path, PathBuf};

/// Resolve the current user's home directory (`$HOME`, falling back to the
/// platform user dirs).
pub fn home_directory() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home);
        }
    }
    directories::BaseDirs::new()
        .map(|d| d.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Free-function equivalents of the Swift `SupacodePaths` accessors.
pub struct SupacodePaths;

impl SupacodePaths {
    /// `~/.supacode/`.
    pub fn base_directory() -> PathBuf {
        Self::base_directory_in(&home_directory())
    }

    /// `<home>/.supacode/` — testable variant.
    pub fn base_directory_in(home: &Path) -> PathBuf {
        home.join(".supacode")
    }

    /// `~/.supacode/repos/`.
    pub fn repos_directory() -> PathBuf {
        Self::base_directory().join("repos")
    }

    /// `~/.supacode/layouts.json`.
    pub fn layouts_url() -> PathBuf {
        Self::base_directory().join("layouts.json")
    }

    /// `~/.supacode/settings.json` — the global [`SettingsFile`](crate::SettingsFile).
    pub fn settings_url() -> PathBuf {
        Self::base_directory().join("settings.json")
    }

    /// `<home>/.supacode/settings.json` — testable variant.
    pub fn settings_url_in(home: &Path) -> PathBuf {
        Self::base_directory_in(home).join("settings.json")
    }

    /// `~/.supacode/sidebar.json`.
    pub fn sidebar_url() -> PathBuf {
        Self::base_directory().join("sidebar.json")
    }

    /// `<rootURL>/supacode.json` — the per-repo override, inside the working tree.
    pub fn repository_settings_url(root: &Path) -> PathBuf {
        root.join("supacode.json")
    }

    /// `~/.supacode/repos/<dirName>` — default worktree base for a repo.
    pub fn repository_directory(root: &Path) -> PathBuf {
        Self::repos_directory().join(repository_directory_name(root))
    }
}

/// Mirror of the private `repositoryDirectoryName(for:)`. Use the last path
/// component; if it is empty/`.bare`/`.git`, fall back to the full standardized
/// path with leading/trailing `/` trimmed and remaining `/` ⇒ `_` (empty ⇒ `_`).
fn repository_directory_name(root: &Path) -> String {
    let last = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    if !last.is_empty() && last != ".bare" && last != ".git" {
        return last;
    }

    let standardized = standardize_path(root);
    let as_str = standardized.to_string_lossy();
    let trimmed = as_str.trim_matches('/');
    if trimmed.is_empty() {
        return "_".to_owned();
    }
    trimmed.replace('/', "_")
}

/// Lexically clean a path the way macOS `URL.standardizedFileURL` does: collapse
/// `.` and `..` without resolving symlinks and without requiring existence. An
/// absolute input stays absolute; `..` at the filesystem root is dropped.
pub fn standardize_path(path: &Path) -> PathBuf {
    let mut out: Vec<Component> = Vec::new();
    let mut absolute = false;

    for comp in path.components() {
        match comp {
            Component::Prefix(_) => out.push(comp),
            Component::RootDir => {
                absolute = true;
                out.clear();
                out.push(comp);
            }
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) => { /* `..` at root stays at root */ }
                // Relative leading `..` (or `../..`) is preserved.
                _ => out.push(comp),
            },
            Component::Normal(_) => out.push(comp),
        }
    }

    let mut result = PathBuf::new();
    for comp in &out {
        result.push(comp.as_os_str());
    }
    if result.as_os_str().is_empty() {
        result.push(if absolute { "/" } else { "." });
    }
    result
}

/// Worktree base-directory normalization (`normalizedWorktreeBaseDirectoryPath`).
///
/// `None`/empty/whitespace ⇒ `None`. Otherwise trim, tilde-expand, then:
/// absolute ⇒ standardize; relative + a repo root ⇒ resolve against it; else
/// resolve against home. Always returns a standardized absolute path string.
pub fn normalized_worktree_base_directory_path(
    raw: Option<&str>,
    repository_root: Option<&Path>,
) -> Option<String> {
    let raw = raw?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let expanded: PathBuf = if let Some(rest) = trimmed.strip_prefix('~') {
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        home_directory().join(rest)
    } else {
        PathBuf::from(trimmed)
    };

    let absolute = if expanded.is_absolute() {
        expanded
    } else if let Some(root) = repository_root {
        root.join(&expanded)
    } else {
        home_directory().join(&expanded)
    };

    Some(standardize_path(&absolute).to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standardize_collapses_dot_segments() {
        assert_eq!(standardize_path(Path::new("/a/b/../c")), PathBuf::from("/a/c"));
        assert_eq!(standardize_path(Path::new("/a/./b/")), PathBuf::from("/a/b"));
        assert_eq!(standardize_path(Path::new("/..")), PathBuf::from("/"));
        assert_eq!(standardize_path(Path::new("/a/b")), PathBuf::from("/a/b"));
    }

    #[test]
    fn repository_settings_url_is_inside_root() {
        let p = SupacodePaths::repository_settings_url(Path::new("/home/me/proj"));
        assert_eq!(p, PathBuf::from("/home/me/proj/supacode.json"));
    }

    #[test]
    fn repository_directory_name_falls_back_for_bare() {
        assert_eq!(repository_directory_name(Path::new("/home/me/proj")), "proj");
        assert_eq!(
            repository_directory_name(Path::new("/home/me/proj/.bare")),
            "home_me_proj_.bare"
        );
    }

    #[test]
    fn worktree_base_absolute_and_tilde() {
        let home = home_directory();
        let abs = normalized_worktree_base_directory_path(Some("/srv/wt/../wt2"), None).unwrap();
        assert_eq!(abs, "/srv/wt2");

        let tilde = normalized_worktree_base_directory_path(Some("~/code"), None).unwrap();
        assert_eq!(tilde, home.join("code").to_string_lossy());

        assert_eq!(normalized_worktree_base_directory_path(Some("   "), None), None);
        assert_eq!(normalized_worktree_base_directory_path(None, None), None);
    }
}
