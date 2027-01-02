use std::sync::{Arc, LazyLock, Mutex};

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, Subcommand};
use derive_setters::Setters;
use forge_api::{AgentInfo, Model, Template};
use forge_config::ForgeConfig;
use forge_domain::{AgentId, ConversationId, Experiment, UserCommand};
use strum::{EnumProperty as _, IntoEnumIterator};
use strum_macros::{EnumIter, EnumProperty};

use crate::cli::{Switch, WorktreeCommand};
use crate::info::Info;

/// Starts the description of every custom command, and only of those.
const CUSTOM_COMMAND_MARKER: &str = "⚙ ";

/// Top-level Clap parser used to dispatch slash/colon commands.
///
/// The sentinel character (`/` or `:`) is stripped before passing tokens here,
/// so Clap only sees the subcommand name and its arguments.
#[derive(Debug, Parser)]
#[command(
    name = "forge_cmd",
    no_binary_name = true,
    disable_help_subcommand = true
)]
struct ClapCmd {
    #[command(subcommand)]
    sub: AppCommand,
}

/// The parser as data. Its visible aliases are the ones that the lists show.
static PARSER: LazyLock<clap::Command> = LazyLock::new(ClapCmd::command);

/// Result of agent command registration
#[derive(Debug, Clone)]
pub struct AgentCommandRegistrationResult {
    pub registered_count: usize,
    pub skipped_conflicts: Vec<String>,
}

fn humanize_context_length(length: u64) -> String {
    if length >= 1_000_000 {
        format!("{:.1}M context", length as f64 / 1_000_000.0)
    } else if length >= 1_000 {
        format!("{:.1}K context", length as f64 / 1_000.0)
    } else {
        format!("{length} context")
    }
}

impl From<&[Model]> for Info {
    fn from(models: &[Model]) -> Self {
        let mut info = Info::new();

        for model in models.iter() {
            if let Some(context_length) = model.context_length {
                info = info.add_key_value(&model.id, humanize_context_length(context_length));
            } else {
                info = info.add_value(model.id.as_str());
            }
        }

        info
    }
}

/// A command as the lists and the pickers show it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Setters)]
#[setters(strip_option, into)]
pub struct ForgeCommand {
    pub name: String,
    /// Other names of the command that are worth showing
    pub aliases: Vec<String>,
    pub description: String,
    pub value: Option<String>,
}

impl ForgeCommand {
    /// Returns the description followed by the aliases, for lists in which the
    /// user searches.
    pub fn searchable_description(&self) -> String {
        if self.aliases.is_empty() {
            return self.description.clone();
        }

        format!("{} [alias: {}]", self.description, self.aliases.join(", "))
    }

    /// Tells whether the command comes from a command file or is a built-in
    /// prompt, unlike the fixed commands and the agent shortcuts.
    fn is_custom(&self) -> bool {
        self.description.starts_with(CUSTOM_COMMAND_MARKER)
    }
}

#[derive(Debug)]
pub struct ForgeCommandManager {
    commands: Arc<Mutex<Vec<ForgeCommand>>>,
}

impl Default for ForgeCommandManager {
    fn default() -> Self {
        Self::from_commands(AppCommand::iter().filter(|command| !command.is_internal()))
    }
}

impl ForgeCommandManager {
    /// Creates a manager with the built-in commands of the shell plugins
    /// instead of those of the interactive mode.
    pub fn for_shell() -> Self {
        Self::from_commands(AppCommand::iter().filter(AppCommand::is_shell_command))
    }

    fn from_commands(commands: impl Iterator<Item = AppCommand>) -> Self {
        let commands = commands.map(|command| command.to_command()).collect();
        ForgeCommandManager { commands: Arc::new(Mutex::new(commands)) }
    }

    /// Lists the commands of the experiments that are on and leaves out those
    /// of the others.
    ///
    /// # Arguments
    ///
    /// * `config` - The configuration in effect
    pub fn update_experiments(&self, config: &ForgeConfig) {
        let commands: Vec<_> = AppCommand::iter()
            .filter(|command| command.experiment().is_some())
            .collect();
        let mut guard = self.commands.lock().unwrap();

        guard.retain(|listed| {
            listed.is_custom() || commands.iter().all(|command| command.name() != listed.name)
        });
        guard.extend(
            commands
                .iter()
                .filter(|command| command.is_available(config))
                .map(AppCommand::to_command),
        );
        guard.sort_by(|a, b| a.name.cmp(&b.name));
    }

    /// Tells whether the name belongs to a command of an experiment that is
    /// off. The user still needs `worktree` then, for a worktree that is
    /// active, unless a custom command has this name.
    fn is_switched_off(&self, name: &str) -> bool {
        if name == "worktree" && self.find(name).is_none() {
            return false;
        }
        AppCommand::iter().any(|command| command.experiment().is_some() && command.name() == name)
            && !self
                .commands
                .lock()
                .unwrap()
                .iter()
                .any(|command| command.name == name && !command.is_custom())
    }

    /// Sanitizes agent ID to create a valid command name
    /// Replaces spaces and special characters with hyphens
    fn sanitize_agent_id(agent_id: &str) -> String {
        agent_id
            .to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<&str>>()
            .join("-")
    }

    /// Checks if a command name conflicts with built-in commands
    fn is_reserved_command(name: &str) -> bool {
        matches!(
            name,
            "agent"
                | "wissetty"
                | "forge"
                | "act"
                | "muse"
                | "sage"
                | "ask"
                | "help"
                | "compact"
                | "conversation-compact"
                | "new"
                | "conversation-new"
                | "info"
                | "usage"
                | "exit"
                | "update"
                | "dump"
                | "conversation-dump"
                | "delete"
                | "conversation-delete"
                | "model"
                | "tools"
                | "provider"
                | "login"
                | "logout"
                | "retry"
                | "conversations"
                | "conversation-tree"
                | "ct"
                | "list"
                | "commit"
                | "rename"
                | "rn"
                | "config"
                | "env"
                | "config-model"
                | "cm"
                | "config-reload"
                | "cr"
                | "model-reset"
                | "mr"
                | "reasoning-effort"
                | "re"
                | "config-reasoning-effort"
                | "cre"
                | "config-commit-model"
                | "ccm"
                | "config-suggest-model"
                | "csm"
                | "config-edit"
                | "ce"
                | "skill"
                | "hooks"
                | "hooks-edit"
                | "experiments"
                | "restricted"
                | "edit"
                | "ed"
                | "commit-preview"
                | "suggest"
                | "s"
                | "clone"
                | "conversation-clone"
                | "conversation-rename"
                | "copy"
        )
    }

    /// Registers workflow commands from the API.
    pub fn register_all(&self, commands: Vec<forge_domain::Command>) {
        let mut guard = self.commands.lock().unwrap();

        // Remove existing workflow commands (those with ⚙ prefix in
        // description)
        guard.retain(|cmd| !cmd.is_custom());

        // Add new workflow commands
        let new_commands = commands.into_iter().map(|cmd| {
            let name = cmd.name.clone();
            let description = format!("{CUSTOM_COMMAND_MARKER}{}", cmd.description);
            let value = cmd.prompt.clone();

            ForgeCommand { name, description, value, ..Default::default() }
        });

        guard.extend(new_commands);

        // Sort commands for consistent completion behavior
        guard.sort_by(|a, b| a.name.cmp(&b.name));
    }

    /// Registers agent commands to the manager.
    /// Returns information about the registration process.
    pub fn register_agent_commands(
        &self,
        agents: Vec<AgentInfo>,
    ) -> AgentCommandRegistrationResult {
        let mut guard = self.commands.lock().unwrap();
        let mut result =
            AgentCommandRegistrationResult { registered_count: 0, skipped_conflicts: Vec::new() };

        // Remove existing agent commands (commands starting with "agent-")
        guard.retain(|cmd| !cmd.name.starts_with("agent-"));

        // Add new agent commands
        for agent in agents {
            let agent_id_str = agent.id.as_str();
            let sanitized_id = Self::sanitize_agent_id(agent_id_str);
            let command_name = format!("agent-{sanitized_id}");

            // Skip if it would conflict with reserved commands
            if Self::is_reserved_command(&command_name) {
                result.skipped_conflicts.push(command_name);
                continue;
            }

            let default_title = agent_id_str.to_string();
            let title = agent.title.as_ref().unwrap_or(&default_title);
            let description = format!("🤖 Switch to {title} agent");

            guard.push(ForgeCommand {
                name: command_name,
                description,
                value: Some(agent_id_str.to_string()),
                ..Default::default()
            });

            result.registered_count += 1;
        }

        // Sort commands for consistent completion behavior
        guard.sort_by(|a, b| a.name.cmp(&b.name));

        result
    }

