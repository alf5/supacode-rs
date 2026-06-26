//! `SidebarState` mutation primitives, ported from `SidebarState.swift` (§3.5).
//! All are O(repo) lookups + O(1)/O(bucket) bucket ops, with the "exactly one
//! bucket" invariant enforced by `remove_anywhere`.

use crate::types::{ArchivedWorktreeRef, Item, SidebarState};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use supacode_core::{RepositoryColor, RepositoryId, SidebarBucket, WorktreeId};

impl SidebarState {
    fn section_mut(&mut self, repo: &RepositoryId) -> &mut crate::types::Section {
        self.sections.entry(repo.clone()).or_default()
    }

    /// The bucket a worktree currently lives in for a repo, if any (O(3) scan).
    pub fn current_bucket(&self, repo: &RepositoryId, worktree: &WorktreeId) -> Option<SidebarBucket> {
        let section = self.sections.get(repo)?;
        SidebarBucket::ALL
            .into_iter()
            .find(|b| section.bucket(*b).is_some_and(|bk| bk.items.contains_key(worktree)))
    }

    /// Insert (or move) `item` into `bucket` at `position` (clamped; appended when `None`).
    pub fn insert(
        &mut self,
        repo: &RepositoryId,
        worktree: &WorktreeId,
        bucket: SidebarBucket,
        item: Item,
        position: Option<usize>,
    ) {
        let section = self.section_mut(repo);
        let bk = section.bucket_mut(bucket);
        bk.items.shift_remove(worktree);
        let pos = position.unwrap_or(bk.items.len()).min(bk.items.len());
        bk.items.shift_insert(pos, worktree.clone(), item);
    }

    /// Remove a worktree from a specific bucket, returning its carried `Item`.
    pub fn remove(
        &mut self,
        repo: &RepositoryId,
        worktree: &WorktreeId,
        from: SidebarBucket,
    ) -> Option<Item> {
        let section = self.sections.get_mut(repo)?;
        section.buckets.get_mut(&from)?.items.shift_remove(worktree)
    }

    /// Purge a worktree from *all* buckets (enforcing the one-bucket invariant
    /// against corrupt double-bucket states); return the carried `Item` chosen
    /// in `preferring` order.
    pub fn remove_anywhere(
        &mut self,
        repo: &RepositoryId,
        worktree: &WorktreeId,
        preferring: &[SidebarBucket],
    ) -> Option<Item> {
        let section = self.sections.get_mut(repo)?;
        let mut found: HashMap<SidebarBucket, Item> = HashMap::new();
        for b in SidebarBucket::ALL {
            if let Some(bucket) = section.buckets.get_mut(&b) {
                if let Some(item) = bucket.items.shift_remove(worktree) {
                    found.insert(b, item);
                }
            }
        }
        for b in preferring {
            if let Some(item) = found.remove(b) {
                return Some(item);
            }
        }
        found.into_values().next()
    }

    /// Move a worktree from `from` to `to`. No-op if it isn't in `from`. Clears
    /// `archived_at` when `to != archived`.
    pub fn move_to(
        &mut self,
        repo: &RepositoryId,
        worktree: &WorktreeId,
        from: SidebarBucket,
        to: SidebarBucket,
        position: Option<usize>,
    ) {
        let Some(mut item) = self.remove(repo, worktree, from) else {
            return;
        };
        if to != SidebarBucket::Archived {
            item.archived_at = None;
        }
        self.insert(repo, worktree, to, item, position);
    }

    /// Archive a worktree (carry its source `Item`, stamp `archived_at`, append
    /// to `.archived`). Seeds a default item if the source bucket lacks one.
    pub fn archive(
        &mut self,
        repo: &RepositoryId,
        worktree: &WorktreeId,
        from: SidebarBucket,
        at: DateTime<Utc>,
    ) {
        let mut item = self
            .remove(repo, worktree, from)
            .or_else(|| self.remove_anywhere(repo, worktree, &SidebarBucket::ALL))
            .unwrap_or_default();
        item.archived_at = Some(at);
        self.insert(repo, worktree, SidebarBucket::Archived, item, None);
    }

