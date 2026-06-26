//! Per-agent canonical hook maps and own-file content (THE installed content).
//!
//! Ported from `ClaudeHookSettings`, `CodexHookSettings`, `KiroHookSettings`,
//! `CopilotHookSettings`, `OpenCodePluginContent`, `PiExtensionContent`
//! (port spec §2.6–§2.9). Every command is produced by the single-sourced
//! [`crate::hook_command`] generators, so the byte-for-byte `installState`
//! comparison stays self-consistent.

use serde_json::{json, Map, Value};
use supacode_core::SkillAgent;

use crate::hook_command::{
    composite_command, emit_notify_shell, emit_shell, tty_resolve_snippet, OSC_GUARD_EXPR,
    OWNERSHIP_MARKER,
};
use crate::hook_event::HookEvent;
use crate::installer::{FlatExpected, GroupedExpected};

/// One grouped `{ matcher?, hooks: [ { type, command, timeout } ] }` value.
fn group(matcher: Option<&str>, command: String, timeout: i64) -> Value {
    let mut g = Map::new();
    if let Some(m) = matcher {
        g.insert("matcher".to_string(), json!(m));
    }
    g.insert(
        "hooks".to_string(),
        json!([{ "type": "command", "command": command, "timeout": timeout }]),
    );
    Value::Object(g)
}

/// One flat Kiro `{ command, timeout_ms }` entry.
fn entry(command: String, timeout_ms: i64) -> Value {
    json!({ "command": command, "timeout_ms": timeout_ms })
}

fn composite(events: &[HookEvent], notify: bool, agent: SkillAgent) -> String {
    composite_command(events, notify, agent)
}

// ---------------------------------------------------------------------------
// Claude — ~/.claude/settings.json (grouped, PascalCase keys)
// ---------------------------------------------------------------------------

/// Matcher selecting the tools that flip Claude to awaiting-input.
pub const CLAUDE_AWAITING_INPUT_TOOL_MATCHER: &str = "AskUserQuestion|ExitPlanMode";

pub fn claude_expected() -> GroupedExpected {
    let a = SkillAgent::Claude;
    vec![
        (
            "SessionStart".into(),
            vec![group(None, composite(&[HookEvent::SessionStart], false, a), 5)],
        ),
        (
            "UserPromptSubmit".into(),
            vec![group(None, composite(&[HookEvent::Busy], false, a), 10)],
        ),
        (
            "PreToolUse".into(),
            vec![
                group(Some(""), composite(&[HookEvent::Busy], false, a), 5),
                group(
                    Some(CLAUDE_AWAITING_INPUT_TOOL_MATCHER),
                    composite(&[HookEvent::AwaitingInput], false, a),
                    5,
                ),
            ],
        ),
        (
            "PostToolUse".into(),
            vec![group(Some(""), composite(&[HookEvent::Idle], false, a), 5)],
        ),
        (
            "Notification".into(),
            vec![group(Some(""), composite(&[HookEvent::AwaitingInput], true, a), 10)],
        ),
        (
            "Stop".into(),
            vec![group(None, composite(&[HookEvent::Idle], true, a), 10)],
        ),
        (
            "SessionEnd".into(),
            vec![group(
                Some(""),
                composite(&[HookEvent::SessionEnd, HookEvent::Idle], false, a),
                5,
            )],
        ),
    ]
}

// ---------------------------------------------------------------------------
// Codex — ~/.codex/hooks.json (grouped, PascalCase keys)
// ---------------------------------------------------------------------------

pub fn codex_expected() -> GroupedExpected {
    let a = SkillAgent::Codex;
    vec![
        (
            "SessionStart".into(),
            vec![group(None, composite(&[HookEvent::SessionStart], false, a), 5)],
        ),
        (
            "UserPromptSubmit".into(),
            vec![group(None, composite(&[HookEvent::Busy], false, a), 10)],
        ),
        (
            "Stop".into(),
            vec![group(None, composite(&[HookEvent::Idle], true, a), 10)],
        ),
    ]
}

// ---------------------------------------------------------------------------
// Kiro — ~/.kiro/agents/kiro_default.json (FLAT, camelCase keys)
// ---------------------------------------------------------------------------

pub fn kiro_expected() -> FlatExpected {
    let a = SkillAgent::Kiro;
    vec![
        (
            "agentSpawn".into(),
            vec![entry(composite(&[HookEvent::SessionStart], false, a), 5000)],
        ),
        (
            "userPromptSubmit".into(),
            vec![entry(composite(&[HookEvent::Busy], false, a), 10000)],
        ),
        (
            "stop".into(),
            vec![entry(composite(&[HookEvent::Idle], true, a), 10000)],
        ),
    ]
}