    /// Finds a command by name, or by alias if no command has that name.
    fn find(&self, command: &str) -> Option<ForgeCommand> {
        let commands = self.commands.lock().unwrap();
        commands
            .iter()
            .find(|c| c.name == command)
            .or_else(|| {
                commands
                    .iter()
                    .find(|c| c.aliases.iter().any(|alias| alias == command))
            })
            .cloned()
    }

    /// Lists all registered commands.
    pub fn list(&self) -> Vec<ForgeCommand> {
        self.commands.lock().unwrap().clone()
    }

    /// Extracts the command value from the input parts
    ///
    /// # Arguments
    /// * `command` - The command for which to extract the value
    /// * `parts` - The parts of the command input after the command name
    ///
    /// # Returns
    /// * `Option<String>` - The extracted value, if any
    fn extract_command_value(&self, command: &ForgeCommand, parts: &[&str]) -> Option<String> {
        // Unit tests implemented in the test module below

        // Try to get value provided in the command
        let value_provided = if !parts.is_empty() {
            Some(parts.join(" "))
        } else {
            None
        };

        // Try to get default value from command definition
        let value_default = self
            .commands
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.name == command.name)
            .and_then(|cmd| cmd.value.clone());

        // Use provided value if non-empty, otherwise use default
        match value_provided {
            Some(value) if !value.trim().is_empty() => Some(value),
            _ => value_default,
        }
    }

    pub fn parse(&self, input: &str) -> anyhow::Result<AppCommand> {
        // Shell commands (start with !) bypass Clap entirely.
        if input.trim().starts_with('!') {
            return Ok(AppCommand::Shell(
                input
                    .strip_prefix('!')
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            ));
        }

        let trimmed = input.trim();
        let mut tokens = trimmed.split_ascii_whitespace();
        let first = tokens.next().unwrap_or("");

        // Non-command input — pass straight through as a message.
        let is_command = first.starts_with('/') || first.starts_with(':');
        if !is_command {
            return Ok(AppCommand::Message(input.to_string()));
        }

        // Strip the sentinel character so Clap only sees the bare command name.
        let bare = first
            .strip_prefix('/')
            .or_else(|| first.strip_prefix(':'))
            .unwrap_or(first);
        let command_prefix = first
            .chars()
            .next()
            .filter(|c| *c == '/' || *c == ':')
            .unwrap_or(':');
        let rest: Vec<&str> = tokens.collect();

        // Build argv: [bare_command, arg1, arg2, …]
        let argv: Vec<&str> = std::iter::once(bare).chain(rest.iter().copied()).collect();
        let parameters: Vec<String> = rest.iter().map(|s| s.to_string()).collect();

        let parsed = if self.is_switched_off(bare) {
            Err(clap::Error::new(ErrorKind::InvalidSubcommand))
        } else {
            ClapCmd::try_parse_from(&argv)
        };

        match parsed {
            Ok(mut cmd) => {
                // Post-process variants that need Vec<String> → concrete type
                // fixup
                match &mut cmd.sub {
                    AppCommand::Commit { args, preview, max_diff_size } => {
                        *preview = args.first().is_some_and(|p| p == "preview");
                        *max_diff_size = args.iter().find_map(|p| p.parse::<usize>().ok());
                    }
                    AppCommand::Dump { html, format } => {
                        *html |= format.take().is_some();
                    }
                    _ => {}
                }
                Ok(cmd.sub)
            }
            Err(clap_err) => {
                // Clap failed — check whether this is an agent command or a
                // registered custom workflow command before surfacing the
                // error.
                let command_name = bare;

                // Check if it's an agent command pattern (agent-*)
                if let Some(agent_name) = command_name.strip_prefix("agent-") {
                    // `AgentId` maps the former name of the default agent
                    let agent_command = format!("agent-{}", AgentId::new(agent_name));
                    if let Some(found_command) = self.find(&agent_command)
                        && let Some(agent_id) = &found_command.value
                    {
                        return Ok(AppCommand::AgentSwitch(agent_id.clone()));
                    }
                    return Err(anyhow::anyhow!(
                        "/{command_name} is not a valid agent command"
                    ));
                }

                // Handle custom workflow commands. A wrong value must not
                // start one that is named like the switch of a safeguard.
                if command_name != "restricted"
                    && let Some(command) = self.find(command_name)
                {
                    if command.is_custom() {
                        let text = trimmed.strip_prefix(first).unwrap_or_default();
                        let prompt = command.value.unwrap_or_default();
                        return Ok(AppCommand::Custom(UserCommand::from_prompt(
                            command.name,
                            prompt,
                            text,
                        )));
                    }

                    let rest_parts: Vec<&str> = rest.to_vec();
                    let template = Template::new(
                        self.extract_command_value(&command, &rest_parts)
                            .unwrap_or_default(),
                    );
                    return Ok(AppCommand::Custom(UserCommand::new(
                        command.name.clone(),
                        template,
                        parameters,
                    )));
                }

                // Surface user-friendly errors for unknown commands.
                if clap_err.kind() == ErrorKind::InvalidSubcommand {
                    return Err(anyhow::anyhow!(
                        "Unknown command '{command_prefix}{command_name}'. Run '{command_prefix}help' to list available commands."
                    ));
                }

                // Surface a clean error from Clap (strips ANSI + internal
                // parser name).
                let rendered = clap_err.render().to_string();
                let cleaned = rendered.replace("forge_cmd", "wissetty");
                Err(anyhow::anyhow!("{}", cleaned.trim()))
            }
        }
    }
}

/// Represents user input types in the chat application.
///
/// This enum encapsulates all forms of input including:
/// - System commands (starting with '/')
/// - Regular chat messages
/// - File content
#[derive(Debug, Clone, PartialEq, Eq, EnumProperty, EnumIter, Subcommand)]
pub enum AppCommand {
    /// Display the effective resolved configuration.
    /// This can be triggered with the '/config' command (aliases: env, e).
    #[strum(props(usage = "Display effective resolved configuration"))]
    #[command(visible_aliases = ["env", "e"])]
    Config,

    /// Set the global model via interactive selection.
    /// This can be triggered with the '/config-model' command (alias: cm).
    #[strum(props(usage = "Set the global model"))]
    #[command(name = "config-model", visible_alias = "cm")]
    ConfigModel,

    /// Reset session overrides to global config.
    /// This can be triggered with the '/config-reload' command (aliases: cr,
    /// model-reset, mr).
    #[strum(props(usage = "Reset session overrides to global config"))]
    #[command(name = "config-reload", visible_aliases = ["cr", "model-reset", "mr"])]
    ConfigReload,

    /// Set the reasoning effort level.
    /// This can be triggered with the '/reasoning-effort' command (alias: re).
    #[strum(props(usage = "Set reasoning effort for current session"))]
    #[command(name = "reasoning-effort", visible_alias = "re")]
    ReasoningEffort,

    /// Set the reasoning effort level in global config.
    /// This can be triggered with the '/config-reasoning-effort' command
    /// (alias: cre).
    #[strum(props(usage = "Set reasoning effort in global config"))]
    #[command(name = "config-reasoning-effort", visible_alias = "cre")]
    ConfigReasoningEffort,

    /// Set the model used for commit message generation.
    /// This can be triggered with the '/config-commit-model' command (alias:
    /// ccm).
    #[strum(props(usage = "Set the model used for commit message generation"))]
    #[command(name = "config-commit-model", visible_alias = "ccm")]
    ConfigCommitModel,

    /// Set the model used for command suggestion generation.
    /// This can be triggered with the '/config-suggest-model' command (alias:
    /// csm).
    #[strum(props(usage = "Set the model used for suggest generation"))]
    #[command(name = "config-suggest-model", visible_alias = "csm")]
    ConfigSuggestModel,

    /// Open the global config file in an editor.
    /// This can be triggered with the '/config-edit' command (alias: ce).
    #[strum(props(usage = "Open global config file in an editor"))]
    #[command(name = "config-edit", visible_alias = "ce")]
    ConfigEdit,

    /// List all available skills.
    /// This can be triggered with the '/skill' command.
    #[strum(props(usage = "List all available skills"))]
    Skill,

    /// List the hooks of the user and the project.
    /// This can be triggered with the '/hooks' command.
    #[strum(props(usage = "List hooks and whether they run"))]
    Hooks,

    /// Open a file with hooks in an editor.
    /// This can be triggered with the '/hooks-edit' command.
    #[strum(props(usage = "Open the hooks file in an editor"))]
    #[command(name = "hooks-edit")]
    HooksEdit,

