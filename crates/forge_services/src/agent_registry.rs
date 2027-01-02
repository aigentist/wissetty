use std::sync::Arc;

use dashmap::DashMap;
use forge_app::domain::AgentId;
use forge_app::{AgentRepository, EnvironmentInfra};
use forge_domain::{Agent, AgentInfo, AgentOverride, InvalidDefinition, ModelId, ProviderId};
use tokio::sync::RwLock;

/// AgentRegistryService manages the active-agent ID and a registry of runtime
/// Agents in-memory. It lazily loads agents from AgentRepository on first
/// access.
pub struct ForgeAgentRegistryService<R> {
    // Infrastructure dependency for loading agents
    repository: Arc<R>,

    // In-memory storage for agents keyed by AgentId string
    // Lazily initialized on first access
    // Wrapped in RwLock to allow invalidation
    agents: RwLock<Option<DashMap<String, Agent>>>,

    // In-memory storage for the active agent ID
    active_agent_id: RwLock<Option<AgentId>>,

    // Settings that replace those of the loaded agents
    agent_override: RwLock<AgentOverride>,
}

impl<R> ForgeAgentRegistryService<R> {
    /// Creates a new AgentRegistryService with the given repository
    pub fn new(repository: Arc<R>) -> Self {
        Self {
            repository,
            agents: RwLock::new(None),
            active_agent_id: RwLock::new(None),
            agent_override: RwLock::new(AgentOverride::default()),
        }
    }
}

impl<R: AgentRepository + EnvironmentInfra<Config = forge_config::ForgeConfig>>
    ForgeAgentRegistryService<R>
{
    /// Lazily initializes and returns the agents map
    /// Loads agents from repository on first call, subsequent calls return
    /// cached value
    async fn ensure_agents_loaded(&self) -> anyhow::Result<DashMap<String, Agent>> {
        // Check if already loaded
        {
            let agents_read = self.agents.read().await;
            if let Some(agents) = agents_read.as_ref() {
                return Ok(agents.clone());
            }
        }

        // Not loaded yet, acquire write lock and load
        let mut agents_write = self.agents.write().await;

        // Double-check in case another task loaded while we were waiting for
        // write lock
        if let Some(agents) = agents_write.as_ref() {
            return Ok(agents.clone());
        }

        // Load agents
        let agents_map = self.load_agents().await?;

        // Store and return
        *agents_write = Some(agents_map.clone());
        Ok(agents_map)
    }

    /// Load agents from repository and populate the in-memory map.
    ///
    /// Reads the default provider and model from the latest [`ForgeConfig`]
    /// (via `get_config()`) and passes them to the repository so agents that
    /// do not specify their own provider/model receive the session-level
    /// defaults.
    async fn load_agents(&self) -> anyhow::Result<DashMap<String, Agent>> {
        let agents = self.repository.get_agents().await?;
        let agents_map = DashMap::new();
        for agent in agents {
            agents_map.insert(agent.id.as_str().to_string(), agent);
        }

        Ok(agents_map)
    }

    /// Returns the agents with the override, including those that only their
    /// parent can call.
    async fn all_agents(&self) -> anyhow::Result<Vec<Agent>> {
        let agents = self.ensure_agents_loaded().await?;
        self.with_override(agents.iter().map(|entry| entry.value().clone()).collect())
            .await
    }

    /// Applies the override to agents from the map.
    async fn with_override(&self, agents: Vec<Agent>) -> anyhow::Result<Vec<Agent>> {
        let agent_override = self.agent_override.read().await.clone();
        if agent_override == AgentOverride::default() {
            return Ok(agents);
        }
        let active = self
            .active_agent_id
            .read()
            .await
            .clone()
            .unwrap_or_default();
        let default = self.repository.get_config()?.session.map(|session| {
            (
                ProviderId::from(session.provider_id),
                ModelId::from(session.model_id),
            )
        });
        Ok(agents
            .into_iter()
            .map(|agent| {
                let is_active = agent.id == active;
                agent_override.apply(agent, is_active, default.as_ref())
            })
            .collect())
    }
}

