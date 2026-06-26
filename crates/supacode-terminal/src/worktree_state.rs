//! Per-worktree terminal engine, ported from
//! `Features/Terminal/Models/WorktreeTerminalState.swift` (the 2571-line core).
//!
//! One worktree → one [`WorktreeTerminalState`]; it owns the ordered tabs (via
//! [`TerminalTabManager`]), a per-tab split tree of surfaces, the focused-surface
//! map, and each surface's last-known working directory. This is the *logical*
//! model: it allocates surface ids and mutates the trees, returning ids for the
//! manager to wire up to real PTY sessions. The TCA effect system / coalescing
//! event stream is replaced by direct return values.

use std::collections::HashMap;
use supacode_core::Worktree;
use uuid::Uuid;

use crate::layout_snapshot::{LayoutNode, SurfaceSnapshot, TabSnapshot, TerminalLayoutSnapshot};
use crate::split_tree::{InsertDirection, SplitTree};
use crate::tab_manager::{TerminalTabId, TerminalTabManager};

/// Result of closing one surface.
#[derive(Clone, Debug, PartialEq)]
pub enum CloseSurfaceOutcome {
    /// The surface was removed; `focus` is the surface that now holds focus in
    /// the tab (if any).
    Removed { focus: Option<Uuid> },
    /// The surface was the last in its tab, so the tab was closed too.
    ClosedTab { surfaces: Vec<Uuid> },
    /// The tab or surface was not found.
    NotFound,
}

/// The per-worktree terminal state.
pub struct WorktreeTerminalState {
    pub worktree: Worktree,
    pub tabs: TerminalTabManager,
    trees: HashMap<TerminalTabId, SplitTree>,
    focused_surface_by_tab: HashMap<TerminalTabId, Uuid>,
    surface_cwd: HashMap<Uuid, String>,
    /// Sticky guard mirroring `hasAttemptedInitialTab` (never reset).
    has_attempted_initial_tab: bool,
}

impl WorktreeTerminalState {
    pub fn new(worktree: Worktree) -> Self {
        Self {
            worktree,
            tabs: TerminalTabManager::new(),
            trees: HashMap::new(),
            focused_surface_by_tab: HashMap::new(),
            surface_cwd: HashMap::new(),
            has_attempted_initial_tab: false,
        }
    }

    pub fn has_attempted_initial_tab(&self) -> bool {
        self.has_attempted_initial_tab
    }

    /// Default tab title `"<worktree.name> <nextTabIndex()>"`.
    fn default_tab_title(&self) -> String {
        format!("{} {}", self.worktree.name, self.next_tab_index())
    }

    /// Scan existing tab titles with the worktree-name prefix, parse the numeric
    /// suffix, and return max+1 (default 1). Mirrors `nextTabIndex()`.
    pub fn next_tab_index(&self) -> usize {
        let prefix = format!("{} ", self.worktree.name);
        let mut max = 0usize;
        for tab in &self.tabs.tabs {
            if let Some(rest) = tab.title.strip_prefix(&prefix) {
                if let Ok(n) = rest.trim().parse::<usize>() {
                    max = max.max(n);
                }
            }
        }
        max + 1
    }

    /// Create a tab with the default title and a single fresh surface. Returns
    /// `(tab id, surface id)`.
    pub fn create_tab(&mut self) -> (TerminalTabId, Uuid) {
        let title = self.default_tab_title();
        self.create_tab_titled(title, None)
    }

    /// Create a tab with an explicit title (and optional reused tab id).
    pub fn create_tab_titled(
        &mut self,
        title: impl Into<String>,
        id: Option<TerminalTabId>,
    ) -> (TerminalTabId, Uuid) {
        self.has_attempted_initial_tab = true;
        let tab_id = self
            .tabs
            .create_tab(title, None, false, None, false, id);
        let surface_id = Uuid::new_v4();
        self.trees.insert(tab_id, SplitTree::new(surface_id));
        self.focused_surface_by_tab.insert(tab_id, surface_id);
        self.surface_cwd.insert(
            surface_id,
            self.worktree.working_directory().to_string(),
        );
        (tab_id, surface_id)
    }

