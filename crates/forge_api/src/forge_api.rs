use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use forge_app::dto::ToolsOverview;
use forge_app::{
    AgentProviderResolver, AgentRegistry, AllProviderModels, AppConfigService, CommandHookService,
    CommandInfra, CommandLoaderService, ConversationService, DataGenerationApp, EnvironmentInfra,
    FileDiscoveryService, ForgeApp, GitApp, McpConfigManager, McpService, PolicyService,
    ProviderAuthService, ProviderService, Services, Walker, WorktreeService,
};
use forge_config::ForgeConfig;
use forge_domain::{Agent, ConsoleWriter, *};
use forge_infra::{ClientRequest, ForgeInfra, Interaction};
use forge_repo::ForgeRepo;
use forge_services::ForgeServices;
use forge_stream::MpscStream;
use futures::stream::BoxStream;
use tokio::sync::mpsc;
use url::Url;

use crate::API;

/// The API with the services of the application.
pub type AppAPI = ForgeAPI<ForgeServices<ForgeRepo<ForgeInfra>>, ForgeRepo<ForgeInfra>>;

/// What a session of a client has for itself.
pub struct SessionOptions {
    /// Working directory of the session
    pub cwd: PathBuf,
    /// Configuration of the application
    pub config: ForgeConfig,
    /// MCP servers of the client, in addition to the configured ones. They are
    /// not saved.
    pub mcp_servers: McpConfig,
    /// Gets the questions of the session
    pub requests: mpsc::Sender<ClientRequest>,
    /// Whether the client can show questions of the agent
    pub can_answer: bool,
}

pub struct ForgeAPI<S, F> {
    services: Arc<S>,
    infra: Arc<F>,
}

impl<A, F> ForgeAPI<A, F> {
    pub fn new(services: Arc<A>, infra: Arc<F>) -> Self {
        Self { services, infra }
    }

    /// Creates a ForgeApp instance with the current services and latest config.
    fn app(&self) -> ForgeApp<A>
    where
        A: Services + EnvironmentInfra<Config = forge_config::ForgeConfig>,
        F: EnvironmentInfra<Config = forge_config::ForgeConfig>,
    {
        ForgeApp::new(self.services.clone())
    }
}

impl AppAPI {
    /// Creates a fully-initialized [`ForgeAPI`] from a pre-read configuration.
    ///
    /// # Arguments
    /// * `cwd` - The working directory path for environment and file resolution
    /// * `config` - Pre-read application configuration (from startup)
    ///
    /// # Errors
    /// Returns an error if the conversation database cannot be opened.
    pub fn init(cwd: PathBuf, config: ForgeConfig) -> Result<Self> {
        Self::with_infra(ForgeInfra::new(cwd, config), McpConfig::default())
    }

    /// Creates a [`ForgeAPI`] for a session of a client. Several sessions can
    /// exist at the same time.
    ///
    /// # Arguments
    /// * `options` - What this session has for itself
    ///
    /// # Errors
    /// Returns an error if the conversation database cannot be opened.
    pub fn init_session(options: SessionOptions) -> Result<Self> {
        let infra = ForgeInfra::new(options.cwd, options.config).interaction(Interaction::Client {
            requests: options.requests,
            can_answer: options.can_answer,
        });
        Self::with_infra(infra, options.mcp_servers)
    }

    fn with_infra(infra: ForgeInfra, session_servers: McpConfig) -> Result<Self> {
        let repo = Arc::new(ForgeRepo::new(Arc::new(infra))?);
        let services = Arc::new(ForgeServices::new(repo.clone(), session_servers));
        Ok(ForgeAPI::new(services, repo))
    }
}

#[async_trait::async_trait]
impl<
    A: Services + EnvironmentInfra<Config = forge_config::ForgeConfig>,
    F: CommandInfra + EnvironmentInfra<Config = forge_config::ForgeConfig> + SkillRepository,
