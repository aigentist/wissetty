//! NOTE: Always use singular names for commands and subcommands.
//! For example: `wissetty provider login` instead of `wissetty providers
//! login`.
//!
//! NOTE: With every change to this CLI structure, verify that the ZSH plugin
//! remains compatible. The plugin at `shell-plugin/zsh/` implements
//! shell completion and command shortcuts that depend on the CLI structure.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use forge_domain::{AgentId, ConversationId, Effort, ModelId, ProviderId};

use crate::acp_setup::Editor;
use crate::shell::Shell;

#[derive(Parser)]
#[command(version = env!("CARGO_PKG_VERSION"))]
pub struct Cli {
    /// Direct prompt to process without entering interactive mode.
    ///
    /// When provided, executes a single command and exits instead of starting
    /// an interactive session. Content can also be piped: `cat prompt.txt |
    /// wissetty`.
    #[arg(long, short = 'p', allow_hyphen_values = true)]
    pub prompt: Option<String>,

    /// Open a line for the next prompt after the answer, until ESC ends it.
    ///
    /// Needs a terminal and the experimental setting `follow_up`. Otherwise the
    /// program ends after the answer.
    #[arg(long, requires = "prompt")]
    pub follow_up: bool,

    /// Piped input from stdin (populated internally)
    ///
    /// This field is automatically populated when content is piped to wissetty
    /// via stdin. It's kept separate from the prompt to allow proper handling
    /// as a droppable message.
    #[arg(skip)]
    pub piped_input: Option<String>,

    /// Path to a JSON file containing the conversation to execute.
    #[arg(long)]
    pub conversation: Option<PathBuf>,

    /// Conversation ID to use for this session.
    ///
    /// When provided, resumes or continues an existing conversation instead of
    /// generating a new conversation ID.
    #[arg(long, alias = "cid")]
    pub conversation_id: Option<ConversationId>,

    /// Working directory to use before starting the session.
    ///
    /// When provided, changes to this directory before starting Wissetty.
    #[arg(long, short = 'C')]
    pub directory: Option<PathBuf>,

    /// Name for an isolated git worktree to create for experimentation.
    #[arg(long)]
    pub sandbox: Option<String>,

    /// Enable verbose logging output.
    #[arg(long, default_value_t = false)]
    pub verbose: bool,

    /// Agent ID to use for this session.
    #[arg(long, alias = "aid")]
    pub agent: Option<AgentId>,

    /// Top-level subcommands.
    #[command(subcommand)]
    pub subcommands: Option<TopLevelCommand>,

    /// Event to dispatch to the workflow in JSON format.
    #[arg(long, short = 'e')]
    pub event: Option<String>,
}

impl Cli {
    /// Determines whether the CLI should start in interactive mode.
    ///
    /// Returns true when no prompt, piped input, or subcommand is provided,
    /// indicating the user wants to enter interactive mode.
    pub fn is_interactive(&self) -> bool {
        self.prompt.is_none() && self.piped_input.is_none() && self.subcommands.is_none()
    }

    /// Returns true if the program answers and ends, so there is no next
    /// message.
    pub fn is_one_shot(&self) -> bool {
        !self.is_interactive() || self.event.is_some()
    }

    /// Returns true if text from a pipe can be used: as the prompt, as context
    /// for `--prompt`, or as the diff for `commit --preview`. All other
    /// commands must not wait for stdin.
    pub fn accepts_piped_input(&self) -> bool {
        match &self.subcommands {
            None => self.event.is_none(),
            Some(TopLevelCommand::Commit(group)) => group.preview,
            Some(_) => false,
        }
    }

    /// Stores text from a pipe where it is used: as the diff of `commit`, or
    /// as the piped input of a prompt.
    ///
    /// # Arguments
    ///
    /// * `text` - The text that was read from stdin
    pub fn set_piped_input(&mut self, text: String) {
        match &mut self.subcommands {
            Some(TopLevelCommand::Commit(group)) => group.diff = Some(text),
            _ => self.piped_input = Some(text),
        }
    }

    /// Returns true for `config migrate`, which has to run before the rest of
    /// the application starts up.
    pub fn is_config_migrate(&self) -> bool {
        matches!(
            &self.subcommands,
            Some(TopLevelCommand::Config(group)) if matches!(group.command, ConfigCommand::Migrate)
        )
    }
}

#[derive(Subcommand, Debug, Clone)]
pub enum TopLevelCommand {
    /// Manage agents.
    Agent(AgentCommandGroup),

    /// Generate shell extension scripts.
    #[cfg(not(windows))]
    #[command(subcommand, alias = "extension")]
    Zsh(ShellCommandGroup),

    /// Generate shell extension scripts for Bash.
    #[cfg(not(windows))]
    #[command(subcommand)]
    Bash(ShellCommandGroup),

    /// Generate shell extension scripts for PowerShell.
    #[cfg(any(windows, feature = "powershell"))]
    #[command(subcommand, name = "powershell")]
    PowerShell(ShellCommandGroup),

    /// List agents, models, providers, tools, or MCP servers.
    List(ListCommandGroup),

    /// Display the banner with version information.
    Banner,

    /// Show configuration, active model, and environment status.
    Info {
        /// Conversation ID for session-specific information.
        #[arg(long, alias = "cid")]
        conversation_id: Option<ConversationId>,

        /// Output in machine-readable format.
        #[arg(long)]
        porcelain: bool,
    },

    /// Get, set, or list configuration values.
    Config(ConfigCommandGroup),

    /// Manage conversation history and state.
    #[command(alias = "session")]
    Conversation(ConversationCommandGroup),

    /// Generate and optionally commit changes with AI-generated message
    Commit(CommitCommandGroup),

    /// Manage Model Context Protocol servers.
    Mcp(McpCommandGroup),

    /// Manage the hooks of the user and the project.
    #[command(alias = "hooks")]
    Hook(HookCommandGroup),

    /// Manage the permission rules of restricted mode.
    Permission(PermissionCommandGroup),

    /// Show the experimental features and turn them on or off.
    Experiments,

    /// Turn restricted mode on or off, in which the agent asks first.
    Restricted {
        /// The new state. Without it, the command switches to the other one.
        state: Option<Switch>,
    },

    /// Run as the agent of an editor over the Agent Client Protocol
    /// (experimental).
    Acp(AcpCommandGroup),

    /// Suggest shell commands from natural language.
    Suggest {
        /// Natural language description of the desired command.
        #[arg(allow_hyphen_values = true)]
        prompt: String,
    },

    /// Manage API provider authentication.
    Provider(ProviderCommandGroup),

    /// Run or list custom commands.
    #[command(aliases = ["command", "commands"])]
    Cmd(CmdCommandGroup),

    /// Process JSONL data through LLM with schema-constrained tools.
    Data(DataCommandGroup),

    /// Show how to update Wissetty (it never updates itself).
    Update(UpdateArgs),

    /// Setup shell integration by updating the startup file of your shell with
    /// plugin and theme (alias for the `setup` command of that shell).
    Setup(ShellArgs),

    /// Run diagnostics on shell environment (alias for the `doctor` command of
    /// your shell).
    Doctor(ShellArgs),

    /// Stream Wissetty log output (defaults to the most recent log file).
    Logs(LogsArgs),

    /// Interactive fuzzy item picker.
    Select(SelectCommandGroup),
}

