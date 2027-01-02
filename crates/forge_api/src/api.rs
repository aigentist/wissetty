use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use forge_app::AllProviderModels;
use forge_app::dto::ToolsOverview;
use forge_domain::{AgentId, AgentOverride, Effort, MessageEntry, ModelId};
use forge_stream::MpscStream;
use futures::stream::BoxStream;
use url::Url;

use crate::*;

#[async_trait::async_trait]
pub trait API: Sync + Send {
    /// Provides a list of files in the current working directory for auto
    /// completion
    async fn discover(&self) -> Result<Vec<crate::File>>;

    /// Provides information about the tools available in the current
    /// environment, as an agent gets them
    ///
    /// # Arguments
    /// * `agent_id` - The agent, or nothing for the active one
    async fn get_tools(&self, agent_id: Option<AgentId>) -> anyhow::Result<ToolsOverview>;

    /// Provides a list of models available in the current environment
    async fn get_models(&self) -> Result<Vec<Model>>;

    /// Provides models from all configured providers, together with the
    /// providers that failed. If every configured provider fails (e.g. due to
    /// an invalid API key), the first error is returned so the caller sees the
    /// real underlying cause rather than an empty list.
    async fn get_all_provider_models(&self) -> Result<AllProviderModels>;

    /// Provides the models of all configured providers that are known within a
    /// time limit, possibly from saved lists. No login is refreshed, and
    /// providers that fail are left out
    ///
    /// # Arguments
    /// * `limit` - Longest time to wait
    async fn get_known_provider_models(&self, limit: Duration) -> Vec<ProviderModels>;

    /// Provides models of a single configured provider without contacting any
    /// other provider's model endpoint
    async fn get_provider_models(&self, provider_id: &ProviderId) -> Result<Vec<Model>>;

    /// Provides a list of agents available in the current environment
    async fn get_agents(&self) -> Result<Vec<Agent>>;

    /// Provides lightweight metadata for all agents without requiring a
    /// configured provider or model
    async fn get_agent_infos(&self) -> Result<Vec<AgentInfo>>;

    /// Lists the agent files that could not be parsed, sorted by path
    async fn get_invalid_agents(&self) -> Result<Vec<InvalidDefinition>>;

    /// Get the text of an agent definition, exactly as it was written, or
    /// nothing if there is no such agent. Needs no configured provider or model
    ///
    /// # Arguments
    ///
    /// * `agent_id` - Agent to look for
    /// * `builtin` - Return the definition built into the application, even if
    ///   a file replaces it
    async fn get_agent_source(&self, agent_id: &AgentId, builtin: bool) -> Result<Option<String>>;

    /// Provides a list of providers available in the current environment
    async fn get_providers(&self) -> Result<Vec<AnyProvider>>;

    /// Gets a provider by ID
    async fn get_provider(&self, id: &ProviderId) -> Result<AnyProvider>;

    /// Executes a chat request and returns a stream of responses
    async fn chat(&self, chat: ChatRequest) -> Result<MpscStream<Result<ChatResponse>>>;

    /// Commits changes with an AI-generated commit message
    async fn commit(
        &self,
        preview: bool,
        max_diff_size: Option<usize>,
        diff: Option<String>,
        additional_context: Option<String>,
    ) -> Result<forge_app::CommitResult>;

    /// Returns the current environment
    fn environment(&self) -> Environment;

    /// Adds a new conversation to the conversation store
    async fn upsert_conversation(&self, conversation: Conversation) -> Result<()>;

    /// Returns the conversation with the given ID
    async fn conversation(&self, conversation_id: &ConversationId) -> Result<Option<Conversation>>;

    /// Lists all conversations for the active workspace
    async fn get_conversations(&self, limit: Option<usize>) -> Result<Vec<Conversation>>;

    /// Retrieves the newest conversations of all workspaces whose
    /// directory is known and still exists. Records that cannot be read are
    /// left out
    ///
    /// # Arguments
    /// * `limit` - Maximum number of conversations to retrieve
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn get_conversations_of_all_workspaces(
        &self,
        limit: usize,
    ) -> Result<Vec<(PathBuf, Conversation)>>;

    /// Reads the messages of a conversation that compactions replaced, oldest
    /// first
    ///
    /// # Arguments
    /// * `conversation_id` - The conversation
    ///
    /// # Errors
    /// Returns an error if the messages cannot be read
    async fn replaced_messages(
        &self,
        conversation_id: &ConversationId,
    ) -> Result<Vec<MessageEntry>>;

    /// Finds the last active conversation for the current workspace
    async fn last_conversation(&self) -> Result<Option<Conversation>>;