> API for ForgeAPI<A, F>
{
    async fn discover(&self) -> Result<Vec<File>> {
        let environment = self.services.get_environment();
        let config = Walker::unlimited().cwd(environment.cwd);
        self.services.collect_files(config).await
    }

    async fn get_tools(&self, agent_id: Option<AgentId>) -> anyhow::Result<ToolsOverview> {
        self.app().list_tools(agent_id).await
    }

    async fn get_models(&self) -> Result<Vec<Model>> {
        self.app().get_models().await
    }

    async fn get_all_provider_models(&self) -> Result<AllProviderModels> {
        self.app().get_all_provider_models().await
    }

    async fn get_known_provider_models(&self, limit: Duration) -> Vec<ProviderModels> {
        self.app().get_known_provider_models(limit).await
    }

    async fn get_provider_models(&self, provider_id: &ProviderId) -> Result<Vec<Model>> {
        self.app().get_provider_models(provider_id.clone()).await
    }

    async fn get_agents(&self) -> Result<Vec<Agent>> {
        self.services.get_agents().await
    }

    async fn get_agent_infos(&self) -> Result<Vec<AgentInfo>> {
        self.services.get_agent_infos().await
    }

    async fn get_invalid_agents(&self) -> Result<Vec<InvalidDefinition>> {
        self.services.get_invalid_agents().await
    }

    async fn get_agent_source(&self, agent_id: &AgentId, builtin: bool) -> Result<Option<String>> {
        self.services.get_agent_source(agent_id, builtin).await
    }

    async fn get_providers(&self) -> Result<Vec<AnyProvider>> {
        Ok(self.services.get_all_providers().await?)
    }

    async fn commit(
        &self,
        preview: bool,
        max_diff_size: Option<usize>,
        diff: Option<String>,
        additional_context: Option<String>,
    ) -> Result<forge_app::CommitResult> {
        let use_forge_committer = self
            .services
            .get_config()
            .context("Failed to read forge config for commit settings")?
            .use_forge_committer;

        let git_app = GitApp::new(self.services.clone());
        let result = git_app
            .commit_message(max_diff_size, diff, additional_context)
            .await?;

        if preview {
            Ok(result)
        } else {
            git_app
                .commit(result.message, result.has_staged_files, use_forge_committer)
                .await
        }
    }

    async fn get_provider(&self, id: &ProviderId) -> Result<AnyProvider> {
        let providers = self.services.get_all_providers().await?;
        Ok(providers
            .into_iter()
            .find(|p| p.id() == *id)
            .ok_or_else(|| Error::provider_not_available(id.clone()))?)
    }

    async fn chat(
        &self,
        chat: ChatRequest,
    ) -> anyhow::Result<MpscStream<Result<ChatResponse, anyhow::Error>>> {
        let agent_id = self
            .services
            .get_active_agent_id()
            .await?
            .unwrap_or_default();
        self.app().chat(agent_id, chat).await
    }

    async fn upsert_conversation(&self, conversation: Conversation) -> anyhow::Result<()> {
        self.services.upsert_conversation(conversation).await
    }

    async fn compact_conversation(
        &self,
        conversation_id: &ConversationId,
    ) -> anyhow::Result<CompactionResult> {
        let agent_id = self
            .services
            .get_active_agent_id()
            .await?
            .unwrap_or_default();
        self.app()
            .compact_conversation(agent_id, conversation_id)
            .await
    }

    fn environment(&self) -> Environment {
        self.services.get_environment().clone()
    }

    async fn conversation(
        &self,
        conversation_id: &ConversationId,
    ) -> anyhow::Result<Option<Conversation>> {
        self.services.find_conversation(conversation_id).await
    }

    async fn get_conversations(&self, limit: Option<usize>) -> anyhow::Result<Vec<Conversation>> {
        Ok(self
            .services
            .get_conversations(limit)
            .await?
            .unwrap_or_default())
    }

    async fn get_conversations_of_all_workspaces(
        &self,
        limit: usize,
    ) -> anyhow::Result<Vec<(PathBuf, Conversation)>> {
        self.services
            .get_conversations_of_all_workspaces(limit)
            .await
    }

    async fn replaced_messages(
        &self,
        conversation_id: &ConversationId,
    ) -> anyhow::Result<Vec<MessageEntry>> {
        self.services.replaced_messages(conversation_id).await
    }

    async fn last_conversation(&self) -> anyhow::Result<Option<Conversation>> {
        self.services.last_conversation().await
    }

    async fn delete_conversation(&self, conversation_id: &ConversationId) -> anyhow::Result<()> {
        self.services.delete_conversation(conversation_id).await
    }

    async fn rename_conversation(
        &self,
        conversation_id: &ConversationId,
        title: String,
    ) -> anyhow::Result<()> {
        self.services
            .modify_conversation(conversation_id, |conv| {
                conv.title = Some(title);
            })
            .await
    }

    async fn list_worktrees(&self, directory: &Path) -> anyhow::Result<Vec<ListedWorktree>> {
        self.services.list_worktrees(directory).await
    }

    async fn leave_worktree(&self, conversation_id: &ConversationId) -> anyhow::Result<()> {
        self.services
            .modify_conversation(conversation_id, |conversation| {
                conversation.metrics.forget_worktree();
            })
            .await
    }

    async fn remove_worktree(
        &self,
        conversation_id: &ConversationId,
        confirmed: &WorktreeLosses,
    ) -> anyhow::Result<WorktreeRemoval> {
        let worktree = self
            .services
            .find_conversation(conversation_id)
            .await?
            .and_then(|conversation| conversation.metrics.worktree)
            .context("This conversation has no active worktree")?;
        let removal = self.services.remove_worktree(&worktree, confirmed).await?;
        if removal == WorktreeRemoval::Removed {
            self.leave_worktree(conversation_id).await?;
        }
        Ok(removal)
    }

    async fn execute_shell_command(
        &self,
        command: &str,
        working_dir: PathBuf,
    ) -> anyhow::Result<CommandOutput> {
        self.infra
            .execute_command(
                command.to_string(),
                working_dir,
                forge_domain::OutputDisplay::Plain,
                None,
                None,
            )
            .await
    }
    async fn read_mcp_config(&self, scope: Option<&Scope>) -> Result<McpConfig> {
        self.services
            .read_mcp_config(scope)
            .await
            .map_err(|e| anyhow::anyhow!(e))
    }

    async fn read_trusted_mcp_config(&self) -> Result<McpConfig> {
        self.services.read_trusted_mcp_config().await
    }

    async fn write_mcp_config(&self, scope: &Scope, config: &McpConfig) -> Result<()> {
        self.services
            .write_mcp_config(config, scope)
            .await
            .map_err(|e| anyhow::anyhow!(e))
    }

    async fn set_user_mcp_server_disable(&self, name: &ServerName, disable: bool) -> Result<()> {
        self.services
            .set_user_mcp_server_disable(name, disable)
            .await?;
        self.reload_mcp().await
    }

    async fn execute_shell_command_raw(
        &self,
        command: &str,
    ) -> anyhow::Result<std::process::ExitStatus> {
        let cwd = self.environment().cwd;
        self.infra.execute_command_raw(command, cwd, None).await
    }

    async fn get_agent_provider(&self, agent_id: AgentId) -> anyhow::Result<Provider<Url>> {
        let agent_provider_resolver = AgentProviderResolver::new(self.services.clone());
        agent_provider_resolver.get_provider(Some(agent_id)).await
    }

    async fn update_config(&self, ops: Vec<forge_domain::ConfigOperation>) -> anyhow::Result<()> {
        // Determine whether any op affects provider/model resolution or the
        // tools of the agents before writing, so we can invalidate the agent
        // cache afterwards.
        let needs_agent_reload = ops.iter().any(|op| {
            matches!(
                op,
                forge_domain::ConfigOperation::SetSessionConfig(_)
                    | forge_domain::ConfigOperation::SetExperiment(..)
            )
        });
        let result = self.services.update_config(ops).await;
        if needs_agent_reload {
            let _ = self.services.reload_agents().await;
        }
        result
    }

    async fn get_commit_config(&self) -> anyhow::Result<Option<ModelConfig>> {
        self.services.get_commit_config().await
    }

    async fn get_suggest_config(&self) -> anyhow::Result<Option<ModelConfig>> {
        self.services.get_suggest_config().await
    }

    async fn get_reasoning_effort(&self) -> anyhow::Result<Option<Effort>> {
        self.services.get_reasoning_effort().await
    }

    async fn get_active_agent(&self) -> Option<AgentId> {
        self.services.get_active_agent_id().await.ok().flatten()
    }

    async fn set_active_agent(&self, agent_id: AgentId) -> anyhow::Result<()> {
        self.services.set_active_agent_id(agent_id).await
    }

    async fn set_agent_override(&self, agent_override: AgentOverride) {
        self.services.set_agent_override(agent_override).await
    }

    async fn get_agent_model(&self, agent_id: AgentId) -> Option<ModelId> {
        let agent_provider_resolver = AgentProviderResolver::new(self.services.clone());
        agent_provider_resolver.get_model(Some(agent_id)).await.ok()
    }

    async fn reload_mcp(&self) -> Result<()> {
        self.services.mcp_service().reload_mcp().await
    }

    async fn init_mcp(&self) -> Result<()> {
        self.services.mcp_service().init_mcp().await
    }
    async fn get_commands(&self) -> Result<Vec<Command>> {
        self.services.get_commands().await
    }

    async fn get_invalid_commands(&self) -> Result<Vec<InvalidDefinition>> {
        self.services.get_invalid_commands().await
    }

    async fn get_skills(&self) -> Result<Vec<Skill>> {
        self.infra.load_skills().await
    }

    async fn get_command_hooks(&self) -> Result<Vec<CommandHookFile>> {
        self.services.list_command_hooks().await
    }

    async fn get_permission_rules(&self) -> Result<Option<PolicyConfig>> {
        self.services.list_policies().await
    }

    async fn create_permissions_file(&self) -> Result<()> {
        self.services.create_policies_file().await
    }

    async fn remove_permission_rule(&self, policy: &Policy) -> Result<bool> {
        self.services.remove_policy(policy).await
    }

    async fn generate_command(&self, prompt: UserPrompt) -> Result<String> {
        use forge_app::CommandGenerator;
        let generator = CommandGenerator::new(self.services.clone());
        generator.generate(prompt).await
    }

    async fn init_provider_auth(
        &self,
        provider_id: ProviderId,
        method: AuthMethod,
    ) -> Result<AuthContextRequest> {
        Ok(self
            .services
            .init_provider_auth(provider_id, method)
            .await?)
    }

    async fn complete_provider_auth(
        &self,
        provider_id: ProviderId,
        context: AuthContextResponse,
        timeout: Duration,
    ) -> Result<()> {
        Ok(self
            .services
            .complete_provider_auth(provider_id, context, timeout)
            .await?)
    }

    async fn remove_provider(&self, provider_id: &ProviderId) -> Result<()> {
        self.services.remove_credential(provider_id).await
    }

    async fn check_credentials(&self) -> Result<()> {
        self.services.check_credentials().await
    }

    async fn migrate_env_credentials(&self) -> Result<Option<forge_domain::MigrationResult>> {
        Ok(self.services.migrate_env_credentials().await?)
    }

    async fn generate_data(
        &self,
        data_parameters: DataGenerationParameters,
    ) -> Result<BoxStream<'static, Result<serde_json::Value, anyhow::Error>>> {
        let app = DataGenerationApp::new(self.services.clone());
        app.execute(data_parameters).await
    }

    async fn get_session_config(&self) -> Option<forge_domain::ModelConfig> {
        self.services.get_session_config().await
    }

    async fn get_default_provider(&self) -> Result<Provider<Url>> {
        let model_config = self
            .services
            .get_session_config()
            .await
            .ok_or_else(|| forge_domain::Error::NoDefaultSession)?;
        self.services.get_provider(model_config.provider).await
    }

    async fn mcp_auth(&self, server: &McpHttpServer, ssh: bool) -> Result<()> {
        let env = self.services.get_environment();
        forge_infra::mcp_auth(server, &self.services.get_env_vars(), &env, ssh).await
    }

    async fn mcp_logout(&self, server_url: Option<&str>) -> Result<()> {
        let env = self.services.get_environment().clone();
        match server_url {
            Some(url) => forge_infra::mcp_logout(url, &env).await,
            None => forge_infra::mcp_logout_all(&env).await,
        }
    }

    async fn mcp_auth_status(&self, server_url: &str) -> Result<String> {
        let env = self.services.get_environment().clone();
        Ok(forge_infra::mcp_auth_status(server_url, &env).await)
    }
}

