//! Async Unix-domain-socket transport (spec §2.1, §4.8, §4.9).
//!
//! The protocol has **no length framing**: the message boundary is the socket
//! half-close / EOF. Both sides must honour this or they deadlock.
//!
//! - **Client** writes the whole request, then shuts down its write half
//!   (`SHUT_WR`); the server reads until EOF, writes the whole response, then
//!   closes; the client reads until EOF.
//! - Payloads are capped at [`MAX_PAYLOAD`] bytes and reads time out after
//!   [`READ_TIMEOUT`].
//!
//! This module is deliberately Tauri-agnostic: the server is a generic skeleton
//! parameterised over a [`SocketHandler`]; the app supplies the handler that
//! routes deeplinks/queries into its command layer.

use crate::discovery;
use crate::wire::{SocketRequest, SocketResponse};
use std::future::Future;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::time::{timeout, Duration};

/// Read/response timeout (`SO_RCVTIMEO` analogue), 5s per spec §4.8.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum accepted payload size; larger requests are truncated (spec §4.9).
pub const MAX_PAYLOAD: usize = 65536;

/// Transport / protocol errors. Messages preserve the user-facing Swift strings
/// where the spec (§2.4) pins them.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("Failed to connect to socket at {path}: {source}")]
    ConnectionFailed {
        path: String,
        #[source]
        source: io::Error,
    },

    #[error("Failed to write to socket: {0}")]
    WriteFailed(#[source] io::Error),

    #[error("Failed to read from socket: {0}")]
    ReadFailed(#[source] io::Error),

    #[error("Timed out waiting for response from Supacode.")]
    Timeout,

    /// Higher-level protocol errors (empty/malformed response, etc.). The string
    /// is surfaced verbatim, matching Swift's `responseError`.
    #[error("{0}")]
    Response(String),

    #[error(transparent)]
    Io(#[from] io::Error),

    #[error(transparent)]
    Serde(#[from] serde_json::Error),
}

/// Read from `stream` until EOF, appending into `buf`, stopping at
/// [`MAX_PAYLOAD`] bytes.
async fn read_to_cap(stream: &mut UnixStream, buf: &mut Vec<u8>) -> io::Result<()> {
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        if buf.len() + n > MAX_PAYLOAD {
            let remaining = MAX_PAYLOAD - buf.len();
            buf.extend_from_slice(&chunk[..remaining]);
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(())
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map(|i| i + 1)
        .unwrap_or(start);
    &bytes[start..end]
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// Low-level + high-level client for the control socket. Stateless namespace.
pub struct SocketClient;

impl SocketClient {
    /// Connect, write `payload`, half-close the write side, and read the full
    /// response bytes until EOF (capped + timed out).
    pub async fn send_and_receive(
        path: &Path,
        payload: &[u8],
    ) -> Result<Vec<u8>, TransportError> {
        let mut stream =
            UnixStream::connect(path)
                .await
                .map_err(|source| TransportError::ConnectionFailed {
                    path: path.display().to_string(),
                    source,
                })?;

        stream
            .write_all(payload)
            .await
            .map_err(TransportError::WriteFailed)?;
        stream.flush().await.map_err(TransportError::WriteFailed)?;
        // Half-close the write side so the server's read returns EOF.
        stream.shutdown().await.map_err(TransportError::WriteFailed)?;

        let mut buf = Vec::new();
        match timeout(READ_TIMEOUT, read_to_cap(&mut stream, &mut buf)).await {
            Err(_) => Err(TransportError::Timeout),
            Ok(Err(e)) => Err(TransportError::ReadFailed(e)),
            Ok(Ok(())) => Ok(buf),
        }
    }

    /// Encode a [`SocketRequest`], send it, and decode the [`SocketResponse`].
    ///
    /// Matches the CLI's client-side error mapping: empty reply →
    /// "Empty response from Supacode.", undecodable reply →
    /// "Malformed response from Supacode."
    pub async fn send_request(
        path: &Path,
        request: &SocketRequest,
    ) -> Result<SocketResponse, TransportError> {
        let payload = serde_json::to_vec(request)?;
        let bytes = Self::send_and_receive(path, &payload).await?;
        let trimmed = trim_ascii(&bytes);
        if trimmed.is_empty() {
            return Err(TransportError::Response(
                "Empty response from Supacode.".to_string(),
            ));
        }
        serde_json::from_slice::<SocketResponse>(trimmed).map_err(|_| {
            TransportError::Response("Malformed response from Supacode.".to_string())
        })
    }
}

// ---------------------------------------------------------------------------
// Server skeleton
// ---------------------------------------------------------------------------

/// Application-supplied request router. The Tauri side implements this to route
/// commands (deeplinks) and queries into its command layer.
///
/// Implemented with native `async fn`; the returned future must be `Send` so the
/// [`Listener`] can service connections on spawned tasks.
pub trait SocketHandler: Send + Sync + 'static {
    fn handle(
        &self,
        request: SocketRequest,
    ) -> impl Future<Output = SocketResponse> + Send;
}

/// A bound Unix-socket listener that services control-protocol connections via a
/// [`SocketHandler`]. Removes its socket file on drop.
pub struct Listener<H: SocketHandler> {
    listener: UnixListener,
    handler: Arc<H>,
    path: PathBuf,
}

impl<H: SocketHandler> Listener<H> {
    /// Bind a listener at the canonical per-process path
    /// ([`discovery::current_socket_path`]).
    pub fn bind_current(handler: H) -> io::Result<Self> {
        Self::bind(discovery::current_socket_path(), handler)
    }

    /// Bind at an explicit path. Creates the parent directory (mode `0700`),
    /// prunes stale `pid-*` files, removes any pre-existing socket file, then
    /// binds and listens.
    pub fn bind(path: impl AsRef<Path>, handler: H) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        // Guard against the platform `sun_path` limit (108 on Linux).
        if path.as_os_str().len() >= 108 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "socket path exceeds sun_path length (108)",
            ));
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            discovery::prune_stale(dir);
        }
        // A stale socket file would make bind() fail with EADDRINUSE.
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        Ok(Self {
            listener,
            handler: Arc::new(handler),
            path,
        })
    }

    /// The bound socket path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Accept and fully service a single connection on the current task. Useful
    /// for tests and simple single-shot servers.
    pub async fn accept_once(&self) -> io::Result<()> {
        let (stream, _addr) = self.listener.accept().await?;
        handle_connection(stream, self.handler.clone()).await;
        Ok(())
    }

    /// Run the accept loop forever, servicing each connection on a spawned task.
    /// Accept errors are logged and the loop continues.
    pub async fn run(self) -> io::Result<()> {
        loop {
            match self.listener.accept().await {
                Ok((stream, _addr)) => {
                    let handler = self.handler.clone();
                    tokio::spawn(async move {
                        handle_connection(stream, handler).await;
                    });
                }
                Err(e) => {
                    tracing::warn!(error = %e, "control-socket accept failed");
                }
            }
        }
    }
}