    /// Unarchive = move `.archived` → `.unpinned` at the top.
    pub fn unarchive(&mut self, repo: &RepositoryId, worktree: &WorktreeId) {
        self.move_to(
            repo,
            worktree,
            SidebarBucket::Archived,
            SidebarBucket::Unpinned,
            Some(0),
        );
    }

    /// Pin a worktree to the top of `.pinned`.
    pub fn pin(&mut self, repo: &RepositoryId, worktree: &WorktreeId) {
        let mut item = self
            .remove_anywhere(
                repo,
                worktree,
                &[SidebarBucket::Unpinned, SidebarBucket::Pinned, SidebarBucket::Archived],
            )
            .unwrap_or_default();
        item.archived_at = None;
        self.insert(repo, worktree, SidebarBucket::Pinned, item, Some(0));
    }

    /// Unpin a worktree to the top of `.unpinned`.
    pub fn unpin(&mut self, repo: &RepositoryId, worktree: &WorktreeId) {
        let item = self
            .remove_anywhere(
                repo,
                worktree,
                &[SidebarBucket::Pinned, SidebarBucket::Unpinned, SidebarBucket::Archived],
            )
            .unwrap_or_default();
        self.insert(repo, worktree, SidebarBucket::Unpinned, item, Some(0));
    }

    /// Seed a freshly-discovered worktree into `.unpinned` if it isn't curated
    /// anywhere yet.
    pub fn seed_unpinned(&mut self, repo: &RepositoryId, worktree: &WorktreeId) {
        if self.current_bucket(repo, worktree).is_none() {
            self.insert(repo, worktree, SidebarBucket::Unpinned, Item::default(), None);
        }
    }

    /// Reorder a bucket so the ids listed in `ordered` come first in that order;
    /// any ids present in the bucket but not listed keep their relative tail order.
    pub fn reorder(&mut self, repo: &RepositoryId, bucket: SidebarBucket, ordered: &[WorktreeId]) {
        let Some(section) = self.sections.get_mut(repo) else {
            return;
        };
        let Some(bk) = section.buckets.get_mut(&bucket) else {
            return;
        };
        let mut new_items: indexmap::IndexMap<WorktreeId, Item> = indexmap::IndexMap::new();
        for id in ordered {
            if let Some(item) = bk.items.shift_remove(id) {
                new_items.insert(id.clone(), item);
            }
        }
        // Append remaining (unlisted) ids in their existing order.
        for (id, item) in bk.items.drain(..) {
            new_items.insert(id, item);
        }
        bk.items = new_items;
    }

    /// Fill only the *missing* customization fields (re-seed never clobbers).
    pub fn merge_customization(
        &mut self,
        repo: &RepositoryId,
        worktree: &WorktreeId,
        title: Option<String>,
        color: Option<RepositoryColor>,
    ) {
        if let Some(item) = self.item_mut(repo, worktree) {
            if item.title.is_none() {
                item.title = title;
            }
            if item.color.is_none() {
                item.color = color;
            }
        }
    }

    /// Overwrite customization (incoming always wins).
    pub fn set_customization(
        &mut self,
        repo: &RepositoryId,
        worktree: &WorktreeId,
        title: Option<String>,
        color: Option<RepositoryColor>,
    ) {
        if let Some(item) = self.item_mut(repo, worktree) {
            item.title = title;
            item.color = color;
        }
    }

    fn item_mut(&mut self, repo: &RepositoryId, worktree: &WorktreeId) -> Option<&mut Item> {
        let bucket = self.current_bucket(repo, worktree)?;
        self.sections
            .get_mut(repo)?
            .buckets
            .get_mut(&bucket)?
            .items
            .get_mut(worktree)
    }

