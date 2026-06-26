//! `AgentHookSocketServer` — the Unix-domain-socket CLI control plane
//! (deeplinks + queries). Port spec §2.15, §4.3.
//!
//! Note: presence/notify do NOT travel over this socket anymore (they ride OSC
//! 3008). This server is purely the `supacode` CLI control plane. The request
//! parsing + response shapes are kept separate from presence so the two can't
//! be confused.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

/// Max bytes read from a single connection before dropping it.
pub const MAX_PAYLOAD_SIZE: usize = 65536;

/// Per-connection read timeout (Swift `SO_RCVTIMEO = 5s`).
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// The `supacode://` deeplink scheme the command path requires.
pub const DEEPLINK_SCHEME: &str = "supacode";

/// A parsed control request (port spec §2.15).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketCommandRequest {
    Command {
        deeplink: String,
        params: HashMap<String, String>,
    },
    Query {
        resource: String,
        params: HashMap<String, String>,
    },
}

impl SocketCommandRequest {
    /// Parse a JSON object (must start with `{`). Extra params = all
    /// string-valued top-level keys except `deeplink`/`query`. `query` wins when
    /// both keys are present. Returns `None` for non-object JSON or when neither
    /// `deeplink` nor `query` is present.
    pub fn parse(bytes: &[u8]) -> Option<SocketCommandRequest> {
        let first = bytes.iter().find(|b| !b.is_ascii_whitespace())?;
        if *first != b'{' {
            return None;
        }
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let obj = value.as_object()?;
        Self::from_object(obj)
    }

    fn from_object(obj: &serde_json::Map<String, Value>) -> Option<SocketCommandRequest> {
        let mut params = HashMap::new();
        for (k, v) in obj {
            if k == "deeplink" || k == "query" {
                continue;
            }
            if let Some(s) = v.as_str() {
                params.insert(k.clone(), s.to_string());
            }
        }
        if let Some(q) = obj.get("query").and_then(Value::as_str) {
            return Some(SocketCommandRequest::Query {
                resource: q.to_string(),
                params,
            });
        }
        if let Some(d) = obj.get("deeplink").and_then(Value::as_str) {
            return Some(SocketCommandRequest::Command {
                deeplink: d.to_string(),
                params,
            });
        }
        None
    }
}

