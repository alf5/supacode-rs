//! Per-agent settings installers + the CLI-skill installer.
//!
//! Ported from the per-agent `*SettingsInstaller` types and `CLISkillInstaller`
//! (port spec §3.7). Each installer takes an explicit `home` so it is testable
//! against a tempdir; the live default home comes from `supacode-settings`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use supacode_core::SkillAgent;
use supacode_shell::{ShellClient, ShellError};

use crate::error::{AgentError, AgentResult};
use crate::hook_command::OWNERSHIP_MARKER;
use crate::installer::{
    flat_install, flat_install_state, flat_uninstall, grouped_install, grouped_install_state,
    grouped_uninstall, own_file_install, own_file_install_state, own_file_uninstall, write_atomic,
    write_object, InstallState,
};
use crate::payloads::{
    claude_expected, codex_expected, copilot_source, disable_hooks_flag, enable_hooks_flag,
    features_config_state, kiro_default_agent_config, kiro_expected, kiro_is_supported_version,
    opencode_source, pi_source, FeaturesConfigState, PI_OWNERSHIP_MARKER,
};

/// The hooks installer for one agent. Async because Codex/Kiro spawn a helper.
#[async_trait]
pub trait AgentHookInstaller: Send + Sync {
    fn agent(&self) -> SkillAgent;
    /// The primary settings/own file this installer writes.
    fn settings_path(&self, home: &Path) -> PathBuf;
    fn install_state(&self, home: &Path) -> InstallState;
    async fn install(&self, home: &Path) -> AgentResult<()>;
    async fn uninstall(&self, home: &Path) -> AgentResult<()>;
}

/// Build the hooks installer for `agent`. Codex/Kiro capture the shell client
/// for their login-shell probes.
pub fn make_hook_installer(
    agent: SkillAgent,
    shell: Arc<dyn ShellClient>,
) -> Box<dyn AgentHookInstaller> {
    match agent {
        SkillAgent::Claude => Box::new(ClaudeInstaller),
        SkillAgent::Codex => Box::new(CodexInstaller { shell }),
        SkillAgent::Kiro => Box::new(KiroInstaller { shell }),
        SkillAgent::Copilot => Box::new(CopilotInstaller),
        SkillAgent::Opencode => Box::new(OpenCodeInstaller),
        SkillAgent::Pi => Box::new(PiInstaller),
    }
}

// ---------------------------------------------------------------------------
// Claude
// ---------------------------------------------------------------------------

pub struct ClaudeInstaller;

#[async_trait]
impl AgentHookInstaller for ClaudeInstaller {
    fn agent(&self) -> SkillAgent {
        SkillAgent::Claude
    }
    fn settings_path(&self, home: &Path) -> PathBuf {
        home.join(".claude").join("settings.json")
    }
    fn install_state(&self, home: &Path) -> InstallState {
        grouped_install_state(&self.settings_path(home), &claude_expected())
    }
    async fn install(&self, home: &Path) -> AgentResult<()> {
        grouped_install(&self.settings_path(home), &claude_expected())
    }
    async fn uninstall(&self, home: &Path) -> AgentResult<()> {
        grouped_uninstall(&self.settings_path(home), &claude_expected())
    }
}

// ---------------------------------------------------------------------------
// Codex (grouped hooks file + config.toml [features] flag)
// ---------------------------------------------------------------------------

pub struct CodexInstaller {
    shell: Arc<dyn ShellClient>,
}

impl CodexInstaller {
    fn hooks_path(home: &Path) -> PathBuf {
        home.join(".codex").join("hooks.json")
    }
    fn config_toml(home: &Path) -> PathBuf {
        home.join(".codex").join("config.toml")
    }

    /// `codex features enable hooks` in a login shell. status 127 ⇒ codex
    /// unavailable; other nonzero ⇒ enable failed.
    async fn enable_hooks_feature(&self) -> AgentResult<()> {
        let args = ["features".to_string(), "enable".to_string(), "hooks".to_string()];
        match self.shell.run_login(Path::new("codex"), &args, None, false).await {
            Ok(_) => Ok(()),
            Err(ShellError::Failed(e)) if e.exit_code == 127 => {
                Err(AgentError::Tool("codex is not available".into()))
            }
            Err(e) => Err(AgentError::Tool(format!("failed to enable codex hooks: {e}"))),
        }
    }

    fn rewrite_config<F: Fn(&str) -> String>(home: &Path, f: F) -> AgentResult<()> {
        let path = Self::config_toml(home);
        let current = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(AgentError::io(e)),
        };
        let next = f(&current);
        if next != current {
            write_atomic(&path, next.as_bytes())?;
        }
        Ok(())
    }
}

