//! `AgentIntegration` + `AgentIntegrationFactory` — the facade tying an agent to
//! its installers (port spec §3.8).
//!
//! Every agent's integration is `[unifiedHooks, cliSkill]`. `install()` runs the
//! components front-to-back and rolls back the already-succeeded ones in reverse
//! on any failure; `uninstall()` runs them in reverse, collecting errors and
//! rethrowing the first.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use supacode_core::SkillAgent;
use supacode_shell::ShellClient;

use crate::agent_installer::{make_hook_installer, AgentHookInstaller, CliSkillInstaller};
use crate::error::AgentResult;
use crate::installer::{aggregate_states, InstallState};

/// `AgentIntegration.Component.Kind` (raw value = case name).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentKind {
    UnifiedHooks,
    CliSkill,
}

impl ComponentKind {
    pub fn raw(self) -> &'static str {
        match self {
            ComponentKind::UnifiedHooks => "unifiedHooks",
            ComponentKind::CliSkill => "cliSkill",
        }
    }
}

/// One installable component of an integration.
#[async_trait]
pub trait IntegrationComponent: Send + Sync {
    fn kind(&self) -> ComponentKind;
    fn state(&self) -> InstallState;
    async fn install(&self) -> AgentResult<()>;
    async fn uninstall(&self) -> AgentResult<()>;
}

struct HooksComponent {
    installer: Box<dyn AgentHookInstaller>,
    home: PathBuf,
}

#[async_trait]
impl IntegrationComponent for HooksComponent {
    fn kind(&self) -> ComponentKind {
        ComponentKind::UnifiedHooks
    }
    fn state(&self) -> InstallState {
        self.installer.install_state(&self.home)
    }
    async fn install(&self) -> AgentResult<()> {
        self.installer.install(&self.home).await
    }
    async fn uninstall(&self) -> AgentResult<()> {
        self.installer.uninstall(&self.home).await
    }
}

struct CliSkillComponent {
    installer: CliSkillInstaller,
    agent: SkillAgent,
    home: PathBuf,
}

#[async_trait]
impl IntegrationComponent for CliSkillComponent {
    fn kind(&self) -> ComponentKind {
        ComponentKind::CliSkill
    }
    fn state(&self) -> InstallState {
        self.installer.install_state(&self.home, self.agent)
    }
    async fn install(&self) -> AgentResult<()> {
        self.installer.install(&self.home, self.agent)
    }
    async fn uninstall(&self) -> AgentResult<()> {
        self.installer.uninstall(&self.home, self.agent)
    }
}

/// An agent's full integration: its hooks installer + its CLI-skill installer.
pub struct AgentIntegration {
    pub agent: SkillAgent,
    components: Vec<Box<dyn IntegrationComponent>>,
}

impl AgentIntegration {
    /// `state()` — all installed ⇒ installed; all not-installed ⇒ not-installed;
    /// else outdated.
    pub fn state(&self) -> InstallState {
        let states: Vec<InstallState> = self.components.iter().map(|c| c.state()).collect();
        aggregate_states(&states)
    }

    /// `install()` — front-to-back, with reverse rollback on failure.
    pub async fn install(&self) -> AgentResult<()> {
        let mut done: Vec<usize> = Vec::new();
        for (i, component) in self.components.iter().enumerate() {
            match component.install().await {
                Ok(()) => done.push(i),
                Err(e) => {
                    for &j in done.iter().rev() {
                        let _ = self.components[j].uninstall().await;
                    }
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// `uninstall()` — reverse order; collect errors, rethrow the first.
    pub async fn uninstall(&self) -> AgentResult<()> {
        let mut first_err = None;
        for component in self.components.iter().rev() {
            if let Err(e) = component.uninstall().await {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    pub fn component_kinds(&self) -> Vec<ComponentKind> {
        self.components.iter().map(|c| c.kind()).collect()
    }
}

/// Builds the `[unifiedHooks, cliSkill]` integration for an agent.
pub struct AgentIntegrationFactory;

impl AgentIntegrationFactory {
    pub fn make(agent: SkillAgent, home: PathBuf, shell: Arc<dyn ShellClient>) -> AgentIntegration {
        let hooks = HooksComponent {
            installer: make_hook_installer(agent, shell),
            home: home.clone(),
        };
        let cli = CliSkillComponent {
            installer: CliSkillInstaller,
            agent,
            home,
        };
        AgentIntegration {
            agent,
            components: vec![Box::new(hooks), Box::new(cli)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use supacode_shell::FakeShellClient;
    use tempfile::tempdir;

    #[tokio::test]
    async fn claude_integration_state_aggregates_components() {
        let dir = tempdir().unwrap();
        let shell: Arc<dyn ShellClient> = Arc::new(FakeShellClient::default());
        let integ = AgentIntegrationFactory::make(
            SkillAgent::Claude,
            dir.path().to_path_buf(),
            shell,
        );
        assert_eq!(integ.component_kinds(), vec![
            ComponentKind::UnifiedHooks,
            ComponentKind::CliSkill
        ]);
        assert_eq!(integ.state(), InstallState::NotInstalled);

        integ.install().await.unwrap();
        assert_eq!(integ.state(), InstallState::Installed);

        integ.uninstall().await.unwrap();
        assert_eq!(integ.state(), InstallState::NotInstalled);
    }

    #[tokio::test]
    async fn partial_install_reads_as_outdated() {
        let dir = tempdir().unwrap();
        let shell: Arc<dyn ShellClient> = Arc::new(FakeShellClient::default());
        // Install only the CLI skill, leaving the hooks component absent.
        CliSkillInstaller
            .install(dir.path(), SkillAgent::Claude)
            .unwrap();
        let integ = AgentIntegrationFactory::make(
            SkillAgent::Claude,
            dir.path().to_path_buf(),
            shell,
        );
        assert_eq!(integ.state(), InstallState::Outdated);
    }
}
