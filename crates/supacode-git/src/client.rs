//! The [`GitClient`] DI facade (§2.13) and its live implementation over a
//! [`ShellClient`]. On Linux the bundled `wt` helper is unavailable, so every
//! worktree operation is expressed with plain `git` subcommands.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use serde::Serialize;

use supacode_core::{RepositoryKind, Worktree, WorktreeLocation};
use supacode_shell::{
    LiveShellClient, ShellClient, ShellOutput, ShellStreamEvent, ShellStreamLine,
};

use crate::error::{map_shell_error, GitClientError};
use crate::lock;
use crate::parse::{
    self, count_nonempty_lines, parse_ref_lines, parse_worktree_porcelain, relative_path,
    sum_numstat,
};
use crate::remote_info::{parse_github_remote_info, GithubRemoteInfo};

/// A streamed worktree-creation event (§2.3).
///
/// Serializes as a tagged payload for the Tauri event channel:
/// `{ "kind": "output_line", "source": "stdout", "text": "…" }` and
/// `{ "kind": "finished", "worktree": { … } }`.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitWorktreeCreateEvent {
    OutputLine(ShellStreamLine),
    Finished { worktree: Worktree },
}

/// The stream returned by [`GitClient::create_worktree_stream`].
pub type GitCreateStream =
    Pin<Box<dyn Stream<Item = Result<GitWorktreeCreateEvent, GitClientError>> + Send>>;

/// Inputs to a worktree creation (bundles the §2.13 `create_worktree`
/// arguments).
#[derive(Clone, Debug)]
pub struct CreateWorktreeOptions {
    pub name: String,
    pub repository_root: PathBuf,
    pub base_directory: PathBuf,
    pub copy_ignored: bool,
    pub copy_untracked: bool,
    pub base_ref: Option<String>,
    pub dir_override: Option<PathBuf>,
}

/// The whole git shell-out surface, as a DI-friendly async trait.
#[async_trait]
pub trait GitClient: Send + Sync {
    /// Resolve the main worktree root for any path inside a repo (§3.1).
    async fn repo_root(&self, path: &Path) -> Result<PathBuf, GitClientError>;

    /// Pure local FS classification — works even in the ssh flavor (§3.0).
    fn is_git_repository(&self, path: &Path) -> bool;

    /// Pure local FS probe: the path exists and is a directory.
    fn root_directory_exists(&self, path: &Path) -> bool;

    /// List the repo's worktrees via `git worktree list --porcelain` (§3.3).
    async fn worktrees(&self, root: &Path) -> Result<Vec<Worktree>, GitClientError>;

    /// Best-effort lock backfill (§3.8). Never errors.
    async fn reconcile_supacode_locks(&self, root: &Path);

    /// Lowercased local branch names for case-insensitive membership (§3.9).
    async fn local_branch_names(&self, root: &Path) -> Result<HashSet<String>, GitClientError>;

    /// `git branch -m old new` (§3.10).
    async fn rename_branch(&self, old: &str, new: &str, root: &Path)
        -> Result<(), GitClientError>;

    /// Validate a candidate branch name (§3.11).
    fn is_valid_branch_name(&self, name: &str) -> bool;

    /// The symbolic HEAD branch, or `None` when detached/error (§3.22).
    async fn branch_name(&self, root: &Path) -> Option<String>;

    /// `origin`'s default branch ref (`origin/main` fallback) (§3.15).
    async fn default_remote_branch_ref(
        &self,
        root: &Path,
    ) -> Result<Option<String>, GitClientError>;

    /// The default base ref for a new worktree: remote default, else local HEAD
    /// branch (§3.16).
    async fn automatic_worktree_base_ref(&self, root: &Path) -> Option<String>;

    /// `(added, removed)` line counts from `git diff HEAD --numstat` (§3.23).
    async fn line_changes(&self, worktree: &Path) -> Option<(u64, u64)>;

