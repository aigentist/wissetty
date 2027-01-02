use std::path::{Path, PathBuf};
use std::time::Duration;

use derive_setters::Setters;
use forge_domain::{
    ActiveWorktree, AgentId, AnyProvider, AskUser, Attachment, AuthContextRequest,
    AuthContextResponse, AuthMethod, ChatCompletionMessage, CommandHookFile, CommandHookInput,
    CommandHookOutcome, CommandOutput, Context, Conversation, ConversationId, CreatedWorktree,
    File, FileInfo, Image, ListedWorktree, McpConfig, McpServers, MessageEntry, Model, ModelId,
    NewWorktree, Provider, ProviderId, ResultStream, Scope, ServerName, SyntaxError, Template,
    ToolCallFull, ToolOutput, WorktreeLosses, WorktreeRemoval,
};
use tokio::sync::mpsc::Sender;
use tokio::sync::oneshot;
use url::Url;

use crate::{EnvironmentInfra, Walker};

#[derive(Debug, Clone)]
pub struct ShellOutput {
    pub output: CommandOutput,
    pub shell: String,
    pub description: Option<String>,
}

#[derive(Debug)]
pub struct PatchOutput {
    pub errors: Vec<SyntaxError>,
    pub before: String,
    pub after: String,
    pub content_hash: String,
}

#[derive(Debug, Setters)]
#[setters(into)]
pub struct ReadOutput {
    pub content: Content,
    pub info: FileInfo,
}

#[derive(Debug)]
pub enum Content {
    File(String),
    Image(Image),
}

impl Content {
    pub fn file<S: Into<String>>(content: S) -> Self {
        Self::File(content.into())
    }

    pub fn image(image: Image) -> Self {
        Self::Image(image)
    }

    pub fn file_content(&self) -> &str {
        match self {
            Self::File(content) => content,
            Self::Image(_) => "",
        }
    }

