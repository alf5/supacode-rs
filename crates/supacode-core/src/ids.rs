//! Branded string identifiers ported from `Domain/RepositoryIdentity.swift`.
//!
//! `RepositoryId` and `WorktreeId` are thin newtypes over the persisted string
//! id so a repository id can never be passed where a worktree id (or a bare
//! path) is expected. Both serialize transparently as a single JSON string, so
//! `sidebar.json` and friends keep the same on-disk shape as the original app.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! branded_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(raw: impl Into<String>) -> Self {
                Self(raw.into())
            }

            pub fn raw_value(&self) -> &str {
                &self.0
            }

            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($name), self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }
    };
}

branded_id!(
    RepositoryId,
    "Branded identifier for a [`crate::Repository`]. Encodes as a single string."
);
branded_id!(
    WorktreeId,
    "Branded identifier for a [`crate::Worktree`] (and the sidebar row keyed off it)."
);
