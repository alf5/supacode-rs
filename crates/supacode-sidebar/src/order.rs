//! Reconcile the curated sidebar against the live repository roster, and project
//! the curated order for rendering. A simplified, pragmatic port of the seed
//! invariant (spec §3.2 step 4) + ordered-rows projection (§3.3).

use crate::types::{Item, SidebarState};
use std::collections::HashSet;
use supacode_core::{Repository, SidebarBucket, WorktreeId};

/// The main (primary) worktree id for a repo: the one whose working directory
/// is the repository root. `None` if no such worktree (shouldn't happen for git).
pub fn main_worktree_id(repo: &Repository) -> Option<WorktreeId> {
    repo.worktrees
        .iter()
        .find(|w| w.working_directory() == repo.root_path())
        .map(|w| w.id.clone())
}

/// Bring the curated buckets in line with the live worktree set:
/// - drop `pinned`/`unpinned` ids that are no longer live (or are the main wt);
/// - seed every live non-main worktree that isn't curated anywhere into `unpinned`;
/// - `archived` is never pruned here (archived rows persist).
pub fn reconcile(state: &mut SidebarState, repositories: &[Repository]) {
    for repo in repositories {
        let main = main_worktree_id(repo);
        let live: HashSet<WorktreeId> = repo.worktrees.iter().map(|w| w.id.clone()).collect();

        let section = state.sections.entry(repo.id.clone()).or_default();
        for bucket in [SidebarBucket::Pinned, SidebarBucket::Unpinned] {
            if let Some(bk) = section.buckets.get_mut(&bucket) {
                bk.items.retain(|id, _| live.contains(id) && Some(id) != main.as_ref());
            }
        }

        // Seed live non-main worktrees that aren't curated yet.
        for w in &repo.worktrees {
            if Some(&w.id) == main.as_ref() {
                continue;
            }
            if state.current_bucket(&repo.id, &w.id).is_none() {
                state.seed_unpinned(&repo.id, &w.id);
            }
        }
    }
}

/// A projected sidebar row in render order.
#[derive(Clone, Debug, PartialEq)]
pub struct OrderedRow {
    pub worktree_id: WorktreeId,
    /// `None` for the main worktree (which lives outside the curated buckets).
    pub bucket: Option<SidebarBucket>,
    pub item: Item,
}

impl OrderedRow {
    pub fn is_pinned(&self) -> bool {
        self.bucket == Some(SidebarBucket::Pinned)
    }
    pub fn is_archived(&self) -> bool {
        self.bucket == Some(SidebarBucket::Archived)
    }
    pub fn is_main(&self) -> bool {
        self.bucket.is_none()
    }
}

/// Project a repo's curated rows in render order: main, then pinned, unpinned,
/// archived (each in its bucket's insertion order). Only includes ids that are
/// live in `repo`.
pub fn ordered_rows(state: &SidebarState, repo: &Repository) -> Vec<OrderedRow> {
    let main = main_worktree_id(repo);
    let live: HashSet<&WorktreeId> = repo.worktrees.iter().map(|w| &w.id).collect();
    let mut rows = Vec::new();

    if let Some(main_id) = &main {
        rows.push(OrderedRow {
            worktree_id: main_id.clone(),
            bucket: None,
            item: Item::default(),
        });
    }

    if let Some(section) = state.sections.get(&repo.id) {
        for bucket in [SidebarBucket::Pinned, SidebarBucket::Unpinned, SidebarBucket::Archived] {
            if let Some(bk) = section.bucket(bucket) {
                for (id, item) in &bk.items {
                    if live.contains(id) && Some(id) != main.as_ref() {
                        rows.push(OrderedRow {
                            worktree_id: id.clone(),
                            bucket: Some(bucket),
                            item: item.clone(),
                        });
                    }
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use supacode_core::{RepositoryKind, RepositoryLocation, Worktree, WorktreeLocation};

    fn repo_with(worktrees: Vec<&str>) -> Repository {
        let root = "/repo";
        let wts: Vec<Worktree> = worktrees
            .into_iter()
            .map(|wd| {
                Worktree::new(
                    WorktreeLocation::local(wd, root),
                    RepositoryKind::Git,
                    wd.rsplit('/').next().unwrap_or(wd),
                )
            })
            .collect();
        Repository::new(RepositoryLocation::local(root), RepositoryKind::Git, "repo", wts)
    }

    #[test]
    fn seeds_and_orders() {
        // main worktree working dir == repo root.
        let repo = repo_with(vec!["/repo", "/repo/wt-a", "/repo/wt-b"]);
        let mut state = SidebarState::default();
        reconcile(&mut state, std::slice::from_ref(&repo));

        let rows = ordered_rows(&state, &repo);
        // main first, then the two seeded unpinned worktrees.
        assert_eq!(rows.len(), 3);
        assert!(rows[0].is_main());
        assert_eq!(rows[0].worktree_id, WorktreeId::new("/repo"));
        assert!(rows[1].bucket == Some(SidebarBucket::Unpinned));
    }

    #[test]
    fn reconcile_prunes_dead_ids() {
        let repo = repo_with(vec!["/repo", "/repo/wt-a"]);
        let mut state = SidebarState::default();
        // Curate a worktree that no longer exists.
        state.seed_unpinned(&repo.id, &WorktreeId::new("/repo/ghost"));
        reconcile(&mut state, std::slice::from_ref(&repo));
        assert_eq!(state.current_bucket(&repo.id, &WorktreeId::new("/repo/ghost")), None);
        assert_eq!(state.current_bucket(&repo.id, &WorktreeId::new("/repo/wt-a")), Some(SidebarBucket::Unpinned));
    }
}