impl<A: Send + Sync, F: ConsoleWriter> ConsoleWriter for ForgeAPI<A, F> {
    fn write(&self, buf: &[u8]) -> std::io::Result<usize> {
        self.infra.write(buf)
    }

    fn write_err(&self, buf: &[u8]) -> std::io::Result<usize> {
        self.infra.write_err(buf)
    }

    fn flush(&self) -> std::io::Result<()> {
        self.infra.flush()
    }

    fn flush_err(&self) -> std::io::Result<()> {
        self.infra.flush_err()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[tokio::test]
    async fn test_sessions_are_separate() {
        let base = tempfile::tempdir().unwrap();
        // SAFETY: This is the only test of the crate, and nothing has read the
        // environment yet
        unsafe { std::env::set_var("WISSETTY_CONFIG", base.path()) };
        let fixture = ["one", "two"].map(|name| {
            let server = McpServerConfig::new_stdio(name, Vec::new(), None);
            let servers = std::iter::once((ServerName::from(name.to_string()), server));
            AppAPI::init_session(SessionOptions {
                cwd: base.path().join(name),
                config: ForgeConfig::default(),
                mcp_servers: McpConfig::from(servers.collect::<std::collections::BTreeMap<_, _>>()),
                requests: mpsc::channel(1).0,
                can_answer: false,
            })
            .unwrap()
        });

        let mut actual = Vec::new();
        for api in &fixture {
            let servers = api.read_trusted_mcp_config().await.unwrap().mcp_servers;
            let servers = servers.keys().map(ToString::to_string).collect::<Vec<_>>();
            actual.push((api.environment().cwd, servers));
        }

        let expected = ["one", "two"].map(|name| (base.path().join(name), vec![name.to_string()]));
        assert_eq!(actual, expected);
    }
}
