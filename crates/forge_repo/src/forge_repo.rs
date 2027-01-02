use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use forge_app::{
    AgentRepository, CommandInfra, DirectoryReaderInfra, EnvironmentInfra, FileDirectoryInfra,
    FileInfoInfra, FileReaderInfra, FileRemoverInfra, FileVisitorInfra, FileWriterInfra, GitInfra,
    HttpInfra, KVStore, McpServerInfra, StrategyFactory, UserInfra, WalkedFile, Walker,
    WalkerInfra,
};
use forge_config::ForgeConfig;
use forge_domain::{
    AnyProvider, AuthCredential, ChatCompletionMessage, ChatRepository, CommandOutput, Context,
    Conversation, ConversationId, ConversationRepository, Environment, FileInfo, McpServerConfig,
    MessageEntry, MigrationResult, Model, ModelId, PermissionQuestion, PolicyPermission, Provider,
    ProviderId, ProviderRepository, ReadLinesOutput, ResultStream, Skill, SkillRepository,
    Snapshot, SnapshotRepository,
};
use forge_eventsource::EventSource;
// Re-export CacacheStorage from forge_infra
pub use forge_infra::CacacheStorage;
use reqwest::Response;
use reqwest::header::HeaderMap;
use url::Url;

use crate::agent::ForgeAgentRepository;
use crate::conversation::ConversationRepositoryImpl;
use crate::database::{DatabasePool, PoolConfig};
use crate::fs_snap::ForgeFileSnapshotService;
use crate::provider::{ForgeChatRepository, ForgeProviderRepository};
use crate::skill::ForgeSkillRepository;
use crate::validation::LocalValidationRepository;

/// Repository layer that implements all domain repository traits
///
/// This struct aggregates all repository implementations and provides a single
/// point of access for data persistence operations.
#[derive(Clone)]
pub struct ForgeRepo<F> {
    infra: Arc<F>,
    file_snapshot_service: Arc<ForgeFileSnapshotService>,
    conversation_repository: Arc<ConversationRepositoryImpl>,
    mcp_cache_repository: Arc<CacacheStorage>,
    provider_repository: Arc<ForgeProviderRepository<F>>,
    chat_repository: Arc<ForgeChatRepository<F>>,
    agent_repository: Arc<ForgeAgentRepository<F>>,
    skill_repository: Arc<ForgeSkillRepository<F>>,
    validation_repository: LocalValidationRepository,
}

impl<
    F: EnvironmentInfra<Config = forge_config::ForgeConfig>
        + FileReaderInfra
        + FileWriterInfra
        + HttpInfra,
> ForgeRepo<F>
{
    /// Creates the repositories and opens the conversation database.
    ///
    /// # Arguments
    /// * `infra` - Infrastructure the repositories use
    ///
    /// # Errors
    /// Returns an error if the database cannot be opened.
    pub fn new(infra: Arc<F>) -> anyhow::Result<Self> {
        let env = infra.get_environment();
        let file_snapshot_service = Arc::new(ForgeFileSnapshotService::new(env.clone()));
        let db_pool = Arc::new(DatabasePool::try_from(PoolConfig::new(
            env.database_path(),
        ))?);
        let conversation_repository = Arc::new(ConversationRepositoryImpl::new(
            db_pool.clone(),
            env.workspace_hash(),
            env.cwd.clone(),
        ));

        let mcp_cache_repository = Arc::new(CacacheStorage::new(
            env.cache_dir().join("mcp_cache"),
            Some(3600),
        )); // 1 hour TTL

        let provider_repository = Arc::new(ForgeProviderRepository::new(infra.clone()));
        let chat_repository = Arc::new(ForgeChatRepository::new(infra.clone()));

        let agent_repository = Arc::new(ForgeAgentRepository::new(infra.clone()));
        let skill_repository = Arc::new(ForgeSkillRepository::new(infra.clone()));
        let validation_repository = LocalValidationRepository;
        Ok(Self {
            infra,
            file_snapshot_service,
            conversation_repository,
            mcp_cache_repository,
            provider_repository,
            chat_repository,
            agent_repository,
            skill_repository,
            validation_repository,
        })
    }
}

#[async_trait::async_trait]
impl<F: Send + Sync> SnapshotRepository for ForgeRepo<F> {
    async fn insert_snapshot(&self, file_path: &Path) -> anyhow::Result<Snapshot> {
        self.file_snapshot_service.insert_snapshot(file_path).await
    }

    async fn undo_snapshot(&self, file_path: &Path) -> anyhow::Result<()> {
        self.file_snapshot_service.undo_snapshot(file_path).await
    }
}

