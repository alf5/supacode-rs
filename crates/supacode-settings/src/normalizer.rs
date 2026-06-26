//! `RepositoryPathNormalizer` — keeps the persisted repo/worktree id strings
//! consistent with the live `Repository.ID`/`Worktree.ID` derived from
//! locations. Ported from `RepositoryPersistenceKeys`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Utc};

use crate::paths::standardize_path;

/// Normalization for repository/worktree id lists and dictionaries.
pub struct RepositoryPathNormalizer;

impl RepositoryPathNormalizer {
    /// Trim; empty ⇒ `None`. A value that does **not** start with `/` is a
    /// remote id and is returned trimmed-but-unchanged (running it through path
    /// standardization would mangle a `user@host:/path`). Otherwise standardize
    /// the absolute filesystem path.
    pub fn normalize(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if !trimmed.starts_with('/') {
            return Some(trimmed.to_owned());
        }
        Some(standardize_path(Path::new(trimmed)).to_string_lossy().into_owned())
    }

    /// Map [`normalize`](Self::normalize) over a list, drop `None`, and dedupe
    /// while preserving first-seen order.
    pub fn normalize_list(items: &[String]) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for item in items {
            if let Some(normalized) = Self::normalize(item) {
                if seen.insert(normalized.clone()) {
                    out.push(normalized);
                }
            }
        }
        out
    }

    /// The simpler normalization used for remote roots: trim + order-preserving
    /// dedupe, with **no** path standardization.
    pub fn normalize_remote_list(items: &[String]) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for item in items {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_owned()) {
                out.push(trimmed.to_owned());
            }
        }
        out
    }

    /// Normalize the keys of a `id -> Date` map; on key collision keep the
    /// greater (more recent) date.
    pub fn normalize_dictionary_keys(
        map: HashMap<String, DateTime<Utc>>,
    ) -> HashMap<String, DateTime<Utc>> {
        let mut out: HashMap<String, DateTime<Utc>> = HashMap::new();
        for (key, date) in map {
            if let Some(normalized) = Self::normalize(&key) {
                out.entry(normalized)
                    .and_modify(|existing| {
                        if date > *existing {
                            *existing = date;
                        }
                    })
                    .or_insert(date);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn order_preserving_dedupe_with_standardization() {
        let input = vec![
            "/a/b".to_string(),
            "/a/b/".to_string(),
            "/a/c/../b".to_string(),
            "/z".to_string(),
            "  ".to_string(),
            "/a/b".to_string(),
        ];
        assert_eq!(
            RepositoryPathNormalizer::normalize_list(&input),
            vec!["/a/b".to_string(), "/z".to_string()]
        );
    }

    #[test]
    fn remote_ids_are_not_standardized() {
        assert_eq!(
            RepositoryPathNormalizer::normalize("me@host:/a/../b"),
            Some("me@host:/a/../b".to_string())
        );
    }

    #[test]
    fn dictionary_keys_keep_more_recent_date() {
        let older = Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).unwrap();
        let newer = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
        let mut map = HashMap::new();
        map.insert("/a/b".to_string(), older);
        map.insert("/a/b/".to_string(), newer); // normalizes to the same key

        let out = RepositoryPathNormalizer::normalize_dictionary_keys(map);
        assert_eq!(out.len(), 1);
        assert_eq!(out.get("/a/b"), Some(&newer));
    }
}