    /// Permanently deletes a conversation
    ///
    /// # Arguments
    /// * `conversation_id` - The ID of the conversation to delete
    ///
    /// # Errors
    /// Returns an error if the operation fails
    async fn delete_conversation(&self, conversation_id: &ConversationId) -> Result<()>;

    /// Renames a conversation by setting its title
    ///
    /// # Arguments
    /// * `conversation_id` - The ID of the conversation to rename
    /// * `title` - The new title for the conversation
    ///
    /// # Errors
    /// Returns an error if the conversation is not found or the operation fails
    async fn rename_conversation(
        &self,
        conversation_id: &ConversationId,
        title: String,
    ) -> Result<()>;

    /// Returns all worktrees of the repository of a directory, the main one
    /// first.
    ///
    /// # Arguments
    /// * `directory` - A directory in the repository
    ///
    /// # Errors
    /// Returns an error if the directory is not in a git repository
    async fn list_worktrees(&self, directory: &Path) -> Result<Vec<ListedWorktree>>;

    /// Lets the agent of a conversation work in the main directory again. The
    /// worktree is kept.
    ///
    /// # Arguments
    /// * `conversation_id` - The ID of the conversation
    ///
    /// # Errors
    /// Returns an error if the conversation is not found or cannot be saved
    async fn leave_worktree(&self, conversation_id: &ConversationId) -> Result<()>;

    /// Removes the active worktree of a conversation and keeps its branch.
    /// Nothing is removed if something would be lost that is not confirmed.
    ///
    /// # Arguments
    /// * `conversation_id` - The ID of the conversation
    /// * `confirmed` - The losses that the user accepted
    ///
    /// # Errors
    /// Returns an error if there is no active worktree, its directory is
    /// missing or git fails
    async fn remove_worktree(
        &self,
        conversation_id: &ConversationId,
        confirmed: &WorktreeLosses,
    ) -> Result<WorktreeRemoval>;

    /// Compacts the context of the main agent for the given conversation and
    /// persists it. Returns metrics about the compaction (original vs.
    /// compacted tokens and messages).
    async fn compact_conversation(
        &self,
        conversation_id: &ConversationId,
    ) -> Result<CompactionResult>;

    /// Executes a shell command using the shell tool infrastructure
    async fn execute_shell_command(
        &self,
        command: &str,
        working_dir: PathBuf,
    ) -> Result<CommandOutput>;

    /// Executes the shell command on present stdio.
    async fn execute_shell_command_raw(&self, command: &str) -> Result<std::process::ExitStatus>;

    /// Reads and merges MCP configurations from all available configuration
    /// files This combines both user-level and local configurations with
    /// local taking precedence. If scope is provided, only loads from that
    /// specific scope.
    async fn read_mcp_config(&self, scope: Option<&Scope>) -> Result<McpConfig>;

    /// Reads the MCP servers that may be used: those of the user and, once the
    /// user has accepted it, those of the project file. Asks the user if there
    /// is no saved answer for the project file. Use this instead of
    /// `read_mcp_config` before a server definition is acted on.
    ///
    /// # Errors
    ///
    /// Fails when a configuration or the saved answers cannot be read or
    /// written, or when the question cannot be shown.
    async fn read_trusted_mcp_config(&self) -> Result<McpConfig>;

    /// Writes the provided MCP configuration to disk at the specified scope
    /// The scope determines whether the configuration is written to user-level
    /// or local configuration User-level configuration is stored in the
    /// user's home directory Local configuration is stored in the current
    /// project directory
    async fn write_mcp_config(&self, scope: &Scope, config: &McpConfig) -> Result<()>;

    /// Turns a server in the user's MCP configuration file on or off and drops
    /// the stored tools, so that the next message uses the new state. Nothing
    /// else in the file changes.
    ///
    /// # Errors
    ///
    /// Fails when the file does not contain the server or cannot be read or
    /// written.
    async fn set_user_mcp_server_disable(&self, name: &ServerName, disable: bool) -> Result<()>;

    /// Retrieves the provider configuration for the specified agent
    async fn get_agent_provider(&self, agent_id: AgentId) -> anyhow::Result<Provider<Url>>;

    /// Gets the current session configuration (provider and model pair).
    ///
    /// Returns `None` when no session has been configured yet, allowing callers
    /// to distinguish between "not configured" and an actual error.
    async fn get_session_config(&self) -> Option<forge_domain::ModelConfig>;

    /// Retrieves the provider configuration for the default agent.
    ///
    /// Delegates to [`Self::get_session_config`] and resolves the provider.
    async fn get_default_provider(&self) -> anyhow::Result<Provider<Url>>;

