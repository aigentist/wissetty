//! Services for tests that run whole agents. The model, the agents and the
//! output of the commands are prepared; what no test needs is not implemented.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use derive_setters::Setters;
use forge_config::ForgeConfig;
use forge_domain::*;
use tokio::sync::mpsc::Sender;
use tokio::sync::oneshot;
use tokio::time::sleep;
use url::Url;

use crate::services::*;
use crate::{EnvironmentInfra, Walker};

/// A provider that cannot be used
pub(crate) const OFFLINE_PROVIDER: ProviderId = ProviderId::OPENAI;

/// Parts of an answer of the model, or the error of the request
pub(crate) type Reply = std::result::Result<Vec<ChatCompletionMessage>, &'static str>;

#[derive(Default, Setters)]
#[setters(into)]
pub(crate) struct Parts {
    agents: Vec<Agent>,
    /// Skills that all agents share
    skills: Vec<Skill>,
    /// Agent of the session
    #[setters(strip_option)]
    active_agent: Option<AgentId>,
    /// Models of every provider
    models: Vec<Model>,
    config: ForgeConfig,
    /// Output of each command
    pieces: Vec<&'static str>,
    /// The model never answers a request without a prepared reply
    is_silent: bool,
    exit_code: Option<i32>,
    /// How long each command waits for others before it starts
    command_wait: Duration,
    /// How long each command runs
    command_time: Duration,
    #[setters(skip)]
    replies: Mutex<HashMap<&'static str, VecDeque<Reply>>>,
    /// Content of each file that can be read, by its path
    #[setters(skip)]
    contents: HashMap<PathBuf, &'static str>,
    #[setters(skip)]
    conversations: Mutex<HashMap<ConversationId, Conversation>>,
    /// Conversation that another process saves during each request
    #[setters(strip_option)]
    saved_elsewhere: Option<Conversation>,
    /// No compacted conversation can be saved
    is_read_only: bool,
    /// Messages that compactions replaced
    #[setters(skip)]
    replaced: Mutex<Vec<MessageEntry>>,
    /// Whether each command got a sender for its output
    #[setters(skip)]
    has_sender: Mutex<Vec<bool>>,
    /// Path of each search
    #[setters(skip)]
    searched: Mutex<Vec<PathBuf>>,
    #[setters(skip)]
    displays: Mutex<Vec<OutputDisplay>>,
    /// Files of the working directory, all tracked by Git
    #[setters(skip)]
    files: Mutex<Vec<File>>,
    /// Every request that the model got
    #[setters(skip)]
    requests: Mutex<Vec<Context>>,
}

impl Parts {
    /// Sets the answers to the requests whose last message of the user contains
    /// `text`, which must not be part of another request.
    pub(crate) fn replies(
        self,
        text: &'static str,
        replies: impl IntoIterator<Item = Reply>,
    ) -> Self {
        self.replies
            .lock()
            .unwrap()
            .insert(text, replies.into_iter().collect());
        self
    }

    /// Adds a file that can be read.
    pub(crate) fn content(mut self, path: &'static str, content: &'static str) -> Self {
        self.contents.insert(path.into(), content);
        self
    }

    /// Adds an agent.
    pub(crate) fn agent(mut self, agent: Agent) -> Self {
        self.agents.push(agent);
        self
    }

    /// Adds a saved conversation.
    pub(crate) fn conversation(self, conversation: Conversation) -> Self {
        self.conversations
            .lock()
            .unwrap()
            .insert(conversation.id, conversation);
        self
    }
}

#[derive(Clone)]
pub(crate) struct TestServices(Arc<Parts>);

impl TestServices {
    pub(crate) fn new(parts: Parts) -> Self {
        Self(Arc::new(parts))
    }

    /// Returns whether each command got a sender for its output.
    pub(crate) fn has_sender(&self) -> Vec<bool> {
        self.0.has_sender.lock().unwrap().clone()
    }

    /// Returns the path of each search.
    pub(crate) fn searched(&self) -> Vec<PathBuf> {
        self.0.searched.lock().unwrap().clone()
    }

