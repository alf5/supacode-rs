//! The SSH transport decorator (`ShellClient.ssh(host:)`).
//!
//! Rewrites every local `(exe, args, cwd)` call into an
//! `ssh <host> '<login-shell-wrapped remote command>'` invocation and delegates
//! to a base client, so higher-level code (git, remote probes) runs unchanged
//! against a remote host.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use crate::live::LiveShellClient;
use crate::ssh;
use crate::types::{ShellError, ShellOutput};
use crate::{ShellClient, ShellStream};

/// Decorator that runs every command over `ssh` to `host`.
#[derive(Clone)]
pub struct SshShellClient {
    host: supacode_core::RemoteHost,
    base: Arc<dyn ShellClient>,
    extra_options: Vec<String>,
}

impl SshShellClient {
    /// Wrap an arbitrary base client (DI seam for tests).
    pub fn new(
        host: supacode_core::RemoteHost,
        base: Arc<dyn ShellClient>,
        extra_options: Vec<String>,
    ) -> Self {
        Self {
            host,
            base,
            extra_options,
        }
    }

    /// Wrap a fresh [`LiveShellClient`] (the production constructor).
    pub fn live(host: supacode_core::RemoteHost, extra_options: Vec<String>) -> Self {
        Self::new(host, Arc::new(LiveShellClient::new()), extra_options)
    }

    /// Build the `(/usr/bin/ssh, args)` invocation for a local call. The local
    /// cwd becomes `None` because the working directory is encoded as a remote
    /// `cd --`.
    fn build(&self, exe: &Path, args: &[String], cwd: Option<&Path>) -> (std::path::PathBuf, Vec<String>) {
        let cwd_str = cwd.map(|c| c.display().to_string());
        ssh::invocation_default(
            &self.host,
            &exe.display().to_string(),
            args,
            cwd_str.as_deref(),
            &self.extra_options,
        )
    }
}

#[async_trait]
impl ShellClient for SshShellClient {
    fn run_stream(&self, exe: &Path, args: &[String], cwd: Option<&Path>) -> ShellStream {
        let (exe, args) = self.build(exe, args, cwd);
        self.base.run_stream(&exe, &args, None)
    }

    fn run_login_stream(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        _log: bool,
    ) -> ShellStream {
        // Invariant: route to the **plain** base stream. ssh already runs the
        // remote command through the user's login shell (`loginShellWrapped`),
        // so re-wrapping would double-wrap. The `log` flag is ignored.
        let (exe, args) = self.build(exe, args, cwd);
        self.base.run_stream(&exe, &args, None)
    }

    async fn run(&self, exe: &Path, args: &[String], cwd: Option<&Path>) -> Result<ShellOutput, ShellError> {
        let (exe, args) = self.build(exe, args, cwd);
        self.base.run(&exe, &args, None).await
    }

    async fn run_login(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        _log: bool,
    ) -> Result<ShellOutput, ShellError> {
        // Plain base run, not run_login (see above).
        let (exe, args) = self.build(exe, args, cwd);
        self.base.run(&exe, &args, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeShellClient;
    use supacode_core::RemoteHost;

    #[tokio::test]
    async fn run_rewrites_into_ssh_invocation() {
        let fake = FakeShellClient::default();
        let host = RemoteHost::new("devbox", None, None);
        let client = SshShellClient::new(host.clone(), Arc::new(fake.clone()), vec![]);

        let out = client
            .run(Path::new("/usr/bin/git"), &["status".into()], Some(Path::new("/work")))
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0);

        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        let (exe, args) =
            ssh::invocation_default(&host, "/usr/bin/git", &["status".into()], Some("/work"), &[]);
        assert_eq!(calls[0].exe, exe.display().to_string());
        assert_eq!(calls[0].args, args);
        assert_eq!(calls[0].cwd, None);
        assert!(!calls[0].login);
    }

    #[tokio::test]
    async fn login_routes_to_plain_base_run() {
        let fake = FakeShellClient::default();
        let host = RemoteHost::new("h", Some("alice".into()), Some(2222));
        let client = SshShellClient::new(
            host.clone(),
            Arc::new(fake.clone()),
            ssh::background_probe_options(),
        );

        client
            .run_login(Path::new("/bin/sh"), &["-c".into(), "ls".into()], None, true)
            .await
            .unwrap();

        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        // Routed to the plain base run (login == false), not run_login.
        assert!(!calls[0].login);
        assert_eq!(calls[0].exe, "/usr/bin/ssh");
        assert!(calls[0].args.contains(&"BatchMode=yes".to_string()));
        assert!(calls[0].args.contains(&"alice@h".to_string()));
    }
}
