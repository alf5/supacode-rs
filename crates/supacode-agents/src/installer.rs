//! Generic JSON hook-file IO + the grouped / flat / own-file installer
//! algorithms shared by the per-agent installers.
//!
//! Ported from `JSONHookSettingsFile`, `AgentHookSettingsFileInstaller`,
//! `KiroHookSettingsFileInstaller`, and the own-file installers
//! (port spec §3.4–§3.7).

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{AgentError, AgentResult};
use crate::ownership::is_supacode_managed_command;

/// Installed/outdated/not-installed (`ComponentInstallState` /
/// `AgentIntegrationState`, port spec §2.10). `outdated` ⇒ "some present, set
/// differs / stale". Serializes camelCase for the Tauri/JS UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallState {
    NotInstalled,
    Installed,
    Outdated,
}

/// Aggregate a set of component states the way `AgentIntegration.state()` does:
/// all installed ⇒ installed; all not-installed ⇒ not-installed; else outdated.
pub fn aggregate_states(states: &[InstallState]) -> InstallState {
    if states.is_empty() {
        return InstallState::NotInstalled;
    }
    if states.iter().all(|s| *s == InstallState::Installed) {
        InstallState::Installed
    } else if states.iter().all(|s| *s == InstallState::NotInstalled) {
        InstallState::NotInstalled
    } else {
        InstallState::Outdated
    }
}

// ---------------------------------------------------------------------------
// JSONHookSettingsFile
// ---------------------------------------------------------------------------

/// `load(url)` — file-not-found ⇒ `{}` (fresh install); root must be an object.
pub fn load_object(path: &Path) -> AgentResult<Map<String, Value>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|e| AgentError::InvalidJson(e.to_string()))?;
            match value {
                Value::Object(map) => Ok(map),
                _ => Err(AgentError::InvalidRootObject),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(AgentError::io(e)),
    }
}

/// `write(object, url)` — create parent dirs, encode pretty + sorted-keys
/// (serde_json's `Map` is a `BTreeMap`, so keys are already sorted), write
/// atomically (temp + rename).
pub fn write_object(object: &Map<String, Value>, path: &Path) -> AgentResult<()> {
    let pretty = serde_json::to_string_pretty(&Value::Object(object.clone()))
        .map_err(|e| AgentError::InvalidJson(e.to_string()))?;
    write_atomic(path, pretty.as_bytes())
}

/// Atomic write: create parent dir, write a sibling temp file, then rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> AgentResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(AgentError::io)?;
    }
    let tmp = temp_sibling(path);
    std::fs::write(&tmp, bytes).map_err(AgentError::io)?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        AgentError::io(e)
    })
}

fn temp_sibling(path: &Path) -> std::path::PathBuf {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tmp".to_string());
    path.with_file_name(format!(".{name}.supacode-{pid}-{nanos}.tmp"))
}

// ---------------------------------------------------------------------------
// Grouped installer (Claude / Codex): hooks → { event: [ { matcher?, hooks:[…] } ] }
// ---------------------------------------------------------------------------

/// A `(event, [group])` expected entry. Each `group` is a JSON object
/// `{ matcher?, hooks: [ { type, command, timeout } ] }`.
pub type GroupedExpected = Vec<(String, Vec<Value>)>;

/// Collect every `command` string under `expected`'s groups.
fn grouped_expected_commands(expected: &GroupedExpected) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for (_event, groups) in expected {
        for group in groups {
            collect_group_commands(group, &mut set, /*managed_only=*/ false);
        }
    }
    set
}

/// Collect `command` strings under an installed `hooks` object, optionally
/// filtering to Supacode-managed ones.
fn grouped_installed_commands(
    object: &Map<String, Value>,
    managed_only: bool,
) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Some(Value::Object(hooks)) = object.get("hooks") {
        for (_event, value) in hooks {
            if let Value::Array(groups) = value {
                for group in groups {
                    collect_group_commands(group, &mut set, managed_only);
                }
            }
        }
    }
    set
}