    pub(crate) fn displays(&self) -> Vec<OutputDisplay> {
        self.0.displays.lock().unwrap().clone()
    }

    /// Adds a file to the working directory and to Git.
    pub(crate) fn add_file(&self, path: &str) {
        let file = File { path: path.to_string(), is_dir: false };
        self.0.files.lock().unwrap().push(file);
    }

    /// Returns every request that the model got.
    pub(crate) fn requests(&self) -> Vec<Context> {
        self.0.requests.lock().unwrap().clone()
    }

    /// Sets the answers to further requests, as [`Parts::replies`] does.
    pub(crate) fn add_replies(&self, text: &'static str, replies: impl IntoIterator<Item = Reply>) {
        let replies = replies.into_iter().collect();
        self.0.replies.lock().unwrap().insert(text, replies);
    }

    /// Returns the number of saved conversations.
    pub(crate) fn saved_count(&self) -> usize {
        self.0.conversations.lock().unwrap().len()
    }

    /// Returns the messages that compactions replaced.
    pub(crate) fn replaced(&self) -> Vec<MessageEntry> {
        self.0.replaced.lock().unwrap().clone()
    }

    /// Returns the saved conversation.
    pub(crate) fn saved(&self, id: &ConversationId) -> Conversation {
        self.0.conversations.lock().unwrap()[id].clone()
    }
}

impl EnvironmentInfra for TestServices {
    type Config = ForgeConfig;

    fn get_env_var(&self, _key: &str) -> Option<String> {
        None
    }

    fn get_env_vars(&self) -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    fn get_environment(&self) -> Environment {
        Environment {
            os: "linux".to_string(),
            cwd: PathBuf::from("/project"),
            home: None,
            shell: "bash".to_string(),
            base_path: PathBuf::from("/base"),
        }
    }

    fn get_config(&self) -> anyhow::Result<ForgeConfig> {
        Ok(self.0.config.clone())
    }

    async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
        unimplemented!()
    }
}

impl Services for TestServices {
    type ProviderService = Parts;
    type AppConfigService = Parts;
    type ConversationService = Parts;
    type TemplateService = Parts;
    type AttachmentService = Parts;
    type CustomInstructionsService = Parts;
    type FileDiscoveryService = Parts;
    type McpConfigManager = Parts;
    type FsWriteService = Parts;
    type PlanCreateService = Parts;
    type FsPatchService = Parts;
    type FsReadService = Parts;
    type ImageReadService = Parts;
    type FsRemoveService = Parts;
    type FsSearchService = Parts;
    type FollowUpService = Parts;
    type FsUndoService = Parts;
    type NetFetchService = Parts;
    type ShellService = Parts;
    type McpService = Parts;
    type AgentRegistry = Parts;
    type CommandLoaderService = Parts;
    type PolicyService = Parts;
    type ProviderAuthService = Parts;
    type SkillFetchService = Parts;
    type WorktreeService = Parts;
    type CommandHookService = Parts;

    fn provider_service(&self) -> &Parts {
        &self.0
    }

    fn config_service(&self) -> &Parts {
        &self.0
    }

    fn conversation_service(&self) -> &Parts {
        &self.0
    }

    fn template_service(&self) -> &Parts {
        &self.0
    }

    fn attachment_service(&self) -> &Parts {
        &self.0
    }

    fn file_discovery_service(&self) -> &Parts {
        &self.0
    }

    fn mcp_config_manager(&self) -> &Parts {
        &self.0
    }

    fn fs_create_service(&self) -> &Parts {
        &self.0
    }

    fn plan_create_service(&self) -> &Parts {
        &self.0
    }

    fn fs_patch_service(&self) -> &Parts {
        &self.0
    }

    fn fs_read_service(&self) -> &Parts {
        &self.0
    }

    fn image_read_service(&self) -> &Parts {
        &self.0
    }

    fn fs_remove_service(&self) -> &Parts {
        &self.0
    }

    fn fs_search_service(&self) -> &Parts {
        &self.0
    }

    fn follow_up_service(&self) -> &Parts {
        &self.0
    }