    pub fn as_image(&self) -> Option<&Image> {
        match self {
            Self::Image(img) => Some(img),
            _ => None,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct SearchResult {
    pub matches: Vec<Match>,
    /// Number of files that were skipped because they could not be read
    pub unreadable_files: usize,
}

#[derive(Debug, PartialEq)]
pub struct Match {
    pub path: String,
    pub result: Option<MatchResult>,
}

#[derive(Debug, PartialEq)]
pub enum MatchResult {
    Error(String),
    Found {
        line_number: Option<usize>,
        line: String,
    },
    Count {
        count: usize,
    },
    FileMatch, // For files_with_matches mode
    ContextMatch {
        line_number: Option<usize>,
        line: String,
        before_context: Vec<String>,
        after_context: Vec<String>,
    },
}

#[derive(Debug)]
pub struct HttpResponse {
    pub content: String,
    pub code: u16,
    pub context: ResponseContext,
    pub content_type: String,
}

#[derive(Debug)]
pub enum ResponseContext {
    Parsed,
    Raw,
}

#[derive(Debug)]
pub struct FsWriteOutput {
    pub path: String,
    // Set when the file already exists
    pub before: Option<String>,
    // What was written, with the line endings of the file
    pub after: String,
    pub errors: Vec<SyntaxError>,
    pub content_hash: String,
}

#[derive(Debug)]
pub struct FsRemoveOutput {
    // Content of the file
    pub content: String,
}

#[derive(Debug)]
pub struct PlanCreateOutput {
    pub path: PathBuf,
    // Set when the file already exists
    pub before: Option<String>,
}

#[derive(Default, Debug, derive_more::From)]
pub struct FsUndoOutput {
    pub before_undo: Option<String>,
    pub after_undo: Option<String>,
}

/// Result of a permission check.
#[derive(Debug, Default, Clone, PartialEq, Eq, Setters)]
#[setters(into, strip_option)]
pub struct PolicyDecision {
    /// Whether the operation may run
    pub allowed: bool,
    /// The file with the rules, if the check created or changed it
    pub path: Option<PathBuf>,
    /// Why the operation is refused, if neither a rule nor the user decided it
    pub reason: Option<String>,
}

#[async_trait::async_trait]
pub trait ProviderService: Send + Sync {
    async fn chat(
        &self,
        model_id: &ModelId,
        context: Context,
        provider: Provider<Url>,
    ) -> ResultStream<ChatCompletionMessage, anyhow::Error>;
    /// Returns the provider's models, possibly from an earlier answer that is
    /// then refreshed in the background.
    async fn models(&self, provider: Provider<Url>) -> anyhow::Result<Vec<Model>>;
    /// Returns the models the provider serves now. An earlier answer is used
    /// only when the provider is slow to respond.
    async fn latest_models(&self, provider: Provider<Url>) -> anyhow::Result<Vec<Model>>;
    async fn get_provider(&self, id: forge_domain::ProviderId) -> anyhow::Result<Provider<Url>>;
    async fn get_all_providers(&self) -> anyhow::Result<Vec<AnyProvider>>;
    async fn upsert_credential(
        &self,
        credential: forge_domain::AuthCredential,
    ) -> anyhow::Result<()>;
    async fn remove_credential(&self, id: &forge_domain::ProviderId) -> anyhow::Result<()>;
    /// Checks that the saved credentials can be used. A missing file is fine.
    ///
    /// # Errors
    ///
    /// Fails when the file exists but cannot be read or parsed.
    async fn check_credentials(&self) -> anyhow::Result<()>;

    /// Migrates environment variable-based credentials to file-based
    /// credentials. Returns Some(MigrationResult) if credentials were migrated,
    /// None if file already exists or no credentials to migrate.
    async fn migrate_env_credentials(
        &self,
    ) -> anyhow::Result<Option<forge_domain::MigrationResult>>;
}
/// Manages user preferences for default providers and models.
#[async_trait::async_trait]
pub trait AppConfigService: Send + Sync {
    /// Gets the current session configuration (provider and model pair).
    ///
    /// Returns `None` when no session has been configured yet.
    async fn get_session_config(&self) -> Option<forge_domain::ModelConfig>;

    /// Gets the commit configuration (provider and model for commit message
    /// generation).
    async fn get_commit_config(&self) -> anyhow::Result<Option<forge_domain::ModelConfig>>;

    /// Gets the suggest configuration (provider and model for command
    /// suggestion generation).
    async fn get_suggest_config(&self) -> anyhow::Result<Option<forge_domain::ModelConfig>>;

    /// Gets the current reasoning effort setting.
    async fn get_reasoning_effort(&self) -> anyhow::Result<Option<forge_domain::Effort>>;

    /// Applies one or more configuration mutations atomically.
    ///
    /// Each operation in `ops` is applied in order, and the result is
    /// persisted as a single atomic write. This is the sole write path for
    /// all configuration changes; use [`forge_domain::ConfigOperation`]
    /// variants to describe each mutation.
    async fn update_config(&self, ops: Vec<forge_domain::ConfigOperation>) -> anyhow::Result<()>;
}

#[async_trait::async_trait]
pub trait McpConfigManager: Send + Sync {
    /// Responsible to load the MCP servers from all configuration files.
    /// If scope is provided, only loads from that specific scope (not merged).
    async fn read_mcp_config(&self, scope: Option<&Scope>) -> anyhow::Result<McpConfig>;

    /// Responsible for writing the McpConfig on disk.
    async fn write_mcp_config(&self, config: &McpConfig, scope: &Scope) -> anyhow::Result<()>;

    /// Turns a server in the user's configuration file on or off. Nothing else
    /// in the file changes.
    ///
    /// # Errors
    /// Fails when the file does not contain the server or cannot be read or
    /// written.
    async fn set_user_mcp_server_disable(
        &self,
        name: &ServerName,
        disable: bool,
    ) -> anyhow::Result<()>;

    /// Loads the MCP servers that may be connected to, prompting interactively
    /// for a project-local config file that isn't approved yet. The user's own
    /// servers are always trusted. A rejected project-local file contributes
    /// nothing, so it can't replace a user's server of the same name. Never
    /// call this on pure config-read paths.
    ///
    /// # Errors
    /// Returns an error if a config or the trust store can't be read or
    /// written, or if the prompt fails.
    async fn read_trusted_mcp_config(&self) -> anyhow::Result<McpConfig>;
}

/// How long to wait for MCP servers that are still connecting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpWait {
    /// Until every server is connected or has failed.
    All,
    /// At most about 2 seconds, so slow servers can be missing.
    Briefly,
}

#[async_trait::async_trait]
pub trait McpService: Send + Sync {
    /// Returns the tools of the servers and the servers that failed. A stored
    /// list is returned at once.
    ///
    /// # Arguments
    /// * `wait` - How long to wait for servers that are still connecting
    ///
    /// # Errors
    /// Returns an error if the configuration or the stored list can't be read.
    async fn get_mcp_servers(&self, wait: McpWait) -> anyhow::Result<McpServers>;
    /// Calls a tool. Waits for its server if that is still connecting. A long
    /// text in the result is cut, and all of it is saved to a file.
    ///
    /// # Arguments
    /// * `server` - The server that offers the tool
    /// * `call` - The tool call
    ///
    /// # Errors
    /// Returns an error if the server has failed, does not offer the tool, or
    /// answers with an error.
    async fn execute_mcp(
        &self,
        server: &ServerName,
        call: ToolCallFull,
    ) -> anyhow::Result<ToolOutput>;
    /// Refresh the MCP cache by fetching fresh data
    async fn reload_mcp(&self) -> anyhow::Result<()>;
    /// Applies the interactive trust gate for any project-local MCP config.
    /// Servers are NOT connected here — connections remain lazy and happen on
    /// first tool use. Must be called once at startup.
    async fn init_mcp(&self) -> anyhow::Result<()>;
}

#[async_trait::async_trait]
pub trait ConversationService: Send + Sync {
    async fn find_conversation(&self, id: &ConversationId) -> anyhow::Result<Option<Conversation>>;

    async fn upsert_conversation(&self, conversation: Conversation) -> anyhow::Result<()>;

    /// Saves a compacted conversation together with the messages that its
    /// summary replaced. Either both are saved or none.
    ///
    /// # Arguments
    /// * `conversation` - The compacted conversation
    /// * `replaced` - The messages that are no longer part of its context
    ///
    /// # Errors
    /// Fails when the conversation cannot be saved
    async fn save_compacted_conversation(
        &self,
        conversation: Conversation,
        replaced: Vec<MessageEntry>,
    ) -> anyhow::Result<()>;

    /// Reads the messages that compactions replaced, oldest first.
    ///
    /// # Arguments
    /// * `id` - The conversation
    ///
    /// # Errors
    /// Fails when the messages cannot be read
    async fn replaced_messages(&self, id: &ConversationId) -> anyhow::Result<Vec<MessageEntry>>;

    /// This is useful when you want to perform several operations on a
    /// conversation atomically.
    async fn modify_conversation<F, T>(&self, id: &ConversationId, f: F) -> anyhow::Result<T>
    where
        F: FnOnce(&mut Conversation) -> T + Send,
        T: Send;

    /// Find conversations with optional limit
    async fn get_conversations(
        &self,
        limit: Option<usize>,
    ) -> anyhow::Result<Option<Vec<Conversation>>>;

    /// Finds the newest conversations of all workspaces whose directory is
    /// known and still exists. Records that cannot be read are left out.
    ///
    /// # Arguments
    /// * `limit` - Maximum number of conversations
    ///
    /// # Errors
    /// Fails when the conversations cannot be read
    async fn get_conversations_of_all_workspaces(
        &self,
        limit: usize,
    ) -> anyhow::Result<Vec<(PathBuf, Conversation)>>;

    /// Find the last active conversation
    async fn last_conversation(&self) -> anyhow::Result<Option<Conversation>>;

    /// Permanently deletes a conversation
    async fn delete_conversation(&self, conversation_id: &ConversationId) -> anyhow::Result<()>;
}

#[async_trait::async_trait]
pub trait TemplateService: Send + Sync {
    async fn register_template(&self, path: PathBuf) -> anyhow::Result<()>;
    async fn render_template<V: serde::Serialize + Send + Sync>(
        &self,
        template: Template<V>,
        object: &V,
    ) -> anyhow::Result<String>;
}

#[async_trait::async_trait]
pub trait AttachmentService {
    /// Reads the files and directories that a message names with `@[path]`.
    ///
    /// # Arguments
    /// * `url` - The message
    /// * `directory` - The directory to which relative paths refer
    ///
    /// # Errors
    /// Fails when a path does not exist or cannot be read
    async fn attachments(&self, url: &str, directory: &Path) -> anyhow::Result<Vec<Attachment>>;
}

#[async_trait::async_trait]
pub trait CustomInstructionsService: Send + Sync {
    async fn get_custom_instructions(&self) -> Vec<String>;
}

#[async_trait::async_trait]
pub trait FileDiscoveryService: Send + Sync {
    async fn collect_files(&self, config: Walker) -> anyhow::Result<Vec<File>>;

    /// Lists all entries (files and directories) in the current directory
    /// Returns a sorted vector of File entries with directories first
    async fn list_current_directory(&self) -> anyhow::Result<Vec<File>>;
}

#[async_trait::async_trait]
pub trait FsWriteService: Send + Sync {
    /// Create a file at the specified path with the given content.
    async fn write(
        &self,
        path: String,
        content: String,
        overwrite: bool,
    ) -> anyhow::Result<FsWriteOutput>;
}

#[async_trait::async_trait]
pub trait PlanCreateService: Send + Sync {
    /// Creates a plan file.
    ///
    /// # Arguments
    /// * `plan_name` - Name of the plan, a part of the file name
    /// * `version` - Version of the plan, such as `v1`
    /// * `content` - Text of the plan
    /// * `directory` - Directory of the plans
    async fn create_plan(
        &self,
        plan_name: String,
        version: String,
        content: String,
        directory: PathBuf,
    ) -> anyhow::Result<PlanCreateOutput>;
}

#[async_trait::async_trait]
pub trait FsPatchService: Send + Sync {
    /// Patches a file at the specified path with the given content.
    async fn patch(
        &self,
        path: String,
        search: String,
        content: String,
        replace_all: bool,
    ) -> anyhow::Result<PatchOutput>;

    /// Applies multiple patches to a single file in sequence
    async fn multi_patch(
        &self,
        path: String,
        edits: Vec<forge_domain::PatchEdit>,
    ) -> anyhow::Result<PatchOutput>;
}

#[async_trait::async_trait]
pub trait FsReadService: Send + Sync {
    /// Reads a file at the specified path and returns its content.
    async fn read(
        &self,
        path: String,
        start_line: Option<u64>,
        end_line: Option<u64>,
    ) -> anyhow::Result<ReadOutput>;

    /// Returns the content hash that [`FsReadService::read`] gives for a file,
    /// without preparing its content for the model.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read.
    async fn content_hash(&self, path: String) -> anyhow::Result<String> {
        Ok(self.read(path, None, None).await?.info.content_hash)
    }
}

#[async_trait::async_trait]
pub trait ImageReadService: Send + Sync {
    /// Reads an image file at the specified path and returns its content.
    async fn read_image(&self, path: String) -> anyhow::Result<forge_domain::Image>;
}

#[async_trait::async_trait]
pub trait FsRemoveService: Send + Sync {
    /// Removes a file at the specified path.
    async fn remove(&self, path: String) -> anyhow::Result<FsRemoveOutput>;
}

#[async_trait::async_trait]
pub trait FsSearchService: Send + Sync {
    /// Searches for files and content based on the provided parameters.
    ///
    /// # Arguments
    /// * `params` - Search parameters including pattern, output mode and the
    ///   path, which the caller must have set
    ///
    /// # Returns
    /// * `Ok(Some(SearchResult))` - Matches found
    /// * `Ok(None)` - No matches found
    /// * `Err(_)` - Search error
    async fn search(&self, params: forge_domain::FSSearch) -> anyhow::Result<Option<SearchResult>>;
}

#[async_trait::async_trait]
pub trait FollowUpService: Send + Sync {
    /// Follows up on a tool call with the given context.
    async fn follow_up(
        &self,
        question: String,
        options: Vec<String>,
        multiple: Option<bool>,
    ) -> anyhow::Result<Option<String>>;

    /// Asks the user a question and waits for the answer.
    ///
    /// # Arguments
    ///
    /// * `input` - The question with its options
    ///
    /// # Errors
    ///
    /// Returns an error if the prompt can't be shown.
    async fn ask_user(&self, input: AskUser) -> anyhow::Result<UserAnswer>;
}

/// Manages the git worktree in which the agent of a conversation works.
#[async_trait::async_trait]
pub trait WorktreeService: Send + Sync {
    /// Creates a worktree with a new branch next to the repository. If this
    /// fails, everything that was created is removed again.
    ///
    /// # Arguments
    ///
    /// * `request` - The branch and the commit to start from
    /// * `cwd` - The directory of the session
    ///
    /// # Errors
    ///
    /// Returns an error if the branch or the directory exists or if git fails.
    async fn create_worktree(
        &self,
        request: NewWorktree,
        cwd: &Path,
    ) -> anyhow::Result<CreatedWorktree>;

    /// Undoes the creation of a worktree in which nobody worked yet. Its branch
    /// is deleted too.
    ///
    /// # Arguments
    ///
    /// * `worktree` - The worktree that was just created
    ///
    /// # Errors
    ///
    /// Returns an error if something could not be removed.
    async fn discard_worktree(&self, worktree: &ActiveWorktree) -> anyhow::Result<()>;

    /// Removes a worktree and keeps its branch. Nothing is removed if there are
    /// losses other than the confirmed ones.
    ///
    /// # Arguments
    ///
    /// * `worktree` - The worktree to remove
    /// * `confirmed` - The losses that the user accepted
    ///
    /// # Errors
    ///
    /// Returns an error if the directory is missing or if git fails.
    async fn remove_worktree(
        &self,
        worktree: &ActiveWorktree,
        confirmed: &WorktreeLosses,
    ) -> anyhow::Result<WorktreeRemoval>;

    /// Returns all worktrees of a repository, the main one first.
    ///
    /// # Arguments
    ///
    /// * `cwd` - A directory in the repository
    ///
    /// # Errors
    ///
    /// Returns an error if the directory is not in a git repository.
    async fn list_worktrees(&self, cwd: &Path) -> anyhow::Result<Vec<ListedWorktree>>;

    /// Checks that a change is possible: the worktree exists, and the path does
    /// not lead into the main directory, also not through links.
    ///
    /// # Arguments
    ///
    /// * `worktree` - The worktree of the conversation
    /// * `path` - The absolute path of the file to change, if it is known
    ///
    /// # Errors
    ///
    /// Returns an error that tells the agent why the change is refused.
    fn check_worktree(&self, worktree: &ActiveWorktree, path: Option<&Path>) -> anyhow::Result<()>;
}

/// The outcome of a question to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserAnswer {
    /// The selected options or the text the user typed
    Answered(String),
    /// The user closed the question without an answer
    Cancelled,
    /// Nobody can answer, so the question was not shown
    Unavailable,
}

#[async_trait::async_trait]
pub trait FsUndoService: Send + Sync {
    /// Undoes the last file operation at the specified path.
    /// And returns the content of the undone file.
    // TODO: We should move Snapshot service to Services from infra
    // and drop FsUndoService.
    async fn undo(&self, path: String) -> anyhow::Result<FsUndoOutput>;
}

#[async_trait::async_trait]
pub trait NetFetchService: Send + Sync {
    /// Fetches content from a URL and returns it as a string.
    async fn fetch(&self, url: String, raw: Option<bool>) -> anyhow::Result<HttpResponse>;
}

#[async_trait::async_trait]
pub trait ShellService: Send + Sync {
    /// Executes a shell command and returns the output. With `sender` it runs
    /// without a terminal and the sender gets the output in pieces. Without
    /// `sender` it can wait for other commands first, and `started` is told
    /// when that wait is over.
    #[allow(clippy::too_many_arguments)]
    async fn execute(
        &self,
        command: String,
        cwd: PathBuf,
        keep_ansi: bool,
        display: forge_domain::OutputDisplay,
        env_vars: Option<Vec<String>>,
        description: Option<String>,
        sender: Option<Sender<String>>,
        started: Option<oneshot::Sender<forge_domain::TimeLimit>>,
    ) -> anyhow::Result<ShellOutput>;
}

#[async_trait::async_trait]
pub trait AgentRegistry: Send + Sync {
    /// Get the active agent ID
    async fn get_active_agent_id(&self) -> anyhow::Result<Option<AgentId>>;