    /// Split the `anchor` surface in `tab` toward `direction`, returning the new
    /// surface id (now focused). `None` if the tab/anchor is missing.
    pub fn split(
        &mut self,
        tab: TerminalTabId,
        anchor: Uuid,
        direction: InsertDirection,
    ) -> Option<Uuid> {
        if !self
            .trees
            .get(&tab)
            .is_some_and(|tree| tree.contains(anchor))
        {
            return None;
        }
        let new_id = Uuid::new_v4();
        let cwd = self
            .surface_cwd
            .get(&anchor)
            .cloned()
            .unwrap_or_else(|| self.worktree.working_directory().to_string());
        let tree = self.trees.get_mut(&tab)?;
        if tree.insert(anchor, direction, new_id) {
            self.surface_cwd.insert(new_id, cwd);
            self.focused_surface_by_tab.insert(tab, new_id);
            Some(new_id)
        } else {
            None
        }
    }

    /// Close one surface, collapsing its split. If it was the last surface, the
    /// tab is closed too.
    pub fn close_surface(&mut self, tab: TerminalTabId, surface: Uuid) -> CloseSurfaceOutcome {
        let next_focus;
        let now_empty;
        {
            let Some(tree) = self.trees.get_mut(&tab) else {
                return CloseSurfaceOutcome::NotFound;
            };
            if !tree.contains(surface) {
                return CloseSurfaceOutcome::NotFound;
            }
            next_focus = tree.focus_after_closing(surface);
            tree.close(surface);
            now_empty = tree.is_empty();
        }
        self.surface_cwd.remove(&surface);

        if now_empty {
            self.trees.remove(&tab);
            self.focused_surface_by_tab.remove(&tab);
            self.tabs.close_tab(tab);
            return CloseSurfaceOutcome::ClosedTab {
                surfaces: vec![surface],
            };
        }

        // Maintain the invariant: a non-empty tab always has a live focused
        // surface.
        if self.focused_surface_by_tab.get(&tab).copied() == Some(surface) {
            let fallback = next_focus.or_else(|| {
                self.trees
                    .get(&tab)
                    .and_then(|tree| tree.leaves().first().copied())
            });
            match fallback {
                Some(focus) => {
                    self.focused_surface_by_tab.insert(tab, focus);
                }
                None => {
                    self.focused_surface_by_tab.remove(&tab);
                }
            }
        }
        CloseSurfaceOutcome::Removed {
            focus: self.focused_surface_by_tab.get(&tab).copied(),
        }
    }

    /// Close a whole tab, returning the surfaces it held (so the caller can kill
    /// their PTYs).
    pub fn close_tab(&mut self, tab: TerminalTabId) -> Vec<Uuid> {
        let surfaces = self
            .trees
            .get(&tab)
            .map(|tree| tree.leaves())
            .unwrap_or_default();
        self.trees.remove(&tab);
        self.focused_surface_by_tab.remove(&tab);
        for surface in &surfaces {
            self.surface_cwd.remove(surface);
        }
        self.tabs.close_tab(tab);
        surfaces
    }

    /// Close every tab and surface (prune / quit). Returns all drained surfaces.
    pub fn close_all_surfaces(&mut self) -> Vec<Uuid> {
        let mut all = Vec::new();
        for tree in self.trees.values() {
            all.extend(tree.leaves());
        }
        self.trees.clear();
        self.focused_surface_by_tab.clear();
        self.surface_cwd.clear();
        self.tabs.close_all();
        all
    }

    pub fn tab_ids(&self) -> Vec<TerminalTabId> {
        self.tabs.tabs.iter().map(|t| t.id).collect()
    }

    pub fn tree(&self, tab: TerminalTabId) -> Option<&SplitTree> {
        self.trees.get(&tab)
    }

    pub fn tab_surface_ids(&self, tab: TerminalTabId) -> Vec<Uuid> {
        self.trees
            .get(&tab)
            .map(|tree| tree.leaves())
            .unwrap_or_default()
    }

    pub fn focused_surface(&self, tab: TerminalTabId) -> Option<Uuid> {
        self.focused_surface_by_tab.get(&tab).copied()
    }

