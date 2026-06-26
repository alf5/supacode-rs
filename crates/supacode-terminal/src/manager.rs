//! Cross-worktree coordinator, ported from
//! `Features/Terminal/BusinessLogic/WorktreeTerminalManager.swift`.
//!
//! The singleton that owns a [`WorktreeTerminalState`] per worktree, routes
//! create/split/close commands, wires each logical surface to a real PTY through
//! a [`SurfaceBackend`], and owns layout capture/restore. Per the spec's §6.4
//! guidance, the whole thing lives behind a single owner (hold it in a
//! `Mutex`/actor at the Tauri layer) rather than fine-grained locks.

use std::collections::HashMap;
use std::sync::Arc;
use supacode_core::{Worktree, WorktreeId};
use uuid::Uuid;

use crate::error::TerminalError;
use crate::layout_snapshot::TerminalLayoutSnapshot;
use crate::pty::{LivePtyBackend, PtyCommand, SurfaceBackend};
use crate::split_tree::InsertDirection;
use crate::tab_manager::TerminalTabId;
use crate::worktree_state::{CloseSurfaceOutcome, WorktreeTerminalState};

/// The terminal manager: a map of worktree → state plus the surface backend.
pub struct WorktreeTerminalManager {
    backend: Arc<dyn SurfaceBackend>,
    states: HashMap<WorktreeId, WorktreeTerminalState>,
    selected_worktree_id: Option<WorktreeId>,
}

impl WorktreeTerminalManager {
    /// Construct with an explicit backend (DI seam).
    pub fn new(backend: Arc<dyn SurfaceBackend>) -> Self {
        Self {
            backend,
            states: HashMap::new(),
            selected_worktree_id: None,
        }
    }

    /// Construct with the live PTY backend.
    pub fn live() -> Self {
        Self::new(Arc::new(LivePtyBackend::new()))
    }

    /// Lazily create the per-worktree state.
    fn state_mut(&mut self, worktree: &Worktree) -> &mut WorktreeTerminalState {
        self.states
            .entry(worktree.id.clone())
            .or_insert_with(|| WorktreeTerminalState::new(worktree.clone()))
    }

    pub fn state(&self, id: &WorktreeId) -> Option<&WorktreeTerminalState> {
        self.states.get(id)
    }

    pub fn selected_worktree(&self) -> Option<&WorktreeId> {
        self.selected_worktree_id.as_ref()
    }

    /// On switch, just remember the selection (the occlusion bookkeeping the
    /// Swift code does is a UI-layer concern in the PTY port).
    pub fn set_selected_worktree(&mut self, id: WorktreeId) {
        self.selected_worktree_id = Some(id);
    }

    /// Per-surface env merged onto the worktree's `script_environment()`.
    fn surface_command(
        &self,
        worktree: &Worktree,
        tab: TerminalTabId,
        surface: Uuid,
    ) -> PtyCommand {
        let mut command = PtyCommand::interactive_for(worktree);
        command.env.insert(
            "SUPACODE_TAB_ID".to_string(),
            tab.uuid().as_hyphenated().to_string().to_uppercase(),
        );
        command.env.insert(
            "SUPACODE_SURFACE_ID".to_string(),
            surface.as_hyphenated().to_string().to_uppercase(),
        );
        command.env.insert(
            "SUPACODE_WORKTREE_ID".to_string(),
            worktree.id.to_string(),
        );
        command
    }

    /// Create a tab (with a fresh surface) and spawn its PTY.
    pub fn create_tab(
        &mut self,
        worktree: &Worktree,
    ) -> Result<(TerminalTabId, Uuid), TerminalError> {
        let (tab, surface) = self.state_mut(worktree).create_tab();
        let command = self.surface_command(worktree, tab, surface);
        self.backend.spawn_surface(surface, command)?;
        Ok((tab, surface))
    }

    /// Ensure the worktree has at least one tab (mirrors `ensureInitialTab`,
    /// guarded by the sticky `has_attempted_initial_tab`).
    pub fn ensure_initial_tab(
        &mut self,
        worktree: &Worktree,
    ) -> Result<Option<(TerminalTabId, Uuid)>, TerminalError> {
        if self.state_mut(worktree).has_attempted_initial_tab() {
            return Ok(None);
        }
        self.create_tab(worktree).map(Some)
    }