    /// Set the active agent ID
    async fn set_active_agent_id(&self, agent_id: AgentId) -> anyhow::Result<()>;

    /// Get all shared agents from the registry store. Agents that only their
    /// parent can call are left out.
    async fn get_agents(&self) -> anyhow::Result<Vec<forge_domain::Agent>>;

    /// Get the agents that an agent can call, including its private ones
    ///
    /// # Arguments
    ///
    /// * `agent` - The agent that calls the others
    async fn get_callable_agents(
        &self,
        agent: &forge_domain::Agent,
    ) -> anyhow::Result<Vec<forge_domain::Agent>>;

    /// Get lightweight metadata for all agents without requiring a configured
    /// provider or model
    async fn get_agent_infos(&self) -> anyhow::Result<Vec<forge_domain::AgentInfo>>;

    /// List the agent files that could not be parsed, sorted by path
    async fn get_invalid_agents(&self) -> anyhow::Result<Vec<forge_domain::InvalidDefinition>>;

    /// Get the text of an agent definition, exactly as it was written, or
    /// nothing if there is no such agent. Needs no configured provider or model
    ///
    /// # Arguments
    ///
    /// * `agent_id` - Agent to look for
    /// * `builtin` - Return the definition built into the application, even if
    ///   a file replaces it
    async fn get_agent_source(
        &self,
        agent_id: &AgentId,
        builtin: bool,
    ) -> anyhow::Result<Option<String>>;

