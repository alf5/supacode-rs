//! Repository / worktree *locations* and the `RepositoryKind` classification,
//! ported from `Domain/RepositoryIdentity.swift`.
//!
//! A location is the single source of truth for the local-vs-remote distinction.
//! A local location carries a real filesystem path; a remote one carries its
//! [`RemoteHost`] plus an absolute path string. Branded ids derive from the
//! location, never the other way around.

use crate::ids::{RepositoryId, WorktreeId};
use crate::remote::RemoteHost;
use serde::{Deserialize, Serialize};

/// Whether a repository (and its worktrees) is a real git repo or a plain
/// directory tracked as a folder. Replaces a standalone `is_git_repository`
/// bool so git-vs-folder is one explicit value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepositoryKind {
    Git,
    Folder,
}

impl RepositoryKind {
    pub fn is_git(self) -> bool {
        matches!(self, RepositoryKind::Git)
    }
    pub fn is_folder(self) -> bool {
        matches!(self, RepositoryKind::Folder)
    }
}

/// Where a repository physically lives.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RepositoryLocation {
    Local { path: String },
    Remote { host: RemoteHost, path: String },
}

impl RepositoryLocation {
    pub fn local(path: impl Into<String>) -> Self {
        RepositoryLocation::Local { path: path.into() }
    }

    pub fn remote(host: RemoteHost, path: impl Into<String>) -> Self {
        RepositoryLocation::Remote {
            host,
            path: Self::normalized_remote_path(&path.into()),
        }
    }

    pub fn host(&self) -> Option<&RemoteHost> {
        match self {
            RepositoryLocation::Local { .. } => None,
            RepositoryLocation::Remote { host, .. } => Some(host),
        }
    }

    /// The filesystem path for a local repo, `None` for a remote one. Use this
    /// for any on-disk work so remote paths are structurally excluded.
    pub fn local_root_path(&self) -> Option<&str> {
        match self {
            RepositoryLocation::Local { path } => Some(path),
            RepositoryLocation::Remote { .. } => None,
        }
    }

    /// Display / settings-key path. For a remote repo this is the remote path.
    pub fn display_path(&self) -> &str {
        match self {
            RepositoryLocation::Local { path } => path,
            RepositoryLocation::Remote { path, .. } => path,
        }
    }

    pub fn path(&self) -> &str {
        self.display_path()
    }

    /// The branded id derived from the location. Local repos keep their bare
    /// absolute path; remote repos use the self-descriptive
    /// `<user@host:port><absolutePath>` form. The two never collide.
    pub fn id(&self) -> RepositoryId {
        match self {
            RepositoryLocation::Local { path } => RepositoryId::new(path.clone()),
            RepositoryLocation::Remote { host, path } => {
                RepositoryId::new(format!("{}{}", host.authority(), path))
            }
        }
    }

    /// Trailing-slash-trimmed remote path, kept stable so a cosmetic edit doesn't
    /// churn the derived id.
    pub fn normalized_remote_path(path: &str) -> String {
        let mut trimmed = path.trim();
        while trimmed.len() > 1 && trimmed.ends_with('/') {
            trimmed = &trimmed[..trimmed.len() - 1];
        }
        trimmed.to_string()
    }

    /// Parse a persisted repository id back into a location. A leading `/` is a
    /// local absolute path; anything else is a remote `[user@]host[:port]<path>`.
    pub fn parse(persisted_id: &str) -> Option<RepositoryLocation> {
        if persisted_id.starts_with('/') {
            return Some(RepositoryLocation::local(persisted_id));
        }
        let slash = persisted_id.find('/')?;
        let authority = &persisted_id[..slash];
        let path = &persisted_id[slash..];
        let host = RemoteHost::from_authority(authority)?;
        Some(RepositoryLocation::Remote {
            host,
            path: path.to_string(),
        })
    }
}

/// Where a worktree physically lives. Carries both the worktree's working
/// directory and its repository root, bound to a single host.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorktreeLocation {
    Local {
        working_directory: String,
        repository_root: String,
    },
    Remote {
        host: RemoteHost,
        working_directory: String,
        repository_root: String,
    },
}

impl WorktreeLocation {
    pub fn local(working_directory: impl Into<String>, repository_root: impl Into<String>) -> Self {
        WorktreeLocation::Local {
            working_directory: working_directory.into(),
            repository_root: repository_root.into(),
        }
    }

    pub fn host(&self) -> Option<&RemoteHost> {
        match self {
            WorktreeLocation::Local { .. } => None,
            WorktreeLocation::Remote { host, .. } => Some(host),
        }
    }

    /// The working directory path for a local worktree, `None` for a remote one.
    pub fn local_working_directory(&self) -> Option<&str> {
        match self {
            WorktreeLocation::Local {
                working_directory, ..
            } => Some(working_directory),
            WorktreeLocation::Remote { .. } => None,
        }
    }

    pub fn working_directory(&self) -> &str {
        match self {
            WorktreeLocation::Local {
                working_directory, ..
            } => working_directory,
            WorktreeLocation::Remote {
                working_directory, ..
            } => working_directory,
        }
    }

    pub fn repository_root(&self) -> &str {
        match self {
            WorktreeLocation::Local {
                repository_root, ..
            } => repository_root,
            WorktreeLocation::Remote {
                repository_root, ..
            } => repository_root,
        }
    }

    /// The owning repository's location (same host, repository-root path).
    pub fn repository_location(&self) -> RepositoryLocation {
        match self {
            WorktreeLocation::Local {
                repository_root, ..
            } => RepositoryLocation::local(repository_root.clone()),
            WorktreeLocation::Remote {
                host,
                repository_root,
                ..
            } => RepositoryLocation::Remote {
                host: host.clone(),
                path: repository_root.clone(),
            },
        }
    }

    /// The branded worktree id derived from the location. Independent of
    /// git-vs-folder.
    pub fn id(&self) -> WorktreeId {
        match self {
            WorktreeLocation::Local {
                working_directory, ..
            } => WorktreeId::new(working_directory.clone()),
            WorktreeLocation::Remote {
                host,
                working_directory,
                ..
            } => WorktreeId::new(format!("{}{}", host.authority(), working_directory)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_id_is_path() {
        let loc = RepositoryLocation::local("/home/me/proj");
        assert_eq!(loc.id().raw_value(), "/home/me/proj");
        assert_eq!(
            RepositoryLocation::parse("/home/me/proj"),
            Some(RepositoryLocation::local("/home/me/proj"))
        );
    }

    #[test]
    fn remote_id_round_trips() {
        let host = RemoteHost::new("box", Some("me".into()), Some(2200));
        let loc = RepositoryLocation::remote(host.clone(), "/srv/app");
        assert_eq!(loc.id().raw_value(), "me@box:2200/srv/app");
        assert_eq!(RepositoryLocation::parse(loc.id().raw_value()), Some(loc));
    }
}
