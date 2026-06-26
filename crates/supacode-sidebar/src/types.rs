//! Persisted sidebar state types (`~/.supacode/sidebar.json`), ported from
//! `Features/Repositories/BusinessLogic/SidebarState.swift`.
//!
//! Note: this Linux port uses RFC3339 timestamps (not the Swift Apple-reference
//! epoch) — it is not byte-compatible with the macOS app's file, by design.

use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use supacode_core::{RepositoryColor, RepositoryId, SidebarBucket, WorktreeId};

/// Root object of `sidebar.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarState {
    /// `0` = not migrated / migrator failed; the boot migrator writes `1`.
    #[serde(default)]
    pub schema_version: i32,
    /// Ordered map; section insertion order = sidebar repo order.
    #[serde(default)]
    pub sections: IndexMap<RepositoryId, Section>,
    /// Last focused worktree, for restore-on-launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_worktree_id: Option<WorktreeId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub buckets: IndexMap<SidebarBucket, Bucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<RepositoryColor>,
}

impl Section {
    /// The bucket, creating an empty one if absent.
    pub fn bucket_mut(&mut self, bucket: SidebarBucket) -> &mut Bucket {
        self.buckets.entry(bucket).or_default()
    }

    pub fn bucket(&self, bucket: SidebarBucket) -> Option<&Bucket> {
        self.buckets.get(&bucket)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bucket {
    /// Insertion order = row order within the bucket.
    #[serde(default)]
    pub items: IndexMap<WorktreeId, Item>,
    /// Path-component prefixes whose nested children are collapsed.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub collapsed_branch_prefixes: HashSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// Non-nil iff currently in the `archived` bucket. Reliable "is archived?".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    /// Per-row name override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<RepositoryColor>,
}

/// In-memory fan-out of an archived worktree (not persisted).
#[derive(Clone, Debug, PartialEq)]
pub struct ArchivedWorktreeRef {
    pub repository_id: RepositoryId,
    pub worktree_id: WorktreeId,
    pub archived_at: Option<DateTime<Utc>>,
}
