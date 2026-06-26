//! `sidebar.json` load/save. On decode failure the file is renamed aside and a
//! fresh default is returned (mirrors `SidebarPersistenceKey.swift`). Insertion
//! order is preserved on disk (it is the meaningful data: repo order, row order).

use crate::types::SidebarState;
use chrono::Utc;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use supacode_settings::{plain_atomic_write, SupacodePaths};

pub fn sidebar_path() -> PathBuf {
    SupacodePaths::sidebar_url()
}

pub fn load() -> SidebarState {
    load_from(&sidebar_path())
}

pub fn load_from(path: &Path) -> SidebarState {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return SidebarState::default(),
    };
    match serde_json::from_slice::<SidebarState>(&bytes) {
        Ok(state) => state,
        Err(err) => {
            tracing::warn!(target: "supacode::sidebar", "sidebar.json decode failed ({err}); resetting to default");
            let stamp = Utc::now().format("%Y%m%dT%H%M%S");
            let corrupt = path.with_extension(format!("json.corrupt-{stamp}"));
            let _ = fs::rename(path, &corrupt);
            SidebarState::default()
        }
    }
}

pub fn save(state: &SidebarState) -> io::Result<()> {
    save_to(&sidebar_path(), state)
}

pub fn save_to(path: &Path, state: &SidebarState) -> io::Result<()> {
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    plain_atomic_write(path, json.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SidebarState;
    use supacode_core::{RepositoryId, SidebarBucket, WorktreeId};

    #[test]
    fn round_trips_through_disk() {
        let dir = std::env::temp_dir().join(format!("supacode-sidebar-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("sidebar.json");

        let mut state = SidebarState::default();
        let r = RepositoryId::new("/repo");
        state.seed_unpinned(&r, &WorktreeId::new("/repo/wt1"));
        state.pin(&r, &WorktreeId::new("/repo/wt1"));
        save_to(&path, &state).unwrap();

        let loaded = load_from(&path);
        assert_eq!(loaded.current_bucket(&r, &WorktreeId::new("/repo/wt1")), Some(SidebarBucket::Pinned));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_resets_to_default() {
        let dir = std::env::temp_dir().join(format!("supacode-sidebar-corrupt-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("sidebar.json");
        fs::write(&path, b"{ not json").unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded, SidebarState::default());
        // The corrupt file was renamed aside.
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