fn collect_group_commands(group: &Value, set: &mut BTreeSet<String>, managed_only: bool) {
    let hooks = match group.get("hooks").and_then(Value::as_array) {
        Some(h) => h,
        None => return,
    };
    for hook in hooks {
        if let Some(cmd) = hook.get("command").and_then(Value::as_str) {
            if !managed_only || is_supacode_managed_command(Some(cmd)) {
                set.insert(cmd.to_string());
            }
        }
    }
}

/// `installState` for the grouped format (port spec §3.5).
pub fn grouped_install_state(path: &Path, expected: &GroupedExpected) -> InstallState {
    let object = match load_object(path) {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(target: "agents", "grouped install_state load failed: {e}");
            return InstallState::NotInstalled;
        }
    };
    let expected_set = grouped_expected_commands(expected);
    if expected_set.is_empty() {
        return InstallState::NotInstalled;
    }
    let actual = grouped_installed_commands(&object, /*managed_only=*/ true);
    if actual.is_empty() {
        InstallState::NotInstalled
    } else if actual == expected_set {
        InstallState::Installed
    } else {
        InstallState::Outdated
    }
}

/// `install` for the grouped format = prune + append in one read-modify-write.
pub fn grouped_install(path: &Path, expected: &GroupedExpected) -> AgentResult<()> {
    let mut object = load_object(path)?;
    let existing = take_hooks_object(&object)?;
    let mut pruned = prune_all_grouped(&existing)?;

    for (event, groups) in expected {
        let entry = pruned
            .entry(event.clone())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(arr) = entry {
            arr.extend(groups.iter().cloned());
        }
    }

    object.insert("hooks".to_string(), Value::Object(pruned));
    write_object(&object, path)
}

/// `uninstall` for the grouped format: prune all Supacode commands, write.
pub fn grouped_uninstall(path: &Path, expected: &GroupedExpected) -> AgentResult<()> {
    // Parity with install's error path (value unused).
    let _ = grouped_expected_commands(expected);
    let mut object = load_object(path)?;
    let existing = take_hooks_object(&object)?;
    let pruned = prune_all_grouped(&existing)?;
    object.insert("hooks".to_string(), Value::Object(pruned));
    write_object(&object, path)
}

/// Return the existing `hooks` object, or `{}`; error if present-but-not-object.
fn take_hooks_object(object: &Map<String, Value>) -> AgentResult<Map<String, Value>> {
    match object.get("hooks") {
        None => Ok(Map::new()),
        Some(Value::Object(m)) => Ok(m.clone()),
        Some(_) => Err(AgentError::InvalidHooksObject),
    }
}

fn prune_all_grouped(hooks: &Map<String, Value>) -> AgentResult<Map<String, Value>> {
    let mut out = Map::new();
    for (event, value) in hooks {
        let groups = value
            .as_array()
            .ok_or_else(|| AgentError::InvalidEventHooks(event.clone()))?;
        let surviving: Vec<Value> = groups
            .iter()
            .filter_map(strip_group_supacode_commands)
            .collect();
        if !surviving.is_empty() {
            out.insert(event.clone(), Value::Array(surviving));
        }
    }
    Ok(out)
}

/// Drop Supacode hooks from a group; keep the group only if its `hooks` array
/// survives non-empty. Non-object / no-`hooks` groups pass through untouched.
fn strip_group_supacode_commands(group: &Value) -> Option<Value> {
    let obj = match group.as_object() {
        Some(o) => o,
        None => return Some(group.clone()),
    };
    let hooks = match obj.get("hooks").and_then(Value::as_array) {
        Some(h) => h,
        None => return Some(group.clone()),
    };
    let kept: Vec<Value> = hooks
        .iter()
        .filter(|hook| {
            let cmd = hook.get("command").and_then(Value::as_str);
            !is_supacode_managed_command(cmd)
        })
        .cloned()
        .collect();
    if kept.is_empty() {
        return None;
    }
    let mut new_obj = obj.clone();
    new_obj.insert("hooks".to_string(), Value::Array(kept));
    Some(Value::Object(new_obj))
}

