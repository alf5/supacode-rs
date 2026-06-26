//! The cached settings document (`SettingsStore`) and the per-repository
//! settings precedence service, replacing the Swift `@Shared(.settingsFile)` /
//! `@Shared(.repositorySettings)` reactive keys.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::Serialize;
use supacode_core::RepositoryLocation;

use crate::models::{RepositorySettings, SettingsFile};
use crate::paths::SupacodePaths;
use crate::storage::{RepositoryLocalSettingsStorage, SettingsFileStorage};

/// Serialize `value` as pretty (2-space) JSON with object keys sorted
/// alphabetically, matching Swift's `JSONEncoder([.prettyPrinted, .sortedKeys])`.
///
/// Routing through `serde_json::Value` forces the default `BTreeMap`-backed map,
/// which sorts keys (struct fields are otherwise emitted in declaration order).
pub fn to_canonical_json<T: Serialize>(value: &T) -> serde_json::Result<String> {
    let value = serde_json::to_value(value)?;
    serde_json::to_string_pretty(&value)
}

/// The in-memory source of truth for `settings.json`, guarded by an `RwLock`.
pub struct SettingsStore<S: SettingsFileStorage> {
    storage: S,
    path: PathBuf,
    cached: RwLock<SettingsFile>,
}

impl<S: SettingsFileStorage> SettingsStore<S> {
    /// Load `settings.json`. On **any** failure (missing, unreadable, or invalid
    /// JSON) fall back to the default document, write that default to disk, and
    /// use it. A successfully decoded file is normalized in memory.
    pub fn load(storage: S, path: PathBuf) -> Self {
        let cached = match storage.load(&path) {
            Ok(bytes) => match serde_json::from_slice::<SettingsFile>(&bytes) {
                Ok(mut file) => {
                    file.normalize();
                    file
                }
                Err(_) => {
                    tracing::warn!(
                        target: "supacode::settings",
                        "settings.json was unreadable JSON; resetting to defaults"
                    );
                    Self::write_default(&storage, &path)
                }
            },
            Err(_) => Self::write_default(&storage, &path),
        };

        SettingsStore {
            storage,
            path,
            cached: RwLock::new(cached),
        }
    }

    /// Convenience: load from the canonical `~/.supacode/settings.json`.
    pub fn load_default_path(storage: S) -> Self {
        let path = SupacodePaths::settings_url();
        Self::load(storage, path)
    }

    fn write_default(storage: &S, path: &Path) -> SettingsFile {
        let mut default = SettingsFile::default();
        default.normalize();
        match to_canonical_json(&default) {
            Ok(bytes) => {
                if let Err(e) = storage.save(bytes.as_bytes(), path) {
                    tracing::warn!(
                        target: "supacode::settings",
                        "failed to write default settings.json: {e}"
                    );
                }
            }
            Err(e) => tracing::warn!(
                target: "supacode::settings",
                "failed to encode default settings.json: {e}"
            ),
        }
        default
    }

    /// A snapshot clone of the cached document.
    pub fn current(&self) -> SettingsFile {
        self.cached.read().unwrap().clone()
    }

    /// Read the cached document under the lock.
    pub fn with<R>(&self, f: impl FnOnce(&SettingsFile) -> R) -> R {
        f(&self.cached.read().unwrap())
    }

    /// Encode (pretty + sorted) the cached document and persist it. Normalizes
    /// the id lists first.
    pub fn save(&self) -> io::Result<()> {
        let bytes = {
            let mut guard = self.cached.write().unwrap();
            guard.normalize();
            to_canonical_json(&*guard)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?
        };
        self.storage.save(bytes.as_bytes(), &self.path)
    }

    /// Mutate the cached document then persist it.
    pub fn update<F: FnOnce(&mut SettingsFile)>(&self, mutate: F) -> io::Result<()> {
        {
            let mut guard = self.cached.write().unwrap();
            mutate(&mut guard);
        }
        self.save()
    }

    /// Read the settings for `repository_id` from the in-memory map, inserting a
    /// default entry if absent (mirrors the Swift "insert default on first read"
    /// behaviour). The insert is not flushed to disk until the next [`save`](Self::save).
    pub fn repository_settings(&self, repository_id: &str) -> RepositorySettings {
        if let Some(existing) = self.cached.read().unwrap().repositories.get(repository_id) {
            return existing.clone();
        }
        let mut guard = self.cached.write().unwrap();
        guard
            .repositories
            .entry(repository_id.to_owned())
            .or_default()
            .clone()
    }

    /// Write the settings for `repository_id` into the in-memory map and persist.
    pub fn set_repository_settings(
        &self,
        repository_id: String,
        settings: RepositorySettings,
    ) -> io::Result<()> {
        {
            let mut guard = self.cached.write().unwrap();
            guard.repositories.insert(repository_id, settings);
        }
        self.save()
    }
}

/// Per-repository settings load/save with the local-file precedence from §4.3.
pub struct RepositorySettingsService<L: RepositoryLocalSettingsStorage> {
    local: L,
}

impl<L: RepositoryLocalSettingsStorage> RepositorySettingsService<L> {
    pub fn new(local: L) -> Self {
        Self { local }
    }

    /// Load precedence:
    /// 1. local `<root>/supacode.json` (local repos only) — decoded if readable;
    ///    a decode failure logs and falls through.
    /// 2. the global `repositories[repositoryID]` map (inserting a default).
    pub fn load<S: SettingsFileStorage>(
        &self,
        store: &SettingsStore<S>,
        location: &RepositoryLocation,
    ) -> RepositorySettings {
        if let RepositoryLocation::Local { path } = location {
            let file = SupacodePaths::repository_settings_url(Path::new(path));
            if let Ok(bytes) = self.local.load(&file) {
                match serde_json::from_slice::<RepositorySettings>(&bytes) {
                    Ok(settings) => return settings,
                    Err(_) => tracing::warn!(
                        target: "supacode::settings",
                        path = %file.display(),
                        "failed to decode repo-local supacode.json; using global settings"
                    ),
                }
            }
        }

        store.repository_settings(location.id().raw_value())
    }

