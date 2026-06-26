//! `AgentIntegrationService` — the DI "Client" surface (port spec §2.12).
//!
//! Mirrors the Swift `AgentIntegrationClient` (three closures:
//! `state`/`install`/`uninstall`). `LiveAgentIntegrationService` builds the
//! `AgentIntegrationFactory` per call; `MockAgentIntegrationService` returns
//! `.notInstalled` / no-ops (the Swift `testValue`).

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use supacode_core::SkillAgent;
use supacode_settings::home_directory;
use supacode_shell::ShellClient;

use crate::error::AgentResult;
use crate::installer::InstallState;
use crate::integration::AgentIntegrationFactory;

#[async_trait]
pub trait AgentIntegrationService: Send + Sync {
    async fn state(&self, agent: SkillAgent) -> InstallState;
    async fn install(&self, agent: SkillAgent) -> AgentResult<()>;
    async fn uninstall(&self, agent: SkillAgent) -> AgentResult<()>;
}

/// The live service: installs into files under `home`, using `shell` for the
/// Codex/Kiro login-shell probes.
pub struct LiveAgentIntegrationService {
    home: PathBuf,
    shell: Arc<dyn ShellClient>,
}

impl LiveAgentIntegrationService {
    /// Use the resolved user home (`$HOME`).
    pub fn new(shell: Arc<dyn ShellClient>) -> Self {
        Self {
            home: home_directory(),
            shell,
        }
    }

    /// Use an explicit home (tests).
    pub fn with_home(home: PathBuf, shell: Arc<dyn ShellClient>) -> Self {
        Self { home, shell }
    }
}

#[async_trait]
impl AgentIntegrationService for LiveAgentIntegrationService {
    async fn state(&self, agent: SkillAgent) -> InstallState {
        AgentIntegrationFactory::make(agent, self.home.clone(), self.shell.clone()).state()
    }
    async fn install(&self, agent: SkillAgent) -> AgentResult<()> {
        AgentIntegrationFactory::make(agent, self.home.clone(), self.shell.clone())
            .install()
            .await
    }
    async fn uninstall(&self, agent: SkillAgent) -> AgentResult<()> {
        AgentIntegrationFactory::make(agent, self.home.clone(), self.shell.clone())
            .uninstall()
            .await
    }
}

/// The test/mock service: always `.notInstalled`, installs/uninstalls are no-ops.
#[derive(Default)]
pub struct MockAgentIntegrationService;

#[async_trait]
impl AgentIntegrationService for MockAgentIntegrationService {
    async fn state(&self, _agent: SkillAgent) -> InstallState {
        InstallState::NotInstalled
    }
    async fn install(&self, _agent: SkillAgent) -> AgentResult<()> {
        Ok(())
    }
    async fn uninstall(&self, _agent: SkillAgent) -> AgentResult<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use supacode_shell::FakeShellClient;
    use tempfile::tempdir;

    #[tokio::test]
    async fn live_service_installs_all_agents_under_home() {
        let dir = tempdir().unwrap();
        let shell = FakeShellClient::new(supacode_shell::ShellOutput {
            stdout: "kiro-cli 2.0.0".into(),
            stderr: String::new(),
            exit_code: 0,
        });
        let svc = LiveAgentIntegrationService::with_home(
            dir.path().to_path_buf(),
            Arc::new(shell),
        );

        // A few representative agents (own-file + grouped) install+report.
        for agent in [SkillAgent::Claude, SkillAgent::Copilot, SkillAgent::Pi] {
            assert_eq!(svc.state(agent).await, InstallState::NotInstalled);
            svc.install(agent).await.unwrap();
            assert_eq!(svc.state(agent).await, InstallState::Installed);
            svc.uninstall(agent).await.unwrap();
            assert_eq!(svc.state(agent).await, InstallState::NotInstalled);
        }
    }

    #[tokio::test]
    async fn mock_service_is_inert() {
        let svc = MockAgentIntegrationService;
        assert_eq!(svc.state(SkillAgent::Codex).await, InstallState::NotInstalled);
        svc.install(SkillAgent::Codex).await.unwrap();
        svc.uninstall(SkillAgent::Codex).await.unwrap();
    }
}