    fn fs_undo_service(&self) -> &Parts {
        &self.0
    }

    fn net_fetch_service(&self) -> &Parts {
        &self.0
    }

    fn shell_service(&self) -> &Parts {
        &self.0
    }

    fn mcp_service(&self) -> &Parts {
        &self.0
    }

    fn custom_instructions_service(&self) -> &Parts {
        &self.0
    }

    fn agent_registry(&self) -> &Parts {
        &self.0
    }

    fn command_loader_service(&self) -> &Parts {
        &self.0
    }

    fn policy_service(&self) -> &Parts {
        &self.0
    }

    fn provider_auth_service(&self) -> &Parts {
        &self.0
    }

    fn worktree_service(&self) -> &Parts {
        &self.0
    }

    fn skill_fetch_service(&self) -> &Parts {
        &self.0
    }

    fn command_hook_service(&self) -> &Parts {
        &self.0
    }
}

#[async_trait::async_trait]
impl ProviderService for Parts {
    async fn chat(
        &self,
        _model_id: &ModelId,
        context: Context,
        _provider: Provider<Url>,
    ) -> ResultStream<ChatCompletionMessage, anyhow::Error> {
        self.requests.lock().unwrap().push(context.clone());
        if let Some(conversation) = self.saved_elsewhere.clone() {
            self.upsert_conversation(conversation).await?;
        }
        let text = context
            .messages
            .iter()
            .rfind(|message| message.has_role(Role::User))
            .and_then(|message| message.content())
            .unwrap_or_default()
            .to_string();
        let reply = self
            .replies
            .lock()
            .unwrap()
            .iter_mut()
            .find(|(key, _)| text.contains(*key))
            .and_then(|(_, replies)| replies.pop_front());
        if reply.is_none() && self.is_silent {
            std::future::pending::<()>().await;
        }
        let reply = reply.with_context(|| format!("No reply for {text}"))?;
        let messages = reply.map_err(|error| anyhow::anyhow!(error))?;
        Ok(Box::pin(tokio_stream::iter(messages.into_iter().map(Ok))))
    }

    async fn models(&self, _provider: Provider<Url>) -> anyhow::Result<Vec<Model>> {
        Ok(self.models.clone())
    }

    async fn latest_models(&self, _provider: Provider<Url>) -> anyhow::Result<Vec<Model>> {
        unimplemented!()
    }

    async fn get_provider(&self, id: ProviderId) -> anyhow::Result<Provider<Url>> {
        anyhow::ensure!(id != OFFLINE_PROVIDER, "The provider is offline");
        Ok(Provider {
            id,
            provider_type: ProviderType::default(),
            response: None,
            url: Url::parse("https://example.com").unwrap(),
            models: None,
            auth_methods: Vec::new(),
            url_params: Vec::new(),
            credential: None,
            custom_headers: None,
        })
    }

    async fn get_all_providers(&self) -> anyhow::Result<Vec<AnyProvider>> {
        unimplemented!()
    }