    /// Get agent by ID (from registry store), also a private one by its full ID
    async fn get_agent(&self, agent_id: &AgentId) -> anyhow::Result<Option<forge_domain::Agent>>;

    /// Reload agents by invalidating the cache
    async fn reload_agents(&self) -> anyhow::Result<()>;

    /// Replaces the model and the reasoning level of the agents in this
    /// application instance. It stays after a reload of the agents and is
    /// never saved.
    ///
    /// # Arguments
    ///
    /// * `agent_override` - The new settings, which replace the earlier ones
    async fn set_agent_override(&self, agent_override: forge_domain::AgentOverride);
}

#[async_trait::async_trait]
pub trait CommandLoaderService: Send + Sync {
    /// Load all command definitions from the forge/commands directory
    async fn get_commands(&self) -> anyhow::Result<Vec<forge_domain::Command>>;

    /// List the command files that could not be parsed, sorted by path
    async fn get_invalid_commands(&self) -> anyhow::Result<Vec<forge_domain::InvalidDefinition>>;
}

#[async_trait::async_trait]
pub trait PolicyService: Send + Sync {
    /// Check if an operation is allowed and handle user confirmation if needed
    /// Returns PolicyDecision with allowed flag and optional policy file path
    /// (only when created)
    ///
    /// # Arguments
    ///
    /// * `operation` - The operation that the agent asked for
    /// * `changed` - The operation that runs instead, if a hook changed it. The
    ///   rules that match it apply as well
    async fn check_operation_permission(
        &self,
        operation: &forge_domain::PermissionOperation,
        changed: Option<&forge_domain::PermissionOperation>,
    ) -> anyhow::Result<PolicyDecision>;

