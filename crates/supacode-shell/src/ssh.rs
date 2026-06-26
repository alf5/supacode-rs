//! Pure SSH command builder (`SSHCommand`), ported from
//! `SupacodeSettingsShared/Support/SSHCommand.swift`.
//!
//! No I/O. Two output shapes:
//! - [`invocation`] → `(/usr/bin/ssh, [args])` for [`crate::ShellClient`] /
//!   `Process`: the remote command is a **single** argv element (one quoting
//!   level, re-parsed remote-side).
//! - [`command_line`] / [`command_line_with`] → a single `String` for a local
//!   `/bin/sh -c` (the PTY/Ghostty surface command): the remote command is
//!   **additionally** shell-quoted for the local shell (two quoting levels).

use std::collections::BTreeMap;
use std::path::PathBuf;

use supacode_core::RemoteHost;

/// Absolute path to the `ssh` binary.
pub const SSH_EXECUTABLE_PATH: &str = "/usr/bin/ssh";

/// Control-socket path template. `ssh` expands `~` and `%C` (its short hash of
/// local/remote/port/user) itself, keeping the socket name under the `sun_path`
/// limit.
pub const DEFAULT_CONTROL_PATH: &str = "~/.ssh/supacode-%C";

/// [`PathBuf`] form of [`SSH_EXECUTABLE_PATH`].
pub fn ssh_executable_path() -> PathBuf {
    PathBuf::from(SSH_EXECUTABLE_PATH)
}

/// [`DEFAULT_CONTROL_PATH`] as an owned `String`.
pub fn default_control_path() -> String {
    DEFAULT_CONTROL_PATH.to_string()
}

/// Connection-multiplexing options shared across every call so N git calls plus
/// the terminal reuse one connection (one auth/FIDO touch).
pub fn control_options(control_path: &str) -> Vec<String> {
    vec![
        "-o".into(),
        "ControlMaster=auto".into(),
        "-o".into(),
        format!("ControlPath={control_path}"),
        "-o".into(),
        "ControlPersist=10m".into(),
    ]
}

