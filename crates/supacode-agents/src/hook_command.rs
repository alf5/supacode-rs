//! `AgentHookSettingsCommand` — the composite shell one-liner installed into
//! each agent's settings, plus the per-step emit generators.
//!
//! Ported from `AgentHookSettingsCommand.swift` (port spec §3.2). The exact
//! bytes are load-bearing: `installState` compares the installed `command`
//! strings against the freshly-generated expected set, so emit/notify/tty/awk
//! are single-sourced here exactly as Swift does.

use supacode_core::SkillAgent;

use crate::hook_event::HookEvent;
use crate::osc::{
    action_for, NOTIFY_BODY_BYTE_BUDGET, NOTIFY_BODY_KEYS, NOTIFY_TITLE_BYTE_BUDGET,
};

/// The trailing shell-comment sentinel marking a command as Supacode-owned.
pub const OWNERSHIP_MARKER: &str = "# supacode-managed-hook";

/// The no-op-outside-Supacode gate. Guard first so `ps` never runs outside
/// Supacode.
pub const OSC_GUARD_EXPR: &str = "[ -n \"${SUPACODE_SURFACE_ID:-}\" ]";

/// `keys=` arg for the notify title extraction.
pub const NOTIFY_TITLE_KEYS: &str = "title";

/// Resolve the parent agent's tty via `ps` (hooks run with no controlling
/// terminal). Linux prints `pts/5`, macOS `ttys039`; the `*[0-9]*` case adds
/// `/dev/`; a no-tty parent (`??`) falls back to `/dev/tty`.
pub fn tty_resolve_snippet() -> &'static str {
    "__tty=$(ps -o tty= -p \"$PPID\" 2>/dev/null | tr -d '[:space:]'); \
case \"$__tty\" in *[0-9]*) __tty=\"/dev/${__tty#/dev/}\";; *) __tty=\"/dev/tty\";; esac"
}

/// A portable awk (no `jq`/`python`, works over SSH) extracting one flat
/// top-level JSON string value for the first matching key (precedence list
/// `keys`, comma-separated), copying the raw escaped value up to the first
/// unescaped `"`, byte-capped to `budget`. Run under `LC_ALL=C` so
/// `length`/`substr` are byte-based. Contains no single quotes so it can be
/// embedded inside a single-quoted shell argument.
pub fn notify_extract_awk() -> &'static str {
    "BEGIN{n=split(keys,ks,\",\")} {buf=buf $0} END{for(i=1;i<=n;i++){key=\"\\\"\"ks[i]\"\\\"\";p=index(buf,key);if(p==0)continue;rest=substr(buf,p+length(key));c=index(rest,\":\");if(c==0)continue;rest=substr(rest,c+1);sub(/^[ \\t\\r\\n]+/,\"\",rest);if(substr(rest,1,1)!=\"\\\"\")continue;rest=substr(rest,2);out=\"\";e=0;L=length(rest);for(j=1;j<=L;j++){ch=substr(rest,j,1);if(e){out=out ch;e=0;continue}if(ch==\"\\\\\"){out=out ch;e=1;continue}if(ch==\"\\\"\")break;out=out ch}if(length(out)>budget)out=substr(out,1,budget);printf \"%s\",out;exit}}"
}

/// `emitShell(event:agent:)` — print one presence OSC. The `;pid=$PPID` suffix
/// is gated on `SUPACODE_SOCKET_PATH` (set only locally), so a remote (SSH) hook
/// carries no pid.
pub fn emit_shell(event: HookEvent, agent: SkillAgent) -> String {
    format!(
        "__sp=\"\"; [ -n \"${{SUPACODE_SOCKET_PATH:-}}\" ] && __sp=\";pid=$PPID\"; \
printf '\\033]3008;{action}={agent};event={event}%s\\033\\\\' \"$__sp\" > \"$__tty\"",
        action = action_for(event),
        agent = agent.raw(),
        event = event.raw(),
    )
}

/// `emitNotifyShell(agent:readsStdin:)` — read the hook's stdin JSON once,
/// extract a title + body via the portable awk, base64 them, and print a
/// `kind=notify` OSC. When `reads_stdin` is false `$__in` was already captured
/// by the caller (Copilot's notification path).
pub fn emit_notify_shell(agent: SkillAgent, reads_stdin: bool) -> String {
    let prefix = if reads_stdin { "__in=$(cat); " } else { "" };
    format!(
        "{prefix}__t=$(printf '%s' \"$__in\" | LC_ALL=C awk -v keys=\"{tkeys}\" -v budget={tb} '{awk}' | base64 | tr -d '\\n'); \
__b=$(printf '%s' \"$__in\" | LC_ALL=C awk -v keys=\"{bkeys}\" -v budget={bb} '{awk}' | base64 | tr -d '\\n'); \
printf '\\033]3008;start={agent};kind=notify;title=%s;body=%s\\033\\\\' \"$__t\" \"$__b\" > \"$__tty\"",
        prefix = prefix,
        tkeys = NOTIFY_TITLE_KEYS,
        tb = NOTIFY_TITLE_BYTE_BUDGET,
        bkeys = NOTIFY_BODY_KEYS.join(","),
        bb = NOTIFY_BODY_BYTE_BUDGET,
        awk = notify_extract_awk(),
        agent = agent.raw(),
    )
}

