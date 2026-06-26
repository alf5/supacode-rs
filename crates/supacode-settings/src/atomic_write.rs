//! Atomic file writers. Two deliberately opposite policies:
//!
//! - [`symlink_preserving_write`] (the **global** settings path) *follows* the
//!   symlink chain to the real target and writes through it, so a `settings.json`
//!   symlinked into a dotfiles repo keeps pointing at the now-updated real file.
//!   Bounded by a 32-link cap with cycle detection.
//! - [`plain_atomic_write`] (the **per-repo** path) does **not** follow symlinks:
//!   a temp-file + rename in the path's own directory replaces whatever is there
//!   (including a symlink). The repo is potentially untrusted, so we must never
//!   write *through* a planted symlink (arbitrary-file overwrite).

use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Matches the kernel `MAXSYMLINKS`/`ELOOP` bound.
pub const MAX_FOLLOWED_SYMBOLIC_LINKS: usize = 32;

/// Errors from the symlink-resolving writer.
#[derive(Debug, thiserror::Error)]
pub enum AtomicWriteError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("symbolic link cycle detected")]
    SymlinkCycle,
    #[error("symbolic link chain exceeded {MAX_FOLLOWED_SYMBOLIC_LINKS} links")]
    SymlinkChainTooDeep,
}

impl From<AtomicWriteError> for io::Error {
    fn from(err: AtomicWriteError) -> io::Error {
        match err {
            AtomicWriteError::Io(io) => io,
            other => io::Error::new(io::ErrorKind::Other, other.to_string()),
        }
    }
}

/// Walk `path`'s symlink chain to the real target file. A non-symlink (or a
/// non-existent path) is itself the target. Relative link destinations resolve
/// against the link's own parent directory.
pub fn resolve_symlink_target(path: &Path) -> Result<PathBuf, AtomicWriteError> {
    let mut current = path.to_path_buf();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut depth = 0usize;

    loop {
        let meta = match std::fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            // Doesn't exist yet ⇒ this path is the target.
            Err(ref e) if e.kind() == io::ErrorKind::NotFound => return Ok(current),
            Err(e) => return Err(e.into()),
        };

        if !meta.file_type().is_symlink() {
            return Ok(current);
        }

        if !visited.insert(current.clone()) {
            return Err(AtomicWriteError::SymlinkCycle);
        }
        depth += 1;
        if depth > MAX_FOLLOWED_SYMBOLIC_LINKS {
            return Err(AtomicWriteError::SymlinkChainTooDeep);
        }

        let dest = std::fs::read_link(&current)?;
        current = if dest.is_absolute() {
            dest
        } else {
            current
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(dest)
        };
    }
}

fn unique_temp_path(target: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let base = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "settings".to_owned());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{base}.tmp.{}.{nanos}.{counter}", std::process::id()))
}

/// Temp-file + atomic rename **in `target`'s own directory**. The directory must
/// already exist.
fn atomic_write_in_target_dir(target: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = unique_temp_path(target);

    let write_result = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok::<(), io::Error>(())
    })();

    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    if let Err(e) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Write `data` to `path`, **following** its symlink chain to the real target and
/// preserving the link. Creates only the link's *own* parent directory.
pub fn symlink_preserving_write(path: &Path, data: &[u8]) -> Result<(), AtomicWriteError> {
    let target = resolve_symlink_target(path)?;

    // Create only the link's own parent — never fabricate the symlink target's tree.
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    atomic_write_in_target_dir(&target, data)?;
    Ok(())
}

/// Write `data` to `path` atomically **without** following symlinks: a temp +
/// rename in `path`'s directory replaces whatever currently lives there
/// (including a symlink, which becomes a regular file).
pub fn plain_atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_in_target_dir(path, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn symlink_preserving_follows_chain_and_keeps_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        std::fs::write(&real, b"old").unwrap();
        let link = dir.path().join("link.json");
        symlink(&real, &link).unwrap();

        symlink_preserving_write(&link, b"new").unwrap();

        // The link still exists and points at the real file…
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        // …which now holds the new bytes.
        assert_eq!(std::fs::read(&real).unwrap(), b"new");
    }

    #[test]
    fn symlink_cycle_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        symlink(&b, &a).unwrap();
        symlink(&a, &b).unwrap();

        let err = symlink_preserving_write(&a, b"data").unwrap_err();
        assert!(matches!(err, AtomicWriteError::SymlinkCycle));
    }

    #[test]
    fn plain_write_replaces_symlink_not_target() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        std::fs::write(&real, b"target").unwrap();
        let link = dir.path().join("supacode.json");
        symlink(&real, &link).unwrap();

        plain_atomic_write(&link, b"repo-bytes").unwrap();

        // The symlink was replaced by a real file; the original target is untouched.
        assert!(!std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&link).unwrap(), b"repo-bytes");
        assert_eq!(std::fs::read(&real).unwrap(), b"target");
    }

    #[test]
    fn missing_target_writes_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        symlink_preserving_write(&path, b"fresh").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"fresh");
    }
}
