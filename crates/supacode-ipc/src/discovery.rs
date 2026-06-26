//! Socket discovery (spec §4.5).
//!
//! The running app binds a per-process Unix socket and clients (the CLI, or the
//! app itself) locate it by scanning a per-user runtime directory for live
//! `pid-<pid>` entries. This module is the single source of truth for the path
//! contract so the server and clients always agree.
//!
//! ## Path contract (Linux)
//!
//! - **Directory:** `$XDG_RUNTIME_DIR/supacode` when `XDG_RUNTIME_DIR` is set
//!   (the correct per-user, auto-cleaned location on Linux), otherwise the
//!   macOS-compatible fallback `/tmp/supacode-<uid>`.
//! - **Socket file name:** `pid-<pid>` where `<pid>` is the app process id.
//! - **Env override:** `$SUPACODE_SOCKET_PATH` names an exact socket path (set by
//!   the app inside terminal sessions for the fast path).
//!
//! Liveness uses `kill(pid, 0)`: a `pid-<n>` file is "alive" iff the signal probe
//! succeeds (process exists and is signalable by us).

use nix::sys::signal::kill;
use nix::unistd::{getuid, Pid};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The per-user runtime directory that holds the `pid-<pid>` socket files.
pub fn socket_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_RUNTIME_DIR") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("supacode");
        }
    }
    let uid = getuid().as_raw();
    PathBuf::from(format!("/tmp/supacode-{uid}"))
}

/// The exact socket path from `$SUPACODE_SOCKET_PATH`, if set and non-empty.
pub fn from_environment() -> Option<PathBuf> {
    env::var_os("SUPACODE_SOCKET_PATH")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Socket path for a specific process id (`<dir>/pid-<pid>`).
pub fn socket_path_for_pid(pid: u32) -> PathBuf {
    socket_dir().join(format!("pid-{pid}"))
}

/// Socket path for the current process — what a server binds.
pub fn current_socket_path() -> PathBuf {
    socket_path_for_pid(std::process::id())
}

/// Parse the pid out of a `pid-<n>` file name, returning `None` for anything that
/// does not match the prefix or whose remainder is not an integer.
pub fn pid_from_filename(name: &str) -> Option<i32> {
    name.strip_prefix("pid-")
        .and_then(|rest| rest.parse::<i32>().ok())
}

/// Whether a `pid-<n>` socket path points at a still-running process.
pub fn is_alive(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(pid_from_filename)
        .map(pid_is_alive)
        .unwrap_or(false)
}

fn pid_is_alive(pid: i32) -> bool {
    // Signal 0 performs the permission/existence checks without delivering a
    // signal. ESRCH (no such process) and EPERM (not ours) both count as "not a
    // socket we can talk to" → dead, matching the Swift `kill(pid,0)==0` test.
    kill(Pid::from_raw(pid), None).is_ok()
}

/// All live socket paths in [`socket_dir`], sorted. A missing directory yields an
/// empty list (not an error); other read errors propagate.
pub fn list_all() -> io::Result<Vec<PathBuf>> {
    let dir = socket_dir();
    list_all_in(&dir)
}

/// [`list_all`] against an explicit directory (used for tests).
pub fn list_all_in(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(pid) = pid_from_filename(name) {
            if pid_is_alive(pid) {
                out.push(dir.join(name));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Remove `pid-<n>` files whose process is no longer alive. Best-effort: I/O
/// errors are ignored (this is opportunistic cleanup on server startup).
pub fn prune_stale(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(pid) = pid_from_filename(name) {
            if !pid_is_alive(pid) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_parsing() {
        assert_eq!(pid_from_filename("pid-1234"), Some(1234));
        assert_eq!(pid_from_filename("pid-0"), Some(0));
        assert_eq!(pid_from_filename("pid-"), None);
        assert_eq!(pid_from_filename("nope"), None);
        assert_eq!(pid_from_filename("pid-abc"), None);
    }

    #[test]
    fn current_process_is_alive() {
        let pid = std::process::id() as i32;
        assert!(pid_is_alive(pid));
        let path = socket_path_for_pid(std::process::id());
        assert!(is_alive(&path));
    }

    #[test]
    fn bogus_filename_not_alive() {
        assert!(!is_alive(Path::new("/tmp/supacode-0/not-a-pid")));
        // pid 2^31-1 is essentially never running
        assert!(!is_alive(Path::new("/tmp/supacode-0/pid-2147483646")));
    }

    #[test]
    fn socket_path_shape() {
        let path = socket_path_for_pid(42);
        assert!(path.to_string_lossy().ends_with("/pid-42"));
        assert!(path.starts_with(socket_dir()));
    }

    #[test]
    fn list_all_missing_dir_is_empty() {
        let dir = Path::new("/tmp/supacode-nonexistent-aaaa-bbbb-cccc");
        assert_eq!(list_all_in(dir).unwrap(), Vec::<PathBuf>::new());
    }

    #[test]
    fn list_all_filters_dead_and_keeps_live() {
        let base = std::env::temp_dir().join(format!(
            "supacode-disc-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();

        let live = base.join(format!("pid-{}", std::process::id()));
        let dead = base.join("pid-2147483646");
        let junk = base.join("not-a-socket");
        fs::write(&live, b"").unwrap();
        fs::write(&dead, b"").unwrap();
        fs::write(&junk, b"").unwrap();

        let found = list_all_in(&base).unwrap();
        assert_eq!(found, vec![live.clone()]);

        // prune removes the dead pid file but keeps the live one and junk.
        prune_stale(&base);
        assert!(live.exists());
        assert!(!dead.exists());
        assert!(junk.exists());

        let _ = fs::remove_dir_all(&base);
    }
}