impl<H: SocketHandler> Drop for Listener<H> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Read one request off `stream`, dispatch it to `handler`, and write the
/// response back, honouring the half-close framing.
async fn handle_connection<H: SocketHandler>(mut stream: UnixStream, handler: Arc<H>) {
    let mut buf = Vec::new();
    match timeout(READ_TIMEOUT, read_to_cap(&mut stream, &mut buf)).await {
        Ok(Ok(())) => {}
        // Timeout or read error → drop the connection silently.
        _ => return,
    }

    let trimmed = trim_ascii(&buf);
    // Require a non-empty JSON object; otherwise drop without replying (matches
    // the Swift server, which only replies to things that look like a request).
    if trimmed.is_empty() || trimmed[0] != b'{' {
        return;
    }

    let response = match serde_json::from_slice::<SocketRequest>(trimmed) {
        Ok(request) => handler.handle(request).await,
        // Looked like an object but failed to parse → reply so the CLI doesn't hang.
        Err(_) => SocketResponse::err("Malformed request."),
    };

    let bytes = response.to_json_bytes();
    let _ = stream.write_all(&bytes).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
    // Dropping `stream` closes the fd, signalling EOF to the client.
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn unique_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "supacode-ipc-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Echoes the request shape back as a response: commands → ok, queries → a
    /// single row naming the resource.
    struct TestHandler;

    impl SocketHandler for TestHandler {
        async fn handle(&self, request: SocketRequest) -> SocketResponse {
            match request {
                SocketRequest::Command { deeplink, .. } => {
                    if deeplink == "supacode://boom" {
                        SocketResponse::err("Command failed.")
                    } else {
                        SocketResponse::ok()
                    }
                }
                SocketRequest::Query { resource, params } => {
                    let mut row = BTreeMap::new();
                    row.insert("id".to_string(), resource);
                    if let Some(w) = params.get("worktreeID") {
                        row.insert("worktreeID".to_string(), w.clone());
                    }
                    SocketResponse::query(vec![row])
                }
            }
        }
    }

    #[tokio::test]
    async fn command_round_trip_over_socket() {
        let dir = unique_dir("cmd");
        let path = dir.join("pid-1");
        let listener = Listener::bind(&path, TestHandler).unwrap();
        assert_eq!(listener.path(), path.as_path());

        let server = tokio::spawn(async move {
            listener.accept_once().await.unwrap();
            // keep listener alive until the connection is handled, then drop it
            // (which unlinks the socket file).
            drop(listener);
        });

        let req = SocketRequest::command("supacode://worktree/x/run");
        let resp = SocketClient::send_request(&path, &req).await.unwrap();
        assert_eq!(resp, SocketResponse::ok());

        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn command_error_propagates() {
        let dir = unique_dir("err");
        let path = dir.join("pid-1");
        let listener = Listener::bind(&path, TestHandler).unwrap();
        let server = tokio::spawn(async move {
            listener.accept_once().await.unwrap();
            drop(listener);
        });

        let resp = SocketClient::send_request(&path, &SocketRequest::command("supacode://boom"))
            .await
            .unwrap();
        assert_eq!(resp, SocketResponse::err("Command failed."));
        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn query_round_trip_over_socket() {
        let dir = unique_dir("query");
        let path = dir.join("pid-1");
        let listener = Listener::bind(&path, TestHandler).unwrap();
        let server = tokio::spawn(async move {
            listener.accept_once().await.unwrap();
            drop(listener);
        });

        let req = SocketRequest::query("tabs").with_param("worktreeID", "%2Fhome%2Fme");
        let resp = SocketClient::send_request(&path, &req).await.unwrap();
        match resp {
            SocketResponse::QueryResult { ok, data } => {
                assert!(ok);
                assert_eq!(data.len(), 1);
                assert_eq!(data[0].get("id").map(String::as_str), Some("tabs"));
                assert_eq!(
                    data[0].get("worktreeID").map(String::as_str),
                    Some("%2Fhome%2Fme")
                );
            }
            other => panic!("expected query result, got {other:?}"),
        }
        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn malformed_object_gets_error_reply() {
        let dir = unique_dir("malformed");
        let path = dir.join("pid-1");
        let listener = Listener::bind(&path, TestHandler).unwrap();
        let server = tokio::spawn(async move {
            listener.accept_once().await.unwrap();
            drop(listener);
        });

        // Raw bytes that start with `{` but are not a valid request.
        let bytes = SocketClient::send_and_receive(&path, b"{not json")
            .await
            .unwrap();
        let resp: SocketResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(resp, SocketResponse::err("Malformed request."));
        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bind_unlinks_on_drop() {
        let dir = unique_dir("drop");
        let path = dir.join("pid-1");
        {
            let _listener = Listener::bind(&path, TestHandler).unwrap();
            assert!(path.exists());
        }
        assert!(!path.exists(), "socket file should be removed on drop");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