// ---------------------------------------------------------------------------
// Flat installer (Kiro): hooks → { event: [ { command, timeout_ms } ] }
// ---------------------------------------------------------------------------

/// A `(event, [entry])` expected entry; each `entry` is `{ command, timeout_ms }`.
pub type FlatExpected = Vec<(String, Vec<Value>)>;

fn flat_expected_commands(expected: &FlatExpected) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for (_event, entries) in expected {
        for entry in entries {
            if let Some(cmd) = entry.get("command").and_then(Value::as_str) {
                set.insert(cmd.to_string());
            }
        }
    }
    set
}

fn flat_installed_commands(object: &Map<String, Value>, managed_only: bool) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Some(Value::Object(hooks)) = object.get("hooks") {
        for (_event, value) in hooks {
            if let Value::Array(entries) = value {
                for entry in entries {
                    if let Some(cmd) = entry.get("command").and_then(Value::as_str) {
                        if !managed_only || is_supacode_managed_command(Some(cmd)) {
                            set.insert(cmd.to_string());
                        }
                    }
                }
            }
        }
    }
    set
}

pub fn flat_install_state(path: &Path, expected: &FlatExpected) -> InstallState {
    let object = match load_object(path) {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(target: "agents", "flat install_state load failed: {e}");
            return InstallState::NotInstalled;
        }
    };
    let expected_set = flat_expected_commands(expected);
    if expected_set.is_empty() {
        return InstallState::NotInstalled;
    }
    let actual = flat_installed_commands(&object, true);
    if actual.is_empty() {
        InstallState::NotInstalled
    } else if actual == expected_set {
        InstallState::Installed
    } else {
        InstallState::Outdated
    }
}

pub fn flat_install(path: &Path, expected: &FlatExpected) -> AgentResult<()> {
    let mut object = load_object(path)?;
    let existing = take_hooks_object(&object)?;
    let mut pruned = prune_all_flat(&existing)?;
    for (event, entries) in expected {
        let entry = pruned
            .entry(event.clone())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(arr) = entry {
            arr.extend(entries.iter().cloned());
        }
    }
    object.insert("hooks".to_string(), Value::Object(pruned));
    write_object(&object, path)
}

pub fn flat_uninstall(path: &Path, expected: &FlatExpected) -> AgentResult<()> {
    let _ = flat_expected_commands(expected);
    let mut object = load_object(path)?;
    let existing = take_hooks_object(&object)?;
    let pruned = prune_all_flat(&existing)?;
    object.insert("hooks".to_string(), Value::Object(pruned));
    write_object(&object, path)
}