    /// Checks a change that the permission rules do not cover, such as undoing
    /// a change. It is allowed, except for the files of Wissetty.
    ///
    /// # Arguments
    ///
    /// * `operation` - The change that runs
    ///
    /// # Errors
    ///
    /// Returns an error if the question cannot be shown.
    async fn check_uncovered_change(
        &self,
        operation: &forge_domain::PermissionOperation,
    ) -> anyhow::Result<PolicyDecision>;

    /// Returns the permission rules as they are in the file now, or None if the
    /// file does not exist. Never creates the file.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read or parsed.
    async fn list_policies(&self) -> anyhow::Result<Option<forge_domain::PolicyConfig>>;

    /// Creates the file with the default permission rules if it does not exist.
    /// An existing file is not read, so that a broken one can still be edited.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be written.
    async fn create_policies_file(&self) -> anyhow::Result<()>;

    /// Removes one rule from the file and keeps the others. Returns false and
    /// writes nothing if the file does not contain the rule.
    ///
    /// # Arguments
    ///
    /// * `policy` - The rule to remove
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read, parsed or written.
    async fn remove_policy(&self, policy: &forge_domain::Policy) -> anyhow::Result<bool>;
}

/// Skill fetch service
#[async_trait::async_trait]
pub trait SkillFetchService: Send + Sync {
    /// Fetches a skill that an agent can use
    ///
    /// # Arguments
    ///
    /// * `agent` - The agent that loads the skill
    /// * `skill_name` - The name of the skill
    ///
    /// # Errors
    ///
    /// Returns an error if the agent has no skill of this name or if it cannot
    /// be loaded
    async fn fetch_skill(
        &self,
        agent: &forge_domain::Agent,
        skill_name: String,
    ) -> anyhow::Result<forge_domain::Skill>;

    /// Lists the skills that an agent can use
    ///
    /// # Arguments
    ///
    /// * `agent` - The agent that uses the skills
    ///
    /// # Errors
    ///
    /// Returns an error if skills cannot be loaded
    async fn list_skills(
        &self,
        agent: &forge_domain::Agent,
    ) -> anyhow::Result<Vec<forge_domain::Skill>>;
}

/// Runs the commands that the user and the project have set for events of the
/// agent.
#[async_trait::async_trait]
pub trait CommandHookService: Send + Sync {
    /// Runs the hooks for an event one after another until one blocks. A hook
    /// that fails is part of the result and never an error.
    ///
    /// # Arguments
    ///
    /// * `input` - The event and the data that the hooks get
    async fn run_command_hooks(&self, input: CommandHookInput) -> CommandHookOutcome;

    /// Reads the files with hooks as they are now. Runs no hook and asks no
    /// question, so a file can be one that the user has not accepted.
    ///
    /// # Errors
    ///
    /// Fails when the saved answers of the user cannot be read.
    async fn list_command_hooks(&self) -> anyhow::Result<Vec<CommandHookFile>>;
}

/// Provider authentication service
#[async_trait::async_trait]
pub trait ProviderAuthService: Send + Sync {
    async fn init_provider_auth(
        &self,
        provider_id: ProviderId,
        method: AuthMethod,
    ) -> anyhow::Result<AuthContextRequest>;
    async fn complete_provider_auth(
        &self,
        provider_id: ProviderId,
        context: AuthContextResponse,
        timeout: Duration,
    ) -> anyhow::Result<()>;

    /// Refreshes provider credentials if they're about to expire.
    /// Checks if credential needs refresh (5 minute buffer before expiry),
    /// iterates through provider's auth methods, and attempts to refresh.
    /// Returns the provider with updated credentials, or original if refresh
    /// fails or isn't needed.
    async fn refresh_provider_credential(
        &self,
        provider: Provider<Url>,
    ) -> anyhow::Result<Provider<Url>>;
}

pub trait Services: Send + Sync + 'static + Clone + EnvironmentInfra {
    type ProviderService: ProviderService;
    type AppConfigService: AppConfigService;
    type ConversationService: ConversationService;
    type TemplateService: TemplateService;
    type AttachmentService: AttachmentService;
    type CustomInstructionsService: CustomInstructionsService;
    type FileDiscoveryService: FileDiscoveryService;
    type McpConfigManager: McpConfigManager;
    type FsWriteService: FsWriteService;
    type PlanCreateService: PlanCreateService;
    type FsPatchService: FsPatchService;
    type FsReadService: FsReadService;
    type ImageReadService: ImageReadService;
    type FsRemoveService: FsRemoveService;
    type FsSearchService: FsSearchService;
    type FollowUpService: FollowUpService;
    type FsUndoService: FsUndoService;
    type NetFetchService: NetFetchService;
    type ShellService: ShellService;
    type McpService: McpService;
    type AgentRegistry: AgentRegistry;
    type CommandLoaderService: CommandLoaderService;
    type PolicyService: PolicyService;
    type ProviderAuthService: ProviderAuthService;
    type SkillFetchService: SkillFetchService;
    type CommandHookService: CommandHookService;
    type WorktreeService: WorktreeService;

    fn provider_service(&self) -> &Self::ProviderService;
    fn config_service(&self) -> &Self::AppConfigService;
    fn conversation_service(&self) -> &Self::ConversationService;
    fn template_service(&self) -> &Self::TemplateService;
    fn attachment_service(&self) -> &Self::AttachmentService;
    fn file_discovery_service(&self) -> &Self::FileDiscoveryService;
    fn mcp_config_manager(&self) -> &Self::McpConfigManager;
    fn fs_create_service(&self) -> &Self::FsWriteService;
    fn plan_create_service(&self) -> &Self::PlanCreateService;
    fn fs_patch_service(&self) -> &Self::FsPatchService;
    fn fs_read_service(&self) -> &Self::FsReadService;
    fn image_read_service(&self) -> &Self::ImageReadService;
    fn fs_remove_service(&self) -> &Self::FsRemoveService;
    fn fs_search_service(&self) -> &Self::FsSearchService;
    fn follow_up_service(&self) -> &Self::FollowUpService;
    fn fs_undo_service(&self) -> &Self::FsUndoService;
    fn net_fetch_service(&self) -> &Self::NetFetchService;
    fn shell_service(&self) -> &Self::ShellService;
    fn mcp_service(&self) -> &Self::McpService;
    fn custom_instructions_service(&self) -> &Self::CustomInstructionsService;
    fn agent_registry(&self) -> &Self::AgentRegistry;
    fn command_loader_service(&self) -> &Self::CommandLoaderService;
    fn policy_service(&self) -> &Self::PolicyService;
    fn provider_auth_service(&self) -> &Self::ProviderAuthService;
    fn skill_fetch_service(&self) -> &Self::SkillFetchService;
    fn command_hook_service(&self) -> &Self::CommandHookService;
    fn worktree_service(&self) -> &Self::WorktreeService;
}