#[async_trait]
impl AgentHookInstaller for CodexInstaller {
    fn agent(&self) -> SkillAgent {
        SkillAgent::Codex
    }
    fn settings_path(&self, home: &Path) -> PathBuf {
        Self::hooks_path(home)
    }
    fn install_state(&self, home: &Path) -> InstallState {
        let hooks = grouped_install_state(&Self::hooks_path(home), &codex_expected());
        let toml = std::fs::read_to_string(Self::config_toml(home)).unwrap_or_default();
        match (hooks, features_config_state(&toml)) {
            (InstallState::Installed, FeaturesConfigState::UpToDate) => InstallState::Installed,
            (InstallState::NotInstalled, FeaturesConfigState::Absent) => InstallState::NotInstalled,
            _ => InstallState::Outdated,
        }
    }
    async fn install(&self, home: &Path) -> AgentResult<()> {
        self.enable_hooks_feature().await?;
        // Strip the legacy flag and ensure `[features] hooks = true` (the CLI
        // sets it; we also normalize so installState is deterministic).
        Self::rewrite_config(home, enable_hooks_flag)?;
        grouped_install(&Self::hooks_path(home), &codex_expected())
    }
    async fn uninstall(&self, home: &Path) -> AgentResult<()> {
        grouped_uninstall(&Self::hooks_path(home), &codex_expected())?;
        // Strip `hooks = true` so a rollback doesn't strand the flag.
        Self::rewrite_config(home, disable_hooks_flag)
    }
}

// ---------------------------------------------------------------------------
// Kiro (flat hooks file; default agent config created on first install)
// ---------------------------------------------------------------------------

pub struct KiroInstaller {
    shell: Arc<dyn ShellClient>,
}

impl KiroInstaller {
    fn settings_path(home: &Path) -> PathBuf {
        home.join(".kiro").join("agents").join("kiro_default.json")
    }

    async fn ensure_default_agent_config(&self, home: &Path) -> AgentResult<()> {
        let path = Self::settings_path(home);
        if path.exists() {
            return Ok(());
        }
        let args = ["--version".to_string()];
        let output = match self.shell.run_login(Path::new("kiro-cli"), &args, None, false).await {
            Ok(o) => o.stdout,
            Err(ShellError::Failed(e)) if e.exit_code == 127 => {
                return Err(AgentError::Tool("kiro-cli is not available".into()))
            }
            Err(e) => return Err(AgentError::Tool(format!("kiro-cli version check failed: {e}"))),
        };
        if !kiro_is_supported_version(&output) {
            return Err(AgentError::Tool(format!(
                "unsupported kiro-cli version: {output:?}"
            )));
        }
        let config = kiro_default_agent_config();
        let obj = config.as_object().cloned().unwrap_or_default();
        write_object(&obj, &path)
    }
}

#[async_trait]
impl AgentHookInstaller for KiroInstaller {
    fn agent(&self) -> SkillAgent {
        SkillAgent::Kiro
    }
    fn settings_path(&self, home: &Path) -> PathBuf {
        Self::settings_path(home)
    }
    fn install_state(&self, home: &Path) -> InstallState {
        flat_install_state(&Self::settings_path(home), &kiro_expected())
    }
    async fn install(&self, home: &Path) -> AgentResult<()> {
        self.ensure_default_agent_config(home).await?;
        flat_install(&Self::settings_path(home), &kiro_expected())
    }
    async fn uninstall(&self, home: &Path) -> AgentResult<()> {
        flat_uninstall(&Self::settings_path(home), &kiro_expected())
    }
}

// ---------------------------------------------------------------------------
// Copilot (own file)
// ---------------------------------------------------------------------------

pub struct CopilotInstaller;

impl CopilotInstaller {
    fn path(home: &Path) -> PathBuf {
        home.join(".copilot").join("hooks").join("supacode.json")
    }
}

#[async_trait]
impl AgentHookInstaller for CopilotInstaller {
    fn agent(&self) -> SkillAgent {
        SkillAgent::Copilot
    }
    fn settings_path(&self, home: &Path) -> PathBuf {
        Self::path(home)
    }
    fn install_state(&self, home: &Path) -> InstallState {
        own_file_install_state(&Self::path(home), &copilot_source(), OWNERSHIP_MARKER)
    }
    async fn install(&self, home: &Path) -> AgentResult<()> {
        own_file_install(&Self::path(home), &copilot_source(), OWNERSHIP_MARKER)
    }
    async fn uninstall(&self, home: &Path) -> AgentResult<()> {
        own_file_uninstall(&Self::path(home), OWNERSHIP_MARKER)
    }
}

// ---------------------------------------------------------------------------
// OpenCode (own JS plugin file)
// ---------------------------------------------------------------------------

pub struct OpenCodeInstaller;

impl OpenCodeInstaller {
    fn path(home: &Path) -> PathBuf {
        home.join(".config")
            .join("opencode")
            .join("plugins")
            .join("supacode-presence.js")
    }
}