    /// All archived worktrees across every repo, in section/bucket order.
    pub fn archived_worktrees(&self) -> Vec<ArchivedWorktreeRef> {
        let mut out = Vec::new();
        for (repo_id, section) in &self.sections {
            if let Some(bucket) = section.bucket(SidebarBucket::Archived) {
                for (worktree_id, item) in &bucket.items {
                    out.push(ArchivedWorktreeRef {
                        repository_id: repo_id.clone(),
                        worktree_id: worktree_id.clone(),
                        archived_at: item.archived_at,
                    });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> RepositoryId {
        RepositoryId::new("/r")
    }
    fn wt(s: &str) -> WorktreeId {
        WorktreeId::new(s)
    }

    #[test]
    fn pin_unpin_keeps_one_bucket() {
        let mut s = SidebarState::default();
        let r = repo();
        s.seed_unpinned(&r, &wt("a"));
        assert_eq!(s.current_bucket(&r, &wt("a")), Some(SidebarBucket::Unpinned));
        s.pin(&r, &wt("a"));
        assert_eq!(s.current_bucket(&r, &wt("a")), Some(SidebarBucket::Pinned));
        // Pinned bucket has it; unpinned does not.
        let section = s.sections.get(&r).unwrap();
        assert!(section.bucket(SidebarBucket::Pinned).unwrap().items.contains_key(&wt("a")));
        assert!(!section.bucket(SidebarBucket::Unpinned).unwrap().items.contains_key(&wt("a")));
        s.unpin(&r, &wt("a"));
        assert_eq!(s.current_bucket(&r, &wt("a")), Some(SidebarBucket::Unpinned));
    }

    #[test]
    fn archive_unarchive_round_trip() {
        let mut s = SidebarState::default();
        let r = repo();
        s.seed_unpinned(&r, &wt("a"));
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap();
        s.archive(&r, &wt("a"), SidebarBucket::Unpinned, now);
        assert_eq!(s.current_bucket(&r, &wt("a")), Some(SidebarBucket::Archived));
        assert_eq!(s.archived_worktrees().len(), 1);
        assert_eq!(s.archived_worktrees()[0].archived_at, Some(now));
        s.unarchive(&r, &wt("a"));
        assert_eq!(s.current_bucket(&r, &wt("a")), Some(SidebarBucket::Unpinned));
        // archived_at cleared on leaving archived.
        let item = s.sections.get(&r).unwrap().bucket(SidebarBucket::Unpinned).unwrap().items.get(&wt("a")).unwrap();
        assert!(item.archived_at.is_none());
    }

    #[test]
    fn reorder_lists_first_then_tail() {
        let mut s = SidebarState::default();
        let r = repo();
        for id in ["a", "b", "c", "d"] {
            s.seed_unpinned(&r, &wt(id));
        }
        s.reorder(&r, SidebarBucket::Unpinned, &[wt("c"), wt("a")]);
        let order: Vec<String> = s
            .sections
            .get(&r)
            .unwrap()
            .bucket(SidebarBucket::Unpinned)
            .unwrap()
            .items
            .keys()
            .map(|k| k.raw_value().to_string())
            .collect();
        assert_eq!(order, vec!["c", "a", "b", "d"]);
    }

    #[test]
    fn customization_merge_vs_set() {
        let mut s = SidebarState::default();
        let r = repo();
        s.seed_unpinned(&r, &wt("a"));
        s.set_customization(&r, &wt("a"), Some("Title".into()), Some(RepositoryColor::Blue));
        // merge does not clobber an existing field.
        s.merge_customization(&r, &wt("a"), Some("Other".into()), Some(RepositoryColor::Red));
        let item = s.sections.get(&r).unwrap().bucket(SidebarBucket::Unpinned).unwrap().items.get(&wt("a")).unwrap();
        assert_eq!(item.title.as_deref(), Some("Title"));
        assert_eq!(item.color, Some(RepositoryColor::Blue));
        // set overwrites.
        s.set_customization(&r, &wt("a"), None, None);
        let item = s.sections.get(&r).unwrap().bucket(SidebarBucket::Unpinned).unwrap().items.get(&wt("a")).unwrap();
        assert!(item.title.is_none() && item.color.is_none());
    }
}
