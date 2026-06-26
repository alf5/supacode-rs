//! A test/DI fake `ShellClient` — canned output plus an argv recorder.
//!
//! Mirrors the Swift `testValue` (every call yields `ShellOutput("", "", 0)`)
//! and the recorder the Swift SSH tests inject to assert the built argv.

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::types::{ShellOutput, ShellStreamEvent};
use crate::{ShellClient, ShellStream};

/// One recorded invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedCall {
    pub exe: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    /// Whether the call came through a login variant.
    pub login: bool,
}

/// Records every call and streams a single canned `Finished` event.
#[derive(Clone)]
pub struct FakeShellClient {
    output: ShellOutput,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
}

impl Default for FakeShellClient {
    fn default() -> Self {
        Self::new(ShellOutput::empty_success())
    }
}

impl FakeShellClient {
    /// A fake whose every call yields `output`.
    pub fn new(output: ShellOutput) -> Self {
        Self {
            output,
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Snapshot of the recorded calls (clones share the recorder).
    pub fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().expect("calls mutex").clone()
    }

    fn record(&self, exe: &Path, args: &[String], cwd: Option<&Path>, login: bool) {
        self.calls.lock().expect("calls mutex").push(RecordedCall {
            exe: exe.display().to_string(),
            args: args.to_vec(),
            cwd: cwd.map(|c| c.display().to_string()),
            login,
        });
    }

    fn canned(&self) -> ShellStream {
        Box::pin(tokio_stream::iter(vec![Ok(ShellStreamEvent::Finished(
            self.output.clone(),
        ))]))
    }
}

#[async_trait]
impl ShellClient for FakeShellClient {
    fn run_stream(&self, exe: &Path, args: &[String], cwd: Option<&Path>) -> ShellStream {
        self.record(exe, args, cwd, false);
        self.canned()
    }

    fn run_login_stream(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        _log: bool,
    ) -> ShellStream {
        self.record(exe, args, cwd, true);
        self.canned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn records_and_returns_canned_output() {
        let fake = FakeShellClient::new(ShellOutput {
            stdout: "ok".into(),
            stderr: String::new(),
            exit_code: 0,
        });
        let out = fake
            .run(Path::new("/bin/true"), &["x".into()], Some(Path::new("/d")))
            .await
            .unwrap();
        assert_eq!(out.stdout, "ok");

        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].exe, "/bin/true");
        assert_eq!(calls[0].args, vec!["x".to_string()]);
        assert_eq!(calls[0].cwd.as_deref(), Some("/d"));
        assert!(!calls[0].login);
    }
}
