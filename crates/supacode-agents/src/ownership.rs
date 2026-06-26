//! `AgentHookCommandOwnership` — decide whether a `command` string was authored
//! by Supacode (so installers may prune/replace it) vs. a user's own hook.
//!
//! Ported from `AgentHookCommandOwnership` (port spec §3.3). Ownership keys on
//! the sentinel and the legacy fingerprints, **never** on an env-var name alone
//! (`SUPACODE_SOCKET_PATH` is documented public API; matching it alone would
//! strip user-authored hooks).

use crate::hook_command::OWNERSHIP_MARKER;

pub const SOCKET_PATH_ENV_VAR: &str = "SUPACODE_SOCKET_PATH";
pub const LEGACY_CLI_PATH_ENV_VAR: &str = "SUPACODE_CLI_PATH";
pub const LEGACY_AGENT_HOOK_MARKER: &str = "agent-hook";
const LEGACY_INTEGRATION_EVENT: &str = "supacode integration event";

/// The verbatim 4-var guard used by the pre-envelope hooks.
pub const ENV_CHECK: &str = "[ -n \"${SUPACODE_SOCKET_PATH:-}\" ] && [ -n \"${SUPACODE_WORKTREE_ID:-}\" ] && [ -n \"${SUPACODE_TAB_ID:-}\" ] && [ -n \"${SUPACODE_SURFACE_ID:-}\" ]";

/// `isSupacodeManagedCommand`:
/// - `None` ⇒ false;
/// - contains the sentinel ⇒ true;
/// - else falls back to [`is_legacy_command`].
pub fn is_supacode_managed_command(cmd: Option<&str>) -> bool {
    match cmd {
        None => false,
        Some(c) if c.contains(OWNERSHIP_MARKER) => true,
        Some(c) => is_legacy_command(c),
    }
}

/// `isLegacyCommand` — only consulted when the sentinel is absent.
pub fn is_legacy_command(cmd: &str) -> bool {
    if cmd.contains(LEGACY_CLI_PATH_ENV_VAR) && cmd.contains(LEGACY_AGENT_HOOK_MARKER) {
        return true;
    }
    if cmd.contains(SOCKET_PATH_ENV_VAR) && cmd.contains(LEGACY_INTEGRATION_EVENT) {
        return true;
    }
    if cmd.contains(ENV_CHECK) {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook_command::{composite_command, OWNERSHIP_MARKER};
    use crate::hook_event::HookEvent;
    use supacode_core::SkillAgent;

    #[test]
    fn none_is_not_managed() {
        assert!(!is_supacode_managed_command(None));
    }

    #[test]
    fn sentinel_marks_managed() {
        let cmd = composite_command(&[HookEvent::Busy], false, SkillAgent::Claude);
        assert!(cmd.contains(OWNERSHIP_MARKER));
        assert!(is_supacode_managed_command(Some(&cmd)));
    }

    #[test]
    fn user_authored_hook_is_not_managed() {
        assert!(!is_supacode_managed_command(Some("echo hi && my-linter")));
    }

    #[test]
    fn legacy_cli_shim_detected() {
        assert!(is_legacy_command(
            "$SUPACODE_CLI_PATH agent-hook --event busy"
        ));
    }

    #[test]
    fn legacy_socket_hook_detected() {
        assert!(is_legacy_command(
            "[ -n \"$SUPACODE_SOCKET_PATH\" ] && supacode integration event busy"
        ));
    }

    #[test]
    fn legacy_env_check_detected() {
        assert!(is_legacy_command(ENV_CHECK));
    }

    #[test]
    fn socket_env_var_alone_is_not_managed() {
        // Documented public API: matching it alone must NOT strip user hooks.
        assert!(!is_supacode_managed_command(Some(
            "echo \"$SUPACODE_SOCKET_PATH\" > /tmp/log"
        )));
    }
}