/// Whether a string is a `supacode://…` deeplink (scheme check only).
pub fn is_supacode_deeplink(url: &str) -> bool {
    match url.split_once(':') {
        Some((scheme, _)) => scheme.eq_ignore_ascii_case(DEEPLINK_SCHEME),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Response shapes
// ---------------------------------------------------------------------------

pub fn ok_response() -> String {
    serde_json::json!({ "ok": true }).to_string()
}

pub fn error_response(message: &str) -> String {
    serde_json::json!({ "ok": false, "error": message }).to_string()
}

pub fn query_response(rows: &[HashMap<String, String>]) -> String {
    serde_json::json!({ "ok": true, "data": rows }).to_string()
}

// ---------------------------------------------------------------------------
// Handler trait
// ---------------------------------------------------------------------------

/// The app-side handler the server dispatches parsed requests to.
#[async_trait]
pub trait SocketHandler: Send + Sync {
    async fn on_command(
        &self,
        deeplink: &str,
        params: HashMap<String, String>,
    ) -> Result<(), String>;

    async fn on_query(
        &self,
        resource: &str,
        params: HashMap<String, String>,
    ) -> Result<Vec<HashMap<String, String>>, String>;
}

/// Compute the response string for a fully-read request buffer, given a handler.
/// Pure-ish (only awaits the handler) so it is unit-testable without a socket.
/// Returns `None` when the protocol says "just close" (non-JSON / empty).
pub async fn dispatch<H: SocketHandler + ?Sized>(buf: &[u8], handler: &H) -> Option<String> {
    let first = buf.iter().find(|b| !b.is_ascii_whitespace())?;
    if *first != b'{' {
        // non-JSON: just close.
        return None;
    }
    let request = match SocketCommandRequest::parse(buf) {
        Some(r) => r,
        None => return Some(error_response("Malformed request.")),
    };
    match request {
        SocketCommandRequest::Command { deeplink, params } => {
            if !is_supacode_deeplink(&deeplink) {
                return Some(error_response("Invalid deeplink scheme."));
            }
            match handler.on_command(&deeplink, params).await {
                Ok(()) => Some(ok_response()),
                Err(e) => Some(error_response(&e)),
            }
        }
        SocketCommandRequest::Query { resource, params } => {
            match handler.on_query(&resource, params).await {
                Ok(rows) => Some(query_response(&rows)),
                Err(e) => Some(error_response(&e)),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Socket path discovery
// ---------------------------------------------------------------------------

/// `/tmp/supacode-<uid>`.
pub fn socket_directory(uid: u32) -> PathBuf {
    PathBuf::from(format!("/tmp/supacode-{uid}"))
}

/// `/tmp/supacode-<uid>/pid-<pid>`.
pub fn socket_path(uid: u32, pid: u32) -> PathBuf {
    socket_directory(uid).join(format!("pid-{pid}"))
}

/// The default socket path for this process (`getuid`/`getpid`).
pub fn default_socket_path() -> PathBuf {
    // SAFETY: getuid/getpid are always-succeeding libc calls.
    let uid = unsafe { libc::getuid() };
    let pid = std::process::id();
    socket_path(uid, pid)
}

/// `kill(pid, 0)` liveness check: alive when `kill` returns 0 or `EPERM`.
pub fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill with signal 0 only probes the process, sends nothing.
    let r = unsafe { libc::kill(pid, 0) };
    if r == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// `pruneStaleSocketFiles` — for each `pid-<N>` entry whose process is gone,
/// unlink it.
pub fn prune_stale_socket_files(dir: &Path) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(rest) = name.strip_prefix("pid-") {
            if let Ok(pid) = rest.parse::<i32>() {
                if !process_alive(pid) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// A bound CLI control-plane server.
pub struct AgentHookSocketServer {
    path: PathBuf,
    listener: UnixListener,
}

impl AgentHookSocketServer {
    /// Bind to `path`: create the parent dir mode `0o700`, prune stale sibling
    /// sockets, remove any stale file at `path`, then bind.
    pub fn bind(path: PathBuf) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
            set_dir_mode_700(parent);
            prune_stale_socket_files(parent);
        }
        // A stale socket file would make bind fail with EADDRINUSE.
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path)?;
        Ok(Self { path, listener })
    }

    /// Bind to the default `/tmp/supacode-<uid>/pid-<pid>` path.
    pub fn bind_default() -> std::io::Result<Self> {
        Self::bind(default_socket_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Accept loop. Spawns a task per connection; each reads one request
    /// (≤ [`MAX_PAYLOAD_SIZE`], 5s timeout), dispatches, writes the response,
    /// and closes. Runs until the listener errors or the task is cancelled.
    pub async fn serve<H: SocketHandler + 'static>(self, handler: Arc<H>) {
        loop {
            match self.listener.accept().await {
                Ok((stream, _addr)) => {
                    let handler = handler.clone();
                    tokio::spawn(async move {
                        if let Err(e) = handle_connection(stream, handler).await {
                            tracing::debug!(target: "agents", "socket connection error: {e}");
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!(target: "agents", "accept failed: {e}");
                    break;
                }
            }
        }
    }
}

impl Drop for AgentHookSocketServer {
    fn drop(&mut self) {
        // `shutdown`/`deinit`: unlink the socket path.
        let _ = std::fs::remove_file(&self.path);
    }
}

fn set_dir_mode_700(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(dir) {
        let mut perms = meta.permissions();
        perms.set_mode(0o700);
        let _ = std::fs::set_permissions(dir, perms);
    }
}

/// Read a single framed request, dispatch, write the response.
pub async fn handle_connection<H: SocketHandler + ?Sized>(
    mut stream: UnixStream,
    handler: Arc<H>,
) -> std::io::Result<()> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut chunk)).await;
        match read {
            Ok(Ok(0)) => break, // EOF
            Ok(Ok(n)) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_PAYLOAD_SIZE {
                    // Oversized: drop without responding.
                    return Ok(());
                }
                // A newline frames the request; a complete JSON object also ends it.
                if buf.contains(&b'\n') || serde_json::from_slice::<Value>(&buf).is_ok() {
                    break;
                }
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => break, // timeout: dispatch whatever we have
        }
    }

    if let Some(response) = dispatch(&buf, handler.as_ref()).await {
        stream.write_all(response.as_bytes()).await?;
        stream.flush().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestHandler;

    #[async_trait]
    impl SocketHandler for TestHandler {
        async fn on_command(
            &self,
            deeplink: &str,
            _params: HashMap<String, String>,
        ) -> Result<(), String> {
            if deeplink.contains("boom") {
                Err("handler exploded".into())
            } else {
                Ok(())
            }
        }
        async fn on_query(
            &self,
            resource: &str,
            params: HashMap<String, String>,
        ) -> Result<Vec<HashMap<String, String>>, String> {
            let mut row = HashMap::new();
            row.insert("resource".to_string(), resource.to_string());
            if let Some(id) = params.get("id") {
                row.insert("id".to_string(), id.clone());
            }
            Ok(vec![row])
        }
    }

    #[test]
    fn parses_command_with_extra_params() {
        let req = SocketCommandRequest::parse(
            br#"{"deeplink":"supacode://open","extra":"x","n":5}"#,
        )
        .unwrap();
        match req {
            SocketCommandRequest::Command { deeplink, params } => {
                assert_eq!(deeplink, "supacode://open");
                // Only string-valued keys become params; non-string `n` dropped.
                assert_eq!(params.get("extra").map(String::as_str), Some("x"));
                assert!(!params.contains_key("n"));
                assert!(!params.contains_key("deeplink"));
            }
            _ => panic!("expected command"),
        }
    }

    #[test]
    fn query_wins_when_both_present() {
        let req = SocketCommandRequest::parse(
            br#"{"deeplink":"supacode://x","query":"worktrees"}"#,
        )
        .unwrap();
        assert!(matches!(req, SocketCommandRequest::Query { .. }));
    }

    #[test]
    fn non_object_and_missing_keys_are_none() {
        assert!(SocketCommandRequest::parse(b"[1,2,3]").is_none());
        assert!(SocketCommandRequest::parse(b"not json").is_none());
        assert!(SocketCommandRequest::parse(br#"{"foo":"bar"}"#).is_none());
    }

    #[test]
    fn deeplink_scheme_check() {
        assert!(is_supacode_deeplink("supacode://open"));
        assert!(is_supacode_deeplink("SUPACODE://open"));
        assert!(!is_supacode_deeplink("https://example.com"));
        assert!(!is_supacode_deeplink("noscheme"));
    }

    #[tokio::test]
    async fn dispatch_command_ok_and_error() {
        let h = TestHandler;
        let ok = dispatch(br#"{"deeplink":"supacode://open"}"#, &h).await.unwrap();
        assert_eq!(ok, r#"{"ok":true}"#);

        let bad_scheme = dispatch(br#"{"deeplink":"https://x"}"#, &h).await.unwrap();
        assert!(bad_scheme.contains("Invalid deeplink scheme"));

        let err = dispatch(br#"{"deeplink":"supacode://boom"}"#, &h).await.unwrap();
        assert!(err.contains("handler exploded"));
        assert!(err.contains("\"ok\":false"));
    }

    #[tokio::test]
    async fn dispatch_query_returns_rows() {
        let h = TestHandler;
        let resp = dispatch(br#"{"query":"worktrees","id":"42"}"#, &h)
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&resp).unwrap();
        assert_eq!(v["ok"], serde_json::json!(true));
        assert_eq!(v["data"][0]["resource"], serde_json::json!("worktrees"));
        assert_eq!(v["data"][0]["id"], serde_json::json!("42"));
    }

    #[tokio::test]
    async fn dispatch_malformed_json_object_replies_error() {
        let h = TestHandler;
        // Starts with `{` but invalid JSON.
        let resp = dispatch(b"{not valid", &h).await.unwrap();
        assert!(resp.contains("Malformed request."));
    }

    #[tokio::test]
    async fn dispatch_non_json_closes_silently() {
        let h = TestHandler;
        assert!(dispatch(b"hello", &h).await.is_none());
        assert!(dispatch(b"", &h).await.is_none());
    }

    #[test]
    fn socket_paths_are_well_formed() {
        assert_eq!(socket_directory(1000), PathBuf::from("/tmp/supacode-1000"));
        assert_eq!(
            socket_path(1000, 55),
            PathBuf::from("/tmp/supacode-1000/pid-55")
        );
    }

    #[test]
    fn process_alive_self_true_dead_false() {
        assert!(process_alive(std::process::id() as i32));
        assert!(!process_alive(0));
        assert!(!process_alive(-1));
        // An almost-certainly-dead pid.
        assert!(!process_alive(2_000_000_000));
    }

    #[tokio::test]
    async fn end_to_end_unix_socket_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ctl.sock");
        let server = AgentHookSocketServer::bind(path.clone()).unwrap();
        let server_path = server.path().to_path_buf();
        let handler = Arc::new(TestHandler);
        let task = tokio::spawn(async move { server.serve(handler).await });

        // Connect, send a command, read the response.
        let mut client = UnixStream::connect(&server_path).await.unwrap();
        client
            .write_all(br#"{"deeplink":"supacode://open"}"#)
            .await
            .unwrap();
        client.flush().await.unwrap();

        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        assert_eq!(String::from_utf8(response).unwrap(), r#"{"ok":true}"#);

        task.abort();
    }

    #[test]
    fn prune_removes_dead_keeps_live() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join(format!("pid-{}", std::process::id()));
        let dead = dir.path().join("pid-2000000000");
        std::fs::write(&live, b"").unwrap();
        std::fs::write(&dead, b"").unwrap();
        prune_stale_socket_files(dir.path());
        assert!(live.exists());
        assert!(!dead.exists());
    }
}