    /// Record the active pane (also marks it focused).
    pub fn set_focused_surface(&mut self, tab: TerminalTabId, surface: Uuid) {
        if self.trees.get(&tab).is_some_and(|t| t.contains(surface)) {
            self.focused_surface_by_tab.insert(tab, surface);
        }
    }

    /// Toggle/clear zoom for a tab.
    pub fn set_zoom(&mut self, tab: TerminalTabId, surface: Option<Uuid>) {
        if let Some(tree) = self.trees.get_mut(&tab) {
            tree.set_zoomed(surface);
        }
    }

    /// Record a surface's OSC-7 working directory (captured into the snapshot).
    pub fn record_cwd(&mut self, surface: Uuid, cwd: impl Into<String>) {
        self.surface_cwd.insert(surface, cwd.into());
    }

    // ---- persistence ----

    /// Capture the current layout for `layouts.json`.
    pub fn snapshot(&self) -> TerminalLayoutSnapshot {
        let mut tab_snapshots = Vec::with_capacity(self.tabs.tabs.len());
        for item in &self.tabs.tabs {
            let tree = self.trees.get(&item.id);
            let layout = tree
                .and_then(|t| t.to_layout(&self.surface_cwd))
                .unwrap_or_else(|| LayoutNode::leaf(SurfaceSnapshot::default()));
            let leaves = tree.map(|t| t.leaves()).unwrap_or_default();
            let focused_leaf_index = self
                .focused_surface_by_tab
                .get(&item.id)
                .and_then(|focused| leaves.iter().position(|l| l == focused))
                .unwrap_or(0) as i64;
            tab_snapshots.push(TabSnapshot {
                id: Some(item.id.uuid()),
                title: item.title.clone(),
                custom_title: item.custom_title.clone(),
                icon: item.icon.clone(),
                tint_color: item.tint_color.clone(),
                layout,
                focused_leaf_index,
            });
        }
        TerminalLayoutSnapshot {
            tabs: tab_snapshots,
            selected_tab_index: self.tabs.selected_index().unwrap_or(0) as i64,
        }
    }