#[async_trait]
impl AgentHookInstaller for OpenCodeInstaller {
    fn agent(&self) -> SkillAgent {
        SkillAgent::Opencode
    }
    fn settings_path(&self, home: &Path) -> PathBuf {
        Self::path(home)
    }
    fn install_state(&self, home: &Path) -> InstallState {
        own_file_install_state(&Self::path(home), &opencode_source(), OWNERSHIP_MARKER)
    }
    async fn install(&self, home: &Path) -> AgentResult<()> {
        own_file_install(&Self::path(home), &opencode_source(), OWNERSHIP_MARKER)
    }
    async fn uninstall(&self, home: &Path) -> AgentResult<()> {
        own_file_uninstall(&Self::path(home), OWNERSHIP_MARKER)
    }
}

// ---------------------------------------------------------------------------
// Pi (own TS extension; uninstall removes the whole `supacode` dir)
// ---------------------------------------------------------------------------

pub struct PiInstaller;

impl PiInstaller {
    fn extension_dir(home: &Path) -> PathBuf {
        home.join(".pi")
            .join("agent")
            .join("extensions")
            .join("supacode")
    }
    fn index_path(home: &Path) -> PathBuf {
        Self::extension_dir(home).join("index.ts")
    }
}

#[async_trait]
impl AgentHookInstaller for PiInstaller {
    fn agent(&self) -> SkillAgent {
        SkillAgent::Pi
    }
    fn settings_path(&self, home: &Path) -> PathBuf {
        Self::index_path(home)
    }
    fn install_state(&self, home: &Path) -> InstallState {
        own_file_install_state(&Self::index_path(home), &pi_source(), PI_OWNERSHIP_MARKER)
    }
    async fn install(&self, home: &Path) -> AgentResult<()> {
        own_file_install(&Self::index_path(home), &pi_source(), PI_OWNERSHIP_MARKER)
    }
    async fn uninstall(&self, home: &Path) -> AgentResult<()> {
        let index = Self::index_path(home);
        let dir = Self::extension_dir(home);
        match std::fs::read_to_string(&index) {
            Ok(contents) if contents.contains(PI_OWNERSHIP_MARKER) => {
                std::fs::remove_dir_all(&dir).map_err(AgentError::io)
            }
            Ok(_) => Err(AgentError::NotManaged(index.display().to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // A stale empty dir is removed; otherwise no-op.
                if dir.exists() {
                    let _ = std::fs::remove_dir_all(&dir);
                }
                Ok(())
            }
            Err(e) => Err(AgentError::io(e)),
        }
    }
}

// ---------------------------------------------------------------------------
// CLI skill installer (all agents)
// ---------------------------------------------------------------------------

pub const CLI_SKILL_NAME: &str = "supacode-cli";

pub struct CliSkillInstaller;

impl CliSkillInstaller {
    pub fn skill_dir(home: &Path, agent: SkillAgent) -> PathBuf {
        home.join(agent.config_directory_name())
            .join("skills")
            .join(CLI_SKILL_NAME)
    }
    pub fn skill_path(home: &Path, agent: SkillAgent) -> PathBuf {
        Self::skill_dir(home, agent).join("SKILL.md")
    }

    pub fn install_state(&self, home: &Path, agent: SkillAgent) -> InstallState {
        if Self::skill_path(home, agent).exists() {
            InstallState::Installed
        } else {
            InstallState::NotInstalled
        }
    }

    pub fn install(&self, home: &Path, agent: SkillAgent) -> AgentResult<()> {
        let dir = Self::skill_dir(home, agent);
        std::fs::create_dir_all(&dir).map_err(AgentError::io)?;
        write_atomic(&Self::skill_path(home, agent), cli_skill_content(agent).as_bytes())?;
        if agent == SkillAgent::Codex {
            // Codex also gets an AGENTS.md alongside the skill.
            write_atomic(&dir.join("AGENTS.md"), cli_skill_content(agent).as_bytes())?;
        }
        Ok(())
    }

    pub fn uninstall(&self, home: &Path, agent: SkillAgent) -> AgentResult<()> {
        let dir = Self::skill_dir(home, agent);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(AgentError::io)?;
        }
        Ok(())
    }
}