    /// Applies one or more configuration mutations atomically.
    ///
    /// Each operation in `ops` is applied in order and persisted as a single
    /// atomic write. Use [`forge_domain::ConfigOperation`] variants to describe
    /// each mutation. Provider and model changes also invalidate the agent
    /// cache so the next request picks up the updated configuration.
    async fn update_config(&self, ops: Vec<forge_domain::ConfigOperation>) -> anyhow::Result<()>;

    /// Gets the currently operating agent
    async fn get_active_agent(&self) -> Option<AgentId>;

    /// Sets the active agent
    async fn set_active_agent(&self, agent_id: AgentId) -> anyhow::Result<()>;

    /// Replaces the model and the reasoning level of the agents in this
    /// application instance, without changing the configuration
    ///
    /// # Arguments
    /// * `agent_override` - The new settings, which replace the earlier ones
    async fn set_agent_override(&self, agent_override: AgentOverride);

    /// Gets the model for the specified agent
    async fn get_agent_model(&self, agent_id: AgentId) -> Option<ModelId>;

    /// Gets the commit configuration (provider and model for commit message
    /// generation).
    async fn get_commit_config(&self) -> anyhow::Result<Option<forge_domain::ModelConfig>>;

    /// Gets the suggest configuration (provider and model for command
    /// suggestion generation).
    async fn get_suggest_config(&self) -> anyhow::Result<Option<forge_domain::ModelConfig>>;

    /// Gets the current reasoning effort setting.
    async fn get_reasoning_effort(&self) -> anyhow::Result<Option<Effort>>;

    /// Refresh MCP caches by fetching fresh data
    async fn reload_mcp(&self) -> Result<()>;

    /// Applies the interactive trust gate for any project-local MCP config.
    /// Servers are NOT connected here — connections remain lazy and happen on
    /// first tool use. Must be called once at startup.
    async fn init_mcp(&self) -> Result<()>;

    /// List of commands defined in .md file(s)
    async fn get_commands(&self) -> Result<Vec<Command>>;

    /// Lists the command files that could not be parsed, sorted by path
    async fn get_invalid_commands(&self) -> Result<Vec<InvalidDefinition>>;

    /// List of available skills
    async fn get_skills(&self) -> Result<Vec<Skill>>;

    /// Lists the files with command hooks as they are now, also those that the
    /// user has not accepted. Runs no hook and asks no question
    async fn get_command_hooks(&self) -> Result<Vec<CommandHookFile>>;

    /// Returns the permission rules as they are in the file now, or None if the
    /// file does not exist
    async fn get_permission_rules(&self) -> Result<Option<PolicyConfig>>;

    /// Creates the file with the default permission rules if it does not exist.
    /// An existing file stays as it is, even if it is broken
    async fn create_permissions_file(&self) -> Result<()>;

    /// Removes one permission rule and keeps the others. Returns false if the
    /// file does not contain it
    async fn remove_permission_rule(&self, policy: &Policy) -> Result<bool>;

    /// Generate a shell command from natural language prompt
    async fn generate_command(&self, prompt: UserPrompt) -> Result<String>;

    /// Initiate provider auth flow
    async fn init_provider_auth(
        &self,
        provider_id: ProviderId,
        method: AuthMethod,
    ) -> Result<AuthContextRequest>;

    /// Complete provider authentication and save credentials
    async fn complete_provider_auth(
        &self,
        provider_id: ProviderId,
        context: AuthContextResponse,
        timeout: std::time::Duration,
    ) -> Result<()>;

    /// Remove provider credentials (logout)
    async fn remove_provider(&self, provider_id: &ProviderId) -> Result<()>;

    /// Checks that the saved credentials can be used. A missing file is fine.
    ///
    /// # Errors
    ///
    /// Fails when the file exists but cannot be read or parsed.
    async fn check_credentials(&self) -> Result<()>;

    /// Migrate environment variable-based credentials to file-based
    /// credentials. This is a one-time migration that runs only if the
    /// credentials file doesn't exist.
    async fn migrate_env_credentials(&self) -> Result<Option<forge_domain::MigrationResult>>;

    async fn generate_data(
        &self,
        data_parameters: DataGenerationParameters,
    ) -> Result<BoxStream<'static, Result<serde_json::Value, anyhow::Error>>>;

    /// Authenticate with an MCP server via OAuth flow, using the OAuth settings
    /// of the server if it has any. With `ssh`, it also shows how to forward
    /// the callback port over SSH.
    async fn mcp_auth(&self, server: &McpHttpServer, ssh: bool) -> Result<()>;

    /// Remove stored OAuth credentials for an MCP server (or all servers)
    async fn mcp_logout(&self, server_url: Option<&str>) -> Result<()>;

    /// Check the OAuth authentication status of an MCP server
    async fn mcp_auth_status(&self, server_url: &str) -> Result<String>;
}