#[async_trait::async_trait]
impl<I: Services> ConversationService for I {
    async fn find_conversation(&self, id: &ConversationId) -> anyhow::Result<Option<Conversation>> {
        self.conversation_service().find_conversation(id).await
    }

    async fn upsert_conversation(&self, conversation: Conversation) -> anyhow::Result<()> {
        self.conversation_service()
            .upsert_conversation(conversation)
            .await
    }

    async fn save_compacted_conversation(
        &self,
        conversation: Conversation,
        replaced: Vec<MessageEntry>,
    ) -> anyhow::Result<()> {
        self.conversation_service()
            .save_compacted_conversation(conversation, replaced)
            .await
    }

    async fn replaced_messages(&self, id: &ConversationId) -> anyhow::Result<Vec<MessageEntry>> {
        self.conversation_service().replaced_messages(id).await
    }

    async fn modify_conversation<F, T>(&self, id: &ConversationId, f: F) -> anyhow::Result<T>
    where
        F: FnOnce(&mut Conversation) -> T + Send,
        T: Send,
    {
        self.conversation_service().modify_conversation(id, f).await
    }

    async fn get_conversations(
        &self,
        limit: Option<usize>,
    ) -> anyhow::Result<Option<Vec<Conversation>>> {
        self.conversation_service().get_conversations(limit).await
    }

    async fn get_conversations_of_all_workspaces(
        &self,
        limit: usize,
    ) -> anyhow::Result<Vec<(PathBuf, Conversation)>> {
        self.conversation_service()
            .get_conversations_of_all_workspaces(limit)
            .await
    }

    async fn last_conversation(&self) -> anyhow::Result<Option<Conversation>> {
        self.conversation_service().last_conversation().await
    }

    async fn delete_conversation(&self, conversation_id: &ConversationId) -> anyhow::Result<()> {
        self.conversation_service()
            .delete_conversation(conversation_id)
            .await
    }
}
#[async_trait::async_trait]
impl<I: Services> ProviderService for I {
    async fn chat(
        &self,
        model_id: &ModelId,
        context: Context,
        provider: Provider<Url>,
    ) -> ResultStream<ChatCompletionMessage, anyhow::Error> {
        self.provider_service()
            .chat(model_id, context, provider)
            .await
    }

    async fn models(&self, provider: Provider<Url>) -> anyhow::Result<Vec<Model>> {
        self.provider_service().models(provider).await
    }

    async fn latest_models(&self, provider: Provider<Url>) -> anyhow::Result<Vec<Model>> {
        self.provider_service().latest_models(provider).await
    }

    async fn get_provider(&self, id: forge_domain::ProviderId) -> anyhow::Result<Provider<Url>> {
        self.provider_service().get_provider(id).await
    }

    async fn get_all_providers(&self) -> anyhow::Result<Vec<AnyProvider>> {
        self.provider_service().get_all_providers().await
    }

    async fn upsert_credential(
        &self,
        credential: forge_domain::AuthCredential,
    ) -> anyhow::Result<()> {
        self.provider_service().upsert_credential(credential).await
    }

    async fn remove_credential(&self, id: &forge_domain::ProviderId) -> anyhow::Result<()> {
        self.provider_service().remove_credential(id).await
    }

    async fn check_credentials(&self) -> anyhow::Result<()> {
        self.provider_service().check_credentials().await
    }

    async fn migrate_env_credentials(
        &self,
    ) -> anyhow::Result<Option<forge_domain::MigrationResult>> {
        self.provider_service().migrate_env_credentials().await
    }
}

#[async_trait::async_trait]
impl<I: Services> McpConfigManager for I {
    async fn read_mcp_config(&self, scope: Option<&Scope>) -> anyhow::Result<McpConfig> {
        self.mcp_config_manager().read_mcp_config(scope).await
    }

    async fn write_mcp_config(&self, config: &McpConfig, scope: &Scope) -> anyhow::Result<()> {
        self.mcp_config_manager()
            .write_mcp_config(config, scope)
            .await
    }

    async fn set_user_mcp_server_disable(
        &self,
        name: &ServerName,
        disable: bool,
    ) -> anyhow::Result<()> {
        self.mcp_config_manager()
            .set_user_mcp_server_disable(name, disable)
            .await
    }

    async fn read_trusted_mcp_config(&self) -> anyhow::Result<McpConfig> {
        self.mcp_config_manager().read_trusted_mcp_config().await
    }
}

#[async_trait::async_trait]
impl<I: Services> McpService for I {
    async fn get_mcp_servers(&self, wait: McpWait) -> anyhow::Result<McpServers> {
        self.mcp_service().get_mcp_servers(wait).await
    }

    async fn execute_mcp(
        &self,
        server: &ServerName,
        call: ToolCallFull,
    ) -> anyhow::Result<ToolOutput> {
        self.mcp_service().execute_mcp(server, call).await
    }

    async fn reload_mcp(&self) -> anyhow::Result<()> {
        self.mcp_service().reload_mcp().await
    }

    async fn init_mcp(&self) -> anyhow::Result<()> {
        self.mcp_service().init_mcp().await
    }
}

#[async_trait::async_trait]
impl<I: Services> TemplateService for I {
    async fn register_template(&self, path: PathBuf) -> anyhow::Result<()> {
        self.template_service().register_template(path).await
    }