    /// List the permission rules of restricted mode.
    /// This can be triggered with the '/permissions' command.
    #[strum(props(usage = "List the permission rules of restricted mode"))]
    Permissions,

    /// Open the file with the permission rules in an editor.
    /// This can be triggered with the '/permissions-edit' command.
    #[strum(props(usage = "Open the permission rules in an editor"))]
    #[command(name = "permissions-edit")]
    PermissionsEdit,

    /// Choose a permission rule and remove it.
    /// This can be triggered with the '/permissions-remove' command.
    #[strum(props(usage = "Choose a permission rule and remove it"))]
    #[command(name = "permissions-remove")]
    PermissionsRemove,

    /// List the MCP servers with their tools and errors.
    /// This can be triggered with the '/mcp' command.
    #[strum(props(usage = "List MCP servers, their tools and errors"))]
    Mcp,

    /// Show the settings of an MCP server and its complete error.
    /// This can be triggered with the '/mcp-show' command.
    #[strum(props(
        usage = "Show the settings and the error of an MCP server. Format: :mcp-show [name]"
    ))]
    #[command(name = "mcp-show")]
    McpShow {
        /// Name of the server (optional — opens a list if absent)
        #[arg(trailing_var_arg = true, num_args = 0..)]
        name: Vec<String>,
    },

    /// Sign in to a remote MCP server with OAuth.
    /// This can be triggered with the '/mcp-login' command.
    #[strum(props(usage = "Sign in to an MCP server with OAuth. Format: :mcp-login [name]"))]
    #[command(name = "mcp-login")]
    McpLogin {
        /// Name of the server (optional — opens a list if absent)
        #[arg(trailing_var_arg = true, num_args = 0..)]
        name: Vec<String>,
    },

    /// Remove the stored OAuth credentials of a remote MCP server.
    /// This can be triggered with the '/mcp-logout' command.
    #[strum(props(
        usage = "Remove the OAuth credentials of an MCP server. Format: :mcp-logout [name]"
    ))]
    #[command(name = "mcp-logout")]
    McpLogout {
        /// Name of the server (optional — opens a list if absent)
        #[arg(trailing_var_arg = true, num_args = 0..)]
        name: Vec<String>,
    },

    /// Read the MCP servers and their tools again.
    /// This can be triggered with the '/mcp-reload' command.
    #[strum(props(usage = "Read the MCP servers and tools again"))]
    #[command(name = "mcp-reload")]
    McpReload,

    /// Open a file with MCP servers in an editor.
    /// This can be triggered with the '/mcp-edit' command.
    #[strum(props(usage = "Open the .mcp.json of the project or the user in an editor"))]
    #[command(name = "mcp-edit")]
    McpEdit,

    /// Turn the MCP servers of the user on or off.
    /// This can be triggered with the '/mcp-toggle' command.
    #[strum(props(usage = "Turn your MCP servers on or off"))]
    #[command(name = "mcp-toggle")]
    McpToggle,

    /// Show the worktree in which the agent works, leave it or remove it.
    /// This can be triggered with the '/worktree' command.
    #[strum(props(
        usage = "Show, leave or remove the worktree of the agent. Format: :worktree [leave|remove]"
    ))]
    Worktree {
        /// What to do (optional — shows the worktrees if absent)
        action: Option<WorktreeCommand>,
    },

    /// Show the experimental features and turn them on or off.
    /// This can be triggered with the '/experiments' command.
    #[strum(props(usage = "Turn experimental features on or off"))]
    Experiments,

    /// Turn restricted mode on or off, for this session and the next ones.
    /// This can be triggered with the '/restricted' command.
    #[strum(props(
        usage = "Turn restricted mode on or off, in which the agent asks first. Format: :restricted [on|off]"
    ))]
    Restricted {
        /// The new state (optional — toggles if absent)
        state: Option<Switch>,
    },

    /// Open an external editor to write a prompt.
    /// This can be triggered with the '/edit' command (alias: ed).
    #[strum(props(usage = "Open external editor to write a prompt"))]
    #[command(visible_alias = "ed")]
    Edit {
        /// Initial content for the editor (optional)
        #[arg(trailing_var_arg = true, num_args = 0..)]
        content: Vec<String>,
    },

    /// Preview the AI-generated commit message without committing.
    /// This can be triggered with the '/commit-preview' command.
    #[strum(props(usage = "Preview AI-generated commit message"))]
    #[command(name = "commit-preview")]
    CommitPreview,

    /// Generate a shell command from a natural language description.
    /// This can be triggered with the '/suggest' command (alias: s).
    #[strum(props(usage = "Generate shell command from natural language"))]
    #[command(visible_alias = "s")]
    Suggest {
        /// Natural language description of the shell command
        #[arg(trailing_var_arg = true, num_args = 0.., allow_hyphen_values = true)]
        description: Vec<String>,
    },

    /// Clone the current or a selected conversation.
    /// This can be triggered with the '/conversation-clone' command (alias:
    /// clone).
    #[strum(props(usage = "Clone current or selected conversation"))]
    #[command(name = "conversation-clone", visible_alias = "clone")]
    Clone {
        /// Conversation ID to clone (optional — prompts interactively if
        /// absent)
        id: Option<String>,
    },

    /// Rename the current, a given or a selected conversation.
    /// This can be triggered with the '/conversation-rename' command (aliases:
    /// rename, rn).
    #[strum(props(
        usage = "Rename the current conversation, or another one. Format: :conversation-rename [[id] name]"
    ))]
    #[command(name = "conversation-rename", visible_aliases = ["rename", "rn"])]
    ConversationRename {
        /// New name, after the ID of the conversation if it is not the current
        /// one (optional — prompts interactively if absent)
        #[arg(trailing_var_arg = true, num_args = 0..)]
        name: Vec<String>,
    },

    /// Copy the last AI response to the clipboard.
    /// This can be triggered with the '/copy' command.
    #[strum(props(usage = "Copy last AI response to clipboard"))]
    Copy,

    /// Compact the conversation context. This can be triggered with the
    /// '/conversation-compact' command (alias: compact).
    #[strum(props(usage = "Compact the conversation context"))]
    #[command(name = "conversation-compact", visible_alias = "compact")]
    Compact,

    /// Start a new conversation while preserving history.
    /// This can be triggered with the '/conversation-new' command (aliases:
    /// new, n).
    #[strum(props(usage = "Start a new conversation"))]
    #[command(name = "conversation-new", visible_aliases = ["new", "n"])]
    New,

    /// A regular text message from the user to be processed by the chat system.
    /// Any input that doesn't start with '/' is treated as a message.
    #[strum(props(usage = "Send a regular message"))]
    #[command(skip)]
    Message(String),

    /// Display system environment information.
    /// This can be triggered with the '/info' command (alias: i).
    #[strum(props(usage = "Display system information"))]
    #[command(visible_alias = "i")]
    Info,

    /// Display usage information (tokens & requests).
    #[strum(props(usage = "Shows usage information (tokens & requests)"))]
    Usage,

    /// Exit the application without any further action.
    #[strum(props(usage = "Exit the application"))]
    Exit,

    /// Shows how to update Wissetty
    #[strum(props(usage = "Show how to update Wissetty (it never updates itself)"))]
    Update,

    /// Switch to "wissetty" agent.
    /// This can be triggered with the '/wissetty' command (aliases: forge, its
    /// name before the rename, and act).
    #[strum(props(usage = "Enable implementation mode with code changes"))]
    #[command(name = "wissetty", visible_aliases = ["forge", "act"])]
    Wissetty,

    /// Switch to "muse" agent.
    /// This can be triggered with the '/muse' command (alias: plan).
    #[strum(props(usage = "Enable planning mode without code changes"))]
    #[command(name = "muse", visible_alias = "plan")]
    Muse,

    /// Switch to "sage" agent.
    /// This can be triggered with the '/sage' command (alias: ask).
    #[strum(props(
        usage = "Enable research mode for systematic codebase exploration and analysis"
    ))]
    #[command(visible_alias = "ask")]
    Sage,

    /// List all commands.
    /// This can be triggered with the '/help' command.
    #[strum(props(usage = "List all commands with their short aliases"))]
    #[command(name = "help")]
    Help,

    /// Dumps the current conversation into a json file or html file.
    /// This can be triggered with the '/conversation-dump' command (aliases:
    /// dump, d).
    #[strum(props(usage = "Save conversation as JSON, or as HTML with html"))]
    #[command(name = "conversation-dump", visible_aliases = ["dump", "d"])]
    Dump {
        /// Output as HTML instead of JSON
        #[arg(long)]
        html: bool,
        /// The same without hyphens (parse() moves it to `html`)
        #[arg(value_parser = ["html"])]
        format: Option<String>,
    },

    /// Switch or select the active model
    /// This can be triggered with the '/model' command.
    #[strum(props(usage = "Switch to a different model"))]
    #[command(visible_alias = "m")]
    Model,

    /// List all available tools with their descriptions and schema
    /// This can be triggered with the '/tools' command.
    #[strum(props(usage = "List all available tools with their descriptions and schema"))]
    #[command(visible_alias = "t")]
    Tools,

    /// Handles custom command defined in workflow file.
    #[command(skip)]
    Custom(UserCommand),

    /// Executes a native shell command.
    /// This can be triggered with commands starting with '!' character.
    #[strum(props(usage = "Execute a native shell command"))]
    #[command(skip)]
    Shell(String),

    /// Allows user to switch the operating agent.
    #[strum(props(usage = "Switch to an agent interactively"))]
    #[command(visible_alias = "a")]
    Agent,

    /// Allows you to configure provider
    #[strum(props(usage = "Allows you to configure provider"))]
    #[command(name = "login", visible_aliases = ["provider", "provider-login"])]
    Login,

    /// Logs out from the configured provider
    #[strum(props(usage = "Logout from configured provider"))]
    Logout,

    /// Retry without modifying model context
    #[strum(props(usage = "Retry the last command"))]
    #[command(visible_alias = "r")]
    Retry,

    /// List all conversations for the active workspace
    #[strum(props(usage = "List all conversations for the active workspace"))]
    #[command(name = "conversation", visible_alias = "c", alias = "conversations")]
    Conversations {
        /// Conversation ID to switch to directly (optional — shows interactive
        /// picker if absent)
        id: Option<String>,
    },

    /// Show nested conversations spawned by the current conversation
    #[strum(props(usage = "Show nested conversations spawned by the current conversation"))]
    #[command(name = "conversation-tree", visible_alias = "ct")]
    ConversationTree,

    /// Delete a conversation permanently, after a confirmation.
    /// This can be triggered with the '/conversation-delete' command (alias:
    /// delete).
    #[strum(props(usage = "Delete a conversation permanently"))]
    #[command(name = "conversation-delete", visible_alias = "delete")]
    Delete {
        /// Conversation ID to delete (optional — shows interactive picker if
        /// absent)
        id: Option<String>,
    },

    /// Switch directly to a specific agent by ID
    #[strum(props(usage = "Switch directly to a specific agent"))]
    #[command(skip)]
    AgentSwitch(String),

    /// Generate and optionally commit changes with AI-generated message
    ///
    /// Examples:
    /// - `:commit` - Generate message and commit
    /// - `:commit 5000` - Commit with max diff of 5000 bytes
    /// - `:commit preview` - Same as `:commit-preview`
    #[strum(props(
        usage = "Generate AI commit message and commit changes. Format: :commit <max-diff|preview>"
    ))]
    Commit {
        /// Optional arguments (numeric value sets max diff size in bytes,
        /// `preview` shows the message without committing)
        #[arg(trailing_var_arg = true, num_args = 0..)]
        args: Vec<String>,
        /// Whether to only preview the message (set by parse() from args)
        #[clap(skip)]
        preview: bool,
        /// Parsed max diff size (set by parse() from args)
        #[clap(skip)]
        max_diff_size: Option<usize>,
    },
}