/// Command group for the `wissetty select` interactive picker.
///
/// Subcommands provide purpose-built pickers for specific domain types (models,
/// agents, providers, etc.) that fetch data internally and output the selected
/// value.
#[derive(Parser, Debug, Clone)]
pub struct SelectCommandGroup {
    #[command(subcommand)]
    pub command: SelectCommand,
}

/// Purpose-built interactive pickers for specific domain types.
///
/// Each variant fetches data internally through the Forge API, presents an
/// interactive fuzzy picker, and prints the selected value to stdout for the
/// shell plugin to consume.
#[derive(Subcommand, Debug, Clone)]
pub enum SelectCommand {
    /// Select a model interactively from all configured providers.
    ///
    /// Prints the selected model_id on the first line and provider_id on the
    /// second line. Prints nothing if the user cancels.
    Model {
        /// Initial query text pre-filled in the search box.
        #[arg(long, short = 'q')]
        query: Option<String>,
    },

    /// Select an agent interactively.
    ///
    /// Prints the selected agent_id on stdout. Prints nothing if the user
    /// cancels.
    Agent {
        /// Initial query text pre-filled in the search box.
        #[arg(long, short = 'q')]
        query: Option<String>,
    },

    /// Select a provider interactively.
    ///
    /// Prints the selected provider_id on stdout. Prints nothing if the user
    /// cancels.
    Provider {
        /// Initial query text pre-filled in the search box.
        #[arg(long, short = 'q')]
        query: Option<String>,

        /// Only show providers that are configured (logged in).
        #[arg(long)]
        configured: bool,
    },

    /// Select a reasoning effort level interactively.
    ///
    /// Prints the selected effort level (none, minimal, low, medium, high,
    /// xhigh, max) on stdout. Prints nothing if the user cancels.
    ReasoningEffort {
        /// Initial query text pre-filled in the search box.
        #[arg(long, short = 'q')]
        query: Option<String>,
    },

    /// Select a command interactively.
    ///
    /// Prints the selected command name on stdout. Prints nothing if the user
    /// cancels.
    Command {
        /// Initial query text pre-filled in the search box.
        #[arg(long, short = 'q')]
        query: Option<String>,
    },

    /// Select a conversation interactively with a preview pane.
    ///
    /// Prints the selected conversation_id on stdout. Prints nothing if the
    /// user cancels.
    Conversation {
        /// Initial query text pre-filled in the search box.
        #[arg(long, short = 'q')]
        query: Option<String>,

        /// Show child conversations of a parent conversation.
        #[arg(long)]
        parent: Option<ConversationId>,
    },

    /// Select a configured MCP server interactively (experimental).
    ///
    /// Prints the name of the selected server on stdout. Prints nothing if the
    /// user cancels.
    Mcp {
        /// Initial query text pre-filled in the search box.
        #[arg(long, short = 'q')]
        query: Option<String>,

        /// Only show remote servers, which have a URL.
        #[arg(long)]
        remote: bool,
    },

    /// Select a file interactively with a preview pane.
    ///
    /// Walks the workspace and presents a fuzzy picker with syntax-highlighted
    /// file previews. Prints the selected file path on stdout. Prints nothing
    /// if the user cancels.
    File {
        /// Initial query text pre-filled in the search box.
        #[arg(long, short = 'q')]
        query: Option<String>,
    },
}

/// Command group for custom command management.
#[derive(Parser, Debug, Clone)]
pub struct CmdCommandGroup {
    #[command(subcommand)]
    pub command: CmdCommand,

    /// Conversation ID to execute the command within.
    #[arg(long, alias = "cid", global = true)]
    pub conversation_id: Option<ConversationId>,

    /// Output in machine-readable format.
    #[arg(long, global = true)]
    pub porcelain: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum CmdCommand {
    /// List all available custom commands.
    List {
        /// Shows only custom commands
        #[arg(long)]
        custom: bool,
    },

    /// Execute a custom command.
    Execute {
        /// Name of the custom command to execute. Text after the name is sent
        /// together with the saved prompt. Put `--` before the name if the text
        /// has words that start with a hyphen: `cmd execute -- check --diff`.
        commands: Vec<String>,
    },
}

/// Command group for agent management.
#[derive(Parser, Debug, Clone)]
pub struct AgentCommandGroup {
    #[command(subcommand)]
    pub command: AgentCommand,

    /// Output in machine-readable format.
    #[arg(long, global = true)]
    pub porcelain: bool,
}

/// Agent management commands.
#[derive(Subcommand, Debug, Clone)]
pub enum AgentCommand {
    /// List available agents.
    #[command(alias = "ls")]
    List,

    /// Print the definition of an agent, for example to make your own from it.
    Show {
        /// Agent ID.
        id: AgentId,

        /// Print the built-in definition, even if a file replaces it.
        #[arg(long)]
        builtin: bool,
    },
}

/// Command group for listing resources.
#[derive(Parser, Debug, Clone)]
pub struct ListCommandGroup {
    #[command(subcommand)]
    pub command: ListCommand,

    /// Output in machine-readable format.
    #[arg(long, global = true)]
    pub porcelain: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum ListCommand {
    /// List available agents.
    #[command(alias = "agents")]
    Agent {
        /// Shows only custom agents
        #[arg(long)]
        custom: bool,
    },

    /// List available API providers.
    #[command(alias = "providers")]
    Provider {
        /// Filter providers by type (e.g., llm). Can be
        /// specified multiple times.
        #[arg(long = "type", short = 't')]
        types: Vec<forge_domain::ProviderType>,
    },

    /// List available models.
    #[command(alias = "models")]
    Model,

    /// List available commands.
    #[command(hide = true, alias = "commands")]
    Command {
        /// Shows only custom commands
        #[arg(long)]
        custom: bool,
    },

    /// List configuration values.
    #[command(alias = "configs")]
    Config,

    /// List tools for a specific agent.
    #[command(alias = "tools")]
    Tool {
        /// Agent ID to list tools for.
        agent: AgentId,
    },

    /// List MCP servers.
    #[command(alias = "mcps")]
    Mcp,

    /// List conversation history.
    #[command(alias = "session")]
    Conversation {
        /// Show child conversations of a parent conversation.
        #[arg(long)]
        parent: Option<ConversationId>,
    },

    /// List custom commands.
    #[command(alias = "cmds")]
    Cmd,

    /// List available skills.
    #[command(alias = "skills")]
    Skill {
        /// Shows only custom skills
        #[arg(long)]
        custom: bool,
    },

    /// List the hooks of the user and the project, and whether they run.
    #[command(alias = "hooks")]
    Hook,

    /// List the permission rules of restricted mode.
    Permission,

    /// List files and directories in the current workspace.
    ///
    /// Includes hidden files and directories (dotfiles), respects .gitignore,
    /// and outputs one path per line. Directories are suffixed with `/`.
    #[command(alias = "files")]
    File,
}

/// The agent for editors and its setup.
#[derive(Parser, Debug, Clone)]
pub struct AcpCommandGroup {
    /// Without a command, Wissetty works as the agent of the editor that
    /// started it.
    #[command(subcommand)]
    pub command: Option<AcpCommand>,
}

/// Commands around the agent for editors.
#[derive(Subcommand, Debug, Clone)]
pub enum AcpCommand {
    /// Sign in to a provider and choose a model in this terminal.
    Login,