    /// Split a surface and spawn the new pane's PTY.
    pub fn split(
        &mut self,
        worktree: &Worktree,
        tab: TerminalTabId,
        anchor: Uuid,
        direction: InsertDirection,
    ) -> Result<Option<Uuid>, TerminalError> {
        let Some(surface) = self.state_mut(worktree).split(tab, anchor, direction) else {
            return Ok(None);
        };
        let command = self.surface_command(worktree, tab, surface);
        self.backend.spawn_surface(surface, command)?;
        Ok(Some(surface))
    }

    /// Close one surface (and its PTY); closes the tab if it was the last.
    pub fn close_surface(
        &mut self,
        worktree: &Worktree,
        tab: TerminalTabId,
        surface: Uuid,
    ) -> Result<CloseSurfaceOutcome, TerminalError> {
        let outcome = self.state_mut(worktree).close_surface(tab, surface);
        match &outcome {
            CloseSurfaceOutcome::Removed { .. } => {
                let _ = self.backend.kill(surface);
            }
            CloseSurfaceOutcome::ClosedTab { surfaces } => {
                for surface in surfaces {
                    let _ = self.backend.kill(*surface);
                }
            }
            CloseSurfaceOutcome::NotFound => {}
        }
        Ok(outcome)
    }

    /// Close a whole tab and kill all its surfaces' PTYs.
    pub fn close_tab(
        &mut self,
        worktree: &Worktree,
        tab: TerminalTabId,
    ) -> Result<(), TerminalError> {
        let surfaces = self.state_mut(worktree).close_tab(tab);
        for surface in surfaces {
            let _ = self.backend.kill(surface);
        }
        Ok(())
    }

    /// Tear down every worktree state not in the keep set, killing their PTYs.
    pub fn prune(&mut self, keep: &[WorktreeId]) {
        let drop_ids: Vec<WorktreeId> = self
            .states
            .keys()
            .filter(|id| !keep.contains(id))
            .cloned()
            .collect();
        for id in drop_ids {
            if let Some(mut state) = self.states.remove(&id) {
                for surface in state.close_all_surfaces() {
                    let _ = self.backend.kill(surface);
                }
            }
        }
    }

    /// Forward keystrokes to a surface's PTY.
    pub fn write(&self, surface: Uuid, bytes: &[u8]) -> Result<(), TerminalError> {
        self.backend.write(surface, bytes)
    }

    /// Resize a surface's PTY.
    pub fn resize(&self, surface: Uuid, cols: u16, rows: u16) -> Result<(), TerminalError> {
        self.backend.resize(surface, cols, rows)
    }

    /// Capture a worktree's layout (for `layouts.json`).
    pub fn capture_layout(&self, worktree_id: &WorktreeId) -> Option<TerminalLayoutSnapshot> {
        self.states.get(worktree_id).map(|state| state.snapshot())
    }