/// The conversation that a rename applies to, and its new name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameTarget {
    /// The user selects the conversation and types the name.
    Selected,
    /// The current conversation gets this name.
    Current(String),
    /// The conversation with this ID gets this name.
    Given(ConversationId, String),
}

impl RenameTarget {
    /// Reads the words after the rename command. The first word is an ID only
    /// if it is a UUID with hyphens; otherwise it belongs to the name.
    ///
    /// # Arguments
    /// * `words` - The words after the name of the command
    ///
    /// # Errors
    /// Returns the usage if an ID comes without a name.
    pub fn parse(words: &[String]) -> anyhow::Result<Self> {
        let Some((first, rest)) = words.split_first() else {
            return Ok(Self::Selected);
        };
        // `ConversationId` also reads 32 digits without hyphens, which may be
        // a hash in a name
        match ConversationId::parse(first) {
            Ok(_) if first.len() == 36 && rest.is_empty() => Err(anyhow::anyhow!(
                "Usage: :conversation-rename [[<id>] <name>]. Please provide a name for the conversation."
            )),
            Ok(id) if first.len() == 36 => Ok(Self::Given(id, rest.join(" "))),
            _ => Ok(Self::Current(words.join(" "))),
        }
    }
}

impl AppCommand {
    pub fn name(&self) -> &str {
        match self {
            AppCommand::Compact => "conversation-compact",
            AppCommand::New => "conversation-new",
            AppCommand::Message(_) => "message",
            AppCommand::Update => "update",
            AppCommand::Info => "info",
            AppCommand::Usage => "usage",
            AppCommand::Exit => "exit",
            AppCommand::Wissetty => "wissetty",
            AppCommand::Muse => "muse",
            AppCommand::Sage => "sage",
            AppCommand::Help => "help",
            AppCommand::Commit { .. } => "commit",
            AppCommand::Dump { .. } => "conversation-dump",
            AppCommand::Model => "model",
            AppCommand::Tools => "tools",
            AppCommand::Custom(event) => &event.name,
            AppCommand::Shell(_) => "!shell",
            AppCommand::Agent => "agent",
            AppCommand::Login => "login",
            AppCommand::Logout => "logout",
            AppCommand::Retry => "retry",
            AppCommand::Conversations { .. } => "conversation",
            AppCommand::ConversationTree => "conversation-tree",
            AppCommand::Delete { .. } => "conversation-delete",
            AppCommand::AgentSwitch(agent_id) => agent_id,
            AppCommand::Config => "config",
            AppCommand::ConfigModel => "config-model",
            AppCommand::ConfigReload => "config-reload",
            AppCommand::ReasoningEffort => "reasoning-effort",
            AppCommand::ConfigReasoningEffort => "config-reasoning-effort",
            AppCommand::ConfigCommitModel => "config-commit-model",
            AppCommand::ConfigSuggestModel => "config-suggest-model",
            AppCommand::ConfigEdit => "config-edit",
            AppCommand::Skill => "skill",
            AppCommand::Hooks => "hooks",
            AppCommand::HooksEdit => "hooks-edit",
            AppCommand::Permissions => "permissions",
            AppCommand::PermissionsEdit => "permissions-edit",
            AppCommand::PermissionsRemove => "permissions-remove",
            AppCommand::Mcp => "mcp",
            AppCommand::McpShow { .. } => "mcp-show",
            AppCommand::McpLogin { .. } => "mcp-login",
            AppCommand::McpLogout { .. } => "mcp-logout",
            AppCommand::McpReload => "mcp-reload",
            AppCommand::McpEdit => "mcp-edit",
            AppCommand::McpToggle => "mcp-toggle",
            AppCommand::Worktree { .. } => "worktree",
            AppCommand::Experiments => "experiments",
            AppCommand::Restricted { .. } => "restricted",
            AppCommand::Edit { .. } => "edit",
            AppCommand::CommitPreview => "commit-preview",
            AppCommand::Suggest { .. } => "suggest",
            AppCommand::Clone { .. } => "conversation-clone",
            AppCommand::ConversationRename { .. } => "conversation-rename",
            AppCommand::Copy => "copy",
        }
    }

    /// Returns the usage description for the command.
    pub fn usage(&self) -> &str {
        self.get_str("usage").unwrap()
    }

    /// Returns the command as the lists show it, with its visible aliases.
    pub fn to_command(&self) -> ForgeCommand {
        let aliases = PARSER
            .find_subcommand(self.name())
            .map(|command| command.get_visible_aliases().map(String::from).collect())
            .unwrap_or_default();

        ForgeCommand {
            name: self.name().to_string(),
            aliases,
            description: self.usage().to_string(),
            value: None,
        }
    }

    /// Returns the experiment that the command belongs to.
    pub fn experiment(&self) -> Option<Experiment> {
        match self {
            AppCommand::Mcp
            | AppCommand::McpShow { .. }
            | AppCommand::McpLogin { .. }
            | AppCommand::McpLogout { .. }
            | AppCommand::McpReload
            | AppCommand::McpEdit
            | AppCommand::McpToggle => Some(Experiment::McpCommands),
            AppCommand::Worktree { .. } => Some(Experiment::AgentWorktree),
            _ => None,
        }
    }

    /// Tells whether the command exists with this configuration. A command of
    /// an experiment exists only while the experiment is on.
    ///
    /// # Arguments
    ///
    /// * `config` - The configuration in effect
    pub fn is_available(&self, config: &ForgeConfig) -> bool {
        self.experiment()
            .is_none_or(|experiment| config.is_experiment_on(experiment))
    }