    /// Rebuild the state from a persisted snapshot, reusing persisted tab and
    /// surface ids and clamping indices into range.
    pub fn restore_from_snapshot(&mut self, snapshot: &TerminalLayoutSnapshot) {
        self.trees.clear();
        self.focused_surface_by_tab.clear();
        self.surface_cwd.clear();
        self.tabs = TerminalTabManager::new();
        self.has_attempted_initial_tab = true;

        for tab_snapshot in &snapshot.tabs {
            let reused_id = tab_snapshot.id.map(TerminalTabId::from_uuid);
            // create_tab selects the new tab, so subsequent inserts append in
            // order, preserving the persisted tab order.
            let tab_id = self.tabs.create_tab(
                tab_snapshot.title.clone(),
                tab_snapshot.icon.clone(),
                false,
                tab_snapshot.tint_color.clone(),
                false,
                reused_id,
            );
            if let Some(custom) = &tab_snapshot.custom_title {
                self.tabs.set_custom_title(tab_id, custom.clone());
            }

            let mut cwds = HashMap::new();
            let tree = SplitTree::from_layout(&tab_snapshot.layout, &mut cwds);
            let leaves = tree.leaves();
            if !leaves.is_empty() {
                let max = (leaves.len() - 1) as i64;
                let idx = tab_snapshot.focused_leaf_index.clamp(0, max) as usize;
                if let Some(focused) = leaves.get(idx) {
                    self.focused_surface_by_tab.insert(tab_id, *focused);
                }
            }
            for (surface, cwd) in cwds {
                self.surface_cwd.insert(surface, cwd);
            }
            self.trees.insert(tab_id, tree);
        }

        if !self.tabs.tabs.is_empty() {
            let max = (self.tabs.tabs.len() - 1) as i64;
            let idx = snapshot.selected_tab_index.clamp(0, max) as usize;
            if let Some(item) = self.tabs.tabs.get(idx) {
                let id = item.id;
                self.tabs.select_tab(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use supacode_core::{RepositoryKind, WorktreeLocation};

    fn worktree() -> Worktree {
        Worktree::new(
            WorktreeLocation::local("/work/proj/feature", "/work/proj"),
            RepositoryKind::Git,
            "feature",
        )
    }

    #[test]
    fn create_tab_titles_increment() {
        let mut state = WorktreeTerminalState::new(worktree());
        let (t1, s1) = state.create_tab();
        let (_t2, _s2) = state.create_tab();
        assert_eq!(state.tabs.tab(t1).unwrap().title, "feature 1");
        assert_eq!(state.tabs.tabs[1].title, "feature 2");
        assert_eq!(state.focused_surface(t1), Some(s1));
        assert_eq!(state.tab_surface_ids(t1), vec![s1]);
    }

    #[test]
    fn split_focuses_new_surface() {
        let mut state = WorktreeTerminalState::new(worktree());
        let (tab, anchor) = state.create_tab();
        let new = state.split(tab, anchor, InsertDirection::Right).unwrap();
        assert_eq!(state.tab_surface_ids(tab), vec![anchor, new]);
        assert_eq!(state.focused_surface(tab), Some(new));
        // Split on a stranger surface is rejected.
        assert!(state.split(tab, Uuid::new_v4(), InsertDirection::Down).is_none());
    }

    #[test]
    fn close_focused_surface_transfers_focus() {
        let mut state = WorktreeTerminalState::new(worktree());
        let (tab, anchor) = state.create_tab();
        let new = state.split(tab, anchor, InsertDirection::Right).unwrap();
        assert_eq!(state.focused_surface(tab), Some(new));
        let outcome = state.close_surface(tab, new);
        assert_eq!(outcome, CloseSurfaceOutcome::Removed { focus: Some(anchor) });
        assert_eq!(state.tab_surface_ids(tab), vec![anchor]);
    }

    #[test]
    fn closing_last_surface_closes_tab() {
        let mut state = WorktreeTerminalState::new(worktree());
        let (tab, anchor) = state.create_tab();
        let outcome = state.close_surface(tab, anchor);
        assert_eq!(
            outcome,
            CloseSurfaceOutcome::ClosedTab {
                surfaces: vec![anchor]
            }
        );
        assert!(state.tree(tab).is_none());
        assert!(state.tabs.is_empty());
    }

    #[test]
    fn snapshot_restore_round_trip() {
        let mut state = WorktreeTerminalState::new(worktree());
        let (tab1, anchor1) = state.create_tab();
        let s2 = state.split(tab1, anchor1, InsertDirection::Down).unwrap();
        state.record_cwd(anchor1, "/work/proj/feature/sub");
        let (_tab2, _anchor2) = state.create_tab();
        state.set_focused_surface(tab1, s2);
        state.tabs.select_tab(tab1);

        let snapshot = state.snapshot();
        assert_eq!(snapshot.tabs.len(), 2);

        let mut restored = WorktreeTerminalState::new(worktree());
        restored.restore_from_snapshot(&snapshot);

        // Same tab count, same titles, same tree shapes, same selection.
        assert_eq!(restored.tabs.tabs.len(), 2);
        assert_eq!(restored.tabs.tabs[0].title, state.tabs.tabs[0].title);
        let restored_tab1 = restored.tabs.tabs[0].id;
        assert_eq!(
            restored.tab_surface_ids(restored_tab1),
            state.tab_surface_ids(tab1)
        );
        // Reused persisted tab id.
        assert_eq!(restored_tab1.uuid(), tab1.uuid());
        // Focus restored to the same leaf (the down split's new surface).
        assert_eq!(restored.focused_surface(restored_tab1), Some(s2));
        assert_eq!(restored.tabs.selected_tab_id(), Some(restored_tab1));
    }

    #[test]
    fn close_all_drains_everything() {
        let mut state = WorktreeTerminalState::new(worktree());
        let (tab, anchor) = state.create_tab();
        state.split(tab, anchor, InsertDirection::Right);
        let drained = state.close_all_surfaces();
        assert_eq!(drained.len(), 2);
        assert!(state.tabs.is_empty());
        assert!(state.tab_ids().is_empty());
    }
}