    async fn render_template<V: serde::Serialize + Send + Sync>(
        &self,
        template: Template<V>,
        object: &V,
    ) -> anyhow::Result<String> {
        self.template_service()
            .render_template(template, object)
            .await
    }
}

#[async_trait::async_trait]
impl<I: Services> AttachmentService for I {
    async fn attachments(&self, url: &str, directory: &Path) -> anyhow::Result<Vec<Attachment>> {
        self.attachment_service().attachments(url, directory).await
    }
}

#[async_trait::async_trait]
impl<I: Services> FileDiscoveryService for I {
    async fn collect_files(&self, config: Walker) -> anyhow::Result<Vec<File>> {
        self.file_discovery_service().collect_files(config).await
    }

    async fn list_current_directory(&self) -> anyhow::Result<Vec<File>> {
        self.file_discovery_service().list_current_directory().await
    }
}

#[async_trait::async_trait]
impl<I: Services> FsWriteService for I {
    async fn write(
        &self,
        path: String,
        content: String,
        overwrite: bool,
    ) -> anyhow::Result<FsWriteOutput> {
        self.fs_create_service()
            .write(path, content, overwrite)
            .await
    }
}

#[async_trait::async_trait]
impl<I: Services> PlanCreateService for I {
    async fn create_plan(
        &self,
        plan_name: String,
        version: String,
        content: String,
        directory: PathBuf,
    ) -> anyhow::Result<PlanCreateOutput> {
        self.plan_create_service()
            .create_plan(plan_name, version, content, directory)
            .await
    }
}

#[async_trait::async_trait]
impl<I: Services> FsPatchService for I {
    async fn patch(
        &self,
        path: String,
        search: String,
        content: String,
        replace_all: bool,
    ) -> anyhow::Result<PatchOutput> {
        self.fs_patch_service()
            .patch(path, search, content, replace_all)
            .await
    }

    async fn multi_patch(
        &self,
        path: String,
        edits: Vec<forge_domain::PatchEdit>,
    ) -> anyhow::Result<PatchOutput> {
        self.fs_patch_service().multi_patch(path, edits).await
    }
}

#[async_trait::async_trait]
impl<I: Services> FsReadService for I {
    async fn read(
        &self,
        path: String,
        start_line: Option<u64>,
        end_line: Option<u64>,
    ) -> anyhow::Result<ReadOutput> {
        self.fs_read_service()
            .read(path, start_line, end_line)
            .await
    }

    async fn content_hash(&self, path: String) -> anyhow::Result<String> {
        self.fs_read_service().content_hash(path).await
    }
}
#[async_trait::async_trait]
impl<I: Services> ImageReadService for I {
    async fn read_image(&self, path: String) -> anyhow::Result<Image> {
        self.image_read_service().read_image(path).await
    }
}

#[async_trait::async_trait]
impl<I: Services> FsRemoveService for I {
    async fn remove(&self, path: String) -> anyhow::Result<FsRemoveOutput> {
        self.fs_remove_service().remove(path).await
    }
}

#[async_trait::async_trait]
impl<I: Services> FsSearchService for I {
    async fn search(&self, params: forge_domain::FSSearch) -> anyhow::Result<Option<SearchResult>> {
        self.fs_search_service().search(params).await
    }
}

#[async_trait::async_trait]
impl<I: Services> FollowUpService for I {
    async fn follow_up(
        &self,
        question: String,
        options: Vec<String>,
        multiple: Option<bool>,
    ) -> anyhow::Result<Option<String>> {
        self.follow_up_service()
            .follow_up(question, options, multiple)
            .await
    }

    async fn ask_user(&self, input: AskUser) -> anyhow::Result<UserAnswer> {
        self.follow_up_service().ask_user(input).await
    }
}

#[async_trait::async_trait]
impl<I: Services> WorktreeService for I {
    async fn create_worktree(
        &self,
        request: NewWorktree,
        cwd: &Path,
    ) -> anyhow::Result<CreatedWorktree> {
        self.worktree_service().create_worktree(request, cwd).await
    }

    async fn discard_worktree(&self, worktree: &ActiveWorktree) -> anyhow::Result<()> {
        self.worktree_service().discard_worktree(worktree).await
    }

    async fn remove_worktree(
        &self,
        worktree: &ActiveWorktree,
        confirmed: &WorktreeLosses,
    ) -> anyhow::Result<WorktreeRemoval> {
        self.worktree_service()
            .remove_worktree(worktree, confirmed)
            .await
    }

    async fn list_worktrees(&self, cwd: &Path) -> anyhow::Result<Vec<ListedWorktree>> {
        self.worktree_service().list_worktrees(cwd).await
    }

    fn check_worktree(&self, worktree: &ActiveWorktree, path: Option<&Path>) -> anyhow::Result<()> {
        self.worktree_service().check_worktree(worktree, path)
    }
}

#[async_trait::async_trait]
impl<I: Services> FsUndoService for I {
    async fn undo(&self, path: String) -> anyhow::Result<FsUndoOutput> {
        self.fs_undo_service().undo(path).await
    }
}

#[async_trait::async_trait]
impl<I: Services> NetFetchService for I {
    async fn fetch(&self, url: String, raw: Option<bool>) -> anyhow::Result<HttpResponse> {
        self.net_fetch_service().fetch(url, raw).await
    }
}

#[async_trait::async_trait]
impl<I: Services> ShellService for I {
    async fn execute(
        &self,
        command: String,
        cwd: PathBuf,
        keep_ansi: bool,
        display: forge_domain::OutputDisplay,
        env_vars: Option<Vec<String>>,
        description: Option<String>,
        sender: Option<Sender<String>>,
        started: Option<oneshot::Sender<forge_domain::TimeLimit>>,
    ) -> anyhow::Result<ShellOutput> {
        self.shell_service()
            .execute(
                command,
                cwd,
                keep_ansi,
                display,
                env_vars,
                description,
                sender,
                started,
            )
            .await
    }
}

#[async_trait::async_trait]
impl<I: Services> CustomInstructionsService for I {
    async fn get_custom_instructions(&self) -> Vec<String> {
        self.custom_instructions_service()
            .get_custom_instructions()
            .await
    }
}