#[async_trait::async_trait]
impl<F: Send + Sync> ConversationRepository for ForgeRepo<F> {
    async fn upsert_conversation(&self, conversation: Conversation) -> anyhow::Result<()> {
        self.conversation_repository
            .upsert_conversation(conversation)
            .await
    }

    async fn save_compacted_conversation(
        &self,
        conversation: Conversation,
        replaced: Vec<MessageEntry>,
    ) -> anyhow::Result<()> {
        self.conversation_repository
            .save_compacted_conversation(conversation, replaced)
            .await
    }

    async fn get_replaced_messages(
        &self,
        conversation_id: &ConversationId,
    ) -> anyhow::Result<Vec<MessageEntry>> {
        self.conversation_repository
            .get_replaced_messages(conversation_id)
            .await
    }

    async fn get_conversation(
        &self,
        conversation_id: &ConversationId,
    ) -> anyhow::Result<Option<Conversation>> {
        self.conversation_repository
            .get_conversation(conversation_id)
            .await
    }

    async fn get_all_conversations(
        &self,
        limit: Option<usize>,
    ) -> anyhow::Result<Option<Vec<Conversation>>> {
        self.conversation_repository
            .get_all_conversations(limit)
            .await
    }

    async fn get_conversations_of_all_workspaces(
        &self,
        limit: usize,
    ) -> anyhow::Result<Vec<(PathBuf, Conversation)>> {
        self.conversation_repository
            .get_conversations_of_all_workspaces(limit)
            .await
    }

    async fn get_last_conversation(&self) -> anyhow::Result<Option<Conversation>> {
        self.conversation_repository.get_last_conversation().await
    }

    async fn delete_conversation(&self, conversation_id: &ConversationId) -> anyhow::Result<()> {
        self.conversation_repository
            .delete_conversation(conversation_id)
            .await
    }
}

#[async_trait::async_trait]
impl<
    F: EnvironmentInfra<Config = forge_config::ForgeConfig>
        + FileReaderInfra
        + FileWriterInfra
        + HttpInfra
        + Send
        + Sync,
> ChatRepository for ForgeRepo<F>
{
    async fn chat(
        &self,
        model_id: &ModelId,
        context: Context,
        provider: Provider<Url>,
    ) -> ResultStream<ChatCompletionMessage, anyhow::Error> {
        self.chat_repository.chat(model_id, context, provider).await
    }

    async fn models(&self, provider: Provider<Url>) -> anyhow::Result<Vec<Model>> {
        self.chat_repository.models(provider).await
    }

    async fn latest_models(&self, provider: Provider<Url>) -> anyhow::Result<Vec<Model>> {
        self.chat_repository.latest_models(provider).await
    }
}

#[async_trait::async_trait]
impl<
    F: EnvironmentInfra<Config = forge_config::ForgeConfig>
        + FileReaderInfra
        + FileWriterInfra
        + HttpInfra
        + Send
        + Sync,
> ProviderRepository for ForgeRepo<F>
{
    async fn get_all_providers(&self) -> anyhow::Result<Vec<AnyProvider>> {
        self.provider_repository.get_all_providers().await
    }

    async fn get_provider(&self, id: ProviderId) -> anyhow::Result<forge_domain::ProviderTemplate> {
        self.provider_repository.get_provider(id).await
    }

    async fn upsert_credential(&self, credential: AuthCredential) -> anyhow::Result<()> {
        // All providers now use file-based credentials
        self.provider_repository.upsert_credential(credential).await
    }

    async fn get_credential(&self, id: &ProviderId) -> anyhow::Result<Option<AuthCredential>> {
        self.provider_repository.get_credential(id).await
    }

    async fn remove_credential(&self, id: &ProviderId) -> anyhow::Result<()> {
        // All providers now use file-based credentials
        self.provider_repository.remove_credential(id).await
    }

    async fn check_credentials(&self) -> anyhow::Result<()> {
        self.provider_repository.check_credentials().await
    }

    async fn migrate_env_credentials(&self) -> anyhow::Result<Option<MigrationResult>> {
        self.provider_repository.migrate_env_to_file().await
    }
}