/// `compositeCommand(events:forwardStdinAsNotification:agent:)` (port spec §3.2):
/// ```text
/// <guard> && { <tty>; <emit…>; [<notify>] } >/dev/null 2>&1 || true # supacode-managed-hook
/// ```
/// Precondition: at least one of `events` / `forward_stdin_as_notification`.
pub fn composite_command(
    events: &[HookEvent],
    forward_stdin_as_notification: bool,
    agent: SkillAgent,
) -> String {
    debug_assert!(
        !events.is_empty() || forward_stdin_as_notification,
        "composite_command needs at least one event or notify"
    );
    let mut steps: Vec<String> = Vec::with_capacity(events.len() + 2);
    steps.push(tty_resolve_snippet().to_string());
    for &event in events {
        steps.push(emit_shell(event, agent));
    }
    if forward_stdin_as_notification {
        steps.push(emit_notify_shell(agent, true));
    }
    let body = steps.join("; ");
    format!(
        "{guard} && {{ {body} }} >/dev/null 2>&1 || true {marker}",
        guard = OSC_GUARD_EXPR,
        body = body,
        marker = OWNERSHIP_MARKER,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_has_guard_marker_and_steps_in_order() {
        let cmd = composite_command(&[HookEvent::Busy], false, SkillAgent::Claude);
        assert!(cmd.starts_with(OSC_GUARD_EXPR));
        assert!(cmd.ends_with(OWNERSHIP_MARKER));
        assert!(cmd.contains(">/dev/null 2>&1 || true"));
        // tty resolve first, then the emit.
        let tty_idx = cmd.find("__tty=$(ps").unwrap();
        let emit_idx = cmd.find("event=busy").unwrap();
        assert!(tty_idx < emit_idx);
    }

    #[test]
    fn emit_shell_gates_pid_on_socket_path() {
        let cmd = emit_shell(HookEvent::Idle, SkillAgent::Codex);
        assert!(cmd.contains("[ -n \"${SUPACODE_SOCKET_PATH:-}\" ] && __sp=\";pid=$PPID\""));
        assert!(cmd.contains("\\033]3008;start=codex;event=idle%s\\033\\\\"));
    }

    #[test]
    fn session_end_emit_uses_end_action() {
        let cmd = emit_shell(HookEvent::SessionEnd, SkillAgent::Claude);
        assert!(cmd.contains("\\033]3008;end=claude;event=session_end%s"));
    }

    #[test]
    fn notify_step_reads_stdin_by_default() {
        let with = emit_notify_shell(SkillAgent::Claude, true);
        assert!(with.starts_with("__in=$(cat); "));
        let without = emit_notify_shell(SkillAgent::Copilot, false);
        assert!(!without.starts_with("__in=$(cat)"));
        assert!(without.contains("kind=notify;title=%s;body=%s"));
    }

    #[test]
    fn composite_multi_event_emits_each() {
        let cmd = composite_command(
            &[HookEvent::SessionEnd, HookEvent::Idle],
            false,
            SkillAgent::Opencode,
        );
        assert!(cmd.contains("event=session_end"));
        assert!(cmd.contains("event=idle"));
        assert!(cmd.find("event=session_end").unwrap() < cmd.find("event=idle").unwrap());
    }

    #[test]
    fn awk_program_has_no_single_quotes() {
        // It is embedded inside a single-quoted shell argument.
        assert!(!notify_extract_awk().contains('\''));
    }

    #[test]
    fn notify_command_is_single_quote_safe_overall() {
        // The composite for a notify-bearing event must remain runnable: the awk
        // is wrapped in '…' and must not itself contain '.
        let cmd = composite_command(&[HookEvent::Idle], true, SkillAgent::Kiro);
        // The only single quotes are the shell wrappers around printf/awk/tr.
        assert!(cmd.contains("LC_ALL=C awk -v keys=\"title\""));
        assert!(cmd.contains("| base64 | tr -d '\\n'"));
    }
}