#[async_trait::async_trait]
impl<I: Services> AgentRegistry for I {
    async fn get_active_agent_id(&self) -> anyhow::Result<Option<AgentId>> {
        self.agent_registry().get_active_agent_id().await
    }

    async fn set_active_agent_id(&self, agent_id: AgentId) -> anyhow::Result<()> {
        self.agent_registry().set_active_agent_id(agent_id).await
    }

    async fn get_agents(&self) -> anyhow::Result<Vec<forge_domain::Agent>> {
        self.agent_registry().get_agents().await
    }

    async fn get_callable_agents(
        &self,
        agent: &forge_domain::Agent,
    ) -> anyhow::Result<Vec<forge_domain::Agent>> {
        self.agent_registry().get_callable_agents(agent).await
    }

    async fn get_agent_infos(&self) -> anyhow::Result<Vec<forge_domain::AgentInfo>> {
        self.agent_registry().get_agent_infos().await
    }

    async fn get_invalid_agents(&self) -> anyhow::Result<Vec<forge_domain::InvalidDefinition>> {
        self.agent_registry().get_invalid_agents().await
    }

    async fn get_agent_source(
        &self,
        agent_id: &AgentId,
        builtin: bool,
    ) -> anyhow::Result<Option<String>> {
        self.agent_registry()
            .get_agent_source(agent_id, builtin)
            .await
    }

    async fn get_agent(&self, agent_id: &AgentId) -> anyhow::Result<Option<forge_domain::Agent>> {
        self.agent_registry().get_agent(agent_id).await
    }

    async fn reload_agents(&self) -> anyhow::Result<()> {
        self.agent_registry().reload_agents().await
    }

    async fn set_agent_override(&self, agent_override: forge_domain::AgentOverride) {
        self.agent_registry()
            .set_agent_override(agent_override)
            .await
    }
}

#[async_trait::async_trait]
impl<I: Services> CommandLoaderService for I {
    async fn get_commands(&self) -> anyhow::Result<Vec<forge_domain::Command>> {
        self.command_loader_service().get_commands().await
    }

    async fn get_invalid_commands(&self) -> anyhow::Result<Vec<forge_domain::InvalidDefinition>> {
        self.command_loader_service().get_invalid_commands().await
    }
}

#[async_trait::async_trait]
impl<I: Services> PolicyService for I {
    async fn check_operation_permission(
        &self,
        operation: &forge_domain::PermissionOperation,
        changed: Option<&forge_domain::PermissionOperation>,
    ) -> anyhow::Result<PolicyDecision> {
        self.policy_service()
            .check_operation_permission(operation, changed)
            .await
    }

    async fn check_uncovered_change(
        &self,
        operation: &forge_domain::PermissionOperation,
    ) -> anyhow::Result<PolicyDecision> {
        self.policy_service()
            .check_uncovered_change(operation)
            .await
    }

    async fn list_policies(&self) -> anyhow::Result<Option<forge_domain::PolicyConfig>> {
        self.policy_service().list_policies().await
    }

    async fn create_policies_file(&self) -> anyhow::Result<()> {
        self.policy_service().create_policies_file().await
    }

    async fn remove_policy(&self, policy: &forge_domain::Policy) -> anyhow::Result<bool> {
        self.policy_service().remove_policy(policy).await
    }
}

#[async_trait::async_trait]
impl<I: Services> AppConfigService for I {
    async fn get_session_config(&self) -> Option<forge_domain::ModelConfig> {
        self.config_service().get_session_config().await
    }

    async fn get_commit_config(&self) -> anyhow::Result<Option<forge_domain::ModelConfig>> {
        self.config_service().get_commit_config().await
    }

    async fn get_suggest_config(&self) -> anyhow::Result<Option<forge_domain::ModelConfig>> {
        self.config_service().get_suggest_config().await
    }

    async fn get_reasoning_effort(&self) -> anyhow::Result<Option<forge_domain::Effort>> {
        self.config_service().get_reasoning_effort().await
    }

    async fn update_config(&self, ops: Vec<forge_domain::ConfigOperation>) -> anyhow::Result<()> {
        self.config_service().update_config(ops).await
    }
}

#[async_trait::async_trait]
impl<I: Services> SkillFetchService for I {
    async fn fetch_skill(
        &self,
        agent: &forge_domain::Agent,
        skill_name: String,
    ) -> anyhow::Result<forge_domain::Skill> {
        self.skill_fetch_service()
            .fetch_skill(agent, skill_name)
            .await
    }

    async fn list_skills(
        &self,
        agent: &forge_domain::Agent,
    ) -> anyhow::Result<Vec<forge_domain::Skill>> {
        self.skill_fetch_service().list_skills(agent).await
    }
}

#[async_trait::async_trait]
impl<I: Services> CommandHookService for I {
    async fn run_command_hooks(&self, input: CommandHookInput) -> CommandHookOutcome {
        self.command_hook_service().run_command_hooks(input).await
    }

    async fn list_command_hooks(&self) -> anyhow::Result<Vec<CommandHookFile>> {
        self.command_hook_service().list_command_hooks().await
    }
}

#[async_trait::async_trait]
impl<I: Services> ProviderAuthService for I {
    async fn init_provider_auth(
        &self,
        provider_id: ProviderId,
        method: AuthMethod,
    ) -> anyhow::Result<AuthContextRequest> {
        self.provider_auth_service()
            .init_provider_auth(provider_id, method)
            .await
    }
    async fn complete_provider_auth(
        &self,
        provider_id: ProviderId,
        context: AuthContextResponse,
        timeout: Duration,
    ) -> anyhow::Result<()> {
        self.provider_auth_service()
            .complete_provider_auth(provider_id, context, timeout)
            .await
    }
    async fn refresh_provider_credential(
        &self,
        provider: Provider<Url>,
    ) -> anyhow::Result<Provider<Url>> {
        self.provider_auth_service()
            .refresh_provider_credential(provider)
            .await
    }
}