#[async_trait::async_trait]
impl<F: EnvironmentInfra<Config = forge_config::ForgeConfig> + Send + Sync> EnvironmentInfra
    for ForgeRepo<F>
{
    type Config = forge_config::ForgeConfig;

    fn get_environment(&self) -> Environment {
        self.infra.get_environment()
    }

    fn get_config(&self) -> anyhow::Result<forge_config::ForgeConfig> {
        self.infra.get_config()
    }

    fn update_environment(
        &self,
        ops: Vec<forge_domain::ConfigOperation>,
    ) -> impl std::future::Future<Output = anyhow::Result<()>> + Send {
        self.infra.update_environment(ops)
    }

    fn get_env_var(&self, key: &str) -> Option<String> {
        self.infra.get_env_var(key)
    }

    fn get_env_vars(&self) -> BTreeMap<String, String> {
        self.infra.get_env_vars()
    }
}

#[async_trait::async_trait]
impl<F: Send + Sync> KVStore for ForgeRepo<F> {
    async fn cache_get<K, V>(&self, key: &K) -> anyhow::Result<Option<V>>
    where
        K: std::hash::Hash + Sync,
        V: serde::Serialize + serde::de::DeserializeOwned + Send,
    {
        self.mcp_cache_repository.cache_get(key).await
    }

    async fn cache_set<K, V>(&self, key: &K, value: &V) -> anyhow::Result<()>
    where
        K: std::hash::Hash + Sync,
        V: serde::Serialize + Sync,
    {
        self.mcp_cache_repository.cache_set(key, value).await
    }

    async fn cache_clear(&self) -> anyhow::Result<()> {
        self.mcp_cache_repository.cache_clear().await
    }
}

#[async_trait::async_trait]
impl<F: HttpInfra> HttpInfra for ForgeRepo<F> {
    async fn http_get(&self, url: &Url, headers: Option<HeaderMap>) -> anyhow::Result<Response> {
        self.infra.http_get(url, headers).await
    }

    async fn http_post(
        &self,
        url: &Url,
        headers: Option<HeaderMap>,
        body: Bytes,
    ) -> anyhow::Result<Response> {
        self.infra.http_post(url, headers, body).await
    }

    async fn http_delete(&self, url: &Url) -> anyhow::Result<Response> {
        self.infra.http_delete(url).await
    }

    async fn http_eventsource(
        &self,
        url: &Url,
        headers: Option<HeaderMap>,
        body: Bytes,
    ) -> anyhow::Result<EventSource> {
        self.infra.http_eventsource(url, headers, body).await
    }
}

#[async_trait::async_trait]
impl<F> FileReaderInfra for ForgeRepo<F>
where
    F: FileReaderInfra + Send + Sync,
{
    async fn read_utf8(&self, path: &Path) -> anyhow::Result<String> {
        self.infra.read_utf8(path).await
    }

    fn read_batch_utf8(
        &self,
        batch_size: usize,
        paths: Vec<PathBuf>,
    ) -> impl futures::Stream<Item = (PathBuf, anyhow::Result<String>)> + Send {
        self.infra.read_batch_utf8(batch_size, paths)
    }

    async fn read(&self, path: &Path) -> anyhow::Result<Vec<u8>> {
        self.infra.read(path).await
    }

    async fn range_read_utf8(
        &self,
        path: &Path,
        start_line: u64,
        end_line: u64,
    ) -> anyhow::Result<(String, FileInfo)> {
        self.infra.range_read_utf8(path, start_line, end_line).await
    }

    async fn read_lines_utf8(
        &self,
        path: &Path,
        start_line: u64,
        end_line: u64,
        max_line_bytes: usize,
    ) -> anyhow::Result<ReadLinesOutput> {
        self.infra
            .read_lines_utf8(path, start_line, end_line, max_line_bytes)
            .await
    }

    async fn read_prefix(&self, path: &Path, len: u64) -> anyhow::Result<Vec<u8>> {
        self.infra.read_prefix(path, len).await
    }
}

#[async_trait::async_trait]
impl<F> WalkerInfra for ForgeRepo<F>
where
    F: WalkerInfra + Send + Sync,
{
    async fn walk(&self, config: Walker) -> anyhow::Result<Vec<WalkedFile>> {
        self.infra.walk(config).await
    }
}

#[async_trait::async_trait]
impl<F> FileVisitorInfra for ForgeRepo<F>
where
    F: FileVisitorInfra + Send + Sync,
{
    async fn visit_files<T, V, N>(&self, path: PathBuf, new_visitor: N) -> anyhow::Result<Vec<T>>
    where
        T: Send + 'static,
        V: FnMut(&Path, &mut dyn std::io::Read) -> Option<T> + Send + 'static,
        N: Fn() -> V + Send + 'static,
    {
        self.infra.visit_files(path, new_visitor).await
    }
}