    /// `git remote` (§3.27).
    async fn remote_names(&self, root: &Path) -> Result<Vec<String>, GitClientError>;

    /// `git fetch <remote>` (§3.28).
    async fn fetch_remote(&self, remote: &str, root: &Path) -> Result<(), GitClientError>;

    /// First GitHub remote discovered, `None` otherwise (§3.29).
    async fn remote_info(&self, root: &Path) -> Option<GithubRemoteInfo>;

    /// `git rev-parse --is-bare-repository` (§3.12).
    async fn is_bare_repository(&self, root: &Path) -> Result<bool, GitClientError>;

    /// Count of ignored files (§3.17).
    async fn ignored_file_count(&self, root: &Path) -> Result<usize, GitClientError>;

    /// Count of untracked files (§3.17).
    async fn untracked_file_count(&self, root: &Path) -> Result<usize, GitClientError>;

    /// Stream a worktree creation, ending with the created [`Worktree`] (§3.5).
    fn create_worktree_stream(&self, options: CreateWorktreeOptions) -> GitCreateStream;

    /// Create a worktree, draining the stream and returning the finished model.
    async fn create_worktree(
        &self,
        options: CreateWorktreeOptions,
    ) -> Result<Worktree, GitClientError> {
        let mut stream = self.create_worktree_stream(options);
        let mut created: Option<Worktree> = None;
        while let Some(event) = stream.next().await {
            match event? {
                GitWorktreeCreateEvent::OutputLine(_) => {}
                GitWorktreeCreateEvent::Finished { worktree } => created = Some(worktree),
            }
        }
        created.ok_or_else(|| {
            GitClientError::command_failed("git worktree add", "Empty output")
        })
    }

    /// Remove a worktree (and optionally its branch), returning the removed
    /// working directory (§3.30).
    async fn remove_worktree(
        &self,
        worktree: &Worktree,
        delete_branch: bool,
    ) -> Result<PathBuf, GitClientError>;
}

/// The live `GitClient` running `git` through an injected [`ShellClient`].
#[derive(Clone)]
pub struct LiveGitClient {
    shell: Arc<dyn ShellClient>,
}

impl Default for LiveGitClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveGitClient {
    /// Production constructor — runs git through the live process transport.
    pub fn new() -> Self {
        Self {
            shell: Arc::new(LiveShellClient::new()),
        }
    }

    /// DI constructor — inject a transport (e.g. `FakeShellClient` in tests, or
    /// `SshShellClient` for remote repos).
    pub fn with_shell(shell: Arc<dyn ShellClient>) -> Self {
        Self { shell }
    }

    async fn run_git(&self, args: &[String]) -> Result<ShellOutput, GitClientError> {
        let command = git_command_string(args);
        self.shell
            .run(Path::new("git"), args, None)
            .await
            .map_err(|e| map_shell_error(&command, e))
    }

    async fn ref_exists(&self, root: &Path, reference: &str) -> bool {
        let args = git_args(root, &["rev-parse", "--verify", "--quiet", reference]);
        self.run_git(&args).await.is_ok()
    }
}

