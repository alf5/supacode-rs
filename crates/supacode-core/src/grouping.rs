//! Sidebar bucket identity + the render-order grouping projection, ported from
//! `Domain/SidebarGrouping.swift` and `SidebarState.BucketID`.
//!
//! `SidebarBucket` is a persistence contract: it is a JSON object key in
//! `sidebar.json` (`"pinned"`/`"unpinned"`/`"archived"`).

use crate::ids::{RepositoryId, WorktreeId};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarBucket {
    Pinned,
    Unpinned,
    Archived,
}

impl SidebarBucket {
    pub const ALL: [SidebarBucket; 3] = [
        SidebarBucket::Pinned,
        SidebarBucket::Unpinned,
        SidebarBucket::Archived,
    ];

    pub fn raw(self) -> &'static str {
        match self {
            SidebarBucket::Pinned => "pinned",
            SidebarBucket::Unpinned => "unpinned",
            SidebarBucket::Archived => "archived",
        }
    }
}

/// Per-repository bucketed worktree ids. Pre-seeds all three buckets so an empty
/// bucket is distinct from an absent one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketGrouping {
    pub pinned: Vec<WorktreeId>,
    pub unpinned: Vec<WorktreeId>,
    pub archived: Vec<WorktreeId>,
}

impl Default for BucketGrouping {
    fn default() -> Self {
        Self {
            pinned: Vec::new(),
            unpinned: Vec::new(),
            archived: Vec::new(),
        }
    }
}

impl BucketGrouping {
    pub fn items(&self, bucket: SidebarBucket) -> &[WorktreeId] {
        match bucket {
            SidebarBucket::Pinned => &self.pinned,
            SidebarBucket::Unpinned => &self.unpinned,
            SidebarBucket::Archived => &self.archived,
        }
    }

    pub fn items_mut(&mut self, bucket: SidebarBucket) -> &mut Vec<WorktreeId> {
        match bucket {
            SidebarBucket::Pinned => &mut self.pinned,
            SidebarBucket::Unpinned => &mut self.unpinned,
            SidebarBucket::Archived => &mut self.archived,
        }
    }
}

/// Render-order projection: per-repository bucketed worktree ids. Derived, never
/// mutated directly. Invariant: every id appears in the owning feature's item map.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebarGrouping {
    pub buckets_by_repository: IndexMap<RepositoryId, BucketGrouping>,
}

impl SidebarGrouping {
    pub fn empty() -> Self {
        Self::default()
    }
}