#[async_trait::async_trait]
impl<F> FileWriterInfra for ForgeRepo<F>
where
    F: FileWriterInfra + Send + Sync,
{
    async fn write(&self, path: &Path, contents: Bytes) -> anyhow::Result<()> {
        self.infra.write(path, contents).await
    }
    async fn append(&self, path: &Path, contents: Bytes) -> anyhow::Result<()> {
        self.infra.append(path, contents).await
    }
    async fn write_temp(&self, prefix: &str, ext: &str, content: &str) -> anyhow::Result<PathBuf> {
        self.infra.write_temp(prefix, ext, content).await
    }
}

#[async_trait::async_trait]
impl<F> FileInfoInfra for ForgeRepo<F>
where
    F: FileInfoInfra + Send + Sync,
{
    async fn is_binary(&self, path: &Path) -> anyhow::Result<bool> {
        self.infra.is_binary(path).await
    }
    async fn is_file(&self, path: &Path) -> anyhow::Result<bool> {
        self.infra.is_file(path).await
    }
    async fn exists(&self, path: &Path) -> anyhow::Result<bool> {
        self.infra.exists(path).await
    }
    async fn file_size(&self, path: &Path) -> anyhow::Result<u64> {
        self.infra.file_size(path).await
    }
}

#[async_trait::async_trait]
impl<F> FileDirectoryInfra for ForgeRepo<F>
where
    F: FileDirectoryInfra + Send + Sync,
{
    async fn create_dirs(&self, path: &Path) -> anyhow::Result<()> {
        self.infra.create_dirs(path).await
    }
}

#[async_trait::async_trait]
impl<F> FileRemoverInfra for ForgeRepo<F>
where
    F: FileRemoverInfra + Send + Sync,
{
    async fn remove(&self, path: &Path) -> anyhow::Result<()> {
        self.infra.remove(path).await
    }
}

#[async_trait::async_trait]
impl<F> DirectoryReaderInfra for ForgeRepo<F>
where
    F: DirectoryReaderInfra + Send + Sync,
{
    async fn list_directory_entries(
        &self,
        directory: &Path,
    ) -> anyhow::Result<Vec<(PathBuf, bool)>> {
        self.infra.list_directory_entries(directory).await
    }

    async fn list_subdirectories(&self, directory: &Path) -> anyhow::Result<Vec<PathBuf>> {
        self.infra.list_subdirectories(directory).await
    }

    async fn read_directory_files(
        &self,
        directory: &Path,
        pattern: Option<&str>, // Optional glob pattern like "*.md"
    ) -> anyhow::Result<Vec<(PathBuf, String)>> {
        self.infra.read_directory_files(directory, pattern).await
    }
}

#[async_trait::async_trait]
impl<F> UserInfra for ForgeRepo<F>
where
    F: UserInfra + Send + Sync,
{
    fn can_prompt(&self) -> bool {
        self.infra.can_prompt()
    }

    async fn prompt_question(&self, question: &str) -> anyhow::Result<Option<String>> {
        self.infra.prompt_question(question).await
    }

    async fn prompt_own_answer(&self, question: &str) -> anyhow::Result<Option<String>> {
        self.infra.prompt_own_answer(question).await
    }

    async fn select_one<T: Clone + std::fmt::Display + Send + 'static>(
        &self,
        message: &str,
        options: Vec<T>,
    ) -> anyhow::Result<Option<T>> {
        self.infra.select_one(message, options).await
    }

    async fn confirm_permission(
        &self,
        question: PermissionQuestion,
    ) -> anyhow::Result<Option<PolicyPermission>> {
        self.infra.confirm_permission(question).await
    }

    async fn select_one_with_details<T: Clone + std::fmt::Display + Send + 'static>(
        &self,
        message: &str,
        details: &str,
        options: Vec<T>,
    ) -> anyhow::Result<Option<T>> {
        self.infra
            .select_one_with_details(message, details, options)
            .await
    }

    async fn select_many<T: std::fmt::Display + Clone + Send + 'static>(
        &self,
        message: &str,
        options: Vec<T>,
    ) -> anyhow::Result<Option<Vec<T>>> {
        self.infra.select_many(message, options).await
    }
}

#[async_trait::async_trait]
impl<F> McpServerInfra for ForgeRepo<F>
where
    F: McpServerInfra + Send + Sync,
{
    type Client = F::Client;

    async fn connect(
        &self,
        config: McpServerConfig,
        env_vars: &BTreeMap<String, String>,
        environment: &Environment,
    ) -> anyhow::Result<F::Client> {
        self.infra.connect(config, env_vars, environment).await
    }
}