    async fn upsert_credential(&self, _credential: AuthCredential) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn remove_credential(&self, _id: &ProviderId) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn check_credentials(&self) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn migrate_env_credentials(&self) -> anyhow::Result<Option<MigrationResult>> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl AppConfigService for Parts {
    async fn get_session_config(&self) -> Option<ModelConfig> {
        Some(ModelConfig::new(
            ProviderId::ANTHROPIC,
            ModelId::new("test-model"),
        ))
    }

    async fn get_commit_config(&self) -> anyhow::Result<Option<ModelConfig>> {
        Ok(None)
    }

    async fn get_suggest_config(&self) -> anyhow::Result<Option<ModelConfig>> {
        unimplemented!()
    }

    async fn get_reasoning_effort(&self) -> anyhow::Result<Option<Effort>> {
        unimplemented!()
    }

    async fn update_config(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl McpConfigManager for Parts {
    async fn read_mcp_config(&self, _scope: Option<&Scope>) -> anyhow::Result<McpConfig> {
        Ok(McpConfig::default())
    }

    async fn write_mcp_config(&self, _config: &McpConfig, _scope: &Scope) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn set_user_mcp_server_disable(
        &self,
        _name: &ServerName,
        _disable: bool,
    ) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn read_trusted_mcp_config(&self) -> anyhow::Result<McpConfig> {
        Ok(McpConfig::default())
    }
}

#[async_trait::async_trait]
impl McpService for Parts {
    async fn get_mcp_servers(&self, _wait: McpWait) -> anyhow::Result<McpServers> {
        Ok(McpServers::default())
    }

    async fn execute_mcp(
        &self,
        _server: &ServerName,
        _call: ToolCallFull,
    ) -> anyhow::Result<ToolOutput> {
        unimplemented!()
    }

    async fn reload_mcp(&self) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn init_mcp(&self) -> anyhow::Result<()> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl ConversationService for Parts {
    async fn find_conversation(&self, id: &ConversationId) -> anyhow::Result<Option<Conversation>> {
        Ok(self.conversations.lock().unwrap().get(id).cloned())
    }

    async fn upsert_conversation(&self, conversation: Conversation) -> anyhow::Result<()> {
        let mut conversations = self.conversations.lock().unwrap();
        conversations.insert(conversation.id, conversation);
        Ok(())
    }

    async fn save_compacted_conversation(
        &self,
        conversation: Conversation,
        replaced: Vec<MessageEntry>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(!self.is_read_only, "The conversations are read-only");
        self.replaced.lock().unwrap().extend(replaced);
        self.upsert_conversation(conversation).await
    }

    async fn replaced_messages(&self, _id: &ConversationId) -> anyhow::Result<Vec<MessageEntry>> {
        unimplemented!()
    }

    async fn modify_conversation<F, T>(&self, id: &ConversationId, f: F) -> anyhow::Result<T>
    where
        F: FnOnce(&mut Conversation) -> T + Send,
        T: Send,
    {
        let mut conversations = self.conversations.lock().unwrap();
        let conversation = conversations.get_mut(id).context("No such conversation")?;
        Ok(f(conversation))
    }

    async fn get_conversations(
        &self,
        _limit: Option<usize>,
    ) -> anyhow::Result<Option<Vec<Conversation>>> {
        unimplemented!()
    }

    async fn get_conversations_of_all_workspaces(
        &self,
        _limit: usize,
    ) -> anyhow::Result<Vec<(std::path::PathBuf, Conversation)>> {
        unimplemented!()
    }

    async fn last_conversation(&self) -> anyhow::Result<Option<Conversation>> {
        unimplemented!()
    }

    async fn delete_conversation(&self, _conversation_id: &ConversationId) -> anyhow::Result<()> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl TemplateService for Parts {
    async fn register_template(&self, _path: PathBuf) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn render_template<V: serde::Serialize + Send + Sync>(
        &self,
        template: Template<V>,
        _object: &V,
    ) -> anyhow::Result<String> {
        Ok(template.template)
    }
}

#[async_trait::async_trait]
impl AttachmentService for Parts {
    async fn attachments(&self, _url: &str, _directory: &Path) -> anyhow::Result<Vec<Attachment>> {
        Ok(Vec::new())
    }
}

#[async_trait::async_trait]
impl CustomInstructionsService for Parts {
    async fn get_custom_instructions(&self) -> Vec<String> {
        Vec::new()
    }
}

#[async_trait::async_trait]
impl FileDiscoveryService for Parts {
    async fn collect_files(&self, _config: Walker) -> anyhow::Result<Vec<File>> {
        unimplemented!()
    }

    async fn list_current_directory(&self) -> anyhow::Result<Vec<File>> {
        Ok(self.files.lock().unwrap().clone())
    }
}

#[async_trait::async_trait]
impl FsWriteService for Parts {
    async fn write(
        &self,
        _path: String,
        _content: String,
        _overwrite: bool,
    ) -> anyhow::Result<FsWriteOutput> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl PlanCreateService for Parts {
    async fn create_plan(
        &self,
        _plan_name: String,
        _version: String,
        _content: String,
        _directory: PathBuf,
    ) -> anyhow::Result<PlanCreateOutput> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl FsPatchService for Parts {
    async fn patch(
        &self,
        _path: String,
        _search: String,
        _content: String,
        _replace_all: bool,
    ) -> anyhow::Result<PatchOutput> {
        unimplemented!()
    }

    async fn multi_patch(
        &self,
        _path: String,
        _edits: Vec<PatchEdit>,
    ) -> anyhow::Result<PatchOutput> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl FsReadService for Parts {
    async fn read(
        &self,
        path: String,
        _start_line: Option<u64>,
        _end_line: Option<u64>,
    ) -> anyhow::Result<ReadOutput> {
        let content = if path.ends_with(".png") {
            crate::Content::image(Image::new_bytes(vec![1], "image/png"))
        } else {
            let content = self
                .contents
                .get(Path::new(&path))
                .context("No such file")?;
            crate::Content::file(*content)
        };
        Ok(ReadOutput { content, info: FileInfo::new(1, 1, 1, String::new()) })
    }
}

#[async_trait::async_trait]
impl ImageReadService for Parts {
    async fn read_image(&self, _path: String) -> anyhow::Result<Image> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl FsRemoveService for Parts {
    async fn remove(&self, _path: String) -> anyhow::Result<FsRemoveOutput> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl FsSearchService for Parts {
    async fn search(&self, params: FSSearch) -> anyhow::Result<Option<SearchResult>> {
        let path = params.path.context("The search has no path")?;
        self.searched.lock().unwrap().push(path.into());
        Ok(None)
    }
}

#[async_trait::async_trait]
impl FollowUpService for Parts {
    async fn follow_up(
        &self,
        _question: String,
        _options: Vec<String>,
        _multiple: Option<bool>,
    ) -> anyhow::Result<Option<String>> {
        unimplemented!()
    }

    async fn ask_user(&self, _input: AskUser) -> anyhow::Result<UserAnswer> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl FsUndoService for Parts {
    async fn undo(&self, _path: String) -> anyhow::Result<FsUndoOutput> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl NetFetchService for Parts {
    async fn fetch(&self, _url: String, _raw: Option<bool>) -> anyhow::Result<HttpResponse> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl ShellService for Parts {
    async fn execute(
        &self,
        command: String,
        _cwd: PathBuf,
        _keep_ansi: bool,
        display: OutputDisplay,
        _env_vars: Option<Vec<String>>,
        description: Option<String>,
        sender: Option<Sender<String>>,
        started: Option<oneshot::Sender<TimeLimit>>,
    ) -> anyhow::Result<ShellOutput> {
        let mut exit_code = Some(1);
        let mut stdout = self.pieces.concat();
        // The system prompt also runs commands, but silently
        if display == OutputDisplay::Silent {
            let files = self.files.lock().unwrap();
            if !files.is_empty() {
                exit_code = Some(0);
                stdout = files
                    .iter()
                    .map(|file| format!("{}\n", file.path))
                    .collect();
            }
        } else {
            exit_code = self.exit_code;
            self.displays.lock().unwrap().push(display);
            self.has_sender.lock().unwrap().push(sender.is_some());
            sleep(self.command_wait).await;
            if let Some(started) = started {
                let _ = started.send(TimeLimit::default());
            }
            sleep(self.command_time).await;
            if let Some(sender) = sender {
                for piece in &self.pieces {
                    sender.send(piece.to_string()).await?;
                }
            }
        }
        let output = CommandOutput { command, stdout, stderr: String::new(), exit_code };
        Ok(ShellOutput { output, shell: "bash".to_string(), description })
    }
}

#[async_trait::async_trait]
impl AgentRegistry for Parts {
    async fn get_active_agent_id(&self) -> anyhow::Result<Option<AgentId>> {
        Ok(self.active_agent.clone())
    }

    async fn set_active_agent_id(&self, _agent_id: AgentId) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn get_agents(&self) -> anyhow::Result<Vec<Agent>> {
        let agents = self.agents.iter().filter(|agent| agent.parent.is_none());
        Ok(agents.cloned().collect())
    }

    async fn get_callable_agents(&self, agent: &Agent) -> anyhow::Result<Vec<Agent>> {
        Ok(agent.callable_agents(self.agents.clone()))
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

    async fn get_agent(&self, agent_id: &AgentId) -> anyhow::Result<Option<Agent>> {
        Ok(self
            .agents
            .iter()
            .find(|agent| agent.id == *agent_id)
            .cloned())
    }

    async fn set_agent_override(&self, _agent_override: forge_domain::AgentOverride) {
        unimplemented!()
    }

    async fn reload_agents(&self) -> anyhow::Result<()> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl CommandLoaderService for Parts {
    async fn get_commands(&self) -> anyhow::Result<Vec<Command>> {
        unimplemented!()
    }

    async fn get_invalid_commands(&self) -> anyhow::Result<Vec<InvalidDefinition>> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl PolicyService for Parts {
    async fn check_operation_permission(
        &self,
        _operation: &PermissionOperation,
        _changed: Option<&PermissionOperation>,
    ) -> anyhow::Result<PolicyDecision> {
        unimplemented!()
    }

    async fn check_uncovered_change(
        &self,
        _operation: &PermissionOperation,
    ) -> anyhow::Result<PolicyDecision> {
        unimplemented!()
    }

    async fn list_policies(&self) -> anyhow::Result<Option<forge_domain::PolicyConfig>> {
        unimplemented!()
    }

    async fn create_policies_file(&self) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn remove_policy(&self, _policy: &forge_domain::Policy) -> anyhow::Result<bool> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl SkillFetchService for Parts {
    async fn fetch_skill(&self, _agent: &Agent, _skill_name: String) -> anyhow::Result<Skill> {
        unimplemented!()
    }

    async fn list_skills(&self, agent: &Agent) -> anyhow::Result<Vec<Skill>> {
        Ok(agent.available_skills(self.skills.clone(), vec![]))
    }
}

#[async_trait::async_trait]
impl CommandHookService for Parts {
    async fn run_command_hooks(&self, _input: CommandHookInput) -> CommandHookOutcome {
        CommandHookOutcome::default()
    }

    async fn list_command_hooks(&self) -> anyhow::Result<Vec<CommandHookFile>> {
        unimplemented!()
    }
}

#[async_trait::async_trait]
impl ProviderAuthService for Parts {
    async fn init_provider_auth(
        &self,
        _provider_id: ProviderId,
        _method: AuthMethod,
    ) -> anyhow::Result<AuthContextRequest> {
        unimplemented!()
    }

    async fn complete_provider_auth(
        &self,
        _provider_id: ProviderId,
        _context: AuthContextResponse,
        _timeout: Duration,
    ) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn refresh_provider_credential(
        &self,
        provider: Provider<Url>,
    ) -> anyhow::Result<Provider<Url>> {
        Ok(provider)
    }
}

#[async_trait::async_trait]
impl WorktreeService for Parts {
    async fn create_worktree(
        &self,
        request: NewWorktree,
        cwd: &Path,
    ) -> anyhow::Result<CreatedWorktree> {
        let path = cwd.join(&request.branch);
        let worktree = ActiveWorktree::new(path, request.branch, cwd);
        Ok(CreatedWorktree { worktree, uncommitted: Vec::new() })
    }

    async fn discard_worktree(&self, _worktree: &ActiveWorktree) -> anyhow::Result<()> {
        unimplemented!()
    }

    async fn remove_worktree(
        &self,
        _worktree: &ActiveWorktree,
        _confirmed: &WorktreeLosses,
    ) -> anyhow::Result<WorktreeRemoval> {
        unimplemented!()
    }

    async fn list_worktrees(&self, _cwd: &Path) -> anyhow::Result<Vec<ListedWorktree>> {
        unimplemented!()
    }

    fn check_worktree(
        &self,
        _worktree: &ActiveWorktree,
        _path: Option<&Path>,
    ) -> anyhow::Result<()> {
        unimplemented!()
    }
}