#[async_trait]
impl GitClient for LiveGitClient {
    async fn repo_root(&self, path: &Path) -> Result<PathBuf, GitClientError> {
        let dir = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or_else(|| path.to_path_buf())
        };
        let args = git_args(&dir, &["rev-parse", "--show-toplevel"]);
        let out = self.run_git(&args).await?;
        let trimmed = out.stdout.trim();
        if trimmed.is_empty() {
            return Err(GitClientError::command_failed(
                git_command_string(&args),
                "Empty output",
            ));
        }
        Ok(PathBuf::from(trimmed))
    }

    fn is_git_repository(&self, path: &Path) -> bool {
        is_git_repository_at(path)
    }

    fn root_directory_exists(&self, path: &Path) -> bool {
        path.is_dir()
    }

    async fn worktrees(&self, root: &Path) -> Result<Vec<Worktree>, GitClientError> {
        let args = git_args(root, &["worktree", "list", "--porcelain"]);
        let out = self.run_git(&args).await?;
        let rows = parse_worktree_porcelain(&out.stdout)?;
        let root_str = root.display().to_string();
        let mut worktrees = Vec::with_capacity(rows.len());
        for row in rows {
            if row.is_bare {
                continue;
            }
            let name = row.display_name();
            let detail = relative_path(root, Path::new(&row.path));
            let location = WorktreeLocation::local(row.path.clone(), root_str.clone());
            let id = location.id();
            worktrees.push(Worktree {
                id,
                location,
                kind: RepositoryKind::Git,
                name,
                detail,
                created_at: None,
                is_missing: false,
                is_attached: row.is_attached(),
            });
        }
        Ok(worktrees)
    }

    async fn reconcile_supacode_locks(&self, _root: &Path) {
        // TODO(port §3.8): faithful backfill — enumerate worktree admin entries,
        // write the Supacode lock for any unlocked entry whose working dir still
        // exists, then `git worktree prune`. The original is best-effort and
        // non-fatal, so a no-op is safe until the admin-entry walk is ported.
    }

    async fn local_branch_names(&self, root: &Path) -> Result<HashSet<String>, GitClientError> {
        let args = git_args(root, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]);
        let out = self.run_git(&args).await?;
        Ok(parse_ref_lines(&out.stdout)
            .into_iter()
            .map(|b| b.to_lowercase())
            .collect())
    }

    async fn rename_branch(
        &self,
        old: &str,
        new: &str,
        root: &Path,
    ) -> Result<(), GitClientError> {
        let args = git_args(root, &["branch", "-m", old, new]);
        self.run_git(&args).await?;
        Ok(())
    }

    fn is_valid_branch_name(&self, name: &str) -> bool {
        parse::is_valid_branch_name(name)
    }

    async fn branch_name(&self, root: &Path) -> Option<String> {
        let args = git_args(root, &["symbolic-ref", "--short", "HEAD"]);
        let out = self.run_git(&args).await.ok()?;
        let trimmed = out.stdout.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    async fn default_remote_branch_ref(
        &self,
        root: &Path,
    ) -> Result<Option<String>, GitClientError> {
        let args = git_args(root, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"]);
        if let Ok(out) = self.run_git(&args).await {
            let raw = out.stdout.trim();
            let normalized = raw.strip_prefix("refs/remotes/").unwrap_or(raw);
            if !normalized.is_empty() && self.ref_exists(root, normalized).await {
                return Ok(Some(normalized.to_string()));
            }
        }
        if self.ref_exists(root, "origin/main").await {
            return Ok(Some("origin/main".to_string()));
        }
        Ok(None)
    }

    async fn automatic_worktree_base_ref(&self, root: &Path) -> Option<String> {
        if let Ok(Some(remote)) = self.default_remote_branch_ref(root).await {
            return Some(remote);
        }
        let args = git_args(root, &["symbolic-ref", "--short", "HEAD"]);
        let out = self.run_git(&args).await.ok()?;
        let local = out.stdout.trim();
        if local.is_empty() {
            return None;
        }
        if self.ref_exists(root, local).await {
            Some(local.to_string())
        } else {
            None
        }
    }

    async fn line_changes(&self, worktree: &Path) -> Option<(u64, u64)> {
        let args = git_args(worktree, &["diff", "HEAD", "--numstat"]);
        let out = self.run_git(&args).await.ok()?;
        Some(sum_numstat(&out.stdout))
    }

    async fn remote_names(&self, root: &Path) -> Result<Vec<String>, GitClientError> {
        let args = git_args(root, &["remote"]);
        let out = self.run_git(&args).await?;
        Ok(parse_ref_lines(&out.stdout))
    }

    async fn fetch_remote(&self, remote: &str, root: &Path) -> Result<(), GitClientError> {
        let args = git_args(root, &["fetch", remote]);
        self.run_git(&args).await?;
        Ok(())
    }

    async fn remote_info(&self, root: &Path) -> Option<GithubRemoteInfo> {
        let names = self.remote_names(root).await.ok()?;
        // Order: origin first (if present), then the remaining remotes in order.
        let mut ordered: Vec<String> = Vec::with_capacity(names.len());
        if names.iter().any(|n| n == "origin") {
            ordered.push("origin".to_string());
        }
        ordered.extend(names.into_iter().filter(|n| n != "origin"));

        for remote in ordered {
            let args = git_args(root, &["remote", "get-url", &remote]);
            if let Ok(out) = self.run_git(&args).await {
                if let Some(info) = parse_github_remote_info(&out.stdout) {
                    return Some(info);
                }
            }
        }
        None
    }

    async fn is_bare_repository(&self, root: &Path) -> Result<bool, GitClientError> {
        let args = git_args(root, &["rev-parse", "--is-bare-repository"]);
        let out = self.run_git(&args).await?;
        Ok(out.stdout.trim() == "true")
    }

    async fn ignored_file_count(&self, root: &Path) -> Result<usize, GitClientError> {
        let args = git_args(root, &["ls-files", "--others", "-i", "--exclude-standard"]);
        let out = self.run_git(&args).await?;
        Ok(count_nonempty_lines(&out.stdout))
    }

    async fn untracked_file_count(&self, root: &Path) -> Result<usize, GitClientError> {
        let args = git_args(root, &["ls-files", "--others", "--exclude-standard"]);
        let out = self.run_git(&args).await?;
        Ok(count_nonempty_lines(&out.stdout))
    }

    fn create_worktree_stream(&self, options: CreateWorktreeOptions) -> GitCreateStream {
        let shell = self.shell.clone();
        Box::pin(async_stream::try_stream! {
            let root = options.repository_root.clone();
            let target = options
                .dir_override
                .clone()
                .unwrap_or_else(|| options.base_directory.join(&options.name));

            // `git -C <root> worktree add -b <name> <path> [<base_ref>]`.
            // NOTE: copy_ignored / copy_untracked are part of the `wt` helper's
            // contract; the plain-git port does not yet replicate the file copy.
            let mut args = vec![
                "-C".to_string(),
                root.display().to_string(),
                "worktree".to_string(),
                "add".to_string(),
                "-b".to_string(),
                options.name.clone(),
                target.display().to_string(),
            ];
            if let Some(base_ref) = options.base_ref.as_ref() {
                if !base_ref.is_empty() {
                    args.push(base_ref.clone());
                }
            }
            let command = git_command_string(&args);

            let mut stream = shell.run_stream(Path::new("git"), &args, None);
            let mut finished = false;
            while let Some(event) = stream.next().await {
                match event {
                    Ok(ShellStreamEvent::Line(line)) => {
                        yield GitWorktreeCreateEvent::OutputLine(line);
                    }
                    Ok(ShellStreamEvent::Finished(_)) => {
                        finished = true;
                    }
                    Err(e) => {
                        Err::<(), GitClientError>(map_shell_error(&command, e))?;
                    }
                }
            }
            if !finished {
                Err::<(), GitClientError>(GitClientError::command_failed(command, "Empty output"))?;
            }

            let detail = relative_path(&root, &target);
            let location = WorktreeLocation::local(
                target.display().to_string(),
                root.display().to_string(),
            );
            let id = location.id();
            let worktree = Worktree {
                id,
                location,
                kind: RepositoryKind::Git,
                name: options.name.clone(),
                detail,
                created_at: None,
                is_missing: false,
                is_attached: true,
            };

            // Stamp Supacode ownership so the worktree survives `git worktree
            // prune` (best-effort; no-op if the admin pointer isn't readable).
            if let Some(admin) = lock::admin_directory(&target) {
                lock::write_supacode_lock(&admin);
            }

            yield GitWorktreeCreateEvent::Finished { worktree };
        })
    }

    async fn remove_worktree(
        &self,
        worktree: &Worktree,
        delete_branch: bool,
    ) -> Result<PathBuf, GitClientError> {
        let root = PathBuf::from(worktree.repository_root());
        let worktree_path = worktree.working_directory().to_string();

        // Local-only: release the Supacode ownership lock first (§3.30 1a).
        if let Some(local) = worktree.local_working_directory() {
            if let Some(admin) = lock::admin_directory(Path::new(local)) {
                lock::remove_supacode_lock(&admin);
            }
        }

        // Best-effort prune (silent on still-locked entries).
        let prune = git_args(&root, &["worktree", "prune", "--expire=now"]);
        let _ = self.run_git(&prune).await;

        // Double `--force` overrides both "dirty" and "locked".
        let remove = git_args(
            &root,
            &["worktree", "remove", "--force", "--force", &worktree_path],
        );
        if let Err(e) = self.run_git(&remove).await {
            let is_remote = worktree.local_working_directory().is_none();
            if is_remote && !is_worktree_already_removed(&e) {
                return Err(e);
            }
            // Local worktree bookkeeping failure is non-fatal.
        }

        // Optionally delete the branch when it still exists.
        if delete_branch && !worktree.name.is_empty() {
            if let Ok(branches) = self.local_branch_names(&root).await {
                if branches.contains(&worktree.name.to_lowercase()) {
                    let del = git_args(&root, &["branch", "-D", &worktree.name]);
                    let _ = self.run_git(&del).await;
                }
            }
        }

        Ok(PathBuf::from(worktree_path))
    }
}

/// Pure local FS classification of a repository root (§3.0). No shell.
pub fn is_git_repository_at(path: &Path) -> bool {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name == ".bare" || name == ".git" {
            return true;
        }
    }
    if path.join(".git").exists() {
        return true;
    }
    let head = path.join("HEAD");
    head.is_file() && path.join("objects").exists() && path.join("refs").exists()
}