/// The known default Kiro agent config written when the file is missing
/// (overrides Kiro's built-in agent entirely). Port spec §3.7.
pub fn kiro_default_agent_config() -> Value {
    json!({
        "name": "kiro_default",
        "tools": ["*"],
        "resources": [
            "file://AGENTS.md",
            "file://README.md",
            "skill://~/.kiro/skills/**/SKILL.md",
            "skill://~/.kiro/steering/**/*.md"
        ],
        "useLegacyMcpJson": true,
        "hooks": {}
    })
}

/// Kiro version support: major component must be `2`.
pub const KIRO_SUPPORTED_VERSION_PREFIX: &str = "2.";

/// Extract a `major.minor.patch`-ish version token from `kiro-cli --version`
/// output and decide whether it is supported (`2.x`).
pub fn kiro_is_supported_version(output: &str) -> bool {
    extract_version(output)
        .map(|v| v.starts_with(KIRO_SUPPORTED_VERSION_PREFIX) || v == "2")
        .unwrap_or(false)
}

fn extract_version(output: &str) -> Option<String> {
    for token in output.split(|c: char| c.is_whitespace() || c == ',') {
        let t = token.trim_start_matches('v');
        let mut chars = t.chars();
        if matches!(chars.next(), Some(c) if c.is_ascii_digit()) && t.contains('.') {
            // Keep only leading [0-9.] run.
            let v: String = t.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Copilot — ~/.copilot/hooks/supacode.json (own file)
// ---------------------------------------------------------------------------

pub const COPILOT_VERSION: i64 = 1;

fn copilot_hook(bash: String, timeout_sec: i64) -> Value {
    json!({ "type": "command", "bash": bash, "timeoutSec": timeout_sec })
}

/// Copilot's `notification` command is hand-composed (does NOT use
/// `compositeCommand`): only `permission_prompt` / `elicitation_dialog` flip to
/// awaiting-input + alert; everything else no-ops. Port spec §2.9.
pub fn copilot_notification_command() -> String {
    let a = SkillAgent::Copilot;
    format!(
        "{guard} && {{ __in=$(cat); case \"$__in\" in *permission_prompt*|*elicitation_dialog*) {tty}; {emit}; {notify} ;; esac; }} >/dev/null 2>&1 || true {marker}",
        guard = OSC_GUARD_EXPR,
        tty = tty_resolve_snippet(),
        emit = emit_shell(HookEvent::AwaitingInput, a),
        notify = emit_notify_shell(a, false),
        marker = OWNERSHIP_MARKER,
    )
}

pub fn copilot_source() -> String {
    let a = SkillAgent::Copilot;
    let mut hooks = Map::new();
    hooks.insert(
        "sessionStart".into(),
        json!([copilot_hook(composite(&[HookEvent::SessionStart], false, a), 5)]),
    );
    hooks.insert(
        "userPromptSubmitted".into(),
        json!([copilot_hook(composite(&[HookEvent::Busy], false, a), 10)]),
    );
    hooks.insert(
        "preToolUse".into(),
        json!([copilot_hook(composite(&[HookEvent::Busy], false, a), 5)]),
    );
    hooks.insert(
        "postToolUse".into(),
        json!([copilot_hook(composite(&[HookEvent::Busy], false, a), 5)]),
    );
    hooks.insert(
        "agentStop".into(),
        json!([copilot_hook(composite(&[HookEvent::Idle], true, a), 10)]),
    );
    hooks.insert(
        "sessionEnd".into(),
        json!([copilot_hook(composite(&[HookEvent::SessionEnd], false, a), 5)]),
    );
    hooks.insert(
        "notification".into(),
        json!([copilot_hook(copilot_notification_command(), 10)]),
    );
    let payload = json!({ "version": COPILOT_VERSION, "hooks": Value::Object(hooks) });
    let mut s = serde_json::to_string_pretty(&payload).unwrap();
    s.push('\n');
    s
}

// ---------------------------------------------------------------------------
// OpenCode — ~/.config/opencode/plugins/supacode-presence.js (own file)
// ---------------------------------------------------------------------------

pub const OPENCODE_PLUGIN_FILE_NAME: &str = "supacode-presence.js";

fn js_str(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

pub fn opencode_source() -> String {
    let a = SkillAgent::Opencode;
    let load = js_str(&composite(&[HookEvent::SessionStart], false, a));
    let dispose = js_str(&composite(&[HookEvent::SessionEnd, HookEvent::Idle], false, a));
    let before = js_str(&composite(&[HookEvent::Busy], false, a));
    let after = js_str(&composite(&[HookEvent::Idle], false, a));
    let ask = js_str(&composite(&[HookEvent::AwaitingInput], false, a));
    let idle = js_str(&composite(&[HookEvent::Idle], false, a));
    let replied = js_str(&composite(&[HookEvent::Busy], false, a));
    format!(
        "// {file}\n\
// Supacode OpenCode presence plugin. Each command embeds the ownership marker.\n\
export const SupacodePresence = async () => {{\n\
\x20\x20const run = (cmd) => {{\n\
\x20\x20\x20\x20try {{ require(\"child_process\").spawn(\"sh\", [\"-c\", cmd], {{ stdio: \"ignore\" }}); }} catch (_e) {{}}\n\
\x20\x20}};\n\
\x20\x20run({load});\n\
\x20\x20return {{\n\
\x20\x20\x20\x20\"tool.execute.before\": async () => run({before}),\n\
\x20\x20\x20\x20\"tool.execute.after\": async () => run({after}),\n\
\x20\x20\x20\x20\"permission.ask\": async () => run({ask}),\n\
\x20\x20\x20\x20dispose: async () => run({dispose}),\n\
\x20\x20\x20\x20event: async ({{ event }}) => {{\n\
\x20\x20\x20\x20\x20\x20if (event && event.type === \"session.idle\") run({idle});\n\
\x20\x20\x20\x20\x20\x20if (event && event.type === \"permission.replied\") run({replied});\n\
\x20\x20\x20\x20}},\n\
\x20\x20}};\n\
}};\n",
        file = OPENCODE_PLUGIN_FILE_NAME,
        load = load,
        before = before,
        after = after,
        ask = ask,
        dispose = dispose,
        idle = idle,
        replied = replied,
    )
}

// ---------------------------------------------------------------------------
// Pi — ~/.pi/agent/extensions/supacode/index.ts (own file)
// ---------------------------------------------------------------------------

pub const PI_EXTENSION_DIRECTORY_NAME: &str = "supacode";
/// Pi's ownership marker is the first-line block comment (NOT the shell sentinel).
pub const PI_OWNERSHIP_MARKER: &str = "/* supacode-managed-extension */";

pub fn pi_source() -> String {
    use crate::osc::{NOTIFY_BODY_BYTE_BUDGET, NOTIFY_TITLE_BYTE_BUDGET};
    format!(
        "{marker}\n\
// Supacode Pi extension: re-implements the OSC 3008 presence emit in TS.\n\
import {{ writeFileSync }} from \"node:fs\";\n\
\n\
const AGENT = \"pi\";\n\
const TITLE_BUDGET = {title_budget};\n\
const BODY_BUDGET = {body_budget};\n\
const SURFACE = process.env.SUPACODE_SURFACE_ID;\n\
\n\
const localPidSuffix = () =>\n\
\x20\x20process.env.SUPACODE_SOCKET_PATH ? `;pid=${{process.pid}}` : \"\";\n\
\n\
const emit = (event: string) => {{\n\
\x20\x20if (!SURFACE) return;\n\
\x20\x20const action = event === \"session_end\" ? \"end\" : \"start\";\n\
\x20\x20const seq = `\\u001b]3008;${{action}}=${{AGENT}};event=${{event}}${{localPidSuffix()}}\\u001b\\\\`;\n\
\x20\x20try {{ writeFileSync(\"/dev/tty\", seq); }} catch (_e) {{}}\n\
}};\n\
\n\
const notifyField = (value: string, budget: number) => {{\n\
\x20\x20let s = JSON.stringify(value).slice(1, -1);\n\
\x20\x20const bytes = Buffer.from(s, \"utf8\").subarray(0, budget);\n\
\x20\x20return bytes.toString(\"base64\");\n\
}};\n\
\n\
const notify = (title: string, body: string) => {{\n\
\x20\x20if (!SURFACE) return;\n\
\x20\x20const t = notifyField(title, TITLE_BUDGET);\n\
\x20\x20const b = notifyField(body, BODY_BUDGET);\n\
\x20\x20const seq = `\\u001b]3008;start=${{AGENT}};kind=notify;title=${{t}};body=${{b}}\\u001b\\\\`;\n\
\x20\x20try {{ writeFileSync(\"/dev/tty\", seq); }} catch (_e) {{}}\n\
}};\n\
\n\
export default {{\n\
\x20\x20onLoad() {{ emit(\"session_start\"); }},\n\
\x20\x20agent_start() {{ emit(\"busy\"); }},\n\
\x20\x20agent_end(lastAssistantText: string) {{ emit(\"idle\"); notify(\"Pi\", lastAssistantText || \"\"); }},\n\
\x20\x20session_shutdown() {{ emit(\"session_end\"); emit(\"idle\"); }},\n\
}};\n",
        marker = PI_OWNERSHIP_MARKER,
        title_budget = NOTIFY_TITLE_BYTE_BUDGET,
        body_budget = NOTIFY_BODY_BYTE_BUDGET,
    )
}

// ---------------------------------------------------------------------------
// Codex config.toml `[features]` flag walking (port spec §3.7)
// ---------------------------------------------------------------------------

/// The state of the Codex `[features]` hooks flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeaturesConfigState {
    /// Neither the new nor the legacy flag.
    Absent,
    /// Only the new `hooks = true`.
    UpToDate,
    /// The legacy `codex_hooks = true` is present.
    Legacy,
}

const FEATURES_SECTION: &str = "features";

/// Parse a `[features]` section header, stripping a trailing `# comment` and
/// requiring `[...]`. Returns the trimmed inner name.
fn section_name(line: &str) -> Option<String> {
    let no_comment = match line.find('#') {
        Some(i) => &line[..i],
        None => line,
    };
    let trimmed = no_comment.trim();
    let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?;
    Some(inner.trim().to_string())
}

fn line_sets_flag(line: &str, flag: &str) -> bool {
    let trimmed = line.trim_start();
    // `^\s*<flag>\s*=\s*true\b`
    if let Some(rest) = trimmed.strip_prefix(flag) {
        let rest = rest.trim_start();
        if let Some(rest) = rest.strip_prefix('=') {
            let rest = rest.trim_start();
            return rest == "true"
                || rest.starts_with("true ")
                || rest.starts_with("true\t")
                || rest.starts_with("true#");
        }
    }
    false
}

/// `featuresConfigState(toml)` — walk lines, tracking whether inside
/// `[features]`.
pub fn features_config_state(toml: &str) -> FeaturesConfigState {
    let mut in_features = false;
    let mut has_new = false;
    let mut has_legacy = false;
    for line in toml.lines() {
        if let Some(name) = section_name(line) {
            in_features = name == FEATURES_SECTION;
            continue;
        }
        if in_features {
            if line_sets_flag(line, "codex_hooks") {
                has_legacy = true;
            }
            if line_sets_flag(line, "hooks") {
                has_new = true;
            }
        }
    }
    if has_legacy {
        FeaturesConfigState::Legacy
    } else if has_new {
        FeaturesConfigState::UpToDate
    } else {
        FeaturesConfigState::Absent
    }
}

/// Ensure `[features] hooks = true` is present and the legacy `codex_hooks = true`
/// is stripped. Appends a `[features]` section if absent. Idempotent.
pub fn enable_hooks_flag(toml: &str) -> String {
    let stripped = rewrite_features(toml, /*remove_legacy=*/ true, /*remove_new=*/ false);
    if features_config_state(&stripped) == FeaturesConfigState::UpToDate {
        return stripped;
    }
    // Append (or create) a [features] section with hooks = true.
    let mut out = stripped;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("[features]\nhooks = true\n");
    out
}

/// Strip `hooks = true` from `[features]` (rollback path).
pub fn disable_hooks_flag(toml: &str) -> String {
    rewrite_features(toml, /*remove_legacy=*/ false, /*remove_new=*/ true)
}

fn rewrite_features(toml: &str, remove_legacy: bool, remove_new: bool) -> String {
    let mut in_features = false;
    let mut out_lines: Vec<&str> = Vec::new();
    for line in toml.lines() {
        if section_name(line).is_some() {
            in_features = section_name(line).as_deref() == Some(FEATURES_SECTION);
            out_lines.push(line);
            continue;
        }
        if in_features {
            if remove_legacy && line_sets_flag(line, "codex_hooks") {
                continue;
            }
            if remove_new && line_sets_flag(line, "hooks") {
                continue;
            }
        }
        out_lines.push(line);
    }
    let mut result = out_lines.join("\n");
    if toml.ends_with('\n') && !result.is_empty() {
        result.push('\n');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook_command::OWNERSHIP_MARKER;

    #[test]
    fn claude_has_all_seven_events_with_ordered_pretooluse() {
        let exp = claude_expected();
        let keys: Vec<&str> = exp.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "PostToolUse",
                "Notification",
                "Stop",
                "SessionEnd"
            ]
        );
        // PreToolUse: matcher "" busy first, then named-matcher awaiting.
        let pre = &exp[2].1;
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0]["matcher"], json!(""));
        assert!(pre[0]["hooks"][0]["command"].as_str().unwrap().contains("event=busy"));
        assert_eq!(pre[1]["matcher"], json!(CLAUDE_AWAITING_INPUT_TOOL_MATCHER));
        assert!(pre[1]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains("event=awaiting_input"));
    }

    #[test]
    fn claude_session_start_omits_matcher() {
        let exp = claude_expected();
        let ss = &exp[0].1[0];
        assert!(ss.get("matcher").is_none());
    }

    #[test]
    fn claude_session_end_is_composite_two_events_no_notify() {
        let exp = claude_expected();
        let se = &exp[6].1[0];
        let cmd = se["hooks"][0]["command"].as_str().unwrap();
        assert!(cmd.contains("event=session_end"));
        assert!(cmd.contains("event=idle"));
        assert!(!cmd.contains("kind=notify"));
    }

    #[test]
    fn copilot_source_is_self_consistent_and_marked() {
        let s = copilot_source();
        assert!(s.contains(OWNERSHIP_MARKER));
        assert!(s.contains("\"version\": 1"));
        // Generating twice is byte-stable (needed for byte-for-byte installState).
        assert_eq!(s, copilot_source());
        // Notification only flips on permission_prompt / elicitation_dialog.
        assert!(s.contains("permission_prompt"));
        assert!(s.contains("elicitation_dialog"));
    }

    #[test]
    fn opencode_source_embeds_marker_and_is_stable() {
        let s = opencode_source();
        assert!(s.contains(OWNERSHIP_MARKER));
        assert!(s.contains("tool.execute.before"));
        assert!(s.contains("permission.ask"));
        assert_eq!(s, opencode_source());
    }

    #[test]
    fn pi_source_first_line_is_marker() {
        let s = pi_source();
        assert!(s.starts_with(PI_OWNERSHIP_MARKER));
        assert!(s.contains("kind=notify"));
        assert_eq!(s, pi_source());
    }

    #[test]
    fn features_state_classification() {
        assert_eq!(features_config_state(""), FeaturesConfigState::Absent);
        assert_eq!(
            features_config_state("[features]\nhooks = true\n"),
            FeaturesConfigState::UpToDate
        );
        assert_eq!(
            features_config_state("[features]\ncodex_hooks = true\n"),
            FeaturesConfigState::Legacy
        );
        // A flag outside [features] does not count.
        assert_eq!(
            features_config_state("[other]\nhooks = true\n"),
            FeaturesConfigState::Absent
        );
        // Section header with a trailing comment is still recognized.
        assert_eq!(
            features_config_state("[features]  # opts\nhooks = true\n"),
            FeaturesConfigState::UpToDate
        );
    }

    #[test]
    fn enable_flag_is_idempotent_and_strips_legacy() {
        let toml = "[features]\ncodex_hooks = true\n";
        let enabled = enable_hooks_flag(toml);
        assert_eq!(features_config_state(&enabled), FeaturesConfigState::UpToDate);
        assert!(!enabled.contains("codex_hooks"));
        // Idempotent.
        assert_eq!(enable_hooks_flag(&enabled), enabled);

        // From empty config, appends a [features] section.
        let fresh = enable_hooks_flag("");
        assert_eq!(features_config_state(&fresh), FeaturesConfigState::UpToDate);

        // Preserves unrelated sections/keys.
        let with_other = "[model]\nname = \"o1\"\n\n[features]\nfoo = true\n";
        let enabled = enable_hooks_flag(with_other);
        assert!(enabled.contains("[model]"));
        assert!(enabled.contains("name = \"o1\""));
        assert!(enabled.contains("foo = true"));
        assert_eq!(features_config_state(&enabled), FeaturesConfigState::UpToDate);
    }

    #[test]
    fn disable_flag_strips_only_new_hooks() {
        let toml = "[features]\nhooks = true\nfoo = true\n";
        let disabled = disable_hooks_flag(toml);
        assert!(!disabled.contains("hooks = true"));
        assert!(disabled.contains("foo = true"));
    }

    #[test]
    fn kiro_version_detection() {
        assert!(kiro_is_supported_version("kiro-cli 2.1.0"));
        assert!(kiro_is_supported_version("2.0.5"));
        assert!(!kiro_is_supported_version("kiro-cli 1.9.0"));
        assert!(!kiro_is_supported_version("nonsense"));
    }
}
