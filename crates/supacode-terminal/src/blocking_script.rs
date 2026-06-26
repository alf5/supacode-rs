//! Blocking-script helpers, ported from
//! `Features/Terminal/BusinessLogic/BlockingScriptRunner.swift` and
//! `Features/Terminal/Models/BlockingScriptKind.swift`.
//!
//! A blocking-script tab runs a generated wrapper that emits OSC 133 framing so
//! the app can detect command-start / command-finished-with-exit-code, then
//! keeps a read-only shell alive for inspection. This module ports the pure,
//! portable pieces — POSIX single-quote escaping, the env-var markers, and the
//! runner script text — leaving temp-dir orchestration to the manager layer.

use std::collections::HashMap;

/// POSIX single-quote escaping: `'` → `'"'"'`. Mirrors `shellSingleQuoted`.
pub fn shell_single_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

/// The fixed marker every blocking-script surface gets.
pub const BLOCKING_SCRIPT_MARKER: (&str, &str) = ("SUPACODE_BLOCKING_SCRIPT", "1");

/// Which sort of blocking-script tab this is. Equality of `Script` keys on the
/// definition id only (so a rename keeps dict keys stable) — modelled here as a
/// plain id field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockingScriptKind {
    /// A user-defined script identified by its definition id + kind raw value.
    Script {
        definition_id: String,
        kind: String,
        scope: Option<String>,
    },
    Archive,
    Delete,
}

impl BlockingScriptKind {
    /// The tab title for this kind.
    pub fn tab_title(&self) -> &str {
        match self {
            BlockingScriptKind::Script { .. } => "Script",
            BlockingScriptKind::Archive => "Archive Script",
            BlockingScriptKind::Delete => "Delete Script",
        }
    }

    /// The script definition id, if this is a `.script`.
    pub fn script_definition_id(&self) -> Option<&str> {
        match self {
            BlockingScriptKind::Script { definition_id, .. } => Some(definition_id),
            _ => None,
        }
    }

    /// `true` only for `.script` whose kind is `run` (the kind `Cmd+.` stops).
    pub fn is_run_kind(&self) -> bool {
        matches!(self, BlockingScriptKind::Script { kind, .. } if kind == "run")
    }

    /// The env markers merged onto a blocking-script surface, mirroring
    /// `surfaceEnvironmentVariables(scope:)`.
    pub fn surface_environment_variables(&self) -> HashMap<String, String> {
        let mut env = HashMap::new();
        env.insert(
            BLOCKING_SCRIPT_MARKER.0.to_string(),
            BLOCKING_SCRIPT_MARKER.1.to_string(),
        );
        match self {
            BlockingScriptKind::Script {
                definition_id,
                kind,
                scope,
            } => {
                env.insert("SUPACODE_SCRIPT_ID".to_string(), definition_id.clone());
                env.insert("SUPACODE_SCRIPT_KIND".to_string(), kind.clone());
                if let Some(scope) = scope {
                    env.insert("SUPACODE_SCRIPT_SCOPE".to_string(), scope.clone());
                }
            }
            BlockingScriptKind::Archive => {
                env.insert("SUPACODE_SCRIPT_KIND".to_string(), "archive".to_string());
            }
            BlockingScriptKind::Delete => {
                env.insert("SUPACODE_SCRIPT_KIND".to_string(), "delete".to_string());
            }
        }
        env
    }
}

/// The generated `/bin/sh` runner that frames a user script with OSC 133 and
/// keeps a read-only shell alive afterwards. Reproduces `runnerScript` from the
/// Swift source; portable as-is on Linux.
pub fn runner_script() -> &'static str {
    r#"#!/bin/sh
set -u
SUPACODE_EXIT=127
trap 'printf "\033]133;D;%d\007" "$SUPACODE_EXIT"' EXIT
trap 'exit 127' INT TERM HUP QUIT PIPE
printf '\033]133;C\007'
if [ ! -f shell-path ]; then
    printf 'supacode: missing shell-path\n' >&2
    exit 127
fi
SUPACODE_SHELL=$(cat shell-path)
"$SUPACODE_SHELL" -l script
SUPACODE_EXIT=$?
trap - EXIT
printf '\033]133;D;%d\007' "$SUPACODE_EXIT"
if [ -t 0 ]; then
    printf '\033[2mScript finished (exit code: %d). Tab is read-only.\033[0m\n' "$SUPACODE_EXIT"
    exec tail -f /dev/null
else
    exit "$SUPACODE_EXIT"
fi
"#
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_quote_escaping() {
        assert_eq!(shell_single_quoted("plain"), "'plain'");
        assert_eq!(shell_single_quoted("it's"), "'it'\"'\"'s'");
        assert_eq!(shell_single_quoted(""), "''");
    }

    #[test]
    fn script_env_markers() {
        let kind = BlockingScriptKind::Script {
            definition_id: "abc".to_string(),
            kind: "run".to_string(),
            scope: Some("worktree".to_string()),
        };
        let env = kind.surface_environment_variables();
        assert_eq!(env.get("SUPACODE_BLOCKING_SCRIPT").map(String::as_str), Some("1"));
        assert_eq!(env.get("SUPACODE_SCRIPT_ID").map(String::as_str), Some("abc"));
        assert_eq!(env.get("SUPACODE_SCRIPT_KIND").map(String::as_str), Some("run"));
        assert_eq!(env.get("SUPACODE_SCRIPT_SCOPE").map(String::as_str), Some("worktree"));
        assert!(kind.is_run_kind());
        assert_eq!(kind.script_definition_id(), Some("abc"));
    }

    #[test]
    fn archive_and_delete_markers() {
        let archive = BlockingScriptKind::Archive.surface_environment_variables();
        assert_eq!(archive.get("SUPACODE_SCRIPT_KIND").map(String::as_str), Some("archive"));
        assert_eq!(BlockingScriptKind::Delete.tab_title(), "Delete Script");
        assert!(!BlockingScriptKind::Archive.is_run_kind());
    }

    #[test]
    fn runner_emits_osc133_framing() {
        let runner = runner_script();
        assert!(runner.contains(r"\033]133;C\007"));
        assert!(runner.contains(r"\033]133;D;%d\007"));
        assert!(runner.contains("exec tail -f /dev/null"));
    }
}