    /// Returns true for commands that the dispatchers of the shell plugins
    /// know.
    pub fn is_shell_command(&self) -> bool {
        !self.is_internal()
            && !matches!(
                self,
                AppCommand::Usage
                    | AppCommand::Exit
                    | AppCommand::Update
                    | AppCommand::Restricted { .. }
            )
    }

    /// Returns true for internal/meta variants that should not appear in the
    /// public `wissetty list commands` output or the REPL help listing.
    pub fn is_internal(&self) -> bool {
        matches!(
            self,
            AppCommand::Message(_)
                | AppCommand::Custom(_)
                | AppCommand::Shell(_)
                | AppCommand::AgentSwitch(_)
        )
    }

    /// Returns true for variants that are pure agent-switch shorthands whose
    /// canonical name matches a built-in agent (wissetty, muse, sage).  These
    /// commands are already emitted as AGENT rows by the agent-info loop in
    /// `on_show_commands`, so they must be excluded from the COMMAND loop to
    /// avoid duplicate entries in `list commands --porcelain`.
    pub fn is_agent_switch(&self) -> bool {
        matches!(
            self,
            AppCommand::Wissetty | AppCommand::Muse | AppCommand::Sage
        )
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Display;

    use colored::Colorize;
    use console::strip_ansi_codes;
    use forge_api::{
        AnyProvider, InputModality, Model, ModelId, ModelSource, ProviderId, ProviderResponse,
    };
    use forge_domain::Provider;
    use pretty_assertions::assert_eq;
    use url::Url;

    use super::*;
    use crate::display_constants::markers;

    /// Test-only wrapper for displaying models in selection menus
    #[derive(Clone)]
    struct CliModel(Model);

    impl Display for CliModel {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.0.id)?;

            let mut info_parts = Vec::new();

            if let Some(limit) = self.0.context_length {
                if limit >= 1_000_000 {
                    info_parts.push(format!("{}M", limit / 1_000_000));
                } else if limit >= 1000 {
                    info_parts.push(format!("{}k", limit / 1000));
                } else {
                    info_parts.push(format!("{limit}"));
                }
            }

            if self.0.tools_supported == Some(true) {
                info_parts.push("🛠️".to_string());
            }

            if !info_parts.is_empty() {
                let info = format!("[ {} ]", info_parts.join(" "));
                write!(f, " {}", info.dimmed())?;
            }

            Ok(())
        }
    }

    /// Test-only wrapper for displaying providers in selection menus
    #[derive(Clone)]
    struct CliProvider(AnyProvider);

    impl Display for CliProvider {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let name_width = ProviderId::built_in_providers()
                .iter()
                .map(|id| id.to_string().len())
                .max()
                .unwrap_or(10);

            let name = self.0.id().to_string();

            match &self.0 {
                AnyProvider::Url(provider) => {
                    write!(f, "{} {:<width$}", "✓".green(), name, width = name_width)?;
                    if let Some(domain) = provider.url.domain() {
                        write!(f, " [{domain}]")?;
                    } else {
                        write!(f, " {}", markers::EMPTY)?;
                    }
                }
                AnyProvider::Template(_) => {
                    write!(f, "  {name:<name_width$} {}", markers::EMPTY)?;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn test_parse_all_names_of_a_command() {
        let fixture = ForgeCommandManager::default();

        let actual = [
            "/conversation-new",
            "/new",
            "/n",
            "/conversation-clone",
            "/clone",
            "/conversation-compact",
            "/compact",
            "/sage",
            "/ask",
            "/i",
            "/d",
            "/muse",
            "/plan",
            "/login",
            "/provider",
            "/provider-login",
            "/cr",
            "/model-reset",
            "/mr",
            "/c",
            "/conversations",
        ]
        .map(|name| fixture.parse(name).unwrap());

        let expected = [
            AppCommand::New,
            AppCommand::New,
            AppCommand::New,
            AppCommand::Clone { id: None },
            AppCommand::Clone { id: None },
            AppCommand::Compact,
            AppCommand::Compact,
            AppCommand::Sage,
            AppCommand::Sage,
            AppCommand::Info,
            AppCommand::Dump { html: false, format: None },
            AppCommand::Muse,
            AppCommand::Muse,
            AppCommand::Login,
            AppCommand::Login,
            AppCommand::Login,
            AppCommand::ConfigReload,
            AppCommand::ConfigReload,
            AppCommand::ConfigReload,
            AppCommand::Conversations { id: None },
            AppCommand::Conversations { id: None },
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_command_shows_visible_aliases() {
        let actual = [
            AppCommand::Config,
            AppCommand::ConfigReload,
            AppCommand::Copy,
            AppCommand::New,
        ]
        .map(|command| command.to_command());

        let expected = [
            ForgeCommand::default()
                .name("config")
                .aliases(["env", "e"].map(String::from))
                .description("Display effective resolved configuration"),
            ForgeCommand::default()
                .name("config-reload")
                .aliases(["cr", "model-reset", "mr"].map(String::from))
                .description("Reset session overrides to global config"),
            ForgeCommand::default()
                .name("copy")
                .description("Copy last AI response to clipboard"),
            ForgeCommand::default()
                .name("conversation-new")
                .aliases(["new", "n"].map(String::from))
                .description("Start a new conversation"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_searchable_description() {
        let fixture = [AppCommand::Config, AppCommand::Copy];

        let actual = fixture.map(|command| command.to_command().searchable_description());

        let expected = [
            "Display effective resolved configuration [alias: env, e]",
            "Copy last AI response to clipboard",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_commands_only_of_the_interactive_mode() {
        let names = |commands: Vec<ForgeCommand>| {
            commands
                .into_iter()
                .map(|command| command.name)
                .collect::<Vec<_>>()
        };
        let fixture = names(ForgeCommandManager::default().list());
        let shell = names(ForgeCommandManager::for_shell().list());

        let actual = fixture
            .iter()
            .filter(|name| !shell.contains(name))
            .collect::<Vec<_>>();

        let expected = vec!["restricted", "usage", "exit", "update"];
        assert_eq!(actual, expected);
        assert!(shell.iter().any(|name| name == "conversation-rename"));
    }

    #[test]
    fn test_extract_command_value_with_provided_value() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();
        let command = ForgeCommand {
            name: String::from("/test"),
            description: String::from("Test command"),
            value: None,
            ..Default::default()
        };
        let parts = vec!["arg1", "arg2"];

        // Execute
        let result = cmd_manager.extract_command_value(&command, &parts);

        // Verify
        assert_eq!(result, Some(String::from("arg1 arg2")));
    }

    #[test]
    fn test_extract_command_value_with_empty_parts_default_value() {
        // Setup
        let cmd_manager = ForgeCommandManager {
            commands: Arc::new(Mutex::new(vec![ForgeCommand {
                name: String::from("/test"),
                description: String::from("Test command"),
                value: Some(String::from("default_value")),
                ..Default::default()
            }])),
        };
        let command = ForgeCommand {
            name: String::from("/test"),
            description: String::from("Test command"),
            value: None,
            ..Default::default()
        };
        let parts: Vec<&str> = vec![];

        // Execute
        let result = cmd_manager.extract_command_value(&command, &parts);

        // Verify
        assert_eq!(result, Some(String::from("default_value")));
    }

    #[test]
    fn test_extract_command_value_with_empty_string_parts() {
        // Setup
        let cmd_manager = ForgeCommandManager {
            commands: Arc::new(Mutex::new(vec![ForgeCommand {
                name: String::from("/test"),
                description: String::from("Test command"),
                value: Some(String::from("default_value")),
                ..Default::default()
            }])),
        };
        let command = ForgeCommand {
            name: String::from("/test"),
            description: String::from("Test command"),
            value: None,
            ..Default::default()
        };
        let parts = vec![""];

        // Execute
        let result = cmd_manager.extract_command_value(&command, &parts);

        // Verify - should use default as the provided value is empty
        assert_eq!(result, Some(String::from("default_value")));
    }

    #[test]
    fn test_extract_command_value_with_whitespace_parts() {
        // Setup
        let cmd_manager = ForgeCommandManager {
            commands: Arc::new(Mutex::new(vec![ForgeCommand {
                name: String::from("/test"),
                description: String::from("Test command"),
                value: Some(String::from("default_value")),
                ..Default::default()
            }])),
        };
        let command = ForgeCommand {
            name: String::from("/test"),
            description: String::from("Test command"),
            value: None,
            ..Default::default()
        };
        let parts = vec!["  "];

        // Execute
        let result = cmd_manager.extract_command_value(&command, &parts);

        // Verify - should use default as the provided value is just whitespace
        assert_eq!(result, Some(String::from("default_value")));
    }

    #[test]
    fn test_extract_command_value_no_default_no_provided() {
        // Setup
        let cmd_manager = ForgeCommandManager {
            commands: Arc::new(Mutex::new(vec![ForgeCommand {
                name: String::from("/test"),
                description: String::from("Test command"),
                value: None,
                ..Default::default()
            }])),
        };
        let command = ForgeCommand {
            name: String::from("/test"),
            description: String::from("Test command"),
            value: None,
            ..Default::default()
        };
        let parts: Vec<&str> = vec![];

        // Execute
        let result = cmd_manager.extract_command_value(&command, &parts);

        // Verify - should be None as there's no default and no provided value
        assert_eq!(result, None);
    }

    #[test]
    fn test_extract_command_value_provided_overrides_default() {
        // Setup
        let cmd_manager = ForgeCommandManager {
            commands: Arc::new(Mutex::new(vec![ForgeCommand {
                name: String::from("/test"),
                description: String::from("Test command"),
                value: Some(String::from("default_value")),
                ..Default::default()
            }])),
        };
        let command = ForgeCommand {
            name: String::from("/test"),
            description: String::from("Test command"),
            value: None,
            ..Default::default()
        };
        let parts = vec!["provided_value"];

        // Execute
        let result = cmd_manager.extract_command_value(&command, &parts);

        // Verify - provided value should override default
        assert_eq!(result, Some(String::from("provided_value")));
    }

    /// Parses the input with one custom command named `check` and renders the
    /// result in the way in which it is sent to an agent.
    fn render_custom_command(prompt: Option<&str>, input: &str) -> anyhow::Result<String> {
        let manager = ForgeCommandManager::default();
        manager.register_all(vec![forge_domain::Command {
            name: "check".to_string(),
            description: "Check the code".to_string(),
            prompt: prompt.map(str::to_string),
        }]);

        match manager.parse(input)? {
            AppCommand::Custom(command) => forge_app::TemplateEngine::default().render_template(
                command.template,
                &serde_json::json!({"parameters": command.parameters.join(" ")}),
            ),
            other => anyhow::bail!("Expected a custom command, got {other:?}"),
        }
    }

    #[test]
    fn test_custom_command_adds_text_after_prompt() {
        let fixture = Some("Run the tests.\n");

        let actual = render_custom_command(fixture, "/check only the docs").unwrap();

        let expected = "Run the tests.\n\nonly the docs";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_without_text_sends_prompt() {
        let fixture = Some("Run the tests.\n");

        let actual = render_custom_command(fixture, "/check  ").unwrap();

        let expected = "Run the tests.\n";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_keeps_lines_and_spaces_of_text() {
        let fixture = Some("Run the tests.");

        let actual = render_custom_command(fixture, ":check\nfirst  line\n\n  second\n").unwrap();

        let expected = "Run the tests.\n\nfirst  line\n\n  second";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_places_text_where_prompt_uses_it() {
        let fixture = Some("Check {{#if parameters}}{{parameters}}{{else}}all{{/if}} now.");

        let actual = (
            render_custom_command(fixture, "/check the docs").unwrap(),
            render_custom_command(fixture, "/check").unwrap(),
        );

        let expected = (
            "Check the docs now.".to_string(),
            "Check all now.".to_string(),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_does_not_render_text() {
        let fixture = Some("Explain this.");

        let actual = render_custom_command(fixture, "/check {{#if x}} {{parameters}}").unwrap();

        let expected = "Explain this.\n\n{{#if x}} {{parameters}}";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_escaped_tag_is_not_a_use() {
        let fixture = Some(r"Explain \{{parameters}} to me.");

        let actual = render_custom_command(fixture, "/check briefly").unwrap();

        let expected = "Explain {{parameters}} to me.\n\nbriefly";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_tag_after_two_backslashes_is_a_use() {
        let fixture = Some(r"Open C:\\{{parameters}} now.");

        let actual = render_custom_command(fixture, "/check docs").unwrap();

        let expected = r"Open C:\docs now.";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_without_prompt_sends_text() {
        let actual = render_custom_command(None, "/check only the docs").unwrap();

        let expected = "only the docs";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_fixed_command_with_text_is_not_a_custom_command() {
        let fixture = ForgeCommandManager::default();

        let actual = fixture.parse("/help one  two").unwrap();

        let expected = AppCommand::Custom(UserCommand::new(
            "help",
            Template::new("one two"),
            vec!["one".to_string(), "two".to_string()],
        ));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_shell_command() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();

        // Execute
        let result = cmd_manager.parse("!ls -la").unwrap();

        // Verify
        match result {
            AppCommand::Shell(cmd) => assert_eq!(cmd, "ls -la"),
            _ => panic!("Expected Shell command, got {result:?}"),
        }
    }

    #[test]
    fn test_parse_shell_command_empty() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();

        // Execute
        let result = cmd_manager.parse("!").unwrap();

        // Verify
        match result {
            AppCommand::Shell(cmd) => assert_eq!(cmd, ""),
            _ => panic!("Expected Shell command, got {result:?}"),
        }
    }

    #[test]
    fn test_parse_shell_command_with_whitespace() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();

        // Execute
        let result = cmd_manager.parse("!   echo 'test'   ").unwrap();

        // Verify
        match result {
            AppCommand::Shell(cmd) => assert_eq!(cmd, "echo 'test'"),
            _ => panic!("Expected Shell command, got {result:?}"),
        }
    }

    #[test]
    fn test_shell_command_not_in_default_commands() {
        // Setup
        let manager = ForgeCommandManager::default();
        let commands = manager.list();

        // The shell command should not be included
        let contains_shell = commands.iter().any(|cmd| cmd.name == "!shell");
        assert!(
            !contains_shell,
            "Shell command should not be in default commands"
        );
    }
    #[test]
    fn test_parse_list_command() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();

        // Execute
        let result = cmd_manager.parse("/conversation").unwrap();

        // Verify
        match result {
            AppCommand::Conversations { .. } => {
                // Command parsed correctly
            }
            _ => panic!("Expected List command, got {result:?}"),
        }
    }

    #[test]
    fn test_parse_conversation_with_id() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();

        // Execute
        let actual = cmd_manager
            .parse("/conversation 550e8400-e29b-41d4-a716-446655440000")
            .unwrap();

        // Verify
        let expected = AppCommand::Conversations {
            id: Some("550e8400-e29b-41d4-a716-446655440000".to_string()),
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_list_command_in_default_commands() {
        // Setup
        let manager = ForgeCommandManager::default();
        let commands = manager.list();

        // The list command should be included
        let contains_list = commands.iter().any(|cmd| cmd.name == "conversation");
        assert!(
            contains_list,
            "Conversations command should be in default commands"
        );
    }

    #[test]
    fn test_sanitize_agent_id_basic() {
        // Test basic sanitization
        let fixture = "test-agent";
        let actual = ForgeCommandManager::sanitize_agent_id(fixture);
        let expected = "test-agent";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_sanitize_agent_id_with_spaces() {
        // Test space replacement
        let fixture = "test agent name";
        let actual = ForgeCommandManager::sanitize_agent_id(fixture);
        let expected = "test-agent-name";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_sanitize_agent_id_with_special_chars() {
        // Test special character replacement
        let fixture = "test@agent#name!";
        let actual = ForgeCommandManager::sanitize_agent_id(fixture);
        let expected = "test-agent-name";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_sanitize_agent_id_uppercase() {
        // Test uppercase conversion
        let fixture = "TestAgent";
        let actual = ForgeCommandManager::sanitize_agent_id(fixture);
        let expected = "testagent";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_is_reserved_command() {
        // Test reserved commands
        assert!(ForgeCommandManager::is_reserved_command("agent"));
        assert!(ForgeCommandManager::is_reserved_command("wissetty"));
        assert!(ForgeCommandManager::is_reserved_command("forge"));
        assert!(ForgeCommandManager::is_reserved_command("muse"));
        assert!(!ForgeCommandManager::is_reserved_command("agent-custom"));
        assert!(!ForgeCommandManager::is_reserved_command("custom"));
    }

    #[test]
    fn test_register_agent_commands() {
        // Setup
        let fixture = ForgeCommandManager::default();
        let agents = vec![
            forge_domain::AgentInfo::default()
                .id("test-agent")
                .title("Test Agent".to_string()),
            forge_domain::AgentInfo::default()
                .id("another")
                .title("Another Agent".to_string()),
        ];

        // Execute
        let result = fixture.register_agent_commands(agents);

        // Verify result
        assert_eq!(result.registered_count, 2);
        assert_eq!(result.skipped_conflicts.len(), 0);

        // Verify
        let commands = fixture.list();
        let agent_commands: Vec<_> = commands
            .iter()
            .filter(|cmd| cmd.name.starts_with("agent-"))
            .collect();

        assert_eq!(agent_commands.len(), 2);
        assert!(
            agent_commands
                .iter()
                .any(|cmd| cmd.name == "agent-test-agent")
        );
        assert!(agent_commands.iter().any(|cmd| cmd.name == "agent-another"));
    }

    #[test]
    fn test_parse_default_agent_command_by_all_names() {
        let fixture = ForgeCommandManager::default();

        let actual = ["/act", "/wissetty", "/forge"].map(|name| fixture.parse(name).unwrap());

        let expected = [const { AppCommand::Wissetty }; 3];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_agent_switch_by_legacy_name() {
        let fixture = ForgeCommandManager::default();
        fixture.register_agent_commands(vec![forge_domain::AgentInfo::default().id("forge")]);

        let actual = ["/agent-wissetty", "/agent-forge"].map(|name| fixture.parse(name).unwrap());

        let expected = ["wissetty"; 2].map(|id| AppCommand::AgentSwitch(id.to_string()));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_agent_switch_command() {
        // Setup
        let fixture = ForgeCommandManager::default();
        let agents = vec![
            forge_domain::AgentInfo::default()
                .id("test-agent")
                .title("Test Agent".to_string()),
        ];
        let _result = fixture.register_agent_commands(agents);

        // Execute
        let actual = fixture.parse("/agent-test-agent").unwrap();

        // Verify
        match actual {
            AppCommand::AgentSwitch(agent_id) => assert_eq!(agent_id, "test-agent"),
            _ => panic!("Expected AgentSwitch command, got {actual:?}"),
        }
    }

    fn create_model_fixture(
        id: &str,
        context_length: Option<u64>,
        tools_supported: Option<bool>,
    ) -> Model {
        Model {
            id: ModelId::new(id),
            name: None,
            description: None,
            context_length,
            tools_supported,
            supports_parallel_tool_calls: None,
            supports_reasoning: None,
            supports_reasoning_off: false,
            input_modalities: vec![InputModality::Text],
        }
    }

    #[test]
    fn test_cli_model_display_with_context_and_tools() {
        let fixture = create_model_fixture("gpt-4", Some(128000), Some(true));
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "gpt-4 [ 128k 🛠️ ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_with_large_context() {
        let fixture = create_model_fixture("claude-3", Some(2000000), Some(true));
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "claude-3 [ 2M 🛠️ ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_with_small_context() {
        let fixture = create_model_fixture("small-model", Some(512), Some(false));
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "small-model [ 512 ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_with_context_only() {
        let fixture = create_model_fixture("text-model", Some(4096), Some(false));
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "text-model [ 4k ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_with_tools_only() {
        let fixture = create_model_fixture("tool-model", None, Some(true));
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "tool-model [ 🛠️ ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_empty_context_and_no_tools() {
        let fixture = create_model_fixture("basic-model", None, Some(false));
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "basic-model";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_empty_context_and_none_tools() {
        let fixture = create_model_fixture("unknown-model", None, None);
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "unknown-model";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_exact_thousands() {
        let fixture = create_model_fixture("exact-k", Some(8000), Some(true));
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "exact-k [ 8k 🛠️ ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_exact_millions() {
        let fixture = create_model_fixture("exact-m", Some(1000000), Some(true));
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "exact-m [ 1M 🛠️ ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_edge_case_999() {
        let fixture = create_model_fixture("edge-999", Some(999), None);
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "edge-999 [ 999 ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_model_display_edge_case_1001() {
        let fixture = create_model_fixture("edge-1001", Some(1001), None);
        let formatted = format!("{}", CliModel(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "edge-1001 [ 1k ]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_provider_display_minimal() {
        let fixture = AnyProvider::Url(Provider {
            id: ProviderId::OPENAI,
            provider_type: forge_domain::ProviderType::Llm,
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://api.openai.com/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: None,
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://api.openai.com/v1/models").unwrap(),
            )),
        });
        let formatted = format!("{}", CliProvider(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "✓ OpenAI                    [api.openai.com]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_provider_display_with_subdomain() {
        let fixture = AnyProvider::Url(Provider {
            id: ProviderId::OPEN_ROUTER,
            provider_type: forge_domain::ProviderType::Llm,
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://openrouter.ai/api/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: None,
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://openrouter.ai/api/v1/models").unwrap(),
            )),
        });
        let formatted = format!("{}", CliProvider(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "✓ OpenRouter                [openrouter.ai]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_provider_display_no_domain() {
        let fixture = AnyProvider::Url(Provider {
            id: ProviderId::OPENAI_COMPATIBLE,
            provider_type: forge_domain::ProviderType::Llm,
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("http://localhost:8080/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: None,
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("http://localhost:8080/models").unwrap(),
            )),
        });
        let formatted = format!("{}", CliProvider(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = "✓ OpenAICompatible          [localhost]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_provider_display_template() {
        let fixture = AnyProvider::Template(Provider {
            id: ProviderId::ANTHROPIC,
            provider_type: Default::default(),
            response: Some(ProviderResponse::Anthropic),
            url: Template::new("https://api.anthropic.com/v1/messages"),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: None,
            custom_headers: None,
            models: Some(ModelSource::Url(Template::new(
                "https://api.anthropic.com/v1/models",
            ))),
        });
        let formatted = format!("{}", CliProvider(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = format!("  Anthropic                 {}", markers::EMPTY);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cli_provider_display_ip_address() {
        let fixture = AnyProvider::Url(Provider {
            id: ProviderId::OPENAI_COMPATIBLE,
            provider_type: forge_domain::ProviderType::Llm,
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("http://192.168.1.1:8080/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: None,
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("http://192.168.1.1:8080/models").unwrap(),
            )),
        });
        let formatted = format!("{}", CliProvider(fixture));
        let actual = strip_ansi_codes(&formatted);
        let expected = format!("✓ OpenAICompatible          {}", markers::EMPTY);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_commit_command() {
        let fixture = ForgeCommandManager::default();
        // As in ZSH and Bash, only the first word asks for a preview
        let actual = [
            "/commit",
            "/commit preview",
            "/commit 5000",
            "/commit preview 10000",
            "/commit 5000 preview",
        ]
        .map(|input| match fixture.parse(input).unwrap() {
            AppCommand::Commit { preview, max_diff_size, .. } => (preview, max_diff_size),
            command => panic!("Expected Commit command, got {command:?}"),
        });
        let expected = [
            (false, None),
            (true, None),
            (false, Some(5000)),
            (true, Some(10000)),
            (false, Some(5000)),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_commit_command_in_default_commands() {
        let manager = ForgeCommandManager::default();
        let commands = manager.list();
        let contains_commit = commands.iter().any(|cmd| cmd.name == "commit");
        assert!(
            contains_commit,
            "Commit command should be in default commands"
        );
    }

    #[test]
    fn test_parse_invalid_agent_command() {
        // Setup
        let fixture = ForgeCommandManager::default();

        // Execute
        let result = fixture.parse("/agent-nonexistent");

        // Verify
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("not a valid agent command")
        );
    }

    #[test]
    fn test_parse_invalid_command_with_colon_returns_helpful_error() {
        let fixture = ForgeCommandManager::default();
        let actual = fixture.parse(":celar").unwrap_err().to_string();
        let expected =
            "Unknown command ':celar'. Run ':help' to list available commands.".to_string();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_invalid_command_with_slash_returns_helpful_error() {
        let fixture = ForgeCommandManager::default();
        let actual = fixture.parse("/celar").unwrap_err().to_string();
        let expected =
            "Unknown command '/celar'. Run '/help' to list available commands.".to_string();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_hooks_commands() {
        let fixture = ForgeCommandManager::default();

        let actual = ["/hooks", "/hooks-edit"].map(|command| fixture.parse(command).unwrap());

        let expected = [AppCommand::Hooks, AppCommand::HooksEdit];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_permission_commands() {
        let fixture = ForgeCommandManager::default();

        let actual = ["/permissions", "/permissions-edit", "/permissions-remove"]
            .map(|command| fixture.parse(command).unwrap());

        let expected = [
            AppCommand::Permissions,
            AppCommand::PermissionsEdit,
            AppCommand::PermissionsRemove,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_mcp_commands() {
        let fixture = ForgeCommandManager::default();

        let actual = [
            "/mcp",
            "/mcp-show",
            "/mcp-show tracker",
            "/mcp-login my tracker",
            "/mcp-logout all",
            "/mcp-reload",
            "/mcp-edit",
            "/mcp-toggle",
        ]
        .map(|command| fixture.parse(command).unwrap());

        let expected = [
            AppCommand::Mcp,
            AppCommand::McpShow { name: vec![] },
            AppCommand::McpShow { name: vec!["tracker".to_string()] },
            AppCommand::McpLogin { name: vec!["my".to_string(), "tracker".to_string()] },
            AppCommand::McpLogout { name: vec!["all".to_string()] },
            AppCommand::McpReload,
            AppCommand::McpEdit,
            AppCommand::McpToggle,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_commands_exist_only_while_the_experiment_is_on() {
        let fixture = ForgeCommandManager::default();
        let listed = || {
            fixture
                .list()
                .into_iter()
                .map(|command| command.name)
                .filter(|name| name.starts_with("mcp"))
                .collect::<Vec<_>>()
        };
        let parse = |line| fixture.parse(line).map_err(|error| error.to_string());

        fixture.update_experiments(&ForgeConfig::default());
        let off = (listed(), parse("/mcp"), parse("/mcp-show tracker"));
        fixture.update_experiments(&ForgeConfig::default().mcp_commands(true));
        let on = (listed(), parse("/mcp"));
        let actual = (off, on);

        let unknown = |name| {
            Err(format!(
                "Unknown command '/{name}'. Run '/help' to list available commands."
            ))
        };
        let names = [
            "mcp",
            "mcp-edit",
            "mcp-login",
            "mcp-logout",
            "mcp-reload",
            "mcp-show",
            "mcp-toggle",
        ];
        let expected = (
            (vec![], unknown("mcp"), unknown("mcp-show")),
            (names.map(String::from).to_vec(), Ok(AppCommand::Mcp)),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_worktree_command_works_while_the_experiment_is_off() {
        let fixture = ForgeCommandManager::default();
        fixture.update_experiments(&ForgeConfig::default());

        let actual = (
            fixture.find("worktree").is_some(),
            ["/worktree", "/worktree leave", ":worktree remove"]
                .map(|line| fixture.parse(line).unwrap()),
            fixture.parse("/worktree delete").is_err(),
        );

        let expected = (
            false,
            [
                None,
                Some(WorktreeCommand::Leave),
                Some(WorktreeCommand::Remove),
            ]
            .map(|action| AppCommand::Worktree { action }),
            true,
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_worktree_command_keeps_its_name_while_the_experiment_is_off() {
        let fixture = ForgeCommandManager::default();
        fixture.update_experiments(&ForgeConfig::default());
        fixture.register_all(vec![forge_domain::Command {
            name: "worktree".to_string(),
            description: "Mine".to_string(),
            prompt: Some("Do it".to_string()),
        }]);

        let actual = fixture.parse("/worktree").unwrap();

        let expected =
            AppCommand::Custom(UserCommand::new("worktree", Template::new("Do it"), vec![]));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_keeps_its_name_while_the_experiment_is_off() {
        let fixture = ForgeCommandManager::default();
        fixture.update_experiments(&ForgeConfig::default());
        fixture.register_all(vec![forge_domain::Command {
            name: "mcp".to_string(),
            description: "Mine".to_string(),
            prompt: Some("Do it".to_string()),
        }]);

        let actual = fixture.parse("/mcp").unwrap();

        let expected = AppCommand::Custom(UserCommand::new("mcp", Template::new("Do it"), vec![]));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_custom_command_does_not_shadow_restricted() {
        let fixture = ForgeCommandManager::default();
        fixture.register_all(vec![forge_domain::Command {
            name: "restricted".to_string(),
            description: "Mine".to_string(),
            prompt: Some("Do it".to_string()),
        }]);

        let actual = (
            ["/restricted", ":restricted on", "/restricted off"]
                .map(|line| fixture.parse(line).unwrap()),
            [":restricted foo", "/restricted on off"].map(|line| fixture.parse(line).is_err()),
        );

        let expected = (
            [None, Some(Switch::On), Some(Switch::Off)]
                .map(|state| AppCommand::Restricted { state }),
            [true, true],
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_restricted_is_not_a_command_of_the_shell() {
        let fixture = ForgeCommandManager::for_shell();

        let actual = fixture.find("restricted");

        assert!(actual.is_none());
    }

    #[test]
    fn test_parse_experiments_command() {
        let fixture = ForgeCommandManager::default();

        let actual = fixture.parse("/experiments").unwrap();

        let expected = AppCommand::Experiments;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_tool_command() {
        // Setup
        let fixture = ForgeCommandManager::default();

        // Execute
        let result = fixture.parse("/tools").unwrap();

        // Verify
        match result {
            AppCommand::Tools => {
                // Command parsed correctly
            }
            _ => panic!("Expected Tool command, got {result:?}"),
        }
    }

    #[test]
    fn test_parse_dump_command_json() {
        // Setup
        let fixture = ForgeCommandManager::default();

        // Execute
        let actual = fixture.parse("/dump").unwrap();

        // Verify
        let expected = AppCommand::Dump { html: false, format: None };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_dump_command_html_with_flag() {
        // Setup
        let fixture = ForgeCommandManager::default();

        // Execute
        let actual = fixture.parse("/dump --html").unwrap();

        // Verify
        let expected = AppCommand::Dump { html: true, format: None };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_conversation_dump_and_its_alias() {
        let fixture = ForgeCommandManager::default();
        let actual = [
            "/conversation-dump",
            "/dump",
            "/conversation-dump --html",
            "/dump --html",
            "/conversation-dump html",
            "/dump html",
        ]
        .map(|input| fixture.parse(input).unwrap());
        let expected = [false, false, true, true, true, true]
            .map(|html| AppCommand::Dump { html, format: None });
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_conversation_delete_and_its_alias() {
        let fixture = ForgeCommandManager::default();
        let actual = [
            "/conversation-delete",
            "/delete",
            "/conversation-delete c1",
            "/delete c1",
        ]
        .map(|input| fixture.parse(input).unwrap());
        let expected = [None, None, Some("c1"), Some("c1")]
            .map(|id| AppCommand::Delete { id: id.map(str::to_string) });
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_all_forms_of_rename() {
        let id = "0198c9a2-7f5e-7c31-9d4b-2f6a1e8b3c5d";
        let fixture = ForgeCommandManager::default();
        let target = |input: String| match fixture.parse(&input).unwrap() {
            AppCommand::ConversationRename { name } => RenameTarget::parse(&name),
            command => anyhow::bail!("unexpected command {command:?}"),
        };

        for name in ["conversation-rename", "rename", "rn"] {
            let actual = [
                target(format!("/{name}")).unwrap(),
                target(format!("/{name}   my   title  ")).unwrap(),
                target(format!("/{name} {id} my title")).unwrap(),
                // A hash without hyphens is part of the name
                target(format!("/{name} {} fix", id.replace('-', ""))).unwrap(),
            ];

            let expected = [
                RenameTarget::Selected,
                RenameTarget::Current("my title".to_string()),
                RenameTarget::Given(ConversationId::parse(id).unwrap(), "my title".to_string()),
                RenameTarget::Current(format!("{} fix", id.replace('-', ""))),
            ];
            assert_eq!(actual, expected);
            assert!(target(format!("/{name} {id}")).is_err());
        }
    }

    #[test]
    fn test_parse_text_after_an_alias_as_after_the_name() {
        let fixture = ForgeCommandManager::default();

        let actual = ["/conversation-new hello there", "/new hello there"]
            .map(|input| fixture.parse(input).unwrap());

        let expected = ["hello there"; 2].map(|text| {
            AppCommand::Custom(UserCommand::new(
                "conversation-new",
                Template::new(text),
                vec!["hello".to_string(), "there".to_string()],
            ))
        });
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_suggest_with_dash_prefixed_tokens() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();

        // Execute
        let result = cmd_manager.parse(":suggest --- date").unwrap();

        // Verify
        assert_eq!(
            result,
            AppCommand::Suggest { description: vec!["---".to_string(), "date".to_string()] }
        );
    }

    #[test]
    fn test_parse_suggest_with_double_dash_flags() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();

        // Execute
        let result = cmd_manager.parse(":suggest --date tomorrow").unwrap();

        // Verify
        assert_eq!(
            result,
            AppCommand::Suggest {
                description: vec!["--date".to_string(), "tomorrow".to_string()]
            }
        );
    }

    #[test]
    fn test_parse_suggest_with_single_dash() {
        // Setup
        let cmd_manager = ForgeCommandManager::default();

        // Execute
        let result = cmd_manager.parse(":suggest -v file.txt").unwrap();

        // Verify
        assert_eq!(
            result,
            AppCommand::Suggest { description: vec!["-v".to_string(), "file.txt".to_string()] }
        );
    }
}