#[async_trait::async_trait]
impl<R: AgentRepository + EnvironmentInfra<Config = forge_config::ForgeConfig> + Send + Sync>
    forge_app::AgentRegistry for ForgeAgentRegistryService<R>
{
    async fn get_active_agent_id(&self) -> anyhow::Result<Option<AgentId>> {
        let agent_id = self.active_agent_id.read().await;
        Ok(agent_id.clone())
    }

    async fn set_active_agent_id(&self, agent_id: AgentId) -> anyhow::Result<()> {
        let mut active_agent = self.active_agent_id.write().await;
        *active_agent = Some(agent_id);
        Ok(())
    }

    async fn get_agents(&self) -> anyhow::Result<Vec<Agent>> {
        let mut agents = self.all_agents().await?;
        agents.retain(|agent| agent.parent.is_none());
        Ok(agents)
    }

    async fn get_callable_agents(&self, agent: &Agent) -> anyhow::Result<Vec<Agent>> {
        Ok(agent.callable_agents(self.all_agents().await?))
    }

    async fn get_agent_infos(&self) -> anyhow::Result<Vec<AgentInfo>> {
        self.repository.get_agent_infos().await
    }

    async fn get_invalid_agents(&self) -> anyhow::Result<Vec<InvalidDefinition>> {
        self.repository.get_invalid_agents().await
    }

    async fn get_agent_source(
        &self,
        agent_id: &AgentId,
        builtin: bool,
    ) -> anyhow::Result<Option<String>> {
        self.repository.get_agent_source(agent_id, builtin).await
    }

    async fn get_agent(&self, agent_id: &AgentId) -> anyhow::Result<Option<Agent>> {
        let agents = self.ensure_agents_loaded().await?;
        let agent = agents.get(agent_id.as_str()).map(|v| v.value().clone());
        let agents = self.with_override(agent.into_iter().collect()).await?;
        Ok(agents.into_iter().next())
    }

    async fn reload_agents(&self) -> anyhow::Result<()> {
        *self.agents.write().await = None;

        self.ensure_agents_loaded().await?;
        Ok(())
    }

    async fn set_agent_override(&self, agent_override: AgentOverride) {
        *self.agent_override.write().await = agent_override;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use forge_app::AgentRegistry;
    use forge_config::{ForgeConfig, ModelConfig};
    use forge_domain::{ConfigOperation, Effort, Environment, ReasoningConfig};
    use pretty_assertions::assert_eq;

    use super::*;

    struct MockRepository;

    fn agent(id: &str, model: &str) -> Agent {
        Agent::new(AgentId::new(id), ProviderId::ANTHROPIC, ModelId::new(model))
    }

    fn private_agent(model: &str) -> Agent {
        agent("active/helper", model).parent(AgentId::new("active"))
    }

    #[async_trait::async_trait]
    impl AgentRepository for MockRepository {
        async fn get_agents(&self) -> anyhow::Result<Vec<Agent>> {
            Ok(vec![
                agent("active", "own"),
                agent("other", "own"),
                agent("plain", "default"),
                private_agent("default"),
            ])
        }

        async fn get_agent_infos(&self) -> anyhow::Result<Vec<AgentInfo>> {
            unimplemented!()
        }

        async fn get_invalid_agents(&self) -> anyhow::Result<Vec<InvalidDefinition>> {
            unimplemented!()
        }

        async fn get_agent_source(
            &self,
            _agent_id: &AgentId,
            _builtin: bool,
        ) -> anyhow::Result<Option<String>> {
            unimplemented!()
        }
    }

    impl EnvironmentInfra for MockRepository {
        type Config = ForgeConfig;

        fn get_env_var(&self, _key: &str) -> Option<String> {
            unimplemented!()
        }

        fn get_env_vars(&self) -> BTreeMap<String, String> {
            unimplemented!()
        }

        fn get_environment(&self) -> Environment {
            unimplemented!()
        }

        fn get_config(&self) -> anyhow::Result<ForgeConfig> {
            let session = ModelConfig::new("anthropic", "default");
            Ok(ForgeConfig::default().session(session))
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            unimplemented!()
        }
    }

    /// Returns all agents, sorted by name, and checks that reading a single one
    /// gives the same.
    async fn agents(fixture: &ForgeAgentRegistryService<MockRepository>) -> Vec<Agent> {
        let mut agents = fixture.get_agents().await.unwrap();
        agents.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        for agent in &agents {
            let single = fixture.get_agent(&agent.id).await.unwrap();
            assert_eq!(single.as_ref(), Some(agent));
        }
        agents
    }

    #[tokio::test]
    async fn test_private_agent_is_found_only_by_its_parent_and_its_full_id() {
        let fixture = ForgeAgentRegistryService::new(Arc::new(MockRepository));
        let model = (ProviderId::ANTHROPIC, ModelId::new("chosen"));
        fixture
            .set_agent_override(AgentOverride::default().model(model))
            .await;
        let callable = async |id: &str| {
            let agents = fixture.get_callable_agents(&agent(id, "own")).await;
            let mut agents = agents.unwrap();
            agents.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
            agents
        };

        let actual = (
            agents(&fixture).await,
            callable("other").await,
            callable("active").await,
            fixture
                .get_agent(&AgentId::new("active/helper"))
                .await
                .unwrap(),
        );

        let shared = vec![
            agent("active", "own"),
            agent("other", "own"),
            agent("plain", "chosen"),
        ];
        let mut with_private = shared.clone();
        with_private.insert(1, private_agent("chosen"));
        let expected = (
            shared.clone(),
            shared,
            with_private,
            Some(private_agent("chosen")),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_override_stays_after_a_reload_until_it_is_removed() {
        let fixture = ForgeAgentRegistryService::new(Arc::new(MockRepository));
        fixture
            .set_active_agent_id(AgentId::new("active"))
            .await
            .unwrap();
        let model = (ProviderId::ANTHROPIC, ModelId::new("chosen"));
        let model_only = AgentOverride::default().model(model);

        fixture
            .set_agent_override(model_only.clone().effort(Effort::High))
            .await;
        fixture.reload_agents().await.unwrap();
        let both = agents(&fixture).await;
        fixture.set_agent_override(model_only).await;
        let actual = (both, agents(&fixture).await);

        let high = ReasoningConfig::default()
            .enabled(true)
            .effort(Effort::High);
        let changed = vec![
            agent("active", "chosen"),
            agent("other", "own"),
            agent("plain", "chosen"),
        ];
        let expected = (
            changed
                .iter()
                .map(|agent| agent.clone().reasoning(high.clone()))
                .collect(),
            changed,
        );
        assert_eq!(actual, expected);
    }
}