    /// Add Wissetty to the configuration of an editor, or show what to enter
    /// there.
    Setup {
        /// Editor to set up. Without it, you choose from a list.
        #[arg(value_enum)]
        editor: Option<Editor>,
    },
}

/// Choice of the shell for commands that work with every shell.
#[derive(Parser, Debug, Clone)]
pub struct ShellArgs {
    /// Shell to use. Without it, the shell that Wissetty was started from.
    #[arg(long, value_enum)]
    pub shell: Option<Shell>,
}

/// Shell extension commands.
#[derive(Subcommand, Debug, Clone)]
pub enum ShellCommandGroup {
    /// Generate shell plugin script
    Plugin,
    /// Generate shell theme
    Theme,
    /// Run diagnostics on shell environment
    Doctor,

    /// Get rprompt information (model and conversation stats) for shell
    /// integration.
    Rprompt,

    /// Setup shell integration by updating the startup file with plugin and
    /// theme
    Setup,

    /// Show keyboard shortcuts for the line editor
    Keyboard,

    /// Format pasted text by wrapping file paths in @[...] syntax. A long text
    /// stays as it is.
    ///
    /// Used by the shell plugin to delegate path detection and wrapping to
    /// Rust where the logic is well-tested across all terminal environments.
    Format {
        /// The pasted text, without the line around it.
        #[arg(long)]
        buffer: String,

        /// Print a placeholder with this number instead of a very long text.
        #[arg(long, value_name = "NUMBER")]
        placeholder: Option<usize>,
    },

    /// Save the image of the clipboard and print its @[path], or a message if
    /// that is not possible.
    ///
    /// Used by the shell plugin for its key. Prints nothing while the
    /// experiment `paste_image` is off.
    PasteImage,
}

/// Command group for hooks.
#[derive(Parser, Debug, Clone)]
pub struct HookCommandGroup {
    #[command(subcommand)]
    pub command: HookCommand,
}

#[derive(Subcommand, Debug, Clone)]
pub enum HookCommand {
    /// Open a file with hooks in an editor.
    Edit,
}

/// Command group for the permission rules of restricted mode.
#[derive(Parser, Debug, Clone)]
pub struct PermissionCommandGroup {
    #[command(subcommand)]
    pub command: PermissionCommand,
}

#[derive(Subcommand, Debug, Clone)]
pub enum PermissionCommand {
    /// Open the file with the permission rules in an editor.
    Edit,

    /// Choose a permission rule and remove it.
    Remove,
}

/// Command group for MCP server management.
#[derive(Parser, Debug, Clone)]
pub struct McpCommandGroup {
    #[command(subcommand)]
    pub command: McpCommand,

    /// Output in machine-readable format.
    #[arg(long, global = true)]
    pub porcelain: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum McpCommand {
    /// Import server configuration from JSON.
    Import(McpImportArgs),

    /// List configured servers.
    List,

    /// Remove a configured server.
    Remove(McpRemoveArgs),

    /// Show server configuration details.
    Show(McpShowArgs),

    /// Open the .mcp.json of the project or the user in an editor
    /// (experimental).
    Edit,

    /// Turn the servers in your own .mcp.json on or off (experimental).
    Toggle,

    /// Reload servers and rebuild caches.
    Reload,

    /// Authenticate with an OAuth-enabled MCP server.
    Login(McpAuthArgs),

    /// Remove stored OAuth credentials for an MCP server.
    Logout(McpLogoutArgs),
}

#[derive(Parser, Debug, Clone)]
pub struct McpImportArgs {
    /// JSON configuration to import.
    #[arg()]
    pub json: String,

    /// Configuration scope.
    #[arg(short = 's', long = "scope", default_value = "local")]
    pub scope: Scope,
}

#[derive(Parser, Debug, Clone)]
pub struct McpRemoveArgs {
    /// Configuration scope.
    #[arg(short = 's', long = "scope", default_value = "local")]
    pub scope: Scope,

    /// Name of the server to remove.
    pub name: String,
}

#[derive(Parser, Debug, Clone)]
pub struct McpShowArgs {
    /// Name of the server to show details for.
    pub name: String,
}

#[derive(Parser, Debug, Clone)]
pub struct McpAuthArgs {
    /// Name of the MCP server to authenticate with.
    pub name: String,

    /// Show the command that forwards the callback port, for a login over SSH.
    #[arg(long)]
    pub ssh: bool,
}

#[derive(Parser, Debug, Clone)]
pub struct McpLogoutArgs {
    /// Name of the MCP server to remove credentials for, or "all" to
    /// remove all MCP OAuth credentials.
    pub name: String,
}

/// Configuration scope for settings.
#[derive(Copy, Clone, Debug, ValueEnum, Default)]
pub enum Scope {
    /// Local configuration (project-specific).
    #[default]
    Local,
    /// User configuration (global to the user).
    User,
}

impl From<Scope> for forge_domain::Scope {
    fn from(value: Scope) -> Self {
        match value {
            Scope::Local => forge_domain::Scope::Local,
            Scope::User => forge_domain::Scope::User,
        }
    }
}

/// Transport protocol for communication.
#[derive(Copy, Clone, Debug, ValueEnum)]
#[clap(rename_all = "lower")]
pub enum Transport {
    /// Standard input/output communication.
    Stdio,
    /// Server-sent events communication.
    Sse,
}

/// Command group for configuration management.
#[derive(Parser, Debug, Clone)]
pub struct ConfigCommandGroup {
    #[command(subcommand)]
    pub command: ConfigCommand,

    /// Output in machine-readable format.
    #[arg(long, global = true)]
    pub porcelain: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum ConfigCommand {
    /// Set a configuration value.
    Set(ConfigSetArgs),

    /// Get a configuration value.
    Get(ConfigGetArgs),

    /// List configuration values.
    List,

    /// Print the path to the global config file.
    Path,

    /// Copy the configuration and data of ForgeCode to ~/.wissetty.
    Migrate,
}

/// Arguments for `wissetty config set`.
#[derive(Parser, Debug, Clone)]
pub struct ConfigSetArgs {
    #[command(subcommand)]
    pub field: ConfigSetField,
}

/// Arguments for `wissetty config get`.
#[derive(Parser, Debug, Clone)]
pub struct ConfigGetArgs {
    #[command(subcommand)]
    pub field: ConfigGetField,
}

/// Type-safe subcommands for `wissetty config set`.
#[derive(Subcommand, Debug, Clone)]
pub enum ConfigSetField {
    /// Set the active model and provider atomically.
    Model {
        /// Provider ID to set as default.
        provider: ProviderId,
        /// Model ID to set as default.
        model: ModelId,
    },
    /// Set the provider and model for commit message generation.
    Commit {
        /// Provider ID to use for commit message generation.
        provider: ProviderId,
        /// Model ID to use for commit message generation.
        model: ModelId,
    },
    /// Set the provider and model for command suggestion generation.
    Suggest {
        /// Provider ID to use for command suggestion generation.
        provider: ProviderId,
        /// Model ID to use for command suggestion generation.
        model: ModelId,
    },
    /// Set the reasoning effort level applied to all agents.
    ReasoningEffort {
        /// Effort level: none, minimal, low, medium, high, xhigh, max.
        effort: Effort,
    },
}

/// Type-safe subcommands for `wissetty config get`.
#[derive(Subcommand, Debug, Clone)]
pub enum ConfigGetField {
    /// Get the active model.
    Model,
    /// Get the active provider.
    Provider,
    /// Get the commit message generation config.
    Commit,
    /// Get the command suggestion generation config.
    Suggest,
    /// Get the reasoning effort level.
    ReasoningEffort,
}

/// What the user does with the active worktree of a conversation.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeCommand {
    /// Work in the main directory again and keep the worktree.
    Leave,
    /// Remove the worktree and keep its branch.
    Remove,
}

/// State that a command sets explicitly instead of toggling it.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// Turn it on.
    On,
    /// Turn it off.
    Off,
}

/// Command group for conversation management.
#[derive(Parser, Debug, Clone)]
pub struct ConversationCommandGroup {
    #[command(subcommand)]
    pub command: ConversationCommand,
}
#[derive(Subcommand, Debug, Clone)]
pub enum ConversationCommand {
    /// List conversation history.
    List {
        /// Output in machine-readable format.
        #[arg(long)]
        porcelain: bool,
    },

