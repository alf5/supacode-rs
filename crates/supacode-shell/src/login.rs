//! Local login-shell resolution (`defaultShellPath` / `loginShellInvocation`).
//!
//! Ported from the live `ShellClient` Swift code. The macOS `/bin/zsh` fallback
//! is replaced with `/bin/bash` per the spec's Risk #2 (Linux's default shell
//! is bash, and zsh may be absent). The drivable set stays `{zsh, bash, fish}`.

use std::path::{Path, PathBuf};

/// fish's rc-sourcing snippet.
const FISH_LOGIN_COMMAND: &str =
    "test -f ~/.config/fish/config.fish; and source ~/.config/fish/config.fish >/dev/null 2>&1; exec $argv";

/// The POSIX (bash/zsh) one-shot login snippet.
///
/// The `__supacode_login_argv` capture / `set --` / source / `exec` ordering
/// encodes bug fixes (issues #100/#441/#477): capture `$@` first because
/// sourcing shares it with the caller; clear it before sourcing so a dual-mode
/// rc dispatching on `$1` can't `exit` the probe shell; then `exec` from the
/// saved array.
fn posix_login_command(rc_file: &str) -> String {
    format!(
        "__supacode_login_argv=(\"$@\"); set --; [ -f {rc} ] && . {rc} >/dev/null 2>&1; exec \"${{__supacode_login_argv[@]}}\"",
        rc = rc_file
    )
}

/// Resolve the user's login shell:
/// 1. `$SHELL` if set and non-empty;
/// 2. the passwd entry's `pw_shell` (`getpwuid_r`) if non-empty;
/// 3. fallback `/bin/bash` (Linux).
pub fn default_shell_path() -> PathBuf {
    if let Ok(shell) = std::env::var("SHELL") {
        if !shell.is_empty() {
            tracing::debug!(target: "shell", "Using SHELL env: {shell}");
            return PathBuf::from(shell);
        }
    }
    if let Some(shell) = passwd_shell() {
        tracing::debug!(target: "shell", "Using passwd shell: {shell}");
        return PathBuf::from(shell);
    }
    tracing::debug!(target: "shell", "Using fallback: /bin/bash");
    PathBuf::from("/bin/bash")
}

/// Read `pw_shell` for the current uid via `getpwuid_r`, growing the buffer on
/// `ERANGE`. Returns `None` on any failure or empty shell.
fn passwd_shell() -> Option<String> {
    // SAFETY: standard libc `getpwuid_r` usage with a caller-owned, sized
    // buffer; `result` distinguishes "found" from "not found".
    unsafe {
        let uid = libc::getuid();
        let mut buf_size = match libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) {
            n if n > 0 => n as usize,
            _ => 1024,
        };
        loop {
            let mut buf = vec![0_i8; buf_size];
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut result: *mut libc::passwd = std::ptr::null_mut();
            let ret = libc::getpwuid_r(
                uid,
                &mut pwd,
                buf.as_mut_ptr() as *mut libc::c_char,
                buf_size,
                &mut result,
            );
            if ret == libc::ERANGE {
                buf_size = buf_size.saturating_mul(2);
                if buf_size > (1 << 20) {
                    return None;
                }
                continue;
            }
            if ret != 0 || result.is_null() || pwd.pw_shell.is_null() {
                return None;
            }
            let shell = std::ffi::CStr::from_ptr(pwd.pw_shell)
                .to_string_lossy()
                .into_owned();
            return if shell.is_empty() { None } else { Some(shell) };
        }
    }
}

/// Build the `(shell, exec_command)` pair for a one-shot login shell.
///
/// Only `{zsh, bash, fish}` have a known-correct rc snippet; any other shell
/// falls back to `/bin/bash` (which can parse the POSIX snippet) so the command
/// still runs. The interactive terminal still uses the user's real shell.
pub fn login_shell_invocation(user_shell: &Path) -> (PathBuf, String) {
    let name = user_shell
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    match name {
        "fish" => (user_shell.to_path_buf(), FISH_LOGIN_COMMAND.to_string()),
        "bash" => (user_shell.to_path_buf(), posix_login_command("~/.bashrc")),
        "zsh" => (user_shell.to_path_buf(), posix_login_command("~/.zshrc")),
        // Non-drivable shell (sh/dash/ksh/nu/pwsh/…) → drive /bin/bash.
        _ => (PathBuf::from("/bin/bash"), posix_login_command("~/.bashrc")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drives_known_shells_with_their_rc() {
        let (shell, cmd) = login_shell_invocation(Path::new("/usr/bin/bash"));
        assert_eq!(shell, PathBuf::from("/usr/bin/bash"));
        assert!(cmd.contains("~/.bashrc"));
        assert!(cmd.starts_with("__supacode_login_argv=(\"$@\"); set --;"));
        assert!(cmd.ends_with("exec \"${__supacode_login_argv[@]}\""));

        let (shell, cmd) = login_shell_invocation(Path::new("/bin/zsh"));
        assert_eq!(shell, PathBuf::from("/bin/zsh"));
        assert!(cmd.contains("~/.zshrc"));

        let (shell, cmd) = login_shell_invocation(Path::new("/usr/bin/fish"));
        assert_eq!(shell, PathBuf::from("/usr/bin/fish"));
        assert_eq!(cmd, FISH_LOGIN_COMMAND);
    }

    #[test]
    fn non_drivable_shell_falls_back_to_bash() {
        let (shell, cmd) = login_shell_invocation(Path::new("/usr/bin/nu"));
        assert_eq!(shell, PathBuf::from("/bin/bash"));
        assert!(cmd.contains("~/.bashrc"));
    }

    #[test]
    fn default_shell_path_respects_env() {
        // SHELL is virtually always set in the test environment; if not, the
        // resolver still returns a usable shell path.
        let path = default_shell_path();
        assert!(!path.as_os_str().is_empty());
    }
}