#[async_trait::async_trait]
impl<F: GitInfra> GitInfra for ForgeRepo<F> {
    async fn run_git(&self, args: &[&str], dir: &Path) -> anyhow::Result<CommandOutput> {
        self.infra.run_git(args, dir).await
    }
}

#[async_trait::async_trait]
impl<F> CommandInfra for ForgeRepo<F>
where
    F: CommandInfra + Send + Sync,
{
    async fn execute_command(
        &self,
        command: String,
        working_dir: PathBuf,
        display: forge_domain::OutputDisplay,
        env_vars: Option<Vec<String>>,
        started: Option<tokio::sync::oneshot::Sender<forge_domain::TimeLimit>>,
    ) -> anyhow::Result<CommandOutput> {
        self.infra
            .execute_command(command, working_dir, display, env_vars, started)
            .await
    }

    async fn execute_command_raw(
        &self,
        command: &str,
        working_dir: PathBuf,
        env_vars: Option<Vec<String>>,
    ) -> anyhow::Result<std::process::ExitStatus> {
        self.infra
            .execute_command_raw(command, working_dir, env_vars)
            .await
    }

    async fn execute_command_with_input(
        &self,
        command: String,
        working_dir: PathBuf,
        input: String,
        timeout: Duration,
    ) -> anyhow::Result<CommandOutput> {
        self.infra
            .execute_command_with_input(command, working_dir, input, timeout)
            .await
    }

    async fn execute_command_detached(
        &self,
        command: String,
        working_dir: PathBuf,
        env_vars: Option<Vec<String>>,
        output: tokio::sync::mpsc::Sender<String>,
    ) -> anyhow::Result<CommandOutput> {
        self.infra
            .execute_command_detached(command, working_dir, env_vars, output)
            .await
    }
}

#[async_trait::async_trait]
impl<
    F: FileInfoInfra
        + FileReaderInfra
        + EnvironmentInfra<Config = ForgeConfig>
        + DirectoryReaderInfra
        + Send
        + Sync,
> AgentRepository for ForgeRepo<F>
{
    async fn get_agents(&self) -> anyhow::Result<Vec<forge_domain::Agent>> {
        self.agent_repository.get_agents().await
    }

    async fn get_agent_infos(&self) -> anyhow::Result<Vec<forge_domain::AgentInfo>> {
        self.agent_repository.get_agent_infos().await
    }

    async fn get_invalid_agents(&self) -> anyhow::Result<Vec<forge_domain::InvalidDefinition>> {
        self.agent_repository.get_invalid_agents().await
    }

    async fn get_agent_source(
        &self,
        agent_id: &forge_domain::AgentId,
        builtin: bool,
    ) -> anyhow::Result<Option<String>> {
        self.agent_repository
            .get_agent_source(agent_id, builtin)
            .await
    }
}

#[async_trait::async_trait]
impl<
    F: DirectoryReaderInfra
        + FileInfoInfra
        + EnvironmentInfra
        + FileReaderInfra
        + WalkerInfra
        + Send
        + Sync,
> SkillRepository for ForgeRepo<F>
{
    async fn load_skills(&self) -> anyhow::Result<Vec<Skill>> {
        self.skill_repository.load_skills().await
    }

    async fn load_skills_of_directory(&self, directory: &Path) -> anyhow::Result<Vec<Skill>> {
        self.skill_repository
            .load_skills_of_directory(directory)
            .await
    }

    async fn prepare_skill(&self, skill: Skill) -> anyhow::Result<Skill> {
        self.skill_repository.prepare_skill(skill).await
    }
}

impl<F: StrategyFactory> StrategyFactory for ForgeRepo<F> {
    type Strategy = F::Strategy;

    fn create_auth_strategy(
        &self,
        provider_id: ProviderId,
        auth_method: forge_domain::AuthMethod,
        required_params: Vec<forge_domain::URLParamSpec>,
    ) -> anyhow::Result<Self::Strategy> {
        self.infra
            .create_auth_strategy(provider_id, auth_method, required_params)
    }
}

#[async_trait::async_trait]
impl<F: Send + Sync> forge_domain::ValidationRepository for ForgeRepo<F> {
    async fn validate_file(
        &self,
        path: impl AsRef<std::path::Path> + Send,
        content: &str,
    ) -> anyhow::Result<Vec<forge_domain::SyntaxError>> {
        self.validation_repository
            .validate_file(path, content)
            .await
    }
}

impl<F: forge_domain::ConsoleWriter> forge_domain::ConsoleWriter for ForgeRepo<F> {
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