    /// Create a new conversation.
    New,

    /// Export conversation as JSON or HTML.
    Dump {
        /// Conversation ID to export.
        id: ConversationId,

        /// Export as HTML instead of JSON.
        #[arg(long)]
        html: bool,
    },

    /// Compact conversation to reduce token usage.
    Compact {
        /// Conversation ID to compact.
        id: ConversationId,
    },

    /// Retry last command without modifying context.
    Retry {
        /// Conversation ID to retry.
        id: ConversationId,
    },

    /// Resume conversation in interactive mode.
    Resume {
        /// Conversation ID to resume.
        id: ConversationId,
    },

    /// Show last assistant message.
    Show {
        /// Conversation ID.
        id: ConversationId,

        /// Print raw markdown without rendering.
        #[arg(long)]
        md: bool,
    },

    /// Show conversation details.
    Info {
        /// Conversation ID.
        id: ConversationId,
    },

    /// Show conversation statistics.
    Stats {
        /// Conversation ID.
        id: ConversationId,

        /// Output in machine-readable format.
        #[arg(long)]
        porcelain: bool,
    },

    /// Clone conversation with a new ID.
    Clone {
        /// Conversation ID to clone.
        id: ConversationId,

        /// Output in machine-readable format.
        #[arg(long)]
        porcelain: bool,
    },

    /// Delete a conversation permanently.
    Delete {
        /// Conversation ID to delete.
        id: String,
    },

    /// Rename a conversation.
    Rename {
        /// Conversation ID to rename.
        id: ConversationId,

        /// New name for the conversation.
        name: String,
    },

    /// Show the worktree in which the agent of a conversation works, leave it
    /// or remove it (experimental).
    Worktree {
        /// Conversation ID.
        id: ConversationId,

        /// What to do with the worktree. Without it, the worktree and the
        /// others of the repository are shown.
        action: Option<WorktreeCommand>,
    },
}

/// Command group for provider authentication management.
#[derive(Parser, Debug, Clone)]
pub struct ProviderCommandGroup {
    #[command(subcommand)]
    pub command: ProviderCommand,

    /// Output in machine-readable format.
    #[arg(long, global = true)]
    pub porcelain: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum ProviderCommand {
    /// Authenticate with an API provider.
    ///
    /// Shows an interactive menu when no provider name is specified.
    Login {
        /// Provider name to authenticate with.
        provider: Option<ProviderId>,
    },

    /// Remove provider credentials.
    ///
    /// Shows an interactive menu when no provider name is specified.
    Logout {
        /// Provider name to log out from.
        provider: Option<ProviderId>,
    },

    /// List available providers.
    List {
        /// Filter providers by type (e.g., llm). Can be
        /// specified multiple times.
        #[arg(long = "type", short = 't')]
        types: Vec<forge_domain::ProviderType>,
    },
}

/// Group of Commit-related commands
#[derive(Parser, Debug, Clone)]
pub struct CommitCommandGroup {
    /// Preview the commit message without committing
    #[arg(long)]
    pub preview: bool,

    /// Maximum git diff size in bytes (default: 100k)
    ///
    /// Limits the size of the git diff sent to the AI model. Large diffs are
    /// truncated to save tokens and reduce API costs. Minimum value is 5000
    /// bytes.
    #[arg(long = "max-diff", default_value = "100000", value_parser = clap::builder::RangedI64ValueParser::<usize>::new().range(5000..))]
    pub max_diff_size: Option<usize>,

    /// Git diff content (used internally for piped input)
    ///
    /// This field is populated when diff content is piped to the commit
    /// command. Users typically don't set this directly; instead, they pipe
    /// diff content: `git diff | wissetty commit --preview`
    #[arg(skip)]
    pub diff: Option<String>,

    /// Additional text to customize the commit message
    ///
    /// Provide additional context or instructions for the AI to use when
    /// generating the commit message. Multiple words can be provided without
    /// quotes: `wissetty commit fix typo in readme`
    pub text: Vec<String>,
}

/// Group of Data-related commands
#[derive(Parser, Debug, Clone)]
pub struct DataCommandGroup {
    /// Path to JSONL file to process
    #[arg(long)]
    pub input: String,

    /// Path to JSON schema file for LLM tool definition
    #[arg(long)]
    pub schema: String,

    /// Path to Handlebars template file for system prompt
    #[arg(long)]
    pub system_prompt: Option<String>,

    /// Path to Handlebars template file for user prompt
    #[arg(long)]
    pub user_prompt: Option<String>,

    /// Maximum number of concurrent LLM requests
    #[arg(long, default_value = "10")]
    pub concurrency: usize,
}

impl From<DataCommandGroup> for forge_domain::DataGenerationParameters {
    fn from(value: DataCommandGroup) -> Self {
        Self {
            input: value.input.into(),
            schema: value.schema.into(),
            system_prompt: value.system_prompt.map(Into::into),
            user_prompt: value.user_prompt.map(Into::into),
            concurrency: value.concurrency,
        }
    }
}

/// Update command arguments.
#[derive(Parser, Debug, Clone)]
pub struct UpdateArgs {
    /// Reserved for future use; has no effect, because nothing is installed.
    #[arg(long, default_value_t = false)]
    pub no_confirm: bool,
}

/// Arguments for the `wissetty logs` command.
#[derive(Parser, Debug, Clone)]
pub struct LogsArgs {
    /// Number of lines to show from the end of the log file.
    #[arg(long, short = 'n', default_value_t = 20)]
    pub lines: usize,

    /// Do not follow the log output; exit after printing the last lines.
    #[arg(long)]
    pub no_follow: bool,

    /// List all available log files instead of tailing one.
    #[arg(long, short = 'l')]
    pub list: bool,

