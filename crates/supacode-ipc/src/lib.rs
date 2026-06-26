//! # supacode-ipc
//!
//! Shared IPC layer for the `supacode` CLI and the Tauri desktop app: the
//! Unix-domain-socket **wire types**, the async **transport** (client + server
//! skeleton), **socket discovery**, and the **`supacode://` deeplink URL
//! builder** that is the exact inverse of [`supacode_core::parse_deeplink`].
//!
//! Ported from the Swift CLI + `AgentHookSocketServer` (see
//! `docs/port-specs/10-cli-socket.md`). This crate is intentionally
//! **Tauri-agnostic**: the server is a generic skeleton parameterised over a
//! [`SocketHandler`] that the app supplies.
//!
//! ## Layers
//!
//! - [`wire`] — [`SocketRequest`] / [`SocketResponse`] and their hand-written
//!   JSON (de)serialisation (flat object, no length framing).
//! - [`deeplink_url`] — [`build_deeplink`], the inverse of the core parser, with
//!   the percent-encoding sets. Round-trip:
//!   `parse_deeplink(build_deeplink(&d)) == Some(d)`.
//! - [`transport`] — [`SocketClient`] (connect/send/recv with half-close framing)
//!   and [`Listener`] (a `tokio::net::UnixListener` accept loop over a
//!   [`SocketHandler`]).
//! - [`discovery`] — runtime-dir + `$SUPACODE_SOCKET_PATH` socket location and
//!   `pid-<pid>` liveness scanning.
//!
//! The actual `Deeplink` / `WorktreeAction` / `SplitDirection` /
//! `DeeplinkSettingsSection` types and the parser live in `supacode-core` and are
//! re-exported here for convenience so consumers can depend on this crate alone.

pub mod deeplink_url;
pub mod discovery;
pub mod transport;
pub mod wire;

pub use deeplink_url::{build_deeplink, encode_path_id, encode_query_value};
pub use transport::{Listener, SocketClient, SocketHandler, TransportError, MAX_PAYLOAD};
pub use wire::{SocketRequest, SocketResponse, INTERNAL_ENCODING_ERROR};

// Re-export the deeplink grammar from core so downstream crates can build/parse
// `supacode://` URLs through `supacode-ipc` without a direct core dependency.
pub use supacode_core::{
    parse_deeplink, Deeplink, DeeplinkSettingsSection, RepositoryId, SplitDirection,
    WorktreeAction, WorktreeId,
};
