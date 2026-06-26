//! Ordered tab list + selection, ported from
//! `Features/Terminal/Models/TerminalTabManager.swift`,
//! `TerminalTabItem.swift`, and `TerminalTabID.swift`.
//!
//! Pure in-memory model; no persistence. Mirrors the exact mutation semantics
//! the spec (§3.3) calls out: insert-after-selected, no-op-skipping title
//! updates, left-neighbour selection on close, and editing-id invalidation.

use supacode_core::RepositoryColor;
use uuid::Uuid;

/// In-memory newtype over a tab UUID (`TerminalTabID`). The persisted snapshot
/// stores the bare UUID, so this wrapper never reaches disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TerminalTabId(pub Uuid);

impl TerminalTabId {
    /// A fresh random id.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub fn uuid(&self) -> Uuid {
        self.0
    }
}

/// A single tab's presentation state.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalTabItem {
    pub id: TerminalTabId,
    /// Live shell title (OSC 0/2).
    pub title: String,
    /// User override; `display_title = custom_title ?? title`.
    pub custom_title: Option<String>,
    /// Tab icon name (resolved to a web glyph in the UI layer).
    pub icon: Option<String>,
    /// "Busy" shimmer marker.
    pub is_dirty: bool,
    /// Blocks title edits (used by blocking-script tabs).
    pub is_title_locked: bool,
    /// Tab dot tint.
    pub tint_color: Option<RepositoryColor>,
    /// Sticky marker for archive/delete/user-script tabs.
    pub is_blocking_script: bool,
    /// Flips true after a blocking script completes.
    pub is_blocking_script_completed: bool,
}

impl TerminalTabItem {
    pub fn new(id: TerminalTabId, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
            custom_title: None,
            icon: None,
            is_dirty: false,
            is_title_locked: false,
            tint_color: None,
            is_blocking_script: false,
            is_blocking_script_completed: false,
        }
    }

    /// The title shown to the user: the custom override if set, else the live title.
    pub fn display_title(&self) -> &str {
        self.custom_title.as_deref().unwrap_or(&self.title)
    }
}

/// Ordered tabs + selection + inline-rename tracking.
#[derive(Clone, Debug, Default)]
pub struct TerminalTabManager {
    pub tabs: Vec<TerminalTabItem>,
    selected_tab_id: Option<TerminalTabId>,
    editing_tab_id: Option<TerminalTabId>,
}