    /// Path to a specific log file to tail. Defaults to the most recent log
    /// file in the Wissetty logs directory.
    #[arg(long, short = 'f')]
    pub file: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_data_command_group_conversion() {
        use std::path::PathBuf;

        let fixture = DataCommandGroup {
            input: "path/to/input.jsonl".to_string(),
            schema: "path/to/schema.json".to_string(),
            system_prompt: Some("system prompt".to_string()),
            user_prompt: None,
            concurrency: 5,
        };
        let actual: forge_domain::DataGenerationParameters = fixture.into();
        let expected = forge_domain::DataGenerationParameters {
            input: PathBuf::from("path/to/input.jsonl"),
            schema: PathBuf::from("path/to/schema.json"),
            system_prompt: Some(PathBuf::from("system prompt")),
            user_prompt: None,
            concurrency: 5,
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_commit_default_max_diff_size() {
        let fixture = Cli::parse_from(["wissetty", "commit", "--preview"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Commit(commit)) => commit.max_diff_size,
            _ => panic!("Expected Commit command"),
        };
        let expected = Some(100000);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_commit_custom_max_diff_size() {
        let fixture = Cli::parse_from(["wissetty", "commit", "--preview", "--max-diff", "50000"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Commit(commit)) => commit.max_diff_size,
            _ => panic!("Expected Commit command"),
        };
        let expected = Some(50000);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_config_set_with_provider_and_model() {
        let fixture = Cli::parse_from([
            "wissetty",
            "config",
            "set",
            "model",
            "anthropic",
            "claude-sonnet-4-20250514",
        ]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Config(config)) => match config.command {
                ConfigCommand::Set(args) => match args.field {
                    ConfigSetField::Model { provider, model } => {
                        Some((provider.to_string(), model.as_str().to_string()))
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let expected = Some((
            "Anthropic".to_string(),
            "claude-sonnet-4-20250514".to_string(),
        ));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_config_list() {
        let fixture = Cli::parse_from(["wissetty", "config", "list"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Config(config)) => matches!(config.command, ConfigCommand::List),
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_config_get_specific_field() {
        let fixture = Cli::parse_from(["wissetty", "config", "get", "model"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Config(config)) => match config.command {
                ConfigCommand::Get(args) => matches!(args.field, ConfigGetField::Model),
                _ => panic!("Expected ConfigCommand::Get"),
            },
            _ => panic!("Expected TopLevelCommand::Config"),
        };
        assert!(actual);
    }

    #[test]
    fn test_config_set_commit_with_provider_and_model() {
        let fixture = Cli::parse_from([
            "wissetty",
            "config",
            "set",
            "commit",
            "anthropic",
            "claude-haiku-4-20250514",
        ]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Config(config)) => match config.command {
                ConfigCommand::Set(args) => match args.field {
                    ConfigSetField::Commit { provider, model } => {
                        Some((provider.to_string(), model.as_str().to_string()))
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let expected = Some((
            "Anthropic".to_string(),
            "claude-haiku-4-20250514".to_string(),
        ));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_conversation_list() {
        let fixture = Cli::parse_from(["wissetty", "conversation", "list"]);
        let is_list = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => {
                matches!(conversation.command, ConversationCommand::List { .. })
            }
            _ => false,
        };
        assert_eq!(is_list, true);
    }

    #[test]
    fn test_session_alias_list() {
        let fixture = Cli::parse_from(["wissetty", "session", "list"]);
        let is_list = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => {
                matches!(conversation.command, ConversationCommand::List { .. })
            }
            _ => false,
        };
        assert_eq!(is_list, true);
    }

    #[test]
    fn test_agent_id_long_flag() {
        let fixture = Cli::parse_from(["wissetty", "--agent", "sage"]);
        assert_eq!(fixture.agent, Some(AgentId::new("sage")));
    }

    #[test]
    fn test_agent_id_short_alias() {
        let fixture = Cli::parse_from(["wissetty", "--aid", "muse"]);
        assert_eq!(fixture.agent, Some(AgentId::new("muse")));
    }

    #[test]
    fn test_agent_id_with_prompt() {
        let fixture = Cli::parse_from(["wissetty", "--agent", "forge", "-p", "test prompt"]);
        assert_eq!(fixture.agent, Some(AgentId::WISSETTY));
        assert_eq!(fixture.prompt, Some("test prompt".to_string()));
    }

    #[test]
    fn test_agent_id_not_provided() {
        let fixture = Cli::parse_from(["wissetty"]);
        assert_eq!(fixture.agent, None);
    }

    #[test]
    fn test_conversation_dump_json_with_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "dump",
            "550e8400-e29b-41d4-a716-446655440000",
        ]);
        let (id, html) = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Dump { id, html } => (id, html),
                _ => (ConversationId::default(), true),
            },
            _ => (ConversationId::default(), true),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440000").unwrap()
        );
        assert_eq!(html, false); // JSON is default
    }

    #[test]
    fn test_conversation_dump_html_with_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "dump",
            "550e8400-e29b-41d4-a716-446655440001",
            "--html",
        ]);
        let (id, html) = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Dump { id, html } => (id, html),
                _ => (ConversationId::default(), false),
            },
            _ => (ConversationId::default(), false),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440001").unwrap()
        );
        assert_eq!(html, true);
    }

    #[test]
    fn test_conversation_retry_with_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "retry",
            "550e8400-e29b-41d4-a716-446655440002",
        ]);
        let id = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Retry { id } => id,
                _ => ConversationId::default(),
            },
            _ => ConversationId::default(),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440002").unwrap()
        );
    }

