//! The DI storage seams (ported from the swift-dependencies clients) and their
//! live filesystem implementations plus an in-memory test double.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::atomic_write::{plain_atomic_write, symlink_preserving_write};

/// Storage for the global `settings.json`. Live `save` follows symlinks
/// (preserve a dotfiles link); live `load` surfaces a `NotFound` error so a
/// fresh start is distinguishable from a real read error.
pub trait SettingsFileStorage: Send + Sync {
    fn load(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn save(&self, data: &[u8], path: &Path) -> io::Result<()>;
}

/// Storage for a repo-local `supacode.json`. Live `save` creates the parent dir
/// then writes atomically **without** following symlinks.
pub trait RepositoryLocalSettingsStorage: Send + Sync {
    fn load(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn save(&self, data: &[u8], path: &Path) -> io::Result<()>;
}

/// Live filesystem storage for the global settings file.
#[derive(Clone, Copy, Debug, Default)]
pub struct LiveSettingsFileStorage;

impl SettingsFileStorage for LiveSettingsFileStorage {
    fn load(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn save(&self, data: &[u8], path: &Path) -> io::Result<()> {
        symlink_preserving_write(path, data).map_err(io::Error::from)
    }
}

/// Live filesystem storage for a repo-local settings file.
#[derive(Clone, Copy, Debug, Default)]
pub struct LiveRepositoryLocalSettingsStorage;

impl RepositoryLocalSettingsStorage for LiveRepositoryLocalSettingsStorage {
    fn load(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn save(&self, data: &[u8], path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        plain_atomic_write(path, data)
    }
}

/// An in-memory storage double usable as both `SettingsFileStorage` and
/// `RepositoryLocalSettingsStorage`. A missing file `load` returns a `NotFound`
/// error, matching the live contract.
#[derive(Clone, Default)]
pub struct InMemoryStorage {
    files: Arc<Mutex<HashMap<PathBuf, Vec<u8>>>>,
}

impl InMemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.files.lock().unwrap().contains_key(path)
    }

    pub fn get(&self, path: &Path) -> Option<Vec<u8>> {
        self.files.lock().unwrap().get(path).cloned()
    }

    pub fn set(&self, path: &Path, data: Vec<u8>) {
        self.files.lock().unwrap().insert(path.to_path_buf(), data);
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.files
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file"))
    }

    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.files
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), data.to_vec());
        Ok(())
    }
}

impl SettingsFileStorage for InMemoryStorage {
    fn load(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.read(path)
    }
    fn save(&self, data: &[u8], path: &Path) -> io::Result<()> {
        self.write(path, data)
    }
}

impl RepositoryLocalSettingsStorage for InMemoryStorage {
    fn load(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.read(path)
    }
    fn save(&self, data: &[u8], path: &Path) -> io::Result<()> {
        self.write(path, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_load_is_not_found() {
        let store = InMemoryStorage::new();
        let err = SettingsFileStorage::load(&store, Path::new("/nope")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn round_trips_bytes() {
        let store = InMemoryStorage::new();
        SettingsFileStorage::save(&store, b"hi", Path::new("/a")).unwrap();
        assert_eq!(SettingsFileStorage::load(&store, Path::new("/a")).unwrap(), b"hi");
    }
}
