//! `SettingsFile`, the top-level shape of `~/.supacode/settings.json`. Ported
//! from `SettingsFile.swift`.
//!
//! Encoding writes all five keys. Decoding is `decodeIfPresent ?? default` for
//! every key. The `repositories` map is keyed by repository id (a standardized
//! local path, or `authority + path` for a remote repo) and uses a `BTreeMap`
//! so output keys are sorted like Swift's `.sortedKeys`.

use std::collections::BTreeMap;

use serde::de::{self, Deserialize, Deserializer};
use serde::Serialize;
use serde_json::Value;

use crate::decode::str_array;
use crate::models::global_settings::GlobalSettings;
use crate::models::repository_settings::RepositorySettings;
use crate::normalizer::RepositoryPathNormalizer;

/// The persisted global settings document.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SettingsFile {
    pub global: GlobalSettings,
    pub repositories: BTreeMap<String, RepositorySettings>,
    #[serde(rename = "repositoryRoots")]
    pub repository_roots: Vec<String>,
    #[serde(rename = "remoteRepositoryRoots")]
    pub remote_repository_roots: Vec<String>,
    #[serde(rename = "pinnedWorktreeIDs")]
    pub pinned_worktree_ids: Vec<String>,
}

impl Default for SettingsFile {
    fn default() -> Self {
        SettingsFile {
            global: GlobalSettings::default(),
            repositories: BTreeMap::new(),
            repository_roots: Vec::new(),
            remote_repository_roots: Vec::new(),
            pinned_worktree_ids: Vec::new(),
        }
    }
}

impl SettingsFile {
    pub(crate) fn from_json(value: &Value) -> Result<Self, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "expected an object for SettingsFile".to_owned())?;

        let global = match obj.get("global") {
            Some(g) => GlobalSettings::from_json(g)?,
            None => GlobalSettings::default(),
        };

        let mut repositories = BTreeMap::new();
        if let Some(Value::Object(map)) = obj.get("repositories") {
            for (key, val) in map {
                let settings = RepositorySettings::from_json(val)?;
                repositories.insert(key.clone(), settings);
            }
        }

        Ok(SettingsFile {
            global,
            repositories,
            repository_roots: str_array(obj, "repositoryRoots"),
            remote_repository_roots: str_array(obj, "remoteRepositoryRoots"),
            pinned_worktree_ids: str_array(obj, "pinnedWorktreeIDs"),
        })
    }

    /// Normalize the three derived id lists in place (run on every load & save).
    /// Local roots/pinned ids go through path standardization + order-preserving
    /// dedupe; remote roots only trim + dedupe.
    pub fn normalize(&mut self) {
        self.repository_roots = RepositoryPathNormalizer::normalize_list(&self.repository_roots);
        self.pinned_worktree_ids = RepositoryPathNormalizer::normalize_list(&self.pinned_worktree_ids);
        self.remote_repository_roots =
            RepositoryPathNormalizer::normalize_remote_list(&self.remote_repository_roots);
    }
}

impl<'de> Deserialize<'de> for SettingsFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        SettingsFile::from_json(&value).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_object_decodes_to_defaults() {
        let f: SettingsFile = serde_json::from_str("{}").unwrap();
        assert_eq!(f, SettingsFile::default());
    }

    #[test]
    fn encode_writes_all_five_keys() {
        let json = serde_json::to_value(&SettingsFile::default()).unwrap();
        for key in [
            "global",
            "repositories",
            "repositoryRoots",
            "remoteRepositoryRoots",
            "pinnedWorktreeIDs",
        ] {
            assert!(json.get(key).is_some(), "missing key {key}");
        }
    }

    #[test]
    fn normalize_dedupes_and_standardizes() {
        let mut f = SettingsFile::default();
        f.repository_roots = vec![
            "/a/b".into(),
            "/a/b/".into(),
            "/a/c/../b".into(),
            "  ".into(),
        ];
        f.remote_repository_roots = vec!["me@host:/x".into(), "me@host:/x".into()];
        f.normalize();
        assert_eq!(f.repository_roots, vec!["/a/b".to_string()]);
        assert_eq!(f.remote_repository_roots, vec!["me@host:/x".to_string()]);
    }
}