    #[test]
    fn test_conversation_compact_with_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "compact",
            "550e8400-e29b-41d4-a716-446655440003",
        ]);
        let id = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Compact { id } => id,
                _ => ConversationId::default(),
            },
            _ => ConversationId::default(),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440003").unwrap()
        );
    }

    #[test]
    fn test_conversation_last_with_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "show",
            "550e8400-e29b-41d4-a716-446655440004",
        ]);
        let (id, md) = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Show { id, md } => (id, md),
                _ => (ConversationId::default(), false),
            },
            _ => (ConversationId::default(), false),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440004").unwrap()
        );
        assert_eq!(md, false);
    }

    #[test]
    fn test_conversation_show_with_md_flag() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "show",
            "550e8400-e29b-41d4-a716-446655440004",
            "--md",
        ]);
        let (id, md) = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Show { id, md } => (id, md),
                _ => (ConversationId::default(), false),
            },
            _ => (ConversationId::default(), false),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440004").unwrap()
        );
        assert_eq!(md, true);
    }

    #[test]
    fn test_conversation_resume() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "resume",
            "550e8400-e29b-41d4-a716-446655440005",
        ]);
        let id = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Resume { id } => id,
                _ => ConversationId::default(),
            },
            _ => ConversationId::default(),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440005").unwrap()
        );
    }

    #[test]
    fn test_list_tools_command_with_agent() {
        let fixture = Cli::parse_from(["wissetty", "list", "tool", "sage"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => match list.command {
                ListCommand::Tool { agent } => agent,
                _ => AgentId::default(),
            },
            _ => AgentId::default(),
        };
        let expected = AgentId::new("sage");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_conversation_command() {
        let fixture = Cli::parse_from(["wissetty", "list", "conversation"]);
        let is_conversation_list = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => {
                matches!(list.command, ListCommand::Conversation { .. })
            }
            _ => false,
        };
        assert_eq!(is_conversation_list, true);
    }

    #[test]
    fn test_list_session_alias_command() {
        let fixture = Cli::parse_from(["wissetty", "list", "session"]);
        let is_conversation_list = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => {
                matches!(list.command, ListCommand::Conversation { .. })
            }
            _ => false,
        };
        assert_eq!(is_conversation_list, true);
    }

    #[test]
    fn test_list_command_without_custom_flag() {
        let fixture = Cli::parse_from(["wissetty", "list", "command"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => match list.command {
                ListCommand::Command { custom } => custom,
                _ => true,
            },
            _ => true,
        };
        let expected = false;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_command_with_custom_flag() {
        let fixture = Cli::parse_from(["wissetty", "list", "command", "--custom"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => match list.command {
                ListCommand::Command { custom } => custom,
                _ => false,
            },
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cmd_list_with_custom_flag() {
        let fixture = Cli::parse_from(["wissetty", "cmd", "list", "--custom"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Cmd(cmd_group)) => match cmd_group.command {
                CmdCommand::List { custom } => custom,
                _ => false,
            },
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_command_list_with_custom_flag() {
        let fixture = Cli::parse_from(["wissetty", "command", "list", "--custom"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Cmd(cmd_group)) => match cmd_group.command {
                CmdCommand::List { custom } => custom,
                _ => false,
            },
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_info_command_without_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "info"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Info { porcelain, .. }) => porcelain,
            _ => true,
        };
        let expected = false;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_info_command_with_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "info", "--porcelain"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Info { porcelain, .. }) => porcelain,
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_info_command_with_conversation_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "info",
            "--conversation-id",
            "550e8400-e29b-41d4-a716-446655440006",
        ]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Info { conversation_id, .. }) => conversation_id,
            _ => None,
        };
        let expected = Some(ConversationId::parse("550e8400-e29b-41d4-a716-446655440006").unwrap());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_info_command_with_cid_alias() {
        let fixture = Cli::parse_from([
            "wissetty",
            "info",
            "--cid",
            "550e8400-e29b-41d4-a716-446655440007",
        ]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Info { conversation_id, .. }) => conversation_id,
            _ => None,
        };
        let expected = Some(ConversationId::parse("550e8400-e29b-41d4-a716-446655440007").unwrap());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_info_command_with_conversation_id_and_porcelain() {
        let fixture = Cli::parse_from([
            "wissetty",
            "info",
            "--cid",
            "550e8400-e29b-41d4-a716-446655440008",
            "--porcelain",
        ]);
        let (conversation_id, porcelain) = match fixture.subcommands {
            Some(TopLevelCommand::Info { conversation_id, porcelain }) => {
                (conversation_id, porcelain)
            }
            _ => (None, false),
        };
        assert_eq!(
            conversation_id,
            Some(ConversationId::parse("550e8400-e29b-41d4-a716-446655440008").unwrap())
        );
        assert_eq!(porcelain, true);
    }

    #[test]
    fn test_list_agents_without_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "list", "agents"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => list.porcelain,
            _ => true,
        };
        let expected = false;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_agents_with_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "list", "agents", "--porcelain"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => list.porcelain,
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_list_with_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "mcp", "list", "--porcelain"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Mcp(mcp)) => mcp.porcelain,
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_select_mcp_reads_the_query_and_the_kind_of_server() {
        let fixture = [
            vec!["wissetty", "select", "mcp"],
            vec!["wissetty", "select", "mcp", "--remote", "--query", "my db"],
        ];
        let actual = fixture.map(|args| match Cli::parse_from(args).subcommands {
            Some(TopLevelCommand::Select(SelectCommandGroup {
                command: SelectCommand::Mcp { query, remote },
            })) => Some((query, remote)),
            _ => None,
        });
        let expected = [Some((None, false)), Some((Some("my db".to_string()), true))];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_login_shows_the_ssh_command_only_on_request() {
        let fixture = [
            vec!["wissetty", "mcp", "login", "tracker"],
            vec!["wissetty", "mcp", "login", "tracker", "--ssh"],
        ];
        let actual = fixture.map(|args| match Cli::parse_from(args).subcommands {
            Some(TopLevelCommand::Mcp(McpCommandGroup {
                command: McpCommand::Login(args),
                ..
            })) => Some(args.ssh),
            _ => None,
        });
        let expected = [Some(false), Some(true)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_conversation_list_with_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "conversation", "list", "--porcelain"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::List { porcelain } => porcelain,
                _ => false,
            },
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_models_with_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "list", "models", "--porcelain"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => list.porcelain,
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_config_list_with_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "config", "list", "--porcelain"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Config(config)) => config.porcelain,
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_conversation_info_with_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "info",
            "550e8400-e29b-41d4-a716-446655440009",
        ]);
        let id = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Info { id } => id,
                _ => ConversationId::default(),
            },
            _ => ConversationId::default(),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440009").unwrap()
        );
    }

    #[test]
    fn test_conversation_stats_with_porcelain() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "stats",
            "550e8400-e29b-41d4-a716-446655440010",
            "--porcelain",
        ]);
        let (id, porcelain) = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Stats { id, porcelain } => (id, porcelain),
                _ => (ConversationId::default(), false),
            },
            _ => (ConversationId::default(), false),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440010").unwrap()
        );
        assert_eq!(porcelain, true);
    }

    #[cfg(not(windows))]
    #[test]
    fn test_prompt_command() {
        let fixture = Cli::parse_from(["wissetty", "zsh", "rprompt"]);
        let r_prompt = matches!(
            fixture.subcommands,
            Some(TopLevelCommand::Zsh(ShellCommandGroup::Rprompt))
        );
        assert!(r_prompt);
    }

    #[test]
    fn test_session_alias_dump() {
        let fixture = Cli::parse_from([
            "wissetty",
            "session",
            "dump",
            "550e8400-e29b-41d4-a716-446655440011",
        ]);
        let (id, html) = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Dump { id, html } => (id, html),
                _ => (ConversationId::default(), true),
            },
            _ => (ConversationId::default(), true),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440011").unwrap()
        );
        assert_eq!(html, false);
    }

    #[test]
    fn test_session_alias_retry() {
        let fixture = Cli::parse_from([
            "wissetty",
            "session",
            "retry",
            "550e8400-e29b-41d4-a716-446655440012",
        ]);
        let id = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Retry { id } => id,
                _ => ConversationId::default(),
            },
            _ => ConversationId::default(),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440012").unwrap()
        );
    }

    #[test]
    fn test_prompt_with_conversation_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "-p",
            "hello",
            "--conversation-id",
            "550e8400-e29b-41d4-a716-446655440000",
        ]);
        let actual = fixture.conversation_id;
        let expected = Some(ConversationId::parse("550e8400-e29b-41d4-a716-446655440000").unwrap());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_conversation_id_without_prompt() {
        let fixture = Cli::parse_from([
            "wissetty",
            "--conversation-id",
            "550e8400-e29b-41d4-a716-446655440000",
        ]);
        let actual = fixture.conversation_id;
        let expected = Some(ConversationId::parse("550e8400-e29b-41d4-a716-446655440000").unwrap());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_conversation_clone_with_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "clone",
            "550e8400-e29b-41d4-a716-446655440013",
        ]);
        let id = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Clone { id, .. } => id,
                _ => ConversationId::default(),
            },
            _ => ConversationId::default(),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440013").unwrap()
        );
    }

    #[test]
    fn test_conversation_clone_with_porcelain() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "clone",
            "550e8400-e29b-41d4-a716-446655440014",
            "--porcelain",
        ]);
        let (id, porcelain) = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => match conversation.command {
                ConversationCommand::Clone { id, porcelain } => (id, porcelain),
                _ => (ConversationId::default(), false),
            },
            _ => (ConversationId::default(), false),
        };
        assert_eq!(
            id,
            ConversationId::parse("550e8400-e29b-41d4-a716-446655440014").unwrap()
        );
        assert_eq!(porcelain, true);
    }

    #[test]
    fn test_cmd_command_with_args() {
        let fixture = Cli::parse_from([
            "wissetty",
            "cmd",
            "execute",
            "custom-command",
            "arg1",
            "arg2",
        ]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Cmd(run_group)) => match run_group.command {
                CmdCommand::Execute { commands } => commands.join(" "),
                _ => panic!("Expected Execute command"),
            },
            _ => panic!("Expected Cmd command"),
        };
        let expected = "custom-command arg1 arg2".to_string();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_is_config_migrate() {
        let actual = [
            Cli::parse_from(["wissetty", "config", "migrate"]),
            Cli::parse_from(["wissetty", "config", "path"]),
            Cli::parse_from(["wissetty"]),
        ]
        .map(|fixture| fixture.is_config_migrate());
        let expected = [true, false, false];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_is_interactive_without_flags() {
        let fixture = Cli::parse_from(["wissetty"]);
        let actual = fixture.is_interactive();
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_accepts_piped_input() {
        let actual = [
            vec!["wissetty"],
            vec!["wissetty", "-p", "hello"],
            vec!["wissetty", "commit", "--preview"],
            vec!["wissetty", "commit"],
            vec!["wissetty", "--event", "{}"],
            vec!["wissetty", "config", "path"],
            vec!["wissetty", "cmd", "execute", "check"],
            vec!["wissetty", "select", "model"],
        ]
        .map(|args| Cli::parse_from(args).accepts_piped_input());
        let expected = [true, true, true, false, false, false, false, false];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_set_piped_input() {
        let actual = [
            vec!["wissetty"],
            vec!["wissetty", "-p", "hello"],
            vec!["wissetty", "commit", "--preview"],
        ]
        .map(|args| {
            let mut fixture = Cli::parse_from(args);
            fixture.set_piped_input("text".to_string());
            let diff = match fixture.subcommands {
                Some(TopLevelCommand::Commit(group)) => group.diff,
                _ => None,
            };
            (fixture.piped_input, diff)
        });
        let text = Some("text".to_string());
        let expected = [(text.clone(), None), (text.clone(), None), (None, text)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_is_one_shot() {
        let actual = [
            vec!["wissetty"],
            vec!["wissetty", "--agent", "muse"],
            vec!["wissetty", "-p", "hello"],
            vec!["wissetty", "--event", "{}"],
            vec!["wissetty", "cmd", "execute", "check"],
        ]
        .map(|args| Cli::parse_from(args).is_one_shot());
        let expected = [false, false, true, true, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_commit_with_custom_text() {
        let fixture = Cli::parse_from(["wissetty", "commit", "fix", "typo", "in", "readme"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Commit(commit)) => commit.text,
            _ => panic!("Expected Commit command"),
        };
        let expected = ["fix", "typo", "in", "readme"]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<String>>();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_commit_without_custom_text() {
        let fixture = Cli::parse_from(["wissetty", "commit", "--preview"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Commit(commit)) => commit.text,
            _ => panic!("Expected Commit command"),
        };
        let expected: Vec<String> = vec![];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_commit_with_text_and_flags() {
        let fixture = Cli::parse_from([
            "wissetty",
            "commit",
            "--preview",
            "--max-diff",
            "50000",
            "update",
            "docs",
        ]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Commit(commit)) => {
                (commit.preview, commit.max_diff_size, commit.text)
            }
            _ => panic!("Expected Commit command"),
        };
        let expected = (
            true,
            Some(50000),
            ["update", "docs"]
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<String>>(),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_skill_command() {
        let fixture = Cli::parse_from(["wissetty", "list", "skill"]);
        let is_skill_list = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => matches!(list.command, ListCommand::Skill { .. }),
            _ => false,
        };
        assert_eq!(is_skill_list, true);
    }

    #[test]
    fn test_list_hook_command_and_alias() {
        let actual = ["hook", "hooks"].map(|name| {
            let fixture = Cli::parse_from(["wissetty", "list", name]);
            match fixture.subcommands {
                Some(TopLevelCommand::List(list)) => matches!(list.command, ListCommand::Hook),
                _ => false,
            }
        });
        let expected = [true, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_hook_edit_command() {
        let fixture = Cli::parse_from(["wissetty", "hook", "edit"]);
        let actual = matches!(
            fixture.subcommands,
            Some(TopLevelCommand::Hook(HookCommandGroup {
                command: HookCommand::Edit
            }))
        );
        assert!(actual);
    }

    #[test]
    fn test_permission_commands() {
        let actual = [
            ["wissetty", "list", "permission"],
            ["wissetty", "permission", "edit"],
            ["wissetty", "permission", "remove"],
        ]
        .map(|arguments| match Cli::parse_from(arguments).subcommands {
            Some(TopLevelCommand::List(list)) => match list.command {
                ListCommand::Permission => "list",
                _ => "other",
            },
            Some(TopLevelCommand::Permission(group)) => match group.command {
                PermissionCommand::Edit => "edit",
                PermissionCommand::Remove => "remove",
            },
            _ => "other",
        });
        let expected = ["list", "edit", "remove"];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_experiments_command() {
        let fixture = Cli::parse_from(["wissetty", "experiments"]);
        let actual = matches!(fixture.subcommands, Some(TopLevelCommand::Experiments));
        assert!(actual);
    }

    #[test]
    fn test_list_skills_alias_command() {
        let fixture = Cli::parse_from(["wissetty", "list", "skills"]);
        let is_skill_list = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => matches!(list.command, ListCommand::Skill { .. }),
            _ => false,
        };
        assert_eq!(is_skill_list, true);
    }

    #[test]
    fn test_conversation_delete_with_id() {
        let fixture = Cli::parse_from([
            "wissetty",
            "conversation",
            "delete",
            "550e8400-e29b-41d4-a716-446655440000",
        ]);
        let is_delete_with_id = match fixture.subcommands {
            Some(TopLevelCommand::Conversation(conversation)) => {
                matches!(conversation.command, ConversationCommand::Delete { id: _ })
            }
            _ => false,
        };
        assert_eq!(is_delete_with_id, true);
    }

    #[test]
    fn test_list_skill_with_porcelain() {
        let fixture = Cli::parse_from(["wissetty", "list", "skill", "--porcelain"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => list.porcelain,
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_prompt_with_leading_hyphen() {
        let fixture = Cli::parse_from(["wissetty", "-p", "- hi"]);
        assert_eq!(fixture.prompt, Some("- hi".to_string()));
    }

    #[test]
    fn test_prompt_with_hyphen_flag_like_value() {
        let fixture = Cli::parse_from(["wissetty", "-p", "-test"]);
        assert_eq!(fixture.prompt, Some("-test".to_string()));
    }

    #[test]
    fn test_prompt_with_double_hyphen() {
        let fixture = Cli::parse_from(["wissetty", "-p", "--something"]);
        assert_eq!(fixture.prompt, Some("--something".to_string()));
    }

    #[test]
    fn test_suggest_with_dash_prefixed_prompt() {
        let fixture = Cli::parse_from(["wissetty", "suggest", "--- date"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Suggest { prompt }) => prompt,
            _ => panic!("Expected suggest subcommand"),
        };
        let expected = "--- date".to_string();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_suggest_with_double_dash_prompt() {
        let fixture = Cli::parse_from(["wissetty", "suggest", "--date tomorrow"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Suggest { prompt }) => prompt,
            _ => panic!("Expected suggest subcommand"),
        };
        let expected = "--date tomorrow".to_string();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_suggest_with_single_dash_prompt() {
        let fixture = Cli::parse_from(["wissetty", "suggest", "-v file.txt"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Suggest { prompt }) => prompt,
            _ => panic!("Expected suggest subcommand"),
        };
        let expected = "-v file.txt".to_string();
        assert_eq!(actual, expected);
    }

    #[cfg(not(windows))]
    #[test]
    fn test_terminal_theme_zsh() {
        let fixture = Cli::parse_from(["wissetty", "zsh", "theme"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Zsh(terminal)) => {
                matches!(terminal, ShellCommandGroup::Theme)
            }
            _ => false,
        };
        assert_eq!(actual, true);
    }

    #[cfg(not(windows))]
    #[test]
    fn test_terminal_plugin_zsh() {
        let fixture = Cli::parse_from(["wissetty", "zsh", "plugin"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Zsh(terminal)) => {
                matches!(terminal, ShellCommandGroup::Plugin)
            }
            _ => false,
        };
        assert_eq!(actual, true);
    }

    #[cfg(not(windows))]
    #[test]
    fn test_zsh_doctor() {
        let fixture = Cli::parse_from(["wissetty", "zsh", "doctor"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Zsh(terminal)) => {
                matches!(terminal, ShellCommandGroup::Doctor)
            }
            _ => false,
        };
        assert_eq!(actual, true);
    }

    #[cfg(not(windows))]
    #[test]
    fn test_zsh_setup() {
        let fixture = Cli::parse_from(["wissetty", "zsh", "setup"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Zsh(terminal)) => {
                matches!(terminal, ShellCommandGroup::Setup)
            }
            _ => false,
        };
        assert_eq!(actual, true);
    }

    #[cfg(not(windows))]
    #[test]
    fn test_zsh_keyboard() {
        let fixture = Cli::parse_from(["wissetty", "zsh", "keyboard"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Zsh(terminal)) => {
                matches!(terminal, ShellCommandGroup::Keyboard)
            }
            _ => false,
        };
        assert_eq!(actual, true);
    }

    #[cfg(not(windows))]
    #[test]
    fn test_bash_paste_image() {
        let fixture = Cli::parse_from(["wissetty", "bash", "paste-image"]);
        let actual = matches!(
            fixture.subcommands,
            Some(TopLevelCommand::Bash(ShellCommandGroup::PasteImage))
        );
        assert!(actual);
    }

    #[cfg(not(windows))]
    #[test]
    fn test_zsh_format() {
        let fixture = Cli::parse_from(["wissetty", "zsh", "format", "--buffer", "hello world"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Zsh(ShellCommandGroup::Format { buffer, placeholder })) => {
                buffer == "hello world" && placeholder.is_none()
            }
            _ => false,
        };
        assert_eq!(actual, true);
    }

    #[cfg(any(windows, feature = "powershell"))]
    #[test]
    fn test_powershell_command() {
        let fixture = Cli::parse_from(["wissetty", "powershell", "plugin"]);
        let actual = matches!(
            fixture.subcommands,
            Some(TopLevelCommand::PowerShell(ShellCommandGroup::Plugin))
        );
        assert!(actual);
    }

    #[cfg(not(any(windows, feature = "powershell")))]
    #[test]
    fn test_powershell_is_not_part_of_other_binaries() {
        let actual = Cli::try_parse_from(["wissetty", "powershell", "plugin"]).is_err();
        assert!(actual);
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_has_no_other_shells() {
        let actual = ["zsh", "bash", "extension"]
            .map(|shell| Cli::try_parse_from(["wissetty", shell, "plugin"]).is_err());
        let expected = [true, true, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_setup_alias() {
        let fixture = Cli::parse_from(["wissetty", "setup"]);
        let actual = matches!(fixture.subcommands, Some(TopLevelCommand::Setup(_)));
        assert_eq!(actual, true);
    }

    #[test]
    fn test_doctor_alias() {
        let fixture = Cli::parse_from(["wissetty", "doctor"]);
        let actual = matches!(fixture.subcommands, Some(TopLevelCommand::Doctor(_)));
        assert_eq!(actual, true);
    }

    #[test]
    fn test_agent_show_arguments() {
        let actual = [
            Cli::parse_from(["wissetty", "agent", "show", "sage"]),
            Cli::parse_from(["wissetty", "agent", "show", "sage", "--builtin"]),
        ]
        .map(|fixture| match fixture.subcommands {
            Some(TopLevelCommand::Agent(group)) => match group.command {
                AgentCommand::Show { id, builtin } => Some((id, builtin)),
                _ => None,
            },
            _ => None,
        });
        let expected = [
            Some((AgentId::new("sage"), false)),
            Some((AgentId::new("sage"), true)),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_agent_with_custom_flag() {
        let fixture = Cli::parse_from(["wissetty", "list", "agent", "--custom"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => match list.command {
                ListCommand::Agent { custom } => custom,
                _ => false,
            },
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_agent_without_custom_flag() {
        let fixture = Cli::parse_from(["wissetty", "list", "agent"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => match list.command {
                ListCommand::Agent { custom } => custom,
                _ => true,
            },
            _ => true,
        };
        let expected = false;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_skill_with_custom_flag() {
        let fixture = Cli::parse_from(["wissetty", "list", "skill", "--custom"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => match list.command {
                ListCommand::Skill { custom } => custom,
                _ => false,
            },
            _ => false,
        };
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_skill_without_custom_flag() {
        let fixture = Cli::parse_from(["wissetty", "list", "skill"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::List(list)) => match list.command {
                ListCommand::Skill { custom } => custom,
                _ => true,
            },
            _ => true,
        };
        let expected = false;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_update_with_no_confirm() {
        let fixture = Cli::parse_from(["wissetty", "update", "--no-confirm"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Update(args)) => args.no_confirm,
            _ => panic!("Expected Update command"),
        };
        assert!(actual);
    }

    #[test]
    fn test_update_without_no_confirm() {
        let fixture = Cli::parse_from(["wissetty", "update"]);
        let actual = match fixture.subcommands {
            Some(TopLevelCommand::Update(args)) => args.no_confirm,
            _ => panic!("Expected Update command"),
        };
        assert!(!actual);
    }
    #[test]
    fn test_acp_without_a_command_is_the_agent() {
        let fixture = Cli::parse_from(["wissetty", "acp"]);
        let actual = matches!(
            fixture.subcommands,
            Some(TopLevelCommand::Acp(AcpCommandGroup { command: None }))
        );
        assert!(actual);
    }

    #[test]
    fn test_acp_login_signs_in() {
        let fixture = Cli::parse_from(["wissetty", "acp", "login"]);
        let actual = matches!(
            fixture.subcommands,
            Some(TopLevelCommand::Acp(AcpCommandGroup {
                command: Some(AcpCommand::Login)
            }))
        );
        assert!(actual);
    }

    #[test]
    fn test_acp_setup_takes_an_optional_editor() {
        let fixture = [
            vec!["wissetty", "acp", "setup"],
            vec!["wissetty", "acp", "setup", "jetbrains"],
        ];
        let actual = fixture.map(|args| match Cli::parse_from(args).subcommands {
            Some(TopLevelCommand::Acp(AcpCommandGroup {
                command: Some(AcpCommand::Setup { editor }),
            })) => editor,
            _ => panic!("Expected the setup of an editor"),
        });
        let expected = [None, Some(Editor::JetBrains)];
        assert_eq!(actual, expected);
    }
}