/// Whether a worktree-remove error means the worktree was already gone (§3.30).
fn is_worktree_already_removed(err: &GitClientError) -> bool {
    let message = err.message().to_lowercase();
    message.contains("is not a working tree") || message.contains("no such file or directory")
}

/// Build a `["-C", <root>, …rest]` arg vector.
fn git_args(root: &Path, rest: &[&str]) -> Vec<String> {
    let mut args = Vec::with_capacity(rest.len() + 2);
    args.push("-C".to_string());
    args.push(root.display().to_string());
    args.extend(rest.iter().map(|s| s.to_string()));
    args
}

/// The display-only `git <args…>` command line for error messages.
fn git_command_string(args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push("git".to_string());
    parts.extend(args.iter().cloned());
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use supacode_shell::{FakeShellClient, ShellOutput};

    fn client_with_stdout(stdout: &str) -> (LiveGitClient, FakeShellClient) {
        let fake = FakeShellClient::new(ShellOutput {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code: 0,
        });
        (LiveGitClient::with_shell(Arc::new(fake.clone())), fake)
    }

    fn strs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[tokio::test]
    async fn worktrees_parses_porcelain_via_fake_shell() {
        let porcelain = "\
worktree /repo
HEAD aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
branch refs/heads/main

worktree /repo/wt/feature
HEAD bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
branch refs/heads/feature

worktree /repo/.bare
bare
";
        let (client, recorder) = client_with_stdout(porcelain);
        let worktrees = client.worktrees(Path::new("/repo")).await.unwrap();

        assert_eq!(worktrees.len(), 2, "bare entry is filtered out");
        assert_eq!(worktrees[0].name, "main");
        assert_eq!(worktrees[0].kind, RepositoryKind::Git);
        assert!(worktrees[0].is_attached);
        assert_eq!(worktrees[0].detail, ".");

        assert_eq!(worktrees[1].name, "feature");
        assert_eq!(worktrees[1].detail, "wt/feature");
        assert_eq!(worktrees[1].working_directory(), "/repo/wt/feature");
        assert_eq!(worktrees[1].repository_root(), "/repo");

        let calls = recorder.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].exe, "git");
        assert_eq!(
            calls[0].args,
            strs(&["-C", "/repo", "worktree", "list", "--porcelain"])
        );
        assert!(!calls[0].login);
    }

    #[tokio::test]
    async fn worktrees_duplicate_entry_errors() {
        let (client, _) = client_with_stdout("worktree /repo/a\n\nworktree /repo/a\n");
        assert!(client.worktrees(Path::new("/repo")).await.is_err());
    }

    #[tokio::test]
    async fn branch_name_returns_symbolic_head() {
        let (client, recorder) = client_with_stdout("feature/login\n");
        assert_eq!(
            client.branch_name(Path::new("/repo")).await,
            Some("feature/login".to_string())
        );
        let calls = recorder.calls();
        assert_eq!(
            calls[0].args,
            strs(&["-C", "/repo", "symbolic-ref", "--short", "HEAD"])
        );
    }

    #[tokio::test]
    async fn branch_name_none_when_empty() {
        let (client, _) = client_with_stdout("");
        assert_eq!(client.branch_name(Path::new("/repo")).await, None);
    }

    #[tokio::test]
    async fn local_branch_names_are_lowercased_set() {
        let (client, _) = client_with_stdout("Main\nFeature/Login\nRelease\n");
        let set = client.local_branch_names(Path::new("/repo")).await.unwrap();
        assert!(set.contains("main"));
        assert!(set.contains("feature/login"));
        assert!(set.contains("release"));
        assert_eq!(set.len(), 3);
    }

    #[tokio::test]
    async fn is_bare_repository_reads_trimmed_bool() {
        let (client, _) = client_with_stdout("true\n");
        assert!(client.is_bare_repository(Path::new("/repo")).await.unwrap());
        let (client, _) = client_with_stdout("false");
        assert!(!client.is_bare_repository(Path::new("/repo")).await.unwrap());
    }

    #[tokio::test]
    async fn line_changes_sums_numstat() {
        let (client, _) = client_with_stdout("3\t1\ta.rs\n10\t0\tb.rs\n-\t-\tlogo.png\n");
        assert_eq!(
            client.line_changes(Path::new("/repo/wt")).await,
            Some((13, 1))
        );
    }

    #[tokio::test]
    async fn ignored_and_untracked_counts() {
        let (client, _) = client_with_stdout("a\nb\nc\n");
        assert_eq!(client.ignored_file_count(Path::new("/repo")).await.unwrap(), 3);
        assert_eq!(
            client.untracked_file_count(Path::new("/repo")).await.unwrap(),
            3
        );
    }

    #[tokio::test]
    async fn remote_info_finds_github_url() {
        // The fake echoes the same stdout for `git remote` and `get-url`, so the
        // remote name doubles as the URL — this exercises the ordering + parse
        // plumbing end to end.
        let (client, _) = client_with_stdout("https://github.com/khoi/git-wt.git");
        let info = client.remote_info(Path::new("/repo")).await.unwrap();
        assert_eq!(info.owner, "khoi");
        assert_eq!(info.repo, "git-wt");
        assert_eq!(info.host, "github.com");
    }

    #[tokio::test]
    async fn create_worktree_builds_model_and_records_add() {
        let (client, recorder) = client_with_stdout("");
        let options = CreateWorktreeOptions {
            name: "feature".into(),
            repository_root: PathBuf::from("/repo"),
            base_directory: PathBuf::from("/repo/wt"),
            copy_ignored: false,
            copy_untracked: false,
            base_ref: Some("origin/main".into()),
            dir_override: None,
        };
        let worktree = client.create_worktree(options).await.unwrap();
        assert_eq!(worktree.name, "feature");
        assert_eq!(worktree.working_directory(), "/repo/wt/feature");
        assert_eq!(worktree.repository_root(), "/repo");
        assert_eq!(worktree.detail, "wt/feature");
        assert!(worktree.is_attached);

        let calls = recorder.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].exe, "git");
        assert_eq!(
            calls[0].args,
            strs(&[
                "-C", "/repo", "worktree", "add", "-b", "feature", "/repo/wt/feature",
                "origin/main",
            ])
        );
    }

    #[tokio::test]
    async fn create_worktree_stream_yields_finished_event() {
        let (client, _) = client_with_stdout("");
        let options = CreateWorktreeOptions {
            name: "wt1".into(),
            repository_root: PathBuf::from("/repo"),
            base_directory: PathBuf::from("/repo/.worktrees"),
            copy_ignored: true,
            copy_untracked: true,
            base_ref: None,
            dir_override: Some(PathBuf::from("/custom/wt1")),
        };
        let mut stream = client.create_worktree_stream(options);
        let mut finished = None;
        while let Some(event) = stream.next().await {
            if let GitWorktreeCreateEvent::Finished { worktree } = event.unwrap() {
                finished = Some(worktree);
            }
        }
        let worktree = finished.expect("a Finished event");
        assert_eq!(worktree.working_directory(), "/custom/wt1");
    }

    #[tokio::test]
    async fn remove_worktree_prunes_then_removes_and_returns_path() {
        let (client, recorder) = client_with_stdout("");
        let location = WorktreeLocation::local("/repo/wt/feature", "/repo");
        let worktree = Worktree::new(location, RepositoryKind::Git, "feature");

        let removed = client.remove_worktree(&worktree, false).await.unwrap();
        assert_eq!(removed, PathBuf::from("/repo/wt/feature"));

        let calls = recorder.calls();
        assert!(calls
            .iter()
            .any(|c| c.args == strs(&["-C", "/repo", "worktree", "prune", "--expire=now"])));
        assert!(calls.iter().any(|c| c.args
            == strs(&[
                "-C", "/repo", "worktree", "remove", "--force", "--force", "/repo/wt/feature",
            ])));
    }

    #[tokio::test]
    async fn is_valid_branch_name_delegates_to_validator() {
        let client = LiveGitClient::with_shell(Arc::new(FakeShellClient::default()));
        assert!(client.is_valid_branch_name("feature/login"));
        assert!(!client.is_valid_branch_name("bad..name"));
    }

    #[tokio::test]
    async fn fs_probes_classify_git_roots() {
        let client = LiveGitClient::with_shell(Arc::new(FakeShellClient::default()));

        // A `.bare` directory is a repo by name alone.
        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join(".bare");
        std::fs::create_dir_all(&bare).unwrap();
        assert!(client.is_git_repository(&bare));
        assert!(client.root_directory_exists(&bare));

        // A working tree with a `.git` dir.
        let work = dir.path().join("work");
        std::fs::create_dir_all(work.join(".git")).unwrap();
        assert!(client.is_git_repository(&work));

        // A bare repo (HEAD file + objects + refs) without a `.bare`/`.git` name.
        let raw = dir.path().join("raw.git-data");
        std::fs::create_dir_all(raw.join("objects")).unwrap();
        std::fs::create_dir_all(raw.join("refs")).unwrap();
        std::fs::write(raw.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(client.is_git_repository(&raw));

        // A plain directory is not a repo, and a missing path doesn't exist.
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(!client.is_git_repository(&plain));
        assert!(!client.root_directory_exists(&dir.path().join("missing")));
    }

    #[test]
    fn create_event_serializes_tagged_payload() {
        let line = GitWorktreeCreateEvent::OutputLine(ShellStreamLine {
            source: supacode_shell::ShellStreamSource::Stdout,
            text: "Preparing worktree".into(),
        });
        let json = serde_json::to_string(&line).unwrap();
        assert_eq!(
            json,
            r#"{"kind":"output_line","source":"stdout","text":"Preparing worktree"}"#
        );
    }
}