/// Fail-fast, non-interactive option profile for launch-time probes. A live
/// ControlMaster bypasses auth, so the warm case is still fast.
pub fn background_probe_options() -> Vec<String> {
    [
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=2",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// POSIX single-quote a value: `'` + value-with-`'`→`'\''` + `'`.
///
/// e.g. `echo hi` → `'echo hi'`; `echo 'hi'` → `'echo '\''hi'\'''`.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Build the remote command string: each of `[executable] + arguments` is
/// shell-quoted and space-joined. With a working directory, wraps as
/// `cd -- <wd> && exec <invocation>` (`exec` so signals/exit map through).
pub fn remote_command(executable: &str, arguments: &[String], working_directory: Option<&str>) -> String {
    let mut parts = vec![executable.to_string()];
    parts.extend(arguments.iter().cloned());
    let invocation = parts
        .iter()
        .map(|p| shell_quote(p))
        .collect::<Vec<_>>()
        .join(" ");
    match working_directory {
        Some(wd) => format!("cd -- {} && exec {}", shell_quote(wd), invocation),
        None => invocation,
    }
}

/// Wrap a remote command in a one-shot **login shell** so the full
/// profile-sourced PATH is restored: `exec "$SHELL" -l -c '<script>'`.
pub fn login_shell_wrapped(script: &str) -> String {
    format!("exec \"$SHELL\" -l -c {}", shell_quote(script))
}

/// Like [`login_shell_wrapped`] but with positional args (becoming `$0,$1,…` in
/// the `-c` script) and a leading `env` prefix for environment variables set
/// **before** the shell sources its profile.
pub fn login_shell_wrapped_with(
    script: &str,
    positional_arguments: &[String],
    environment: &BTreeMap<String, String>,
) -> String {
    let mut out = format!(
        "exec {}\"$SHELL\" -l -c {}",
        environment_prefix(environment),
        shell_quote(script)
    );
    for arg in positional_arguments {
        out.push(' ');
        out.push_str(&shell_quote(arg));
    }
    out
}

/// `""` when empty; else `env K1='v1' K2='v2' ` (sorted by key, values quoted,
/// trailing space). Keys are fixed identifiers, left unquoted.
pub fn environment_prefix(environment: &BTreeMap<String, String>) -> String {
    if environment.is_empty() {
        return String::new();
    }
    let body = environment
        .iter()
        .map(|(k, v)| format!("{k}={}", shell_quote(v)))
        .collect::<Vec<_>>()
        .join(" ");
    format!("env {body} ")
}

/// Build `(/usr/bin/ssh, [args])`. The remote command is a single argv element.
///
/// `args = control_options ++ extra_options ++ (allocate_tty? ["-tt"]) ++
/// host.ssh_option_arguments ++ [host.ssh_destination] ++
/// [login_shell_wrapped(remote_command(...))]`.
pub fn invocation(
    host: &RemoteHost,
    executable: &str,
    arguments: &[String],
    working_directory: Option<&str>,
    allocate_tty: bool,
    control_path: &str,
    extra_options: &[String],
) -> (PathBuf, Vec<String>) {
    let mut args = control_options(control_path);
    args.extend(extra_options.iter().cloned());
    if allocate_tty {
        args.push("-tt".into());
    }
    args.extend(host.ssh_option_arguments());
    args.push(host.ssh_destination());
    args.push(login_shell_wrapped(&remote_command(
        executable,
        arguments,
        working_directory,
    )));
    (ssh_executable_path(), args)
}

/// `invocation` with the defaults the live transport uses (`allocate_tty=false`,
/// the default control path).
pub fn invocation_default(
    host: &RemoteHost,
    executable: &str,
    arguments: &[String],
    working_directory: Option<&str>,
    extra_options: &[String],
) -> (PathBuf, Vec<String>) {
    invocation(
        host,
        executable,
        arguments,
        working_directory,
        false,
        &default_control_path(),
        extra_options,
    )
}

/// Build a single `String` for a local `/bin/sh -c` (the PTY surface command).
/// The wrapped command is shell-quoted **again** (two quoting levels); the fixed
/// option tokens stay unquoted so ssh still expands `~`/`%C`.
pub fn command_line(
    host: &RemoteHost,
    remote_command: &str,
    allocate_tty: bool,
    control_path: &str,
) -> String {
    let mut tokens = vec![SSH_EXECUTABLE_PATH.to_string()];
    tokens.extend(control_options(control_path));
    if allocate_tty {
        tokens.push("-tt".into());
    }
    tokens.extend(host.ssh_option_arguments());
    tokens.push(host.ssh_destination());
    tokens.push(shell_quote(&login_shell_wrapped(remote_command)));
    tokens.join(" ")
}

/// [`command_line`] with positional args + environment.
pub fn command_line_with(
    host: &RemoteHost,
    remote_script: &str,
    positional_arguments: &[String],
    environment: &BTreeMap<String, String>,
    allocate_tty: bool,
    control_path: &str,
) -> String {
    let mut tokens = vec![SSH_EXECUTABLE_PATH.to_string()];
    tokens.extend(control_options(control_path));
    if allocate_tty {
        tokens.push("-tt".into());
    }
    tokens.extend(host.ssh_option_arguments());
    tokens.push(host.ssh_destination());
    tokens.push(shell_quote(&login_shell_wrapped_with(
        remote_script,
        positional_arguments,
        environment,
    )));
    tokens.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> RemoteHost {
        RemoteHost::new("devbox", None, None)
    }

    #[test]
    fn shell_quote_basic_and_embedded() {
        assert_eq!(shell_quote("echo hi"), "'echo hi'");
        assert_eq!(shell_quote("echo 'hi'"), r"'echo '\''hi'\'''");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn control_and_probe_options_are_stable() {
        assert_eq!(
            control_options(DEFAULT_CONTROL_PATH),
            vec![
                "-o",
                "ControlMaster=auto",
                "-o",
                "ControlPath=~/.ssh/supacode-%C",
                "-o",
                "ControlPersist=10m",
            ]
        );
        assert_eq!(
            background_probe_options(),
            vec![
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ServerAliveInterval=5",
                "-o",
                "ServerAliveCountMax=2",
            ]
        );
    }

    #[test]
    fn remote_command_with_and_without_cwd() {
        assert_eq!(
            remote_command("/usr/bin/git", &["status".into()], None),
            "'/usr/bin/git' 'status'"
        );
        assert_eq!(
            remote_command("/usr/bin/git", &["status".into()], Some("/srv/x")),
            "cd -- '/srv/x' && exec '/usr/bin/git' 'status'"
        );
    }

    #[test]
    fn login_shell_wrapped_quotes_once() {
        assert_eq!(
            login_shell_wrapped("echo hi"),
            r#"exec "$SHELL" -l -c 'echo hi'"#
        );
    }

    #[test]
    fn environment_prefix_sorts_and_quotes() {
        let mut env = BTreeMap::new();
        env.insert("ZED".to_string(), "z v".to_string());
        env.insert("ABC".to_string(), "a'b".to_string());
        // Sorted by key; values quoted; trailing space.
        assert_eq!(environment_prefix(&env), r"env ABC='a'\''b' ZED='z v' ");
        assert_eq!(environment_prefix(&BTreeMap::new()), "");
    }

    #[test]
    fn invocation_assembles_exact_token_list() {
        let (exe, args) = invocation_default(&host(), "/usr/bin/git", &["status".into()], None, &[]);
        assert_eq!(exe, PathBuf::from("/usr/bin/ssh"));

        // The remote command is a single argv element, login-shell wrapped, with
        // exactly one quoting level.
        let last = r#"exec "$SHELL" -l -c ''\''/usr/bin/git'\'' '\''status'\'''"#;
        assert_eq!(
            args,
            vec![
                "-o".to_string(),
                "ControlMaster=auto".into(),
                "-o".into(),
                "ControlPath=~/.ssh/supacode-%C".into(),
                "-o".into(),
                "ControlPersist=10m".into(),
                "devbox".into(),
                last.into(),
            ]
        );
    }

    #[test]
    fn invocation_includes_port_and_extra_and_cwd() {
        let host = RemoteHost::new("h", Some("alice".into()), Some(2222));
        let (_, args) = invocation_default(
            &host,
            "/bin/sh",
            &["-c".into(), "ls".into()],
            Some("/work"),
            &background_probe_options(),
        );
        // Control options, then extra (probe) options, then -p 2222, then dest.
        assert!(args.contains(&"BatchMode=yes".to_string()));
        let port_idx = args.iter().position(|a| a == "-p").unwrap();
        assert_eq!(args[port_idx + 1], "2222");
        assert_eq!(args[args.len() - 2], "alice@h");
        // The last arg is the login-shell-wrapped, single-quoted remote command
        // (the inner `cd -- '/work'` quotes are escaped by the outer quoting).
        let last = args.last().unwrap();
        assert!(last.starts_with(r#"exec "$SHELL" -l -c "#));
        assert!(last.contains("cd --"));
        assert!(last.contains("/work"));
    }

    #[test]
    fn command_line_quotes_twice_and_allocates_tty() {
        let line = command_line(&host(), "echo hi", true, DEFAULT_CONTROL_PATH);
        assert!(line.starts_with("/usr/bin/ssh -o ControlMaster=auto"));
        assert!(line.contains(" -tt "));
        assert!(line.ends_with(&shell_quote(&login_shell_wrapped("echo hi"))));
    }

    #[test]
    fn command_line_with_positionals_and_env() {
        let mut env = BTreeMap::new();
        env.insert("K".to_string(), "v".to_string());
        let line = command_line_with(
            &host(),
            "run.sh",
            &["arg1".into()],
            &env,
            true,
            DEFAULT_CONTROL_PATH,
        );
        let expected_tail = shell_quote(&login_shell_wrapped_with(
            "run.sh",
            &["arg1".into()],
            &env,
        ));
        assert!(line.ends_with(&expected_tail));
        assert!(expected_tail.contains("env K="));
    }
}