    /// Restore a worktree's layout from a snapshot (logical only — the caller
    /// re-spawns PTYs for the restored surfaces).
    pub fn restore_layout(&mut self, worktree: &Worktree, snapshot: &TerminalLayoutSnapshot) {
        self.state_mut(worktree).restore_from_snapshot(snapshot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use supacode_core::{RepositoryKind, WorktreeLocation};

    /// A backend that records calls instead of spawning real processes.
    #[derive(Default)]
    struct RecordingBackend {
        spawned: Mutex<Vec<Uuid>>,
        killed: Mutex<Vec<Uuid>>,
        envs: Mutex<HashMap<Uuid, HashMap<String, String>>>,
    }

    impl SurfaceBackend for RecordingBackend {
        fn spawn_surface(
            &self,
            surface_id: Uuid,
            command: PtyCommand,
        ) -> Result<(), TerminalError> {
            self.spawned.lock().unwrap().push(surface_id);
            self.envs.lock().unwrap().insert(surface_id, command.env);
            Ok(())
        }
        fn write(&self, _surface_id: Uuid, _bytes: &[u8]) -> Result<(), TerminalError> {
            Ok(())
        }
        fn resize(&self, _surface_id: Uuid, _cols: u16, _rows: u16) -> Result<(), TerminalError> {
            Ok(())
        }
        fn kill(&self, surface_id: Uuid) -> Result<(), TerminalError> {
            self.killed.lock().unwrap().push(surface_id);
            Ok(())
        }
    }

    fn worktree() -> Worktree {
        Worktree::new(
            WorktreeLocation::local("/work/proj/feature", "/work/proj"),
            RepositoryKind::Git,
            "feature",
        )
    }

    #[test]
    fn create_split_close_drive_the_backend() {
        let backend = Arc::new(RecordingBackend::default());
        let mut manager = WorktreeTerminalManager::new(backend.clone());
        let wt = worktree();

        let (tab, anchor) = manager.create_tab(&wt).unwrap();
        let new = manager
            .split(&wt, tab, anchor, InsertDirection::Right)
            .unwrap()
            .unwrap();
        assert_eq!(*backend.spawned.lock().unwrap(), vec![anchor, new]);

        // Per-surface env carries tab/surface/worktree markers.
        let envs = backend.envs.lock().unwrap();
        let env = envs.get(&anchor).unwrap();
        assert_eq!(
            env.get("SUPACODE_SURFACE_ID").map(String::as_str),
            Some(anchor.as_hyphenated().to_string().to_uppercase().as_str())
        );
        assert_eq!(
            env.get("SUPACODE_WORKTREE_ID").map(String::as_str),
            Some(wt.id.raw_value())
        );
        // worktree.script_environment() merged in.
        assert!(env.contains_key("SUPACODE_WORKTREE_PATH"));
        drop(envs);

        // Closing the new surface kills only its PTY.
        let outcome = manager.close_surface(&wt, tab, new).unwrap();
        assert_eq!(outcome, CloseSurfaceOutcome::Removed { focus: Some(anchor) });
        assert_eq!(*backend.killed.lock().unwrap(), vec![new]);
    }

    #[test]
    fn ensure_initial_tab_is_sticky() {
        let backend = Arc::new(RecordingBackend::default());
        let mut manager = WorktreeTerminalManager::new(backend.clone());
        let wt = worktree();

        assert!(manager.ensure_initial_tab(&wt).unwrap().is_some());
        // Second call is a no-op even though tabs were created.
        assert!(manager.ensure_initial_tab(&wt).unwrap().is_none());
        assert_eq!(backend.spawned.lock().unwrap().len(), 1);
    }

    #[test]
    fn prune_tears_down_unkept_worktrees() {
        let backend = Arc::new(RecordingBackend::default());
        let mut manager = WorktreeTerminalManager::new(backend.clone());
        let wt = worktree();
        let other = Worktree::new(
            WorktreeLocation::local("/work/proj/other", "/work/proj"),
            RepositoryKind::Git,
            "other",
        );
        let (_t1, s1) = manager.create_tab(&wt).unwrap();
        let (_t2, s2) = manager.create_tab(&other).unwrap();

        manager.prune(std::slice::from_ref(&other.id));
        // wt is gone, its surface killed; other survives.
        assert!(manager.state(&wt.id).is_none());
        assert!(manager.state(&other.id).is_some());
        let killed = backend.killed.lock().unwrap();
        assert!(killed.contains(&s1));
        assert!(!killed.contains(&s2));
    }

    #[test]
    fn capture_and_restore_layout() {
        let backend = Arc::new(RecordingBackend::default());
        let mut manager = WorktreeTerminalManager::new(backend.clone());
        let wt = worktree();
        let (tab, anchor) = manager.create_tab(&wt).unwrap();
        manager.split(&wt, tab, anchor, InsertDirection::Down).unwrap();

        let snapshot = manager.capture_layout(&wt.id).unwrap();

        let mut fresh = WorktreeTerminalManager::new(Arc::new(RecordingBackend::default()));
        fresh.restore_layout(&wt, &snapshot);
        let restored = fresh.state(&wt.id).unwrap();
        assert_eq!(restored.tabs.tabs.len(), 1);
        assert_eq!(restored.tab_surface_ids(tab).len(), 2);
    }
}