impl TerminalTabManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn selected_tab_id(&self) -> Option<TerminalTabId> {
        self.selected_tab_id
    }

    pub fn editing_tab_id(&self) -> Option<TerminalTabId> {
        self.editing_tab_id
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    fn index_of(&self, id: TerminalTabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Position of the currently selected tab.
    pub fn selected_index(&self) -> Option<usize> {
        self.selected_tab_id.and_then(|id| self.index_of(id))
    }

    pub fn tab(&self, id: TerminalTabId) -> Option<&TerminalTabItem> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Clear the editing id if its tab no longer exists (Swift `didSet` hook).
    fn sync_editing(&mut self) {
        if let Some(id) = self.editing_tab_id {
            if self.index_of(id).is_none() {
                self.editing_tab_id = None;
            }
        }
    }

    /// Create a tab and select it. If `id` is given but already exists, a fresh
    /// UUID is generated (never duplicate). Inserted right after the selected
    /// tab, or appended if there is no selection.
    pub fn create_tab(
        &mut self,
        title: impl Into<String>,
        icon: Option<String>,
        is_title_locked: bool,
        tint_color: Option<RepositoryColor>,
        is_blocking_script: bool,
        id: Option<TerminalTabId>,
    ) -> TerminalTabId {
        let id = match id {
            Some(existing) if self.index_of(existing).is_some() => TerminalTabId::new(),
            Some(requested) => requested,
            None => TerminalTabId::new(),
        };
        let item = TerminalTabItem {
            id,
            title: title.into(),
            custom_title: None,
            icon,
            is_dirty: false,
            is_title_locked,
            tint_color,
            is_blocking_script,
            is_blocking_script_completed: false,
        };
        let insert_at = match self.selected_index() {
            Some(i) => i + 1,
            None => self.tabs.len(),
        };
        self.tabs.insert(insert_at, item);
        self.selected_tab_id = Some(id);
        self.sync_editing();
        id
    }

    /// Select a tab; no-op if absent.
    pub fn select_tab(&mut self, id: TerminalTabId) {
        if self.index_of(id).is_some() {
            self.selected_tab_id = Some(id);
        }
    }

    /// Update the live title. Skipped if not found, locked, or unchanged.
    pub fn update_title(&mut self, id: TerminalTabId, title: impl Into<String>) {
        let title = title.into();
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            if tab.is_title_locked || tab.title == title {
                return;
            }
            tab.title = title;
        }
    }

    /// Set/clear the custom title. Skipped if locked; trimmed; empty clears it.
    pub fn set_custom_title(&mut self, id: TerminalTabId, title: impl Into<String>) {
        let trimmed = title.into().trim().to_string();
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            if tab.is_title_locked {
                return;
            }
            tab.custom_title = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
        }
    }

    /// Clear the tint + dirty flag and mark the blocking script completed
    /// (title/icon/lock survive).
    pub fn mark_blocking_script_completed(&mut self, id: TerminalTabId) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            tab.tint_color = None;
            tab.is_dirty = false;
            tab.is_blocking_script_completed = true;
        }
    }

    /// Set the dirty flag. Skipped on no-op.
    pub fn update_dirty(&mut self, id: TerminalTabId, is_dirty: bool) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            if tab.is_dirty != is_dirty {
                tab.is_dirty = is_dirty;
            }
        }
    }

    /// Reorder the tabs. Applies only if the id set is identical (no add/drop).
    pub fn reorder_tabs(&mut self, ordered_ids: &[TerminalTabId]) {
        if ordered_ids.len() != self.tabs.len() {
            return;
        }
        let mut current: Vec<TerminalTabId> = self.tabs.iter().map(|t| t.id).collect();
        current.sort_by_key(|id| id.0);
        let mut wanted = ordered_ids.to_vec();
        wanted.sort_by_key(|id| id.0);
        if current != wanted {
            return;
        }
        let mut reordered = Vec::with_capacity(self.tabs.len());
        for id in ordered_ids {
            if let Some(pos) = self.tabs.iter().position(|t| t.id == *id) {
                reordered.push(self.tabs.remove(pos));
            }
        }
        self.tabs = reordered;
    }

    /// Remove a tab; if it was selected, select the left neighbour (else the
    /// first tab, else nil).
    pub fn close_tab(&mut self, id: TerminalTabId) {
        let Some(idx) = self.index_of(id) else {
            return;
        };
        let was_selected = self.selected_tab_id == Some(id);
        self.tabs.remove(idx);
        if was_selected {
            self.selected_tab_id = if self.tabs.is_empty() {
                None
            } else {
                // idx-1 (left neighbour); if idx was 0, falls back to the new first.
                let new_idx = idx.saturating_sub(1);
                self.tabs.get(new_idx).map(|t| t.id)
            };
        }
        self.sync_editing();
    }

    /// Close every tab except `keeping`.
    pub fn close_others(&mut self, keeping: TerminalTabId) {
        if self.index_of(keeping).is_none() {
            return;
        }
        self.tabs.retain(|t| t.id == keeping);
        self.selected_tab_id = Some(keeping);
        self.sync_editing();
    }

    /// Close every tab to the right of `of`.
    pub fn close_to_right(&mut self, of: TerminalTabId) {
        let Some(idx) = self.index_of(of) else {
            return;
        };
        self.tabs.truncate(idx + 1);
        if self
            .selected_tab_id
            .and_then(|id| self.index_of(id))
            .is_none()
        {
            self.selected_tab_id = Some(of);
        }
        self.sync_editing();
    }

    /// Close all tabs.
    pub fn close_all(&mut self) {
        self.tabs.clear();
        self.selected_tab_id = None;
        self.editing_tab_id = None;
    }

    /// Begin inline rename; only if the tab exists and is not locked.
    pub fn begin_tab_rename(&mut self, id: TerminalTabId) {
        if let Some(tab) = self.tab(id) {
            if !tab.is_title_locked {
                self.editing_tab_id = Some(id);
            }
        }
    }

    pub fn end_tab_rename(&mut self) {
        self.editing_tab_id = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mgr_with(n: usize) -> (TerminalTabManager, Vec<TerminalTabId>) {
        let mut m = TerminalTabManager::new();
        let mut ids = Vec::new();
        for i in 0..n {
            // create_tab inserts after selected, so sequential creation appends.
            ids.push(m.create_tab(format!("t{i}"), None, false, None, false, None));
        }
        (m, ids)
    }

    #[test]
    fn create_inserts_after_selected_and_selects() {
        let (mut m, ids) = mgr_with(3);
        assert_eq!(m.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), ids);
        assert_eq!(m.selected_tab_id(), Some(ids[2]));
        // Select the first tab, then create — new tab lands at index 1.
        m.select_tab(ids[0]);
        let new = m.create_tab("mid", None, false, None, false, None);
        assert_eq!(m.tabs[1].id, new);
        assert_eq!(m.selected_tab_id(), Some(new));
    }

    #[test]
    fn duplicate_requested_id_is_regenerated() {
        let (mut m, ids) = mgr_with(1);
        let new = m.create_tab("dup", None, false, None, false, Some(ids[0]));
        assert_ne!(new, ids[0]);
        assert_eq!(m.tabs.len(), 2);
    }

    #[test]
    fn update_title_skips_locked_and_noop() {
        let mut m = TerminalTabManager::new();
        let id = m.create_tab("orig", None, true, None, false, None); // locked
        m.update_title(id, "changed");
        assert_eq!(m.tab(id).unwrap().title, "orig");

        let id2 = m.create_tab("a", None, false, None, false, None);
        m.update_title(id2, "b");
        assert_eq!(m.tab(id2).unwrap().title, "b");
    }

    #[test]
    fn custom_title_trims_and_empty_clears() {
        let mut m = TerminalTabManager::new();
        let id = m.create_tab("t", None, false, None, false, None);
        m.set_custom_title(id, "  Build  ");
        assert_eq!(m.tab(id).unwrap().display_title(), "Build");
        m.set_custom_title(id, "   ");
        assert_eq!(m.tab(id).unwrap().custom_title, None);
        assert_eq!(m.tab(id).unwrap().display_title(), "t");
    }

    #[test]
    fn close_selected_picks_left_neighbour() {
        let (mut m, ids) = mgr_with(3);
        m.select_tab(ids[1]);
        m.close_tab(ids[1]);
        // left neighbour of index 1 is index 0.
        assert_eq!(m.selected_tab_id(), Some(ids[0]));
        // Closing the first selected falls back to the new first.
        m.select_tab(ids[0]);
        m.close_tab(ids[0]);
        assert_eq!(m.selected_tab_id(), Some(ids[2]));
    }

    #[test]
    fn mark_blocking_completed_clears_tint_keeps_title() {
        let mut m = TerminalTabManager::new();
        let id = m.create_tab("script", None, true, Some(RepositoryColor::Orange), true, None);
        m.update_dirty(id, true);
        m.mark_blocking_script_completed(id);
        let tab = m.tab(id).unwrap();
        assert!(tab.is_blocking_script_completed);
        assert_eq!(tab.tint_color, None);
        assert!(!tab.is_dirty);
        assert_eq!(tab.title, "script");
        assert!(tab.is_title_locked);
    }

    #[test]
    fn reorder_only_with_identical_id_set() {
        let (mut m, ids) = mgr_with(3);
        let reordered = vec![ids[2], ids[0], ids[1]];
        m.reorder_tabs(&reordered);
        assert_eq!(m.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), reordered);
        // A set with a stranger id is rejected.
        let bad = vec![ids[2], ids[0], TerminalTabId::new()];
        m.reorder_tabs(&bad);
        assert_eq!(m.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), reordered);
    }

    #[test]
    fn editing_id_cleared_when_tab_removed() {
        let (mut m, ids) = mgr_with(2);
        m.begin_tab_rename(ids[0]);
        assert_eq!(m.editing_tab_id(), Some(ids[0]));
        m.close_tab(ids[0]);
        assert_eq!(m.editing_tab_id(), None);
    }

    #[test]
    fn begin_rename_blocked_when_locked() {
        let mut m = TerminalTabManager::new();
        let id = m.create_tab("s", None, true, None, false, None);
        m.begin_tab_rename(id);
        assert_eq!(m.editing_tab_id(), None);
    }
}