/// The agent-specific `SKILL.md` body. Kept compact; the real content is large
/// markdown documenting the `supacode` CLI for the agent.
pub fn cli_skill_content(agent: SkillAgent) -> String {
    format!(
        "---\nname: {name}\ndescription: Drive Supacode worktrees from {display}.\n---\n\n\
# Supacode CLI\n\n\
Use the `supacode` CLI to open worktrees, run scripts, and follow deeplinks.\n",
        name = CLI_SKILL_NAME,
        display = agent.display_name(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payloads::{kiro_default_agent_config, FeaturesConfigState};
    use supacode_shell::{FakeShellClient, ShellOutput};
    use tempfile::tempdir;

    fn fake(stdout: &str) -> Arc<dyn ShellClient> {
        Arc::new(FakeShellClient::new(ShellOutput {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code: 0,
        }))
    }

    #[tokio::test]
    async fn claude_install_round_trip() {
        let dir = tempdir().unwrap();
        let inst = ClaudeInstaller;
        assert_eq!(inst.install_state(dir.path()), InstallState::NotInstalled);
        inst.install(dir.path()).await.unwrap();
        assert_eq!(inst.install_state(dir.path()), InstallState::Installed);
        // Idempotent.
        inst.install(dir.path()).await.unwrap();
        assert_eq!(inst.install_state(dir.path()), InstallState::Installed);
        inst.uninstall(dir.path()).await.unwrap();
        assert_eq!(inst.install_state(dir.path()), InstallState::NotInstalled);
    }

    #[tokio::test]
    async fn codex_install_uses_login_shell_and_sets_flag() {
        let dir = tempdir().unwrap();
        let shell = FakeShellClient::default();
        let inst = CodexInstaller {
            shell: Arc::new(shell.clone()),
        };
        assert_eq!(inst.install_state(dir.path()), InstallState::NotInstalled);
        inst.install(dir.path()).await.unwrap();
        assert_eq!(inst.install_state(dir.path()), InstallState::Installed);

        // The CLI probe went through a login shell.
        let calls = shell.calls();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].login);
        assert_eq!(calls[0].exe, "codex");
        assert_eq!(calls[0].args, vec!["features", "enable", "hooks"]);

        // config.toml has the feature flag.
        let toml = std::fs::read_to_string(dir.path().join(".codex/config.toml")).unwrap();
        assert_eq!(features_config_state(&toml), FeaturesConfigState::UpToDate);

        inst.uninstall(dir.path()).await.unwrap();
        assert_eq!(inst.install_state(dir.path()), InstallState::NotInstalled);
    }

    #[tokio::test]
    async fn kiro_install_creates_default_config_then_merges() {
        let dir = tempdir().unwrap();
        let inst = KiroInstaller {
            shell: fake("kiro-cli 2.3.1"),
        };
        inst.install(dir.path()).await.unwrap();
        assert_eq!(inst.install_state(dir.path()), InstallState::Installed);

        // The default config seeded the file.
        let obj = crate::installer::load_object(
            &dir.path().join(".kiro/agents/kiro_default.json"),
        )
        .unwrap();
        assert_eq!(obj.get("name"), kiro_default_agent_config().get("name"));
    }

    #[tokio::test]
    async fn kiro_install_rejects_unsupported_version() {
        let dir = tempdir().unwrap();
        let inst = KiroInstaller {
            shell: fake("kiro-cli 1.0.0"),
        };
        assert!(inst.install(dir.path()).await.is_err());
    }

    #[tokio::test]
    async fn copilot_pi_opencode_own_file_round_trip() {
        let dir = tempdir().unwrap();
        for inst in [
            Box::new(CopilotInstaller) as Box<dyn AgentHookInstaller>,
            Box::new(OpenCodeInstaller),
            Box::new(PiInstaller),
        ] {
            assert_eq!(inst.install_state(dir.path()), InstallState::NotInstalled);
            inst.install(dir.path()).await.unwrap();
            assert_eq!(inst.install_state(dir.path()), InstallState::Installed);
            inst.uninstall(dir.path()).await.unwrap();
            assert_eq!(inst.install_state(dir.path()), InstallState::NotInstalled);
        }
    }

    #[test]
    fn cli_skill_paths_handle_slashed_config_dirs() {
        let home = Path::new("/home/u");
        assert_eq!(
            CliSkillInstaller::skill_path(home, SkillAgent::Opencode),
            PathBuf::from("/home/u/.config/opencode/skills/supacode-cli/SKILL.md")
        );
        assert_eq!(
            CliSkillInstaller::skill_path(home, SkillAgent::Pi),
            PathBuf::from("/home/u/.pi/agent/skills/supacode-cli/SKILL.md")
        );
    }

    #[test]
    fn cli_skill_install_writes_agents_md_for_codex() {
        let dir = tempdir().unwrap();
        let inst = CliSkillInstaller;
        inst.install(dir.path(), SkillAgent::Codex).unwrap();
        assert_eq!(inst.install_state(dir.path(), SkillAgent::Codex), InstallState::Installed);
        assert!(CliSkillInstaller::skill_dir(dir.path(), SkillAgent::Codex)
            .join("AGENTS.md")
            .exists());
        inst.uninstall(dir.path(), SkillAgent::Codex).unwrap();
        assert_eq!(
            inst.install_state(dir.path(), SkillAgent::Codex),
            InstallState::NotInstalled
        );
    }
}