    /// Save precedence (mirrors load): if a local `supacode.json` already exists
    /// for a local repo, write it back (non-symlink-following). Otherwise persist
    /// into the global `repositories` map.
    pub fn save<S: SettingsFileStorage>(
        &self,
        store: &SettingsStore<S>,
        location: &RepositoryLocation,
        settings: RepositorySettings,
    ) -> io::Result<()> {
        if let RepositoryLocation::Local { path } = location {
            let file = SupacodePaths::repository_settings_url(Path::new(path));
            // Only write the local file if one already exists.
            if self.local.load(&file).is_ok() {
                let bytes = to_canonical_json(&settings)
                    .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
                return self.local.save(bytes.as_bytes(), &file);
            }
        }

        store.set_repository_settings(location.id().raw_value().to_owned(), settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ScriptKind;
    use crate::models::ScriptDefinition;
    use crate::storage::InMemoryStorage;

    fn path() -> PathBuf {
        PathBuf::from("/settings.json")
    }

    #[test]
    fn load_writes_defaults_when_missing() {
        let storage = InMemoryStorage::new();
        let store = SettingsStore::load(storage.clone(), path());
        assert_eq!(store.current(), SettingsFile::default());
        // The default was written to disk.
        assert!(storage.contains(&path()));
        let written = storage.get(&path()).unwrap();
        let decoded: SettingsFile = serde_json::from_slice(&written).unwrap();
        assert_eq!(decoded, SettingsFile::default());
    }

    #[test]
    fn invalid_json_resets_to_defaults_and_rewrites() {
        let storage = InMemoryStorage::new();
        storage.set(&path(), b"{".to_vec());
        let store = SettingsStore::load(storage.clone(), path());
        assert_eq!(store.current(), SettingsFile::default());
        // Corrupt content was overwritten with valid defaults.
        let written = storage.get(&path()).unwrap();
        assert!(serde_json::from_slice::<SettingsFile>(&written).is_ok());
    }

    #[test]
    fn save_round_trips_through_storage() {
        let storage = InMemoryStorage::new();
        let store = SettingsStore::load(storage.clone(), path());
        store
            .update(|file| {
                file.global.analytics_enabled = false;
                file.repository_roots = vec!["/home/me/proj".into()];
            })
            .unwrap();

        let reloaded = SettingsStore::load(storage, path());
        assert!(!reloaded.current().global.analytics_enabled);
        assert_eq!(reloaded.current().repository_roots, vec!["/home/me/proj".to_string()]);
    }

    #[test]
    fn output_is_sorted_and_pretty() {
        let json = to_canonical_json(&SettingsFile::default()).unwrap();
        // Sorted keys: "global" precedes "pinnedWorktreeIDs" precedes "repositories".
        let g = json.find("\"global\"").unwrap();
        let p = json.find("\"pinnedWorktreeIDs\"").unwrap();
        let r = json.find("\"repositories\"").unwrap();
        assert!(g < p && p < r);
        // Pretty printing (2-space indent).
        assert!(json.contains("\n  \""));
    }

    #[test]
    fn repository_settings_inserts_default_on_first_read() {
        let storage = InMemoryStorage::new();
        let store = SettingsStore::load(storage, path());
        let rs = store.repository_settings("/home/me/proj");
        assert_eq!(rs, RepositorySettings::default());
        // The default is now in the in-memory map.
        assert!(store.current().repositories.contains_key("/home/me/proj"));
    }

    #[test]
    fn per_repo_service_uses_global_map_without_existing_local_file() {
        let storage = InMemoryStorage::new();
        let local = InMemoryStorage::new();
        let store = SettingsStore::load(storage, path());
        let service = RepositorySettingsService::new(local.clone());
        let location = RepositoryLocation::local("/home/me/proj");

        let mut settings = RepositorySettings::default();
        settings.scripts.push(ScriptDefinition::new(ScriptKind::Run, "make"));
        service.save(&store, &location, settings.clone()).unwrap();

        // No local supacode.json was created (first save goes to the global map).
        assert!(!local.contains(&PathBuf::from("/home/me/proj/supacode.json")));
        let loaded = service.load(&store, &location);
        assert_eq!(loaded, settings);
    }

    #[test]
    fn per_repo_service_prefers_existing_local_file() {
        let storage = InMemoryStorage::new();
        let local = InMemoryStorage::new();
        let store = SettingsStore::load(storage, path());
        let service = RepositorySettingsService::new(local.clone());
        let location = RepositoryLocation::local("/home/me/proj");
        let local_path = PathBuf::from("/home/me/proj/supacode.json");

        // Seed an existing local file.
        let mut local_settings = RepositorySettings::default();
        local_settings.setup_script = "local".into();
        local.set(&local_path, to_canonical_json(&local_settings).unwrap().into_bytes());

        // Load prefers the local file.
        assert_eq!(service.load(&store, &location), local_settings);

        // Save writes back to the local file (it already exists).
        let mut updated = local_settings.clone();
        updated.setup_script = "local-updated".into();
        service.save(&store, &location, updated.clone()).unwrap();
        assert_eq!(service.load(&store, &location), updated);
        // The global map stays empty.
        assert!(store.current().repositories.is_empty());
    }
}