fn prune_all_flat(hooks: &Map<String, Value>) -> AgentResult<Map<String, Value>> {
    let mut out = Map::new();
    for (event, value) in hooks {
        let entries = value
            .as_array()
            .ok_or_else(|| AgentError::InvalidEventHooks(event.clone()))?;
        let kept: Vec<Value> = entries
            .iter()
            .filter(|entry| {
                let cmd = entry.get("command").and_then(Value::as_str);
                !is_supacode_managed_command(cmd)
            })
            .cloned()
            .collect();
        if !kept.is_empty() {
            out.insert(event.clone(), Value::Array(kept));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Own-file installer (Copilot / OpenCode / Pi)
// ---------------------------------------------------------------------------

/// `installState` for an own-file agent: byte-for-byte match ⇒ installed;
/// else contains the ownership marker ⇒ outdated; else not-installed.
pub fn own_file_install_state(path: &Path, expected_source: &str, marker: &str) -> InstallState {
    match std::fs::read_to_string(path) {
        Ok(contents) if contents == expected_source => InstallState::Installed,
        Ok(contents) if contents.contains(marker) => InstallState::Outdated,
        Ok(_) => InstallState::NotInstalled,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => InstallState::NotInstalled,
        Err(e) => {
            tracing::warn!(target: "agents", "own-file install_state read failed: {e}");
            InstallState::NotInstalled
        }
    }
}

/// `install` for an own-file agent: refuse to overwrite a pre-existing file that
/// is not Supacode-managed; otherwise write the source.
pub fn own_file_install(path: &Path, source: &str, marker: &str) -> AgentResult<()> {
    match std::fs::read_to_string(path) {
        Ok(contents) if !contents.contains(marker) => {
            Err(AgentError::NotManaged(path.display().to_string()))
        }
        _ => write_atomic(path, source.as_bytes()),
    }
}

/// `uninstall` for an own-file agent: only remove a marker-bearing file.
pub fn own_file_uninstall(path: &Path, marker: &str) -> AgentResult<()> {
    match std::fs::read_to_string(path) {
        Ok(contents) if contents.contains(marker) => {
            std::fs::remove_file(path).map_err(AgentError::io)
        }
        Ok(_) => Err(AgentError::NotManaged(path.display().to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(AgentError::io(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook_command::{composite_command, OWNERSHIP_MARKER};
    use crate::hook_event::HookEvent;
    use serde_json::json;
    use supacode_core::SkillAgent;
    use tempfile::tempdir;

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

    fn sample_expected() -> GroupedExpected {
        vec![
            (
                "UserPromptSubmit".to_string(),
                vec![group(
                    None,
                    composite_command(&[HookEvent::Busy], false, SkillAgent::Claude),
                    10,
                )],
            ),
            (
                "Stop".to_string(),
                vec![group(
                    None,
                    composite_command(&[HookEvent::Idle], true, SkillAgent::Claude),
                    10,
                )],
            ),
        ]
    }

    #[test]
    fn aggregate_state_rules() {
        use InstallState::*;
        assert_eq!(aggregate_states(&[Installed, Installed]), Installed);
        assert_eq!(aggregate_states(&[NotInstalled, NotInstalled]), NotInstalled);
        assert_eq!(aggregate_states(&[Installed, NotInstalled]), Outdated);
        assert_eq!(aggregate_states(&[]), NotInstalled);
    }

    #[test]
    fn grouped_install_is_idempotent_and_preserves_foreign_keys() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".claude/settings.json");

        // Pre-existing user settings: a foreign top-level key AND a user hook
        // under one of the events we manage.
        let preexisting = json!({
            "model": "opus",
            "permissions": { "allow": ["Bash"] },
            "hooks": {
                "UserPromptSubmit": [
                    { "hooks": [ { "type": "command", "command": "my-own-linter" } ] }
                ]
            }
        });
        write_atomic(
            &path,
            serde_json::to_string_pretty(&preexisting).unwrap().as_bytes(),
        )
        .unwrap();

        let expected = sample_expected();
        assert_eq!(grouped_install_state(&path, &expected), InstallState::NotInstalled);

        grouped_install(&path, &expected).unwrap();
        assert_eq!(grouped_install_state(&path, &expected), InstallState::Installed);

        // Idempotent: a second install keeps it installed (no command duplication).
        grouped_install(&path, &expected).unwrap();
        assert_eq!(grouped_install_state(&path, &expected), InstallState::Installed);

        // Foreign keys preserved; user hook preserved.
        let reloaded = load_object(&path).unwrap();
        assert_eq!(reloaded.get("model"), Some(&json!("opus")));
        assert!(reloaded.get("permissions").is_some());
        let json_text = serde_json::to_string(&reloaded).unwrap();
        assert!(json_text.contains("my-own-linter"));

        // Exactly one managed command per event (no duplicates after re-install).
        let managed = grouped_installed_commands(&reloaded, true);
        assert_eq!(managed.len(), 2);
        assert!(managed.iter().all(|c| c.contains(OWNERSHIP_MARKER)));
    }

    #[test]
    fn grouped_uninstall_strips_only_supacode_and_keeps_user() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let preexisting = json!({
            "hooks": {
                "UserPromptSubmit": [
                    { "hooks": [ { "type": "command", "command": "my-own-linter" } ] }
                ]
            }
        });
        write_atomic(
            &path,
            serde_json::to_string_pretty(&preexisting).unwrap().as_bytes(),
        )
        .unwrap();

        let expected = sample_expected();
        grouped_install(&path, &expected).unwrap();
        grouped_uninstall(&path, &expected).unwrap();

        assert_eq!(grouped_install_state(&path, &expected), InstallState::NotInstalled);
        let reloaded = load_object(&path).unwrap();
        let text = serde_json::to_string(&reloaded).unwrap();
        assert!(text.contains("my-own-linter"));
        assert!(!text.contains(OWNERSHIP_MARKER));
    }

    #[test]
    fn grouped_install_refuses_non_object_hooks() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write_atomic(&path, br#"{"hooks": "not an object"}"#).unwrap();
        let err = grouped_install(&path, &sample_expected()).unwrap_err();
        assert!(matches!(err, AgentError::InvalidHooksObject));
    }

    #[test]
    fn load_rejects_non_object_root() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("arr.json");
        write_atomic(&path, b"[1,2,3]").unwrap();
        assert!(matches!(load_object(&path), Err(AgentError::InvalidRootObject)));
    }

    #[test]
    fn load_missing_file_is_empty_object() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nope.json");
        assert!(load_object(&path).unwrap().is_empty());
    }

    #[test]
    fn flat_install_idempotent() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".kiro/agents/kiro_default.json");
        write_atomic(&path, br#"{"name":"kiro_default","hooks":{}}"#).unwrap();
        let entry = |cmd: String, ms: i64| json!({ "command": cmd, "timeout_ms": ms });
        let expected: FlatExpected = vec![(
            "stop".to_string(),
            vec![entry(
                composite_command(&[HookEvent::Idle], true, SkillAgent::Kiro),
                10000,
            )],
        )];
        flat_install(&path, &expected).unwrap();
        assert_eq!(flat_install_state(&path, &expected), InstallState::Installed);
        flat_install(&path, &expected).unwrap();
        assert_eq!(flat_install_state(&path, &expected), InstallState::Installed);
        // Foreign top-level key preserved.
        assert_eq!(load_object(&path).unwrap().get("name"), Some(&json!("kiro_default")));
    }

    #[test]
    fn own_file_round_trip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("plugins/supacode-presence.js");
        let marker = "# supacode-managed-hook";
        let source = "console.log('x') // # supacode-managed-hook\n";

        assert_eq!(
            own_file_install_state(&path, source, marker),
            InstallState::NotInstalled
        );
        own_file_install(&path, source, marker).unwrap();
        assert_eq!(
            own_file_install_state(&path, source, marker),
            InstallState::Installed
        );

        // A drifted-but-managed file reads as outdated.
        write_atomic(&path, b"drifted // # supacode-managed-hook\n").unwrap();
        assert_eq!(
            own_file_install_state(&path, source, marker),
            InstallState::Outdated
        );

        own_file_uninstall(&path, marker).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn own_file_refuses_unmanaged() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("supacode.json");
        write_atomic(&path, b"a user wrote this\n").unwrap();
        let err = own_file_install(&path, "src", "# supacode-managed-hook").unwrap_err();
        assert!(matches!(err, AgentError::NotManaged(_)));
        let err = own_file_uninstall(&path, "# supacode-managed-hook").unwrap_err();
        assert!(matches!(err, AgentError::NotManaged(_)));
    }
}
