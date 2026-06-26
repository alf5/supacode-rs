//! `GitClientError` and the `GitOperation` telemetry tag, ported from
//! `supacode/Clients/Git/GitClient.swift` (§2.1, §2.2, §3.33).

use supacode_shell::ShellError;

/// A failed git command. `command` is the full reconstructed command line
/// (executable + args joined by spaces); `message` is built from the underlying
/// shell error as `"stdout:\n<…>"` and/or `"stderr:\n<…>"` joined by `\n` (only
/// the non-empty parts). The `Display` format is matched by callers that
/// `contains`-probe it (e.g. "is not a working tree").
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum GitClientError {
    #[error("{}", format_command_failed(.command, .message))]
    CommandFailed { command: String, message: String },
}

impl GitClientError {
    pub fn command_failed(command: impl Into<String>, message: impl Into<String>) -> Self {
        GitClientError::CommandFailed {
            command: command.into(),
            message: message.into(),
        }
    }

    /// The accumulated `stdout`/`stderr` message body, used for `contains`
    /// probes such as `is_worktree_already_removed`.
    pub fn message(&self) -> &str {
        match self {
            GitClientError::CommandFailed { message, .. } => message,
        }
    }
}

fn format_command_failed(command: &str, message: &str) -> String {
    if message.is_empty() {
        format!("Git command failed: {command}")
    } else {
        format!("Git command failed: {command}\n{message}")
    }
}

/// Map a transport-layer [`ShellError`] into a [`GitClientError`] preserving the
/// `"stdout:\n…\nstderr:\n…"` body shape callers depend on (§3.33).
pub fn map_shell_error(fallback_command: &str, err: ShellError) -> GitClientError {
    match err {
        ShellError::Failed(e) => {
            let mut parts: Vec<String> = Vec::new();
            if !e.stdout.is_empty() {
                parts.push(format!("stdout:\n{}", e.stdout));
            }
            if !e.stderr.is_empty() {
                parts.push(format!("stderr:\n{}", e.stderr));
            }
            GitClientError::CommandFailed {
                command: e.command,
                message: parts.join("\n"),
            }
        }
        other => GitClientError::CommandFailed {
            command: fallback_command.to_string(),
            message: other.to_string(),
        },
    }
}

/// Telemetry-only operation tag (§2.1). Not persisted; purely labels log/error
/// breadcrumbs. Raw values mirror the Swift `GitOperation: String`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitOperation {
    RepoRoot,
    WorktreeList,
    WorktreeCreate,
    WorktreeRemove,
    WorktreePrune,
    GitCommonDir,
    RepoIsBare,
    BranchNames,
    BranchNameValidation,
    BranchRefs,
    DefaultRemoteBranchRef,
    LocalHeadRef,
    SymbolicHeadRef,
    IgnoredFileCount,
    UntrackedFileCount,
    BranchDelete,
    BranchRename,
    LineChanges,
    RemoteInfo,
    RemoteList,
    FetchOrigin,
}

impl GitOperation {
    pub fn as_str(&self) -> &'static str {
        match self {
            GitOperation::RepoRoot => "repo_root",
            GitOperation::WorktreeList => "worktree_list",
            GitOperation::WorktreeCreate => "worktree_create",
            GitOperation::WorktreeRemove => "worktree_remove",
            GitOperation::WorktreePrune => "worktree_prune",
            GitOperation::GitCommonDir => "git_common_dir",
            GitOperation::RepoIsBare => "repo_is_bare",
            GitOperation::BranchNames => "branch_names",
            GitOperation::BranchNameValidation => "branch_name_validation",
            GitOperation::BranchRefs => "branch_refs",
            GitOperation::DefaultRemoteBranchRef => "default_remote_branch_ref",
            GitOperation::LocalHeadRef => "local_head_ref",
            GitOperation::SymbolicHeadRef => "symbolic_head_ref",
            GitOperation::IgnoredFileCount => "ignored_file_count",
            GitOperation::UntrackedFileCount => "untracked_file_count",
            GitOperation::BranchDelete => "branch_delete",
            GitOperation::BranchRename => "branch_rename",
            GitOperation::LineChanges => "line_changes",
            GitOperation::RemoteInfo => "remote_info",
            GitOperation::RemoteList => "remote_list",
            GitOperation::FetchOrigin => "fetch_origin",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use supacode_shell::ShellClientError;

    #[test]
    fn display_with_and_without_message() {
        let bare = GitClientError::command_failed("git status", "");
        assert_eq!(bare.to_string(), "Git command failed: git status");

        let with = GitClientError::command_failed("git status", "stderr:\nfatal: nope");
        assert_eq!(
            with.to_string(),
            "Git command failed: git status\nstderr:\nfatal: nope"
        );
    }

    #[test]
    fn maps_failed_shell_error_into_stdout_stderr_body() {
        let err = ShellError::Failed(ShellClientError {
            command: "git worktree remove --force --force /x".into(),
            stdout: "noise".into(),
            stderr: "fatal: '/x' is not a working tree".into(),
            exit_code: 128,
        });
        let mapped = map_shell_error("fallback", err);
        assert_eq!(
            mapped,
            GitClientError::command_failed(
                "git worktree remove --force --force /x",
                "stdout:\nnoise\nstderr:\nfatal: '/x' is not a working tree",
            )
        );
        assert!(mapped.message().contains("is not a working tree"));
    }

    #[test]
    fn maps_missing_finished_to_fallback_command() {
        let err = ShellError::MissingFinished {
            command: "git x".into(),
        };
        let mapped = map_shell_error("git fallback", err);
        match mapped {
            GitClientError::CommandFailed { command, message } => {
                assert_eq!(command, "git fallback");
                assert!(message.contains("no result"));
            }
        }
    }

    #[test]
    fn operation_raw_values() {
        assert_eq!(GitOperation::RepoRoot.as_str(), "repo_root");
        assert_eq!(GitOperation::FetchOrigin.as_str(), "fetch_origin");
        assert_eq!(
            GitOperation::DefaultRemoteBranchRef.as_str(),
            "default_remote_branch_ref"
        );
    }
}
