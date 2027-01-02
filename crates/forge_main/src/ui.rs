use std::collections::{HashMap, VecDeque};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::Utc;
use colored::Colorize;
use console::style;
use convert_case::{Case, Casing};
use forge_api::{
    API, AgentId, AnyProvider, ApiKeyRequest, AuthContextRequest, AuthContextResponse, ChatRequest,
    ChatResponse, CodeRequest, ConfigOperation, Conversation, ConversationId, DeviceCodeRequest,
    Event, InterruptionReason, ModelId, Provider, ProviderId, TextMessage, UserPrompt,
    end_on_signals,
};
use forge_app::utils::{format_display_path, truncate_key};
use forge_app::{AllProviderModels, CommitResult, ToolResolver, summarize_provider_failure};
use forge_config::{ConfigReader, ForgeConfig};
use forge_display::MarkdownFormat;
use forge_domain::{
    ActiveWorktree, AgentThread, Attachment, AuthMethod, CallKind, ChatResponseContent,
    CommandHookFile, CommandHookStatus, ConsoleWriter, ContextMessage, ENDED_EXPERIMENTS,
    EventValue, Experiment, InvalidDefinition, ListedWorktree, MessageEdit, MessageQueue,
    ProviderModels, Role, SubagentEvent, ThreadId, TitleFormat, ToolCatalog, ToolKind, ToolValue,
    UserCommand, WorktreeLosses, WorktreeRemoval, env_var, format_duration,
};
use forge_fs::ForgeFS;
use forge_markdown_stream::detect_theme_mode;
use forge_select::{ForgeWidget, Notification, ProgramStatus, QuestionKind, SelectRow};
use forge_spinner::SpinnerManager;
use forge_walker::Walker;
use futures::future;
use strum::IntoEnumIterator;
use tokio::time::{MissedTickBehavior, interval};
use tokio_stream::{Stream, StreamExt};
use url::Url;

use crate::agent_panel::AgentPanel;
use crate::agent_view::{FRAME_INTERVAL, leave_alternate_screen};
use crate::cli::{
    Cli, CmdCommand, CommitCommandGroup, ConversationCommand, HookCommand, ListCommand, McpCommand,
    PermissionCommand, SelectCommand, ShellCommandGroup, Switch, TopLevelCommand, WorktreeCommand,
};
use crate::clipboard::CopyOutcome;
use crate::command_lines::CommandLines;
use crate::conversation_selector::ConversationSelector;
use crate::display_constants::{CommandType, headers, markers, status};
use crate::editor::ReadLineError;
use crate::error::UIError;
use crate::experiments::experiment_rows;
use crate::info::{Info, format_path_for_display};
use crate::inline_image::{Canvas, ImageSupport};
use crate::input::{Console, FollowUp};
use crate::key::Key;
use crate::key_listener::KeyListener;
use crate::live_input::{ask_for_edit, ask_for_message, waiting_rows};
use crate::model::{AppCommand, ForgeCommandManager, RenameTarget};
use crate::pasted_image::{delete_old_images, paste_image};
use crate::permission_rules::{rule_json, rule_rows, rules_info, rules_table};
use crate::porcelain::Porcelain;
use crate::program_status::StatusSupport;
use crate::prompt::{ForgePrompt, get_git_branch};
use crate::shell::{SetupOptions, Shell, ShellRPrompt, ShellSpec, nerd_font_enabled};
use crate::state::UIState;
use crate::status_line::StatusLine;
use crate::stream_renderer::{AnswerImages, SharedSpinner, StreamingWriter, term_width};
use crate::terminal_input::{discard_typed_keys, is_terminal};
use crate::title_display::TitleDisplayExt;
use crate::tool_layout::{ToolLayout, output_rows};
use crate::tools_display::format_tools;
use crate::utils::format_date_time;
use crate::{banner, clean_up_terminal, clipboard, terminal_output};

// File-specific constants
const MISSING_AGENT_TITLE: &str = "<missing agent.title>";

/// Shortest turn whose end the user is notified about
const MIN_NOTIFIED_TURN: Duration = Duration::from_secs(10);

/// Conversation dump format used by the /dump command
#[derive(Debug, serde::Deserialize, serde::Serialize)]
struct ConversationDump {
    conversation: Conversation,
    related_conversations: Vec<Conversation>,
}

/// Returns the marker for image support of a model in lists. An empty list of
/// modalities means that they are not known.
fn image_support(model: &forge_domain::Model) -> &'static str {
    if model.input_modalities.is_empty() {
        markers::EMPTY
    } else if model.is_text_only() {
        status::NO
    } else {
        status::YES
    }
}

/// Selects the skills to list. With `custom`, the skills that are embedded in
/// the application are left out; a skill from the disk that replaces one of
/// them stays.
fn filter_skills(skills: Vec<forge_domain::Skill>, custom: bool) -> Vec<forge_domain::Skill> {
    skills
        .into_iter()
        .filter(|skill| !custom || !skill.builtin)
        .collect()
}

/// Creates a table with one row for every hook, for scripts.
fn hooks_table(files: &[CommandHookFile], cwd: &Path) -> Info {
    let mut info = Info::new();
    for file in files {
        let path = escape_control_characters(&format_display_path(&file.path, cwd));
        for (hook, status) in &file.hooks {
            let event = hook.kind().to_string();
            info = info
                .add_title(event.clone())
                .add_key_value("event", event)
                .add_key_value("status", status.to_string())
                .add_key_value("tools", hook.tools())
                .add_key_value("command", hook.command_line())
                .add_key_value("timeout", format!("{}s", hook.timeout().as_secs()))
                .add_key_value("on failure", hook.on_failure().to_string())
                .add_key_value("file", path.clone());
        }
    }
    info
}

/// Describes the hooks of each file in the order in which they run.
fn hooks_info(files: &[CommandHookFile], cwd: &Path) -> Info {
    // The longest key of a hook sets the column of the values
    const LAST_KEY: &str = "on failure";
    let line_break = format!("\n{}", " ".repeat(LAST_KEY.len() + 3));

    let mut info = Info::new();
    for file in files.iter().filter(|file| !file.hooks.is_empty()) {
        let path = escape_control_characters(&format_display_path(&file.path, cwd));
        info = info.add_title(format!("HOOKS IN {path}"));
        for (hook, status) in &file.hooks {
            let status = match status {
                CommandHookStatus::Active => format!("● {status}").green(),
                CommandHookStatus::Unanswered
                | CommandHookStatus::Rejected
                | CommandHookStatus::Disabled => format!("○ {status}").red(),
            };
            info = info
                .add_title(hook.kind())
                .add_key_value("status", status.to_string())
                .add_key_value("tools", hook.tools())
                .add_key_value("command", hook.command_text().replace('\n', &line_break))
                .add_key_value("timeout", format!("{}s", hook.timeout().as_secs()))
                .add_key_value(LAST_KEY, hook.on_failure().to_string());
        }
    }
    info
}

/// One of the configuration files of the project and the user, as a choice for
/// the editor.
#[derive(Clone)]
struct FileChoice {
    label: &'static str,
    path: PathBuf,
}

impl std::fmt::Display for FileChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = escape_control_characters(&self.path.display().to_string());
        write!(f, "{}: {path}", self.label)
    }
}

/// Content of a new `.mcp.json`
const EMPTY_MCP_CONFIG: &str = "{\n  \"mcpServers\": {}\n}\n";

const DEFAULT_EDITOR: &str = if cfg!(windows) { "notepad.exe" } else { "nano" };

/// Opens a file in the editor of the user and waits until it is closed.
fn open_in_editor(path: &Path) -> anyhow::Result<()> {
    let editor = env_var("WISSETTY_EDITOR")
        .or_else(|| std::env::var("EDITOR").ok())
        .unwrap_or_else(|| DEFAULT_EDITOR.to_string());
    let mut parts = editor.split_whitespace();
    let binary = parts.next().unwrap_or(DEFAULT_EDITOR);
    let status = std::process::Command::new(binary)
        .args(parts)
        .arg(path)
        .status()
        .with_context(|| {
            format!("Failed to open editor '{binary}'. Set WISSETTY_EDITOR or EDITOR.")
        })?;
    if !status.success() {
        anyhow::bail!("Editor exited with error code: {status}");
    }
    Ok(())
}

/// Replaces control characters with their escape sequences. The name and the
/// content of a copied file could otherwise change what the terminal shows.
pub(crate) fn escape_control_characters(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        if c.is_control() {
            escaped.extend(c.escape_default());
        } else {
            escaped.push(c);
        }
    }
    escaped
}

/// Replaces control characters except line breaks and tabs, so that a text
/// keeps its lines but cannot control the terminal.
fn escape_text_for_terminal(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            let (line, end) = match line.strip_suffix("\r\n") {
                Some(line) => (line, "\r\n"),
                None => line
                    .strip_suffix('\n')
                    .map_or((line, ""), |line| (line, "\n")),
            };
            let cells: Vec<_> = line.split('\t').map(escape_control_characters).collect();
            cells.join("\t") + end
        })
        .collect()
}

/// Formats an MCP server config for display, redacting sensitive information.
/// Returns the command/URL string only.
fn format_mcp_server(server: &forge_domain::McpServerConfig) -> String {
    match server {
        forge_domain::McpServerConfig::Stdio(stdio) => {
            let mut output = format!("{} ", stdio.command);
            for arg in &stdio.args {
                output.push_str(&format!("{arg} "));
            }
            for key in stdio.env.keys() {
                output.push_str(&format!("{key}=*** "));
            }
            output.trim().to_string()
        }
        forge_domain::McpServerConfig::Http(http) => http.url.clone(),
    }
}

/// Formats HTTP headers for display, redacting values.
/// Returns None if there are no headers.
fn format_mcp_headers(server: &forge_domain::McpServerConfig) -> Option<String> {
    match server {
        forge_domain::McpServerConfig::Stdio(_) => None,
        forge_domain::McpServerConfig::Http(http) => {
            if http.headers.is_empty() {
                None
            } else {
                Some(
                    http.headers
                        .keys()
                        .map(|k| format!("{k}=***"))
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            }
        }
    }
}

/// Creates the rows of the server picker. The value of a row is the exact name
/// of the server.
///
/// # Arguments
/// * `config` - The configured servers
/// * `remote` - Leaves out the servers that run as a local program
///
/// Returns no rows, not even the header, if no server matches.
fn mcp_server_rows(config: &forge_domain::McpConfig, remote: bool) -> Vec<SelectRow> {
    const NAME: &str = "NAME";
    let servers: Vec<_> = config
        .mcp_servers
        .iter()
        .filter(|(_, server)| !remote || matches!(server, forge_domain::McpServerConfig::Http(_)))
        .map(|(name, server)| {
            let label = escape_control_characters(name.as_str());
            let target = escape_control_characters(&format_mcp_server(server));
            (name, label, target)
        })
        .collect();
    let Some(width) = servers
        .iter()
        .map(|(_, label, _)| console::measure_text_width(label).max(NAME.len()))
        .max()
    else {
        return Vec::new();
    };

    let line = |label: &str, target: &str| {
        let label = console::pad_str(label, width, console::Alignment::Left, None);
        format!("{label}  {target}")
    };
    let target_title = if remote { "URL" } else { "COMMAND OR URL" };
    let mut rows = vec![SelectRow::header(line(NAME, target_title))];
    rows.extend(
        servers
            .iter()
            .map(|(name, label, target)| SelectRow::new(name.as_str(), line(label, target))),
    );
    rows
}

const BROWSER_NOT_OPENED: &str =
    "Could not open the browser, open the address on your own computer.";

/// Describes where to get the authorization code. The input for the code hides
/// everything printed before it, so the address has to be shown with it.
///
/// # Arguments
/// * `url` - The address of the login page
/// * `browser_opened` - Whether the browser was started with this address
fn authorization_description(url: &str, browser_opened: bool) -> String {
    let address = format!("Please visit: {url}");
    if browser_opened {
        address
    } else {
        format!("{BROWSER_NOT_OPENED}\n{address}")
    }
}

/// Lists what the removal of a worktree loses, short enough to stay visible
/// above the question. The question covers the full list printed before it.
///
/// # Arguments
/// * `title` - The first line
/// * `lines` - What is lost
/// * `height` - The number of lines of the terminal
fn losses_on_screen(title: &str, lines: &[String], height: usize) -> String {
    // The title, the count of the others, an empty line and the question
    let visible = height.saturating_sub(6).max(1).min(lines.len());
    let mut text = vec![title.to_string()];
    text.extend(lines.iter().take(visible).cloned());
    if visible < lines.len() {
        text.push(format!(
            "  … and {} more, answer no to see the full list",
            lines.len() - visible
        ));
    }
    text.join("\n")
}

/// Describes the active worktree of a conversation and all worktrees of the
/// repository.
///
/// # Arguments
/// * `active` - The worktree in which the agent works
/// * `listed` - All worktrees of the repository
fn worktree_info(active: Option<&ActiveWorktree>, listed: &[ListedWorktree]) -> Info {
    let mut info = Info::new().add_title("ACTIVE WORKTREE");
    info = match active {
        Some(worktree) => {
            let missing = if worktree.path.is_dir() {
                ""
            } else {
                " (does not exist any more, use /worktree leave)"
            };
            info.add_key_value("path", format!("{}{missing}", worktree.path.display()))
                .add_key_value("branch", worktree.branch.clone())
                .add_key_value("main directory", worktree.main_dir.display().to_string())
        }
        None => info.add_value("None, the agent works in the current directory"),
    };

    info = info.add_title("ALL WORKTREES OF THE REPOSITORY");
    for worktree in listed {
        let branch = worktree.branch.as_deref().unwrap_or("no branch");
        let missing = if worktree.path.is_dir() {
            ""
        } else {
            ", directory is missing"
        };
        info = info.add_value(format!("{} ({branch}{missing})", worktree.path.display()));
    }
    info
}

/// Creates the rows of the list that turns MCP servers on and off. The value of
/// a row is the exact name of the server.
fn mcp_toggle_rows(config: &forge_domain::McpConfig) -> Vec<SelectRow> {
    config
        .mcp_servers
        .iter()
        .map(|(name, server)| {
            let state = if server.is_disabled() {
                "[off]"
            } else {
                "[on] "
            };
            let display = format!("{state}  {}", escape_control_characters(name.as_str()));
            SelectRow::new(name.as_str(), display.clone()).search(display)
        })
        .collect()
}

const FOLLOW_UP_OFF: &str =
    "The line for the next prompt is off. Turn on \"Follow-up prompts\" with :experiments";
const FOLLOW_UP_COMMAND: &str = "Commands do not run here. Press ESC to end first, or put \": \" in front of the text to send it as a prompt";

/// Why Wissetty does not use a server that only an unaccepted project file
/// defines
const PROJECT_NOT_ACCEPTED: &str = "project file not accepted";

/// Describes the settings of an MCP server and its tools. The values of
/// environment variables and headers are hidden.
///
/// # Arguments
/// * `inactive` - Why the server is not used, for a reason that is not in its
///   settings
fn mcp_server_info(
    name: &forge_api::ServerName,
    server: &forge_domain::McpServerConfig,
    all_tools: &forge_domain::McpServers,
    inactive: Option<&str>,
) -> Info {
    let label = match server {
        forge_domain::McpServerConfig::Stdio(_) => "Command",
        forge_domain::McpServerConfig::Http(_) => "URL",
    };
    let mut info = Info::new()
        .add_title(name.to_string())
        .add_key_value("Type", server.server_type())
        .add_key_value(label, format_mcp_server(server));

    // Add headers for HTTP servers if present
    if let Some(headers) = format_mcp_headers(server) {
        info = info.add_key_value("Headers", headers);
    }

    if let Some(reason) = inactive {
        info = info.add_key_value("Status", format!("inactive ({reason})"));
    } else if server.is_disabled() {
        info = info.add_key_value("Status", status::NO);
    }

    // Add tools for this MCP server
    if let Some(tools) = all_tools.get_servers().get(name)
        && !tools.is_empty()
    {
        info = info.add_key_value("Tools", tools.len().to_string());
        for tool in tools {
            info = info.add_value(tool.name.to_string());
        }
    }
    info
}

/// Creates a file with its directory. An existing file stays as it is.
fn create_file_if_missing(path: &Path, content: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::File::create_new(path) {
        Ok(mut file) => Ok(file.write_all(content.as_bytes())?),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("Failed to create the file {}", path.display()))
        }
    }
}

fn mcp_not_found(name: &str, config: &forge_domain::McpConfig) -> String {
    let names = config.server_names();
    if names.is_empty() {
        format!("MCP server '{name}' not found. No servers are configured.")
    } else {
        format!(
            "MCP server '{name}' not found. Configured servers: {}.",
            names.join(", ")
        )
    }
}

/// Explains why a server is not among the trusted ones.
///
/// # Arguments
///
/// * `name` - Name as the user typed it
/// * `all` - All servers, including those of a project file that is not
///   accepted
fn mcp_not_usable(name: &str, all: &forge_domain::McpConfig) -> String {
    match all.find_server(name) {
        Some((name, _)) => format!(
            "MCP server '{name}' is defined in the .mcp.json of this project, \
             which is not accepted, so it is not used."
        ),
        None => mcp_not_found(name, all),
    }
}

pub struct UI<A: ConsoleWriter, F: Fn(ForgeConfig) -> Result<A>> {
    markdown: MarkdownFormat,
    state: UIState,
    api: Arc<A>,
    new_api: Arc<F>,
    console: Console,
    command: Arc<ForgeCommandManager>,
    cli: Cli,
    /// Agent of the command line until it is applied. Later messages must not
    /// undo a switch to another agent.
    startup_agent: Option<AgentId>,
    /// Whether a line for the next prompt opens below the answer.
    is_follow_up: bool,
    spinner: SharedSpinner<A>,
    /// Whether the caller reads a choice from stdout, so that messages must go
    /// to stderr
    is_stdout_for_choice: bool,
    config: ForgeConfig,
    /// Messages for the running turn. They are kept here so that they can be
    /// shown when the turn is interrupted.
    messages: Option<MessageQueue>,
    /// Output of the running command, if the command has no terminal
    command_lines: CommandLines,
    /// Calls that use the terminal and have not ended. Subagents can announce
    /// several at the same time.
    terminal_calls: usize,
    image_support: ImageSupport,
    status_support: StatusSupport,
    /// Draws the pictures of the running turn, if the terminal can show them
    canvas: Option<Canvas>,
    /// Start of the running turn, until the user is notified about its end
    turn_start: Option<Instant>,
    /// Events that the main screen cannot show yet. They are kept here, because
    /// Ctrl+C drops the turn.
    deferred: VecDeque<Result<ChatResponse>>,
    /// Shows the calls of the running turn, if the setting is on
    layout: Option<ToolLayout>,
    #[allow(dead_code)] // The guard is kept alive by being held in the struct
    _guard: forge_tracker::Guard,
}

/// Returns when a conversation was created, when its last turn started and when
/// it was saved last.
fn conversation_times(conversation: &Conversation) -> Info {
    let mut info = Info::new().add_title("TIME").add_key_value(
        "Created",
        format_date_time(conversation.metadata.created_at),
    );
    if let Some(time) = conversation.metrics.started_at {
        info = info.add_key_value("Last turn", format_date_time(time));
    }
    if let Some(time) = conversation.metadata.updated_at {
        info = info.add_key_value("Updated", format_date_time(time));
    }
    info
}

/// Whether an event is still shown after Ctrl+C. The others only make sense
/// while the turn runs.
fn is_shown_later(message: &ChatResponse) -> bool {
    match message {
        ChatResponse::TaskMessage { .. } | ChatResponse::TaskReasoning { .. } => true,
        ChatResponse::Subagent { event, .. } => match event {
            SubagentEvent::Started { .. } | SubagentEvent::Finished { .. } => true,
            SubagentEvent::Response(message) => is_shown_later(message),
            SubagentEvent::CommandOutput(_) => false,
        },
        _ => false,
    }
}

impl<A: API + ConsoleWriter + 'static, F: Fn(ForgeConfig) -> Result<A> + Send + Sync> UI<A, F> {
    /// Writes a line to the console output
    /// Takes anything that implements ToString trait
    fn writeln<T: ToString>(&mut self, content: T) -> anyhow::Result<()> {
        if self.is_stdout_for_choice {
            return self.spinner.ewrite_ln(content);
        }
        self.spinner.write_ln(content)
    }

    /// Writes the result of a picker, which is all that `select` may print to
    /// stdout
    fn write_choice<T: ToString>(&mut self, choice: T) -> anyhow::Result<()> {
        self.spinner.write_ln(choice)
    }

    /// Writes a TitleFormat to the console output with proper formatting
    fn writeln_title(&mut self, title: TitleFormat) -> anyhow::Result<()> {
        self.writeln(title.display())
    }

    fn writeln_to_stderr(&mut self, title: String) -> anyhow::Result<()> {
        self.spinner.ewrite_ln(title)
    }

    /// Warns that the saved credentials cannot be used. Written to stderr
    /// because the shell plugin reads lists from stdout.
    fn warn_credentials(&mut self, error: &anyhow::Error) -> anyhow::Result<()> {
        self.writeln_to_stderr(
            TitleFormat::warning(format!("{error:#}"))
                .display()
                .to_string(),
        )
    }

    /// Warns about providers whose models could not be loaded. Written to
    /// stderr because the shell plugin reads the model list from stdout.
    fn warn_provider_failures(
        &mut self,
        failures: &[(ProviderId, anyhow::Error)],
    ) -> anyhow::Result<()> {
        for (provider_id, error) in failures {
            let title = TitleFormat::warning(format!("Skipped {provider_id}"))
                .sub_title(summarize_provider_failure(error));
            self.writeln_to_stderr(title.display().to_string())?;
        }
        Ok(())
    }

    /// Warns about agent files that were left out because they could not be
    /// parsed. Written to stderr so that lists on stdout can still be parsed.
    async fn warn_invalid_agents(&mut self) -> anyhow::Result<()> {
        let files = self.api.get_invalid_agents().await;
        self.warn_invalid_definitions("agent", files)
    }

    /// Warns about command files that were left out because they could not be
    /// parsed. Written to stderr so that lists on stdout can still be parsed.
    async fn warn_invalid_commands(&mut self) -> anyhow::Result<()> {
        let files = self.api.get_invalid_commands().await;
        self.warn_invalid_definitions("command", files)
    }

    fn warn_invalid_definitions(
        &mut self,
        kind: &str,
        files: anyhow::Result<Vec<InvalidDefinition>>,
    ) -> anyhow::Result<()> {
        let files = match files {
            Ok(files) => files,
            Err(error) => {
                // The caller loads the same files and reports this error itself
                tracing::warn!(error = ?error, "Failed to look for invalid {kind} files");
                return Ok(());
            }
        };
        for file in files {
            let path = escape_control_characters(&file.path.display().to_string());
            let title = TitleFormat::warning(format!("Skipped {kind} file {path}"))
                .sub_title(escape_control_characters(&file.reason));
            self.writeln_to_stderr(title.display().to_string())?;
        }
        Ok(())
    }

    /// Prints the definition of an agent as it was written, so that the output
    /// can be saved as a file.
    async fn on_show_agent_source(&mut self, id: AgentId, builtin: bool) -> anyhow::Result<()> {
        if !builtin {
            self.warn_invalid_agents().await?;
        }
        let source = self
            .api
            .get_agent_source(&id, builtin)
            .await?
            .with_context(|| {
                let kind = if builtin { "built-in agent" } else { "agent" };
                format!("There is no {kind} with the ID '{id}'")
            })?;

        let mut stdout = std::io::stdout();
        let source = if stdout.is_terminal() {
            escape_text_for_terminal(&source)
        } else {
            source
        };
        stdout.write_all(source.as_bytes())?;
        stdout.flush()?;
        Ok(())
    }

    /// Tells the user which providers answered with an empty model list.
    /// Written to stderr for the same reason as
    /// [`Self::warn_provider_failures`].
    fn warn_empty_providers(&mut self, providers: &[ProviderModels]) -> anyhow::Result<()> {
        for provider in providers.iter().filter(|pm| pm.models.is_empty()) {
            let title = TitleFormat::warning(provider.provider_id.to_string())
                .sub_title("currently serves no models");
            self.writeln_to_stderr(title.display().to_string())?;
        }
        Ok(())
    }

    /// Helper to get provider for an optional agent, defaulting to the current
    /// active agent's provider
    async fn get_provider(&self, agent_id: Option<AgentId>) -> Result<Provider<Url>> {
        match agent_id {
            Some(agent_id) => self.api.get_agent_provider(agent_id).await,
            None => self.api.get_default_provider().await,
        }
    }

    /// Helper to get model for an optional agent, defaulting to the current
    /// active agent's model
    async fn get_agent_model(&self, agent_id: Option<AgentId>) -> Option<ModelId> {
        match agent_id {
            Some(agent_id) => self.api.get_agent_model(agent_id).await,
            None => self.api.get_session_config().await.map(|c| c.model),
        }
    }

    fn select_raw_row(
        &self,
        prompt: &str,
        query: Option<String>,
        rows: Vec<SelectRow>,
        header_lines: usize,
        initial_raw: Option<String>,
    ) -> Result<Option<SelectRow>> {
        ForgeWidget::select_rows(prompt, rows)
            .query(query)
            .header_lines(header_lines)
            .initial_raw(initial_raw)
            .prompt()
    }

    fn select_row_output(
        &mut self,
        prompt: &str,
        query: Option<String>,
        rows: Vec<SelectRow>,
    ) -> Result<()> {
        if let Some(row) = self.select_raw_row(prompt, query, rows, 1, None)? {
            self.write_choice(row.raw)?;
        }

        Ok(())
    }

    fn porcelain_rows(porcelain: impl ToString) -> Result<Vec<SelectRow>> {
        let porcelain = porcelain.to_string();
        let mut lines = porcelain.lines();
        let Some(header) = lines.next() else {
            return Ok(Vec::new());
        };

        let mut rows = vec![SelectRow::header(header.to_string())];
        rows.extend(lines.filter_map(|line| {
            line.split_whitespace()
                .next()
                .map(|raw| SelectRow::new(raw.to_string(), line.to_string()))
        }));

        Ok(rows)
    }

    /// Displays banner only if user is in interactive mode.
    fn display_banner(&self) -> Result<()> {
        if self.cli.is_interactive() {
            banner::display(false)?;
        }
        Ok(())
    }

    // Handle creating a new conversation
    async fn on_new(&mut self) -> Result<()> {
        let config = forge_config::ForgeConfig::read().unwrap_or_default();
        // Before anything changes, so the session goes on if this fails
        self.api = Arc::new((self.new_api)(config.clone())?);
        self.config = config;
        self.init_state(false).await?;

        // A new conversation starts with the agent of the command line again
        if let Some(agent_id) = self.cli.agent.clone() {
            self.api.set_active_agent(agent_id).await?;
        }

        // Reset previously set CLI parameters by the user
        self.cli.conversation = None;
        self.cli.conversation_id = None;

        self.spinner.reset();
        self.display_banner()?;
        self.hydrate_caches();
        Ok(())
    }

    // Set the current mode and update conversation variable
    async fn on_agent_change(&mut self, agent_id: AgentId) -> Result<()> {
        // Convert string to AgentId for validation
        let agent = self
            .api
            .get_agent_infos()
            .await?
            .into_iter()
            .find(|info| info.id == agent_id)
            .ok_or(anyhow::anyhow!("Undefined agent: {agent_id}"))?;

        // Update the app config with the new operating agent.
        self.api.set_active_agent(agent.id.clone()).await?;

        let model = self.get_agent_model(Some(agent.id.clone())).await;

        let name = agent.id.as_str().to_case(Case::UpperSnake).bold();

        let title = format!(
            "∙ {}",
            agent.title.as_deref().unwrap_or(MISSING_AGENT_TITLE)
        )
        .dimmed();

        // Show model info if agent uses a specific model
        let model_info = model
            .map(|m| format!(" ∙ model: {m}").dimmed().to_string())
            .unwrap_or_default();

        self.writeln_title(TitleFormat::action(format!("{name} {title}{model_info}")))?;

        Ok(())
    }

    /// Initialises the UI with the provided CLI arguments and API factory.
    ///
    /// # Arguments
    /// * `cli` - Parsed command-line arguments
    /// * `config` - Pre-read application configuration for the initial API
    ///   instance
    /// * `f` - Factory closure invoked once at startup and again on each `/new`
    ///   command; receives the latest [`ForgeConfig`] so that config changes
    ///   from `wissetty config set` are reflected in new conversations
    pub fn init(cli: Cli, mut config: ForgeConfig, f: F) -> Result<Self> {
        let is_follow_up = cli.follow_up && config.follow_up && is_terminal();
        if is_follow_up {
            // The result of a fork would change the start of the next request
            // and so invalidate the prompt cache
            config.fork_subagent = false;
        }
        // Parse CLI arguments first to get flags
        let api = Arc::new(f(config.clone())?);
        let env = api.environment();
        let command = Arc::new(ForgeCommandManager::default());
        command.update_experiments(&config);
        let spinner = SharedSpinner::new(SpinnerManager::new(api.clone()));
        Ok(Self {
            state: UIState::new(env.clone()),
            api,
            new_api: Arc::new(f),
            console: Console::new(
                env.clone(),
                config.custom_history_path.clone(),
                command.clone(),
            ),
            startup_agent: cli.agent.clone(),
            is_follow_up,
            cli,
            command,
            spinner,
            is_stdout_for_choice: false,
            markdown: MarkdownFormat::new(),
            config,
            messages: None,
            command_lines: CommandLines::default(),
            terminal_calls: 0,
            image_support: ImageSupport::default(),
            status_support: StatusSupport::default(),
            canvas: None,
            turn_start: None,
            deferred: VecDeque::new(),
            layout: None,
            _guard: forge_tracker::init_tracing(env.log_path())?,
        })
    }

    async fn prompt(&self) -> Result<AppCommand> {
        // Get usage from current conversation if available.
        // The accumulated usage has the cost of the whole session. Its token
        // sum is replaced with the current size of the context.
        let usage = if let Some(conversation_id) = &self.state.conversation_id {
            self.api
                .conversation(conversation_id)
                .await
                .ok()
                .flatten()
                .and_then(|conv| {
                    conv.accumulated_usage().map(|mut u| {
                        u.total_tokens = conv.token_count().unwrap_or_default();
                        u
                    })
                })
        } else {
            None
        };

        // Prompt the user for input
        let agent_id = self.api.get_active_agent().await.unwrap_or_default();
        let model = self
            .get_agent_model(self.api.get_active_agent().await)
            .await;
        let reasoning_effort = self.api.get_reasoning_effort().await.ok().flatten();
        let mut forge_prompt = ForgePrompt::new(self.state.cwd.clone(), agent_id);
        if let Some(u) = usage {
            forge_prompt.usage(u);
        }
        if let Some(m) = model {
            forge_prompt.model(m);
        }
        if let Some(e) = reasoning_effort {
            forge_prompt.reasoning_effort(e);
        }
        // Read each time, because `/experiments` switches the setting
        let is_colon_message = self.config.message_while_working && KeyListener::is_supported();
        self.console
            .prompt(&mut forge_prompt, is_colon_message, self.config.paste_image)
            .await
    }

    /// Runs the command or the interactive mode, shows an error on stderr and
    /// returns whether it ended without one.
    pub async fn run(&mut self) -> bool {
        match self.run_inner().await {
            Ok(_) => true,
            Err(error) => {
                tracing::error!(error = ?error);

                // Display the full error chain for better debugging
                let mut error_message = error.to_string();
                let mut source = error.source();
                while let Some(err) = source {
                    error_message.push_str(&format!("\n    Caused by: {}", err));
                    source = err.source();
                }

                let _ =
                    self.writeln_to_stderr(TitleFormat::error(error_message).display().to_string());
                if self.is_single_turn() {
                    // Nothing else reacts to Ctrl+C any more
                    self.status_support.ask(true).await;
                    ProgramStatus::shared().fail();
                }
                false
            }
        }
    }

    /// Returns whether the program runs one turn and ends.
    fn is_single_turn(&self) -> bool {
        match &self.cli.subcommands {
            Some(TopLevelCommand::Cmd(group)) => {
                matches!(group.command, CmdCommand::Execute { .. })
            }
            Some(TopLevelCommand::Conversation(group)) => {
                matches!(group.command, ConversationCommand::Retry { .. })
            }
            Some(_) => false,
            None => self.cli.is_one_shot() && !self.is_follow_up,
        }
    }

    async fn run_inner(&mut self) -> Result<()> {
        // Also without the experiment, so that no image stays after it is off
        let images = self.api.environment().pasted_images_path();
        delete_old_images(&images, std::time::SystemTime::now());

        if let Some(cmd) = self.cli.subcommands.clone() {
            return self.handle_subcommands(cmd).await;
        }

        // Display the banner in dimmed colors since we're in interactive mode
        self.display_banner()?;
        self.init_state(true).await?;

        self.hydrate_caches();
        self.init_conversation().await?;

        // Check for dispatch flag first
        if let Some(dispatch_json) = self.cli.event.clone() {
            return self.handle_dispatch(dispatch_json).await;
        }

        // Handle direct prompt or piped input if provided (raw text messages)
        let input = self.cli.prompt.clone().or(self.cli.piped_input.clone());
        if let Some(input) = input {
            return self.answer_prompts(input).await;
        }

        let _session = ProgramStatus::shared().start_session();

        // Get initial input from prompt
        // Prompt can fail if it doesn't have access to TTY. If it fails the
        // first time, we will stop everything and bubble up the error.
        let mut command = self.prompt().await;

        loop {
            match command {
                Ok(command) => {
                    tokio::select! {
                        // The query for images blocks, so Ctrl+C must be watched before
                        biased;
                        _ = tokio::signal::ctrl_c() => {
                            self.spinner.reset();
                            tracing::info!("User interrupted operation with Ctrl+C");
                            self.show_deferred().await?;
                            self.show_undelivered()?;
                        }
                        result = self.on_command(command) => {
                            match result {
                                Ok(exit) => if exit {return Ok(())},
                                Err(error) => {
                                    tracing::error!(error = ?error);
                                    self.spinner.stop(None)?;
                                    self.writeln_to_stderr(TitleFormat::error(format!("{error:?}")).display().to_string())?;
                                },
                            }
                        }
                    }

                    self.spinner.stop(None)?;
                }
                Err(error) => {
                    tracing::error!(error = ?error);
                    self.spinner.stop(None)?;

                    match error.downcast::<ReadLineError>() {
                        Ok(error) => {
                            Err(error)?;
                        }
                        Err(error) => self.writeln_to_stderr(
                            TitleFormat::error(error.to_string()).display().to_string(),
                        )?,
                    }
                }
            }
            // Centralized prompt call at the end of the loop
            command = self.prompt().await;
        }
    }

    /// Runs the prompt of the command line and, if the user asked for it, the
    /// prompts that they write after the answer.
    async fn answer_prompts(&mut self, input: String) -> Result<()> {
        let _session = self
            .is_follow_up
            .then(|| ProgramStatus::shared().start_session());
        let mut result = self.answer_prompt(input, false).await;
        if !self.is_follow_up {
            if self.cli.follow_up && !self.config.follow_up && is_terminal() {
                self.writeln_title(TitleFormat::warning(FOLLOW_UP_OFF))?;
            }
            return result;
        }
        loop {
            self.spinner.stop(None)?;
            if let Err(error) = result {
                tracing::error!(error = ?error);
                self.writeln_to_stderr(
                    TitleFormat::error(format!("{error:?}"))
                        .display()
                        .to_string(),
                )?;
            }
            // Enter during the work must not send a prompt
            discard_typed_keys();
            let input = loop {
                match self.console.follow_up()? {
                    FollowUp::Prompt(text) => break text,
                    FollowUp::Command(_) => {
                        self.writeln_title(TitleFormat::warning(FOLLOW_UP_COMMAND))?
                    }
                    FollowUp::End => return Ok(()),
                }
            };
            result = self.answer_prompt(input, true).await;
        }
    }

    /// Runs one prompt until the answer is complete or the user presses Ctrl+C.
    async fn answer_prompt(&mut self, input: String, is_follow_up: bool) -> Result<()> {
        self.spinner.start(None)?;
        tokio::select! {
            // The query for images blocks, so Ctrl+C must be watched before
            biased;
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("User interrupted operation with Ctrl+C");
                self.spinner.reset();
                self.show_deferred().await?;
                self.show_undelivered()
            }
            result = async {
                if is_follow_up {
                    self.on_follow_up(input).await
                } else {
                    self.on_message(Some(input)).await
                }
            } => result,
        }
    }

    /// Sends a follow-up prompt. Piped text and the output of the terminal
    /// belong to the first prompt only.
    async fn on_follow_up(&mut self, input: String) -> Result<()> {
        let conversation_id = self.init_conversation().await?;
        self.on_chat(ChatRequest::new(Event::new(input), conversation_id))
            .await
    }

    // Improve startup time by hydrating caches
    fn hydrate_caches(&self) {
        let api = self.api.clone();
        tokio::spawn(async move { api.get_models().await });
        let api = self.api.clone();
        tokio::spawn(async move { api.get_tools(None).await });
        let api = self.api.clone();
        tokio::spawn(async move { api.get_agent_infos().await });
    }

    async fn handle_generate_conversation_id(&mut self) -> Result<()> {
        let conversation_id = forge_domain::ConversationId::generate();
        println!("{}", conversation_id.into_string());
        Ok(())
    }

    async fn handle_subcommands(&mut self, subcommand: TopLevelCommand) -> anyhow::Result<()> {
        match subcommand {
            TopLevelCommand::Agent(agent_group) => {
                match agent_group.command {
                    crate::cli::AgentCommand::List => {
                        self.on_show_agents(agent_group.porcelain, false).await?;
                    }
                    crate::cli::AgentCommand::Show { id, builtin } => {
                        self.on_show_agent_source(id, builtin).await?;
                    }
                }
                return Ok(());
            }
            TopLevelCommand::List(list_group) => {
                let porcelain = list_group.porcelain;
                match list_group.command {
                    ListCommand::Agent { custom } => {
                        self.on_show_agents(porcelain, custom).await?;
                    }
                    ListCommand::Provider { types } => {
                        self.on_show_providers(porcelain, types).await?;
                    }
                    ListCommand::Model => {
                        self.on_show_models(porcelain).await?;
                    }
                    ListCommand::Command { custom } => {
                        if custom {
                            self.on_show_custom_commands(porcelain).await?;
                        } else {
                            self.on_show_commands(porcelain).await?;
                        }
                    }
                    ListCommand::Config => {
                        self.on_show_config(porcelain).await?;
                    }
                    ListCommand::Tool { agent } => {
                        self.on_show_tools(agent, porcelain).await?;
                    }
                    ListCommand::Mcp => {
                        self.on_show_mcp_servers(porcelain).await?;
                    }
                    ListCommand::Conversation { parent } => {
                        if let Some(parent_id) = parent {
                            let parent_conv = self.validate_conversation_exists(&parent_id).await?;
                            let children = self.fetch_related_conversations(&parent_conv).await;

                            if children.is_empty() {
                                self.writeln_title(TitleFormat::info(
                                    "No child conversations found.",
                                ))?;
                            } else {
                                let mut info = Info::new();
                                for conv in children.into_iter() {
                                    let title = conv
                                        .title
                                        .as_deref()
                                        .map(|t| t.to_string())
                                        .unwrap_or_else(|| markers::EMPTY.to_string());

                                    let duration = chrono::Utc::now().signed_duration_since(
                                        conv.metadata
                                            .updated_at
                                            .unwrap_or(conv.metadata.created_at),
                                    );
                                    let duration = std::time::Duration::from_secs(
                                        (duration.num_minutes() * 60).max(0) as u64,
                                    );
                                    let time_ago = if duration.is_zero() {
                                        "now".to_string()
                                    } else {
                                        format!("{} ago", format_duration(duration))
                                    };

                                    info = info
                                        .add_title(conv.id)
                                        .add_key_value("Title", title)
                                        .add_key_value("Updated", time_ago);
                                }

                                let porcelain = Porcelain::from(&info)
                                    .drop_col(3)
                                    .truncate(1, 60)
                                    .uppercase_headers();
                                self.writeln(porcelain)?;
                            }
                        } else {
                            self.on_show_conversations(porcelain).await?;
                        }
                    }
                    ListCommand::Cmd => {
                        self.on_show_custom_commands(porcelain).await?;
                    }
                    ListCommand::Skill { custom } => {
                        self.on_show_skills(porcelain, custom).await?;
                    }
                    ListCommand::Hook => {
                        self.on_show_hooks(porcelain).await?;
                    }
                    ListCommand::Permission => {
                        self.on_show_permissions(porcelain).await?;
                    }
                    ListCommand::File => {
                        self.on_list_files(porcelain).await?;
                    }
                }
                return Ok(());
            }
            #[cfg(not(windows))]
            TopLevelCommand::Zsh(command) => {
                self.on_shell_command(Shell::Zsh, command).await?;
                return Ok(());
            }
            #[cfg(not(windows))]
            TopLevelCommand::Bash(command) => {
                self.on_shell_command(Shell::Bash, command).await?;
                return Ok(());
            }
            #[cfg(any(windows, feature = "powershell"))]
            TopLevelCommand::PowerShell(command) => {
                self.on_shell_command(Shell::PowerShell, command).await?;
                return Ok(());
            }
            TopLevelCommand::Hook(group) => {
                match group.command {
                    HookCommand::Edit => self.on_hooks_edit().await?,
                }
                return Ok(());
            }
            TopLevelCommand::Permission(group) => {
                match group.command {
                    PermissionCommand::Edit => self.on_permissions_edit().await?,
                    PermissionCommand::Remove => self.on_permissions_remove().await?,
                }
                return Ok(());
            }
            TopLevelCommand::Experiments => {
                self.on_experiments().await?;
                return Ok(());
            }
            TopLevelCommand::Restricted { state } => {
                self.on_restricted(state, false).await?;
                return Ok(());
            }
            // The agent and the editor setup run before this interface starts
            TopLevelCommand::Acp(_) => {
                self.on_acp_login().await?;
                return Ok(());
            }
            TopLevelCommand::Mcp(mcp_command) => match mcp_command.command {
                McpCommand::Import(import_args) => {
                    let scope: forge_domain::Scope = import_args.scope.into();

                    // Parse the incoming MCP configuration
                    let incoming_config: forge_domain::McpConfig = serde_json::from_str(&import_args.json)
                        .context("Failed to parse MCP configuration JSON. Expected format: {\"mcpServers\": {...}}")?;

                    // Read only the scope-specific config (not merged)
                    let mut scope_config = self.api.read_mcp_config(Some(&scope)).await?;

                    // Merge the incoming servers with scope-specific config
                    // only
                    let mut added_servers = Vec::new();
                    for (server_name, server_config) in incoming_config.mcp_servers {
                        scope_config
                            .mcp_servers
                            .insert(server_name.clone(), server_config);
                        added_servers.push(server_name);
                    }

                    // Write back to the specific scope only
                    self.api.write_mcp_config(&scope, &scope_config).await?;

                    // Log each added server after successful write
                    for server_name in added_servers {
                        self.writeln_title(TitleFormat::info(format!(
                            "Added MCP server '{server_name}'"
                        )))?;
                    }
                }
                McpCommand::List => {
                    self.on_show_mcp_servers(mcp_command.porcelain).await?;
                }
                McpCommand::Remove(rm) => {
                    let scope: forge_domain::Scope = rm.scope.into();

                    // Read only the scope-specific config (not merged)
                    let mut scope_config = self.api.read_mcp_config(Some(&scope)).await?;

                    // The exact name only: a case-only match could delete a
                    // server the typed name points to in another scope
                    let name = forge_api::ServerName::from(rm.name);
                    if scope_config.mcp_servers.remove(&name).is_none() {
                        use forge_domain::Scope::{Local, User};
                        let (current, other, other_scope) = match scope {
                            Local => ("local", "user", User),
                            User => ("user", "local", Local),
                        };
                        // If the other file cannot be read, only the hint is
                        // missing
                        let hint = match self.api.read_mcp_config(Some(&other_scope)).await {
                            Ok(config) if config.mcp_servers.contains_key(&name) => {
                                format!("It is in the {other} configuration, use --scope {other}.")
                            }
                            _ if scope_config.mcp_servers.is_empty() => {
                                "It contains no servers.".to_string()
                            }
                            _ => format!(
                                "Configured servers: {}.",
                                scope_config.server_names().join(", ")
                            ),
                        };
                        anyhow::bail!(
                            "MCP server '{name}' not found in the {current} configuration. {hint}"
                        );
                    }

                    // Write back to the specific scope only
                    self.api.write_mcp_config(&scope, &scope_config).await?;

                    self.writeln_title(TitleFormat::info(format!("Removed server: {name}")))?;
                }
                McpCommand::Show(val) => {
                    self.on_show_mcp_server(&val.name).await?;
                }
                McpCommand::Edit => {
                    self.ensure_experiment_on(Experiment::McpCommands)?;
                    self.on_mcp_edit().await?;
                }
                McpCommand::Toggle => {
                    self.ensure_experiment_on(Experiment::McpCommands)?;
                    self.on_mcp_toggle().await?;
                }
                McpCommand::Reload => {
                    self.on_mcp_reload().await?;
                }
                McpCommand::Login(args) => {
                    self.handle_mcp_login(&args.name, args.ssh).await?;
                }
                McpCommand::Logout(args) => {
                    self.handle_mcp_logout(&args.name).await?;
                }
            },
            TopLevelCommand::Info { porcelain, conversation_id } => {
                // Only initialize state (agent/provider/model resolution).
                // Avoid on_new() which also spawns fire-and-forget background
                // tasks via hydrate_caches() that race with process exit and
                // cause "JoinHandle polled after completion" panics.
                self.init_state(false).await?;

                self.on_info(porcelain, conversation_id).await?;
                return Ok(());
            }
            TopLevelCommand::Banner => {
                banner::display(true)?;
                return Ok(());
            }
            TopLevelCommand::Config(config_group) => {
                self.handle_config_command(config_group.command.clone(), config_group.porcelain)
                    .await?;
                return Ok(());
            }
            TopLevelCommand::Provider(provider_group) => {
                self.handle_provider_command(provider_group).await?;
                return Ok(());
            }
            TopLevelCommand::Conversation(conversation_group) => {
                self.handle_conversation_command(conversation_group).await?;
                return Ok(());
            }
            TopLevelCommand::Suggest { prompt } => {
                self.on_cmd(UserPrompt::from(prompt)).await?;
                return Ok(());
            }
            TopLevelCommand::Cmd(run_group) => {
                let porcelain = run_group.porcelain;
                match run_group.command {
                    CmdCommand::List { custom } => {
                        if custom {
                            self.on_show_custom_commands(porcelain).await?;
                        } else {
                            self.on_show_commands(porcelain).await?;
                        }
                    }
                    CmdCommand::Execute { commands: args } => {
                        // Execute the custom command
                        self.init_state(false).await?;

                        // If conversation_id is provided, set it in CLI before
                        // initializing
                        if let Some(ref cid) = run_group.conversation_id {
                            self.cli.conversation_id = Some(*cid);
                        }

                        self.init_conversation().await?;
                        self.spinner.start(None)?;

                        // Join all args into a single command string
                        let command_str = args.join(" ");

                        // Add slash prefix if not present
                        let command_with_slash = if command_str.starts_with('/') {
                            command_str
                        } else {
                            format!("/{command_str}")
                        };
                        let command = self.command.parse(&command_with_slash)?;
                        self.on_command(command).await?;
                    }
                }
                return Ok(());
            }
            TopLevelCommand::Commit(commit_group) => {
                self.init_state(false).await?;
                let preview = commit_group.preview;
                let result = self.handle_commit_command(commit_group).await?;
                if preview {
                    self.writeln(&result.message)?;
                } else if !result.git_output.is_empty() {
                    self.writeln_to_stderr(result.git_output.trim_end().to_string())?;
                } else {
                    self.writeln_to_stderr(result.message.trim_end().to_string())?;
                }
                return Ok(());
            }
            TopLevelCommand::Data(data_command_group) => {
                let mut stream = self.api.generate_data(data_command_group.into()).await?;
                while let Some(data) = stream.next().await {
                    self.writeln(data?)?;
                }
            }
            TopLevelCommand::Update(_) => {
                self.on_update()?;
                return Ok(());
            }
            TopLevelCommand::Setup(args) => {
                self.on_shell_setup(args.shell.unwrap_or_else(Shell::detect))
                    .await?;
                return Ok(());
            }
            TopLevelCommand::Doctor(args) => {
                self.on_shell_doctor(args.shell.unwrap_or_else(Shell::detect))
                    .await?;
                return Ok(());
            }
            TopLevelCommand::Logs(args) => {
                let log_dir = self.api.environment().log_path();
                crate::logs::run(args, log_dir).await?;
                return Ok(());
            }
            TopLevelCommand::Select(cmd) => {
                self.is_stdout_for_choice = true;
                if !matches!(
                    &cmd.command,
                    SelectCommand::File { .. } | SelectCommand::Mcp { .. }
                ) {
                    self.init_state(false).await?;
                }

                match &cmd.command {
                    SelectCommand::File { query } => {
                        let files = crate::completer::list_workspace_files(&self.state.cwd);
                        if files.is_empty() {
                            // The shell plugin reads the choice from stdout.
                            // The blank lines keep the message clear of the
                            // prompt that is drawn again.
                            let title = TitleFormat::info(
                                "No files found. Files ignored by Git are left out.",
                            );
                            self.writeln_to_stderr(format!("\n{}\n", title.display()))?;
                        } else if let Some(file) =
                            crate::completer::select_workspace_file(files, query.clone())?
                        {
                            self.write_choice(file)?;
                        }
                    }
                    SelectCommand::Mcp { query, remote } => {
                        self.ensure_experiment_on(Experiment::McpCommands)?;
                        if let Some(name) = self.select_mcp_server(*remote, query.clone()).await? {
                            self.write_choice(name)?;
                        }
                    }
                    SelectCommand::Model { query } => {
                        if let Some((model_id, provider_id)) =
                            self.select_model(None, query.clone()).await?
                        {
                            self.write_choice(model_id.as_str())?;
                            self.write_choice(provider_id.as_ref())?;
                        }
                    }
                    SelectCommand::Agent { query } => {
                        if let Some(agent_id) = self.select_agent(query.clone()).await? {
                            self.write_choice(agent_id.as_str())?;
                        }
                    }
                    SelectCommand::Provider { query, configured } => {
                        if let Some(provider) =
                            self.select_provider(query.clone(), *configured).await?
                        {
                            self.write_choice(provider.id().as_ref())?;
                        }
                    }
                    SelectCommand::ReasoningEffort { query } => {
                        if let Some(effort) = self
                            .select_reasoning_effort("Reasoning Effort", query.clone())
                            .await?
                        {
                            self.write_choice(effort)?;
                        }
                    }
                    SelectCommand::Command { query } => {
                        let rows = Self::porcelain_rows(self.commands_porcelain().await?)?;

                        if !rows.is_empty() {
                            self.select_row_output("Command", query.clone(), rows)?;
                        }
                    }
                    SelectCommand::Conversation { query, parent } => {
                        let conversations = if let Some(parent_id) = parent {
                            let parent_conv = self.validate_conversation_exists(parent_id).await?;
                            let children = self.fetch_related_conversations(&parent_conv).await;
                            if children.is_empty() {
                                // The shell plugins read stdout
                                self.writeln_to_stderr(
                                    TitleFormat::info("No child conversations found.")
                                        .display()
                                        .to_string(),
                                )?;
                            }
                            children
                        } else {
                            let max_conversations = self.config.max_conversations;
                            let conversations =
                                self.api.get_conversations(Some(max_conversations)).await?;
                            Conversation::user_initiated(conversations)
                        };

                        if !conversations.is_empty()
                            && let Some(conversation) = ConversationSelector::select_conversation(
                                &conversations,
                                self.state.conversation_id,
                                query.clone(),
                            )
                            .await?
                        {
                            self.write_choice(conversation.id)?;
                        }
                    }
                }
                return Ok(());
            }
        }
        Ok(())
    }

    async fn handle_conversation_command(
        &mut self,
        conversation_group: crate::cli::ConversationCommandGroup,
    ) -> anyhow::Result<()> {
        match conversation_group.command {
            ConversationCommand::List { porcelain } => {
                self.on_show_conversations(porcelain).await?;
            }
            ConversationCommand::New => {
                self.handle_generate_conversation_id().await?;
            }
            ConversationCommand::Dump { id, html } => {
                self.validate_conversation_exists(&id).await?;

                let original_id = self.state.conversation_id;
                self.state.conversation_id = Some(id);

                self.spinner.start(Some("Dumping"))?;
                self.on_dump(html).await?;

                self.state.conversation_id = original_id;
            }
            ConversationCommand::Compact { id } => {
                self.validate_conversation_exists(&id).await?;

                let original_id = self.state.conversation_id;
                self.state.conversation_id = Some(id);

                self.spinner.start(Some("Compacting"))?;
                self.on_compaction().await?;

                self.state.conversation_id = original_id;
            }
            ConversationCommand::Delete { id } => {
                let conversation_id =
                    ConversationId::parse(&id).context(format!("Invalid conversation ID: {id}"))?;

                self.validate_conversation_exists(&conversation_id).await?;

                self.on_conversation_delete(conversation_id).await?;
            }
            ConversationCommand::Retry { id } => {
                self.validate_conversation_exists(&id).await?;

                let original_id = self.state.conversation_id;
                self.state.conversation_id = Some(id);

                self.spinner.start(None)?;
                self.on_message(None).await?;

                self.state.conversation_id = original_id;
            }
            ConversationCommand::Resume { id } => {
                self.validate_conversation_exists(&id).await?;

                self.state.conversation_id = Some(id);
                self.writeln_title(TitleFormat::info(format!("Resumed conversation: {id}")))?;
                // Interactive mode will be handled by the main loop
            }
            ConversationCommand::Show { id, md } => {
                let conversation = self.validate_conversation_exists(&id).await?;

                self.on_show_last_message(conversation, md).await?;
            }
            ConversationCommand::Info { id } => {
                let conversation = self.validate_conversation_exists(&id).await?;

                self.on_show_conv_info(conversation).await?;
            }
            ConversationCommand::Stats { id, porcelain } => {
                let conversation = self.validate_conversation_exists(&id).await?;

                self.on_show_conv_stats(conversation, porcelain).await?;
            }
            ConversationCommand::Clone { id, porcelain } => {
                let conversation = self.validate_conversation_exists(&id).await?;

                self.spinner.start(Some("Cloning"))?;
                self.on_clone_conversation(conversation, porcelain).await?;
                self.spinner.stop(None)?;
            }
            ConversationCommand::Worktree { id, action } => {
                self.on_worktree(Some(id), action).await?;
            }
            ConversationCommand::Rename { id, name } => {
                self.validate_conversation_exists(&id).await?;

                let name = name.trim().to_string();
                if name.is_empty() {
                    return Err(anyhow::anyhow!(
                        "Please provide a name for the conversation."
                    ));
                }
                self.api.rename_conversation(&id, name.clone()).await?;
                self.writeln_title(TitleFormat::info(format!(
                    "Conversation renamed to '{}'",
                    name.bold()
                )))?;
            }
        }
        Ok(())
    }

    async fn validate_conversation_exists(
        &self,
        conversation_id: &ConversationId,
    ) -> anyhow::Result<Conversation> {
        let conversation = self.api.conversation(conversation_id).await?;

        conversation.ok_or_else(|| anyhow::anyhow!("Conversation '{conversation_id}' not found"))
    }

    async fn on_conversation_delete(
        &mut self,
        conversation_id: ConversationId,
    ) -> anyhow::Result<()> {
        self.spinner.start(Some("Deleting conversation"))?;
        let deleted = self.api.delete_conversation(&conversation_id).await;
        // Stop first, so that an error does not leave the animation behind
        self.spinner.stop(None)?;
        deleted?;
        self.writeln_title(TitleFormat::debug(format!(
            "Successfully deleted conversation '{}'",
            conversation_id
        )))?;
        Ok(())
    }

    /// Handle `mcp login <name>` command.
    ///
    /// Triggers the OAuth authentication flow for the specified MCP server.
    /// Uses the API layer which delegates to rmcp's OAuth state machine
    /// for metadata discovery, dynamic registration, PKCE, and token exchange.
    async fn handle_mcp_login(&mut self, name: &str, ssh: bool) -> anyhow::Result<()> {
        // The definition decides where the login and its secrets go, so a
        // project file counts only after the user accepted it
        let config = self.api.read_trusted_mcp_config().await?;
        let server = config.find_server(name);

        match server {
            Some((matched_name, forge_domain::McpServerConfig::Http(http))) => {
                // Check auth status first
                let status = self.api.mcp_auth_status(&http.url).await?;
                if status == "authenticated" {
                    // The hint must name the server the way `mcp logout` finds
                    // it
                    self.writeln_title(TitleFormat::info(
                        format!("MCP server '{}' is already authenticated. Use 'mcp logout {}' first to re-authenticate.", matched_name, matched_name)
                    ))?;
                    return Ok(());
                }

                // Force re-auth by removing any stale credentials
                let _ = self.api.mcp_logout(Some(&http.url)).await;

                // Run the OAuth flow (opens browser, waits for callback)
                self.api
                    .mcp_auth(http, ssh)
                    .await
                    .with_context(|| format!("Authentication with MCP server '{name}' failed"))?;
                self.writeln_title(TitleFormat::info(format!(
                    "Successfully authenticated with MCP server '{name}'"
                )))?;

                // Reload MCP to reconnect with new credentials. The login
                // itself is complete, so an error here does not fail it.
                self.spinner.start(Some("Reloading MCPs"))?;
                match self.api.reload_mcp().await {
                    Ok(()) => {
                        self.writeln_title(TitleFormat::info("MCP reloaded"))?;
                    }
                    Err(e) => {
                        self.writeln_title(TitleFormat::error(format!(
                            "MCP reload failed: {e:#}"
                        )))?;
                    }
                }
            }
            Some(_) => anyhow::bail!(
                "MCP server '{name}' is not an HTTP server (OAuth only applies to HTTP servers)"
            ),
            None => {
                let all = self.api.read_mcp_config(None).await?;
                anyhow::bail!(mcp_not_usable(name, &all))
            }
        }
        Ok(())
    }

    /// Handle `mcp logout <name>` command.
    ///
    /// Removes stored OAuth credentials for the specified MCP server
    /// or all servers if "all" is specified.
    /// Automatically reloads MCPs after logout to reflect auth state change.
    async fn handle_mcp_logout(&mut self, name: &str) -> anyhow::Result<()> {
        // As for the login, otherwise a project file could keep the user signed
        // in to the user's server of the same name
        let config = self.api.read_trusted_mcp_config().await?;

        // A server named "all" or a case variant of it wins over the bulk
        // logout, but not one of a project file that is not accepted: such a
        // file must not stop the user from signing out everywhere
        let is_all = name == "all"
            && !config
                .mcp_servers
                .keys()
                .any(|key| key.as_str().to_lowercase() == "all");

        if is_all {
            self.api.mcp_logout(None).await?;
            self.writeln_title(TitleFormat::info("Removed all MCP OAuth credentials"))?;
        } else {
            let server = config.find_server(name);

            match server {
                Some((_, forge_domain::McpServerConfig::Http(http))) => {
                    self.api.mcp_logout(Some(&http.url)).await?;
                    self.writeln_title(TitleFormat::info(format!(
                        "Removed OAuth credentials for MCP server '{}'",
                        name
                    )))?;
                }
                Some(_) => anyhow::bail!("MCP server '{name}' is not an HTTP server"),
                None => {
                    let all = self.api.read_mcp_config(None).await?;
                    anyhow::bail!(mcp_not_usable(name, &all))
                }
            }
        }

        // Reload MCPs to reflect auth state change
        self.spinner.start(Some("Reloading MCPs"))?;
        self.api.reload_mcp().await?;
        self.writeln_title(TitleFormat::info("MCP reloaded"))?;

        Ok(())
    }

    async fn handle_provider_command(
        &mut self,
        provider_group: crate::cli::ProviderCommandGroup,
    ) -> anyhow::Result<()> {
        use crate::cli::ProviderCommand;

        match provider_group.command {
            ProviderCommand::Login { provider } => {
                self.handle_provider_login(provider.as_ref()).await?;
            }
            ProviderCommand::Logout { provider } => {
                self.handle_provider_logout(provider.as_ref()).await?;
            }
            ProviderCommand::List { types } => {
                self.on_show_providers(provider_group.porcelain, types)
                    .await?;
            }
        }

        Ok(())
    }

    /// Signs in to a provider and chooses a model for an editor, which only
    /// sees from the exit code whether this is finished.
    async fn on_acp_login(&mut self) -> Result<()> {
        const UNFINISHED: &str = "The sign-in is not finished";

        anyhow::ensure!(
            std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
            "The sign-in needs a terminal"
        );
        let provider = self
            .select_provider(None, false)
            .await?
            .context(UNFINISHED)?;
        // Also with a saved login, so that a wrong key can be replaced
        let provider = self
            .configure_provider(provider.id(), provider.auth_methods().to_vec())
            .await?
            .context(UNFINISHED)?;
        self.on_model_selection(Some(provider.id))
            .await?
            .context(UNFINISHED)?;
        self.writeln_title(TitleFormat::info(
            "Wissetty is ready. Start a new chat in the editor.",
        ))
    }

    async fn handle_provider_login(
        &mut self,
        provider_id: Option<&ProviderId>,
    ) -> anyhow::Result<()> {
        // Get the provider to login to
        let any_provider = if let Some(id) = provider_id {
            // Specific provider requested
            self.api.get_provider(id).await?
        } else {
            // Fetch all providers for selection (no type filter, like shell
            // :login)
            let providers = self.api.get_providers().await?;

            match self.select_provider_from_list(providers, "Provider", None, None)? {
                Some(provider) => provider,
                None => {
                    self.writeln_title(TitleFormat::info("Cancelled"))?;
                    return Ok(());
                }
            }
        };

        // For login, always configure (even if already configured) to allow
        // re-authentication
        let provider = match self
            .configure_provider(any_provider.id(), any_provider.auth_methods().to_vec())
            .await?
        {
            Some(provider) => provider,
            None => return Ok(()),
        };

        // Set as default and handle model selection
        self.finalize_provider_activation(provider, None).await
    }

    async fn handle_provider_logout(
        &mut self,
        provider_id: Option<&ProviderId>,
    ) -> anyhow::Result<bool> {
        self.api.check_credentials().await?;

        // If provider_id is specified, logout from that specific provider
        if let Some(id) = provider_id {
            let provider = self.api.get_provider(id).await?;

            if !provider.is_configured() {
                return Err(anyhow::anyhow!("Provider '{id}' is not configured"));
            }
            self.api.remove_provider(id).await?;
            self.writeln_title(TitleFormat::debug(format!(
                "Successfully logged out from {id}"
            )))?;
            return Ok(true);
        }

        // Fetch and filter configured providers (like shell :logout filters to
        // status [yes])
        let configured_providers: Vec<AnyProvider> = self
            .api
            .get_providers()
            .await?
            .into_iter()
            .filter(|p| p.is_configured())
            .collect();

        if configured_providers.is_empty() {
            self.writeln_title(TitleFormat::info("No configured providers found"))?;
            return Ok(false);
        }

        match self.select_provider_from_list(configured_providers, "Provider", None, None)? {
            Some(provider) => {
                let provider_id = provider.id();
                self.api.remove_provider(&provider_id).await?;
                self.writeln_title(TitleFormat::debug(format!(
                    "Successfully logged out from {provider_id}"
                )))?;
                return Ok(true);
            }
            None => {
                self.writeln_title(TitleFormat::info("Cancelled"))?;
            }
        }

        Ok(false)
    }

    async fn handle_commit_command(
        &mut self,
        commit_group: CommitCommandGroup,
    ) -> anyhow::Result<CommitResult> {
        self.spinner.start(Some("Creating commit"))?;

        // Convert Vec<String> to Option<String> by joining with spaces
        let additional_context = if commit_group.text.is_empty() {
            None
        } else {
            Some(commit_group.text.join(" "))
        };

        // Handle the commit command
        let result = self
            .api
            .commit(
                commit_group.preview,
                commit_group.max_diff_size,
                commit_group.diff,
                additional_context,
            )
            .await;

        match result {
            Ok(result) => {
                self.spinner.stop(None)?;
                Ok(result)
            }
            Err(e) => {
                self.spinner.stop(None)?;
                Err(e)
            }
        }
    }

    /// Builds an Info structure for agents with their details
    async fn build_agents_info(&self, custom: bool) -> anyhow::Result<Info> {
        let mut agents = self.api.get_agents().await?;
        // Sort agents alphabetically by ID
        agents.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));

        // Filter agents based on custom flag
        if custom {
            agents.retain(|agent| agent.path.is_some());
        }

        let mut info = Info::new();

        for agent in agents.iter() {
            let id = agent.id.as_str().to_string();
            let title = agent
                .title
                .as_deref()
                .map(|title| title.lines().collect::<Vec<_>>().join(" "));

            // Get provider and model for this agent
            let provider_name = match self.get_provider(Some(agent.id.clone())).await {
                Ok(p) => p.id.to_string(),
                Err(e) => format!("Error: [{}]", e),
            };

            let model_name = agent.model.as_str().to_string();

            let reasoning = if agent
                .reasoning
                .as_ref()
                .and_then(|a| a.enabled)
                .unwrap_or_default()
            {
                status::YES
            } else {
                status::NO
            };

            let location = agent
                .path
                .as_ref()
                .map(|s| s.to_string())
                .unwrap_or_else(|| markers::BUILT_IN.to_string());

            info = info
                .add_title(id.to_case(Case::UpperSnake))
                .add_key_value("Id", id)
                .add_key_value("Title", title)
                .add_key_value("Location", location)
                .add_key_value("Provider", provider_name)
                .add_key_value("Model", model_name)
                .add_key_value("Reasoning Enabled", reasoning);
        }

        Ok(info)
    }

    async fn on_show_agents(&mut self, porcelain: bool, custom: bool) -> anyhow::Result<()> {
        let agents = self.api.get_agent_infos().await?;
        self.warn_invalid_agents().await?;

        if agents.is_empty() {
            return Ok(());
        }

        let info = self.build_agents_info(custom).await?;

        if porcelain {
            let porcelain = Porcelain::from(&info)
                .drop_col(0)
                .truncate(3, 60)
                .uppercase_headers();
            self.writeln(porcelain)?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Lists all the providers
    async fn on_show_providers(
        &mut self,
        porcelain: bool,
        types: Vec<forge_domain::ProviderType>,
    ) -> anyhow::Result<()> {
        // Without the warning it looks as if the user was signed out
        if let Err(error) = self.api.check_credentials().await {
            self.warn_credentials(&error)?;
        }
        let mut providers = self.api.get_providers().await?;

        // Filter by type if specified
        if !types.is_empty() {
            providers.retain(|p| types.contains(p.provider_type()));
        }

        if providers.is_empty() {
            return Ok(());
        }

        let mut info = Info::new();

        for provider in providers.iter() {
            let id: &str = &provider.id();
            let display_name = provider.id().to_string();
            let domain = if let Some(url) = provider.url() {
                url.domain().map(|d| d.to_string()).unwrap_or_default()
            } else {
                markers::EMPTY.to_string()
            };
            let configured = provider.is_configured();
            info = info
                .add_title(id.to_case(Case::UpperSnake))
                .add_key_value("name", display_name)
                .add_key_value("id", id)
                .add_key_value("host", domain);
            if configured {
                info = info.add_key_value("logged in", status::YES);
            };
        }

        if porcelain {
            let porcelain = Porcelain::from(&info).drop_col(0).uppercase_headers();
            self.writeln(porcelain)?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Lists all the models
    async fn on_show_models(&mut self, porcelain: bool) -> anyhow::Result<()> {
        self.spinner.start(Some("Fetching Models"))?;

        let result = self.api.get_all_provider_models().await;
        self.spinner.stop(None)?;
        let AllProviderModels { models: mut all_provider_models, failures } = result?;
        self.warn_provider_failures(&failures)?;
        self.warn_empty_providers(&all_provider_models)?;

        if all_provider_models.is_empty() {
            return Ok(());
        }

        // Sort models and then providers
        all_provider_models
            .iter_mut()
            .for_each(|pm| pm.models.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str())));
        all_provider_models.sort_by(|a, b| a.provider_id.as_ref().cmp(b.provider_id.as_ref()));

        let mut info = Info::new();
        for pm in &all_provider_models {
            let provider_id: &str = &pm.provider_id;
            let provider_display = pm.provider_id.to_string();
            for model in &pm.models {
                let id = model.id.to_string();
                info = info
                    .add_title(&id)
                    .add_key_value("Model", model.name.as_ref().unwrap_or(&id))
                    .add_key_value("Provider", &provider_display)
                    .add_key_value("Provider Id", provider_id);

                // Add context length if available, otherwise use "unknown"
                if let Some(limit) = model.context_length {
                    let context = if limit >= 1_000_000 {
                        format!("{}M", limit / 1_000_000)
                    } else if limit >= 1000 {
                        format!("{}k", limit / 1000)
                    } else {
                        format!("{limit}")
                    };
                    info = info.add_key_value("Context Window", context);
                } else {
                    info = info.add_key_value("Context Window", markers::EMPTY)
                }

                // Add tools support indicator if explicitly supported
                if let Some(supported) = model.tools_supported {
                    info = info.add_key_value(
                        "Tool Supported",
                        if supported { status::YES } else { status::NO },
                    )
                } else {
                    info = info.add_key_value("Tools", markers::EMPTY)
                }

                // Add image modality support indicator
                info = info.add_key_value("Image", image_support(model));
            }
        }

        if porcelain {
            self.writeln(Porcelain::from(&info).truncate(1, 40).uppercase_headers())?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    async fn commands_porcelain(&self) -> Result<Porcelain> {
        let custom_commands = self.api.get_commands().await?;
        let mut info = Info::new();

        for cmd in AppCommand::iter().filter(|c| {
            c.is_shell_command() && !c.is_agent_switch() && c.is_available(&self.config)
        }) {
            let command = cmd.to_command();
            info = info
                .add_title(&command.name)
                .add_key_value("type", CommandType::Command)
                .add_key_value("description", command.searchable_description());
        }

        info = info
            .add_title("ask")
            .add_key_value("type", CommandType::Agent)
            .add_key_value(
                "description",
                "Research and investigation agent [alias for: sage]",
            )
            .add_title("plan")
            .add_key_value("type", CommandType::Agent)
            .add_key_value(
                "description",
                "Planning and strategy agent [alias for: muse]",
            )
            .add_title("forge")
            .add_key_value("type", CommandType::Agent)
            .add_key_value(
                "description",
                "Implementation agent, by its former name [alias for: wissetty]",
            )
            .add_title("act")
            .add_key_value("type", CommandType::Agent)
            .add_key_value("description", "Implementation agent [alias for: wissetty]");

        let agent_infos = self.api.get_agent_infos().await?;
        for agent_info in agent_infos {
            let title = agent_info
                .title
                .map(|title| title.lines().collect::<Vec<_>>().join(" "));
            info = info
                .add_title(agent_info.id.to_string())
                .add_key_value("type", CommandType::Agent)
                .add_key_value("description", title);
        }

        for command in custom_commands {
            info = info
                .add_title(command.name.clone())
                .add_key_value("type", CommandType::Custom)
                .add_key_value("description", command.description.clone());
        }

        Ok(Porcelain::from(&info)
            .uppercase_headers()
            .sort_by(&[1, 0])
            .to_case(&[1], Case::UpperSnake)
            .map_col(0, |col| {
                if col.as_deref() == Some(headers::ID) {
                    Some("COMMAND".to_string())
                } else {
                    col
                }
            }))
    }

    /// Lists all the commands
    async fn on_show_commands(&mut self, porcelain: bool) -> anyhow::Result<()> {
        let custom_commands = self.api.get_commands().await?;
        self.warn_invalid_agents().await?;
        self.warn_invalid_commands().await?;

        if porcelain {
            self.writeln(self.commands_porcelain().await?)?;
        } else {
            // Non-porcelain: `:help` of the shell plugins, in the same format
            // as /help in the REPL.
            let command_manager = ForgeCommandManager::for_shell();
            command_manager.update_experiments(&self.config);
            command_manager.register_all(custom_commands);
            let info = Info::commands(&command_manager, ':');
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Lists only custom commands (used by `forge run`)
    async fn on_show_custom_commands(&mut self, porcelain: bool) -> anyhow::Result<()> {
        let custom_commands = self.api.get_commands().await?;
        self.warn_invalid_commands().await?;
        let mut info = Info::new();

        for command in custom_commands {
            info = info
                .add_title(command.name.clone())
                .add_key_value("description", command.description.clone());
        }

        if porcelain {
            let porcelain = Porcelain::from(&info).uppercase_headers();
            self.writeln(porcelain)?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Lists available skills
    async fn on_show_skills(&mut self, porcelain: bool, custom: bool) -> anyhow::Result<()> {
        let skills = self.api.get_skills().await?;

        let skills = filter_skills(skills, custom);

        let mut info = Info::new();
        let env = self.api.environment();

        for skill in skills {
            info = info
                .add_title(skill.name.clone().to_case(Case::Sentence).to_uppercase())
                .add_key_value("name", skill.name);

            if let Some(path) = skill.path {
                info = info.add_key_value("path", format_display_path(&path, &env.cwd));
            }

            info = info.add_key_value("description", skill.description);
        }

        if porcelain {
            let porcelain = Porcelain::from(&info)
                .drop_col(0)
                .truncate(2, 60)
                .uppercase_headers();
            self.writeln(porcelain)?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Lists the hooks of the user and the project. Messages about entries that
    /// cannot be used go to stderr so that the list can still be parsed.
    async fn on_show_hooks(&mut self, porcelain: bool) -> anyhow::Result<()> {
        let files = self.api.get_command_hooks().await?;
        let cwd = self.api.environment().cwd;

        for file in &files {
            let path = escape_control_characters(&format_display_path(&file.path, &cwd));
            for warning in &file.warnings {
                let title = TitleFormat::warning(path.clone())
                    .sub_title(escape_control_characters(warning));
                self.writeln_to_stderr(title.display().to_string())?;
            }
        }

        if !porcelain && files.iter().all(|file| file.hooks.is_empty()) {
            return self.writeln_title(TitleFormat::info("No hooks found"));
        }

        if porcelain {
            let porcelain = Porcelain::from(&hooks_table(&files, &cwd))
                .drop_col(0)
                .truncate(3, 60)
                .uppercase_headers();
            self.writeln(porcelain)?;
        } else {
            self.writeln(hooks_info(&files, &cwd))?;
        }
        Ok(())
    }

    /// Lets the user choose between the file of the project and the one for all
    /// projects.
    fn select_config_file(
        question: &str,
        project: PathBuf,
        user: PathBuf,
    ) -> anyhow::Result<Option<PathBuf>> {
        // Both are the same file when the project is the home directory
        let is_same = project == user;
        let mut choices = vec![FileChoice { label: "This project", path: project }];
        if !is_same {
            choices.push(FileChoice { label: "All projects", path: user });
        }
        let choice = ForgeWidget::select(question, choices).prompt()?;
        Ok(choice.map(|choice| choice.path))
    }

    /// Lets the user choose one of the files with hooks, opens it in the editor
    /// and then lists the hooks, which also shows mistakes in the file.
    async fn on_hooks_edit(&mut self) -> anyhow::Result<()> {
        let env = self.api.environment();
        let Some(path) = Self::select_config_file(
            "Which hooks do you want to edit?",
            env.hooks_local_path(),
            env.hooks_user_path(),
        )?
        else {
            return Ok(());
        };

        create_file_if_missing(&path, "{\n  \"hooks\": {}\n}\n")?;
        open_in_editor(&path)?;
        self.on_show_hooks(false).await
    }

    /// Lists the permission rules. For scripts, all messages go to stderr so
    /// that the list can still be parsed.
    async fn on_show_permissions(&mut self, porcelain: bool) -> anyhow::Result<()> {
        let rules = self.api.get_permission_rules().await?;
        let mut messages = Vec::new();
        match &rules {
            None => messages.push(
                "There is no file with permission rules yet. Wissetty creates it with the default rules the first time it checks a tool in restricted mode."
            ),
            Some(rules) if rules.policies.is_empty() => {
                messages.push("The file contains no permission rules")
            }
            Some(_) => {}
        }
        if !self.config.restricted {
            messages.push("Restricted mode is off, so the permission rules are not used");
        }

        if let Some(rules) = rules.filter(|rules| !rules.policies.is_empty()) {
            if porcelain {
                let table = Porcelain::from(&rules_table(&rules)?)
                    .drop_col(0)
                    .uppercase_headers();
                self.writeln(table)?;
            } else {
                self.writeln(rules_info(&rules)?)?;
            }
        }
        for message in messages {
            let title = TitleFormat::info(message);
            if porcelain {
                self.writeln_to_stderr(title.display().to_string())?;
            } else {
                self.writeln_title(title)?;
            }
        }
        Ok(())
    }

    /// Opens the file with the permission rules in the editor and then lists
    /// the rules, which also shows a mistake in the file.
    async fn on_permissions_edit(&mut self) -> anyhow::Result<()> {
        self.api.create_permissions_file().await?;
        open_in_editor(&self.api.environment().permissions_path())?;
        self.on_show_permissions(false).await
    }

    /// Lets the user choose a permission rule and removes it after a
    /// confirmation.
    async fn on_permissions_remove(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
            "Choosing a permission rule needs a terminal. Use 'wissetty permission edit' to change the file."
        );
        let rules = self.api.get_permission_rules().await?.unwrap_or_default();
        if rules.policies.is_empty() {
            return self.on_show_permissions(false).await;
        }

        let width = terminal_size::terminal_size().map_or(80, |(width, _)| width.0);
        let row = ForgeWidget::select_rows("Remove a permission rule", rule_rows(&rules)?)
            .preview_if_cut(width)
            .prompt()?;
        let Some(policy) = row
            .and_then(|row| row.raw.parse::<usize>().ok())
            .and_then(|index| rules.policies.iter().nth(index))
        else {
            return Ok(());
        };

        let rule = rule_json(policy)?;
        let answer = ForgeWidget::confirm("Remove this permission rule?")
            .with_description(format!(
                "{rule}\n\nThe file is written again without this rule. Comments in it are lost."
            ))
            .with_default(false)
            .prompt()?;
        if answer != Some(true) {
            return self.writeln_title(TitleFormat::info("The permission rule is kept"));
        }
        let title = if self.api.remove_permission_rule(policy).await? {
            TitleFormat::info("Removed the permission rule").sub_title(rule)
        } else {
            TitleFormat::warning("The file no longer contains this permission rule").sub_title(rule)
        };
        self.writeln_title(title)
    }

    /// Fails with a hint how to turn the experiment on while it is off.
    fn ensure_experiment_on(&self, experiment: Experiment) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.config.is_experiment_on(experiment),
            "This command belongs to the experiment \"{}\", which is off. Turn it on with 'wissetty experiments'.",
            experiment.name()
        );
        Ok(())
    }

    /// Shows, leaves or removes the worktree in which the agent of a
    /// conversation works. This also works while the experiment is off, because
    /// the worktree stays active then.
    async fn on_worktree(
        &mut self,
        id: Option<ConversationId>,
        action: Option<WorktreeCommand>,
    ) -> anyhow::Result<()> {
        let conversation = match id {
            Some(id) => self.api.conversation(&id).await?,
            None => None,
        };
        let active = conversation
            .and_then(|conversation| Some((conversation.id, conversation.metrics.worktree?)));
        if active.is_none() {
            self.ensure_experiment_on(Experiment::AgentWorktree)?;
        }

        match (action, active) {
            (None, active) => {
                let active = active.map(|(_, worktree)| worktree);
                let directory = match &active {
                    Some(worktree) => worktree.main_dir.clone(),
                    None => self.api.environment().cwd,
                };
                let listed = self.api.list_worktrees(&directory).await?;
                self.writeln(worktree_info(active.as_ref(), &listed))
            }
            (Some(_), None) => anyhow::bail!("This conversation has no active worktree"),
            (Some(WorktreeCommand::Leave), Some((id, worktree))) => {
                self.api.leave_worktree(&id).await?;
                self.writeln_title(TitleFormat::info(format!(
                    "The agent works in {} again. The branch {} and the directory {} are kept, if they still exist.",
                    worktree.main_dir.display(),
                    worktree.branch,
                    worktree.path.display()
                )))
            }
            (Some(WorktreeCommand::Remove), Some((id, worktree))) => {
                self.on_worktree_remove(&id, &worktree).await
            }
        }
    }

    /// Removes the worktree of a conversation. Asks first if something would be
    /// lost, and again if that changed while the question was open.
    async fn on_worktree_remove(
        &mut self,
        id: &ConversationId,
        worktree: &ActiveWorktree,
    ) -> anyhow::Result<()> {
        let mut confirmed = WorktreeLosses::default();
        while let WorktreeRemoval::Refused(losses) =
            self.api.remove_worktree(id, &confirmed).await?
        {
            let title = format!("Removing {} loses this:", worktree.path.display());
            let lines: Vec<_> = losses
                .lines()
                .iter()
                .map(|line| format!("  {}", escape_control_characters(line)))
                .collect();
            self.writeln_title(TitleFormat::warning(&title))?;
            for line in &lines {
                self.writeln(line)?;
            }
            anyhow::ensure!(
                std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
                "The worktree is kept, because nobody can confirm this without a terminal"
            );
            let height = terminal_size::terminal_size().map_or(24, |(_, height)| height.0);
            let answer = ForgeWidget::confirm("Remove the worktree anyway?")
                .with_description(losses_on_screen(&title, &lines, height.into()))
                .with_default(false)
                .prompt()?;
            if answer != Some(true) {
                return self.writeln_title(TitleFormat::info("The worktree is kept"));
            }
            confirmed = losses;
        }
        self.writeln_title(TitleFormat::info(format!(
            "Removed {}. The branch {} is kept, and the agent works in {} again.",
            worktree.path.display(),
            worktree.branch,
            worktree.main_dir.display()
        )))
    }

    /// Lists the experiments and switches the selected one until the user
    /// closes the list. Without a terminal it only prints the list.
    async fn on_experiments(&mut self) -> anyhow::Result<()> {
        let is_terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        let mut selected = None;
        loop {
            self.config = ForgeConfig::read()?;
            self.command.update_experiments(&self.config);
            let rows = experiment_rows(
                &self.config,
                ConfigReader::experiment_env_var,
                ENDED_EXPERIMENTS,
            );
            if !is_terminal {
                for row in rows {
                    self.writeln(row.display)?;
                }
                return Ok(());
            }

            let width = terminal_size::terminal_size().map_or(80, |(width, _)| width.0);
            let row = ForgeWidget::select_rows("Experiments", rows)
                .initial_raw(selected)
                .preview_if_cut(width)
                .prompt()?;
            let Some(row) = row else {
                return Ok(());
            };
            let experiment = Experiment::iter()
                .find(|experiment| experiment.setting() == row.raw)
                .filter(|experiment| ConfigReader::experiment_env_var(*experiment).is_none());
            if let Some(experiment) = experiment {
                let on = !self.config.is_experiment_on(experiment);
                self.api
                    .update_config(vec![ConfigOperation::SetExperiment(experiment, on)])
                    .await?;
            }
            selected = Some(row.raw);
        }
    }

    /// Turns restricted mode on or off, or toggles it without a state. It is
    /// saved and applies from the next tool call. Only a session can keep it
    /// when an environment variable says something else.
    async fn on_restricted(
        &mut self,
        state: Option<Switch>,
        is_session: bool,
    ) -> anyhow::Result<()> {
        let on = state.map_or(!self.config.restricted, |state| state == Switch::On);
        self.api
            .update_config(vec![ConfigOperation::SetRestricted(on)])
            .await?;
        self.config.restricted = on;

        let from_env = ConfigReader::default()
            .read_defaults()
            .read_env()
            .build()?
            .restricted;
        let variable = ConfigReader::setting_env_var("restricted").filter(|_| from_env != on);
        let other = if from_env { "on" } else { "off" };
        if let Some(name) = variable.as_ref().filter(|_| !is_session) {
            self.writeln_title(TitleFormat::warning(format!(
                "Restricted mode stays {other} here, because {name} takes precedence. Your choice is saved and applies where the variable is not set."
            )))?;
            return Ok(());
        }

        if on {
            let env = self.api.environment();
            self.writeln_title(TitleFormat::info(format!(
                "Restricted mode is on. {} decides what is allowed; without that file, the agent may only read without asking.",
                format_path_for_display(&env, &env.permissions_path())
            )))?;
        } else {
            self.writeln_title(TitleFormat::warning(
                "Restricted mode is off. The agent no longer asks before it changes files or runs commands.",
            ))?;
        }

        if let Some(name) = variable {
            self.writeln_title(TitleFormat::info(format!(
                "This applies to this session. At the next start, {name} turns it {other} again."
            )))?;
        }
        Ok(())
    }

    /// Lists files and directories in the current workspace.
    ///
    /// Uses the same `Walker::max_all()` configuration as the REPL file picker
    /// and the shell plugin (`fd --type f --type d --hidden --exclude .git`):
    /// hidden files included, respects `.gitignore`, directories suffixed with
    /// `/`.
    async fn on_list_files(&mut self, porcelain: bool) -> anyhow::Result<()> {
        let env = self.api.environment();
        let files = Walker::max_all()
            .cwd(env.cwd.clone())
            .get()
            .await
            .context("Failed to walk workspace files")?;

        if porcelain {
            for file in files {
                self.writeln(file.path)?;
            }
        } else {
            let mut info = Info::new();
            for file in &files {
                info = info.add_key_value("path", file.path.clone());
            }
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Lists current configuration values
    async fn on_show_config(&mut self, porcelain: bool) -> anyhow::Result<()> {
        // Get the effective resolved config
        let config = &self.config;

        // Serialize to TOML pretty format
        let config_toml = toml_edit::ser::to_string_pretty(config)
            .map_err(|e| anyhow::anyhow!("Failed to serialize config: {}", e))?;

        if porcelain {
            // For porcelain mode, output raw TOML without highlighting
            self.writeln(config_toml)?;
        } else {
            // For human-readable mode, add a title and syntax-highlight the
            // TOML
            self.writeln("\nCONFIGURATION\n".bold().dimmed())?;
            let highlighted =
                forge_display::SyntaxHighlighter::default().highlight(&config_toml, "toml");
            self.writeln(highlighted)?;
        }

        Ok(())
    }

    /// Displays available tools for the current agent
    async fn on_show_tools(&mut self, agent_id: AgentId, porcelain: bool) -> anyhow::Result<()> {
        // A running spinner would cover the question about the project file
        self.spinner.stop(None)?;
        self.api.init_mcp().await?;

        self.spinner.start(Some("Loading"))?;
        let all_tools = self.api.get_tools(Some(agent_id.clone())).await?;
        let agents = self.api.get_agents().await?;
        let agent = agents.into_iter().find(|agent| agent.id == agent_id);
        let agent_tools = if let Some(agent) = agent {
            let resolver = ToolResolver::new(all_tools.clone().into());
            resolver
                .resolve(&agent)
                .into_iter()
                .map(|def| def.name.clone())
                .collect()
        } else {
            Vec::new()
        };

        let info = format_tools(&agent_tools, &all_tools);
        if porcelain {
            self.writeln(
                Porcelain::from(&info)
                    .into_long()
                    .drop_col(1)
                    .uppercase_headers(),
            )?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Displays the settings, the tools and the complete error of an MCP server
    async fn on_show_mcp_server(&mut self, name: &str) -> anyhow::Result<()> {
        // A running spinner would cover the question about the project file
        self.spinner.stop(None)?;
        let used = self.api.read_trusted_mcp_config().await?;
        let all = self.api.read_mcp_config(None).await?;
        // A project file that is not accepted does not replace the user's
        // server of the same name
        let (name, server, inactive) = match used.find_server(name) {
            Some((name, server)) => (name, server, None),
            None => {
                let (name, server) = all
                    .find_server(name)
                    .ok_or_else(|| anyhow::anyhow!(mcp_not_found(name, &all)))?;
                (name, server, Some(PROJECT_NOT_ACCEPTED))
            }
        };

        // Get MCP servers to check for failures
        let tools = self.api.get_tools(None).await?;
        self.writeln(mcp_server_info(&name, server, &tools.mcp, inactive))?;

        // Display error if the server failed to initialize
        if let Some(error) = tools.mcp.get_failures().get(&name) {
            self.writeln_title(TitleFormat::error(error))?;
        }
        Ok(())
    }

    /// Drops the stored tools, so that the servers are read again when they are
    /// needed
    async fn on_mcp_reload(&mut self) -> anyhow::Result<()> {
        self.spinner.start(Some("Reloading MCPs"))?;
        self.api.reload_mcp().await?;
        self.writeln_title(TitleFormat::info("MCP reloaded"))
    }

    /// Lets the user choose a configuration file of the MCP servers, opens it
    /// in the editor and then lists the servers. This loads them, so a changed
    /// project file is asked about before it is used.
    async fn on_mcp_edit(&mut self) -> anyhow::Result<()> {
        let env = self.api.environment();
        let Some(path) = Self::select_config_file(
            "Which MCP servers do you want to edit?",
            env.mcp_local_config(),
            env.mcp_user_config(),
        )?
        else {
            return Ok(());
        };

        create_file_if_missing(&path, EMPTY_MCP_CONFIG)?;
        open_in_editor(&path)?;
        self.on_show_mcp_servers(false).await
    }

    /// Lists the MCP servers of the user and switches the selected one until
    /// the user closes the list. Without a terminal it only prints the list.
    async fn on_mcp_toggle(&mut self) -> anyhow::Result<()> {
        let is_terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        let mut selected = None;
        loop {
            let config = self
                .api
                .read_mcp_config(Some(&forge_domain::Scope::User))
                .await?;
            let rows = mcp_toggle_rows(&config);
            if rows.is_empty() {
                let path = self.api.environment().mcp_user_config();
                let message = format!("No MCP servers are configured in {}.", path.display());
                return self.writeln_to_stderr(TitleFormat::info(message).display().to_string());
            }
            if !is_terminal {
                for row in rows {
                    self.writeln(row.display)?;
                }
                return Ok(());
            }

            let row = ForgeWidget::select_rows("Your MCP servers", rows)
                .initial_raw(selected)
                .prompt()?;
            let Some(row) = row else {
                return Ok(());
            };
            let name = forge_api::ServerName::from(row.raw.clone());
            if let Some(server) = config.mcp_servers.get(&name) {
                self.api
                    .set_user_mcp_server_disable(&name, !server.is_disabled())
                    .await?;
            }
            selected = Some(row.raw);
        }
    }

    /// Opens the list of MCP servers and returns the name of the chosen one.
    /// Says so on stderr if there is no server to choose, because the shell
    /// plugins read the choice from stdout.
    ///
    /// # Arguments
    /// * `remote` - Leaves out the servers that run as a local program
    /// * `query` - Initial text of the search
    async fn select_mcp_server(
        &mut self,
        remote: bool,
        query: Option<String>,
    ) -> anyhow::Result<Option<String>> {
        let rows = mcp_server_rows(&self.api.read_mcp_config(None).await?, remote);
        if rows.is_empty() {
            self.report_no_mcp_servers(remote)?;
            return Ok(None);
        }
        let row = self.select_raw_row("MCP server", query, rows, 1, None)?;
        Ok(row.map(|row| row.raw))
    }

    /// Says on stderr that there are no MCP servers, or no remote ones
    fn report_no_mcp_servers(&mut self, remote: bool) -> anyhow::Result<()> {
        let message = if remote {
            "No remote MCP servers are configured."
        } else {
            "No MCP servers are configured."
        };
        self.writeln_to_stderr(TitleFormat::info(message).display().to_string())
    }

    /// Returns the server name that was typed after a command, or lets the user
    /// choose a server if there is none.
    async fn mcp_server_or_select(
        &mut self,
        words: Vec<String>,
        remote: bool,
    ) -> anyhow::Result<Option<String>> {
        if words.is_empty() {
            self.select_mcp_server(remote, None).await
        } else {
            Ok(Some(words.join(" ")))
        }
    }

    /// Displays all MCP servers with their available tools
    async fn on_show_mcp_servers(&mut self, porcelain: bool) -> anyhow::Result<()> {
        // A running spinner would cover the question about the project file
        self.spinner.stop(None)?;
        let used = self.api.read_trusted_mcp_config().await?;

        let mcp_servers = self.api.read_mcp_config(None).await?;
        if !porcelain && mcp_servers.mcp_servers.is_empty() {
            return self.report_no_mcp_servers(false);
        }

        self.spinner.start(Some("Loading MCP servers"))?;
        let all_tools = self.api.get_tools(None).await?;

        let mut info = Info::new();

        for (name, server) in &mcp_servers.mcp_servers {
            // A project file that is not accepted does not replace the
            // user's server of the same name
            let (server, inactive) = match used.mcp_servers.get(name) {
                Some(server) => (server, None),
                None => (server, Some(PROJECT_NOT_ACCEPTED)),
            };
            info = info.extend(mcp_server_info(name, server, &all_tools.mcp, inactive));
        }

        if porcelain {
            self.writeln(Porcelain::from(&info).uppercase_headers().truncate(3, 60))?;
        } else {
            self.writeln(info)?;
        }

        // Show failed MCP servers
        if !porcelain && !all_tools.mcp.get_failures().is_empty() {
            self.writeln("MCP FAILURES\n".dimmed().bold())?;
            for error in all_tools.mcp.get_failures().values() {
                let error = style(error).red();
                self.writeln(error)?;
            }
        }

        Ok(())
    }

    async fn on_info(
        &mut self,
        porcelain: bool,
        conversation_id: Option<ConversationId>,
    ) -> anyhow::Result<()> {
        let mut info = Info::new();

        // Fetch conversation
        let conversation = match conversation_id {
            Some(conversation_id) => self.api.conversation(&conversation_id).await.ok().flatten(),
            None => None,
        };

        // Fetch agent
        let agent = self.api.get_active_agent().await;

        // Fetch model (resolved with default model if unset)
        let model = self.get_agent_model(agent.clone()).await;

        // Fetch agent-specific provider or default provider if unset
        let agent_provider = self.get_provider(agent.clone()).await.ok();

        // Fetch default provider (could be different from the set provider)
        let default_provider = self.api.get_default_provider().await.ok();

        // Add agent information
        info = info.add_title("AGENT");
        if let Some(agent) = agent {
            info = info.add_key_value("ID", agent.as_str().to_uppercase());
        }

        // Add model information if available
        if let Some(model) = model {
            info = info.add_key_value("Model", model.as_str());
        }

        // Add provider information
        match (default_provider, agent_provider) {
            (Some(default), Some(agent_specific)) if default.id != agent_specific.id => {
                // Show both providers if they're different
                info = info.add_key_value("Agent Provider (URL)", agent_specific.url.as_str());
                if let Some(api_key) = agent_specific.api_key() {
                    info = info.add_key_value("Agent API Key", truncate_key(api_key.as_str()));
                }

                info = info.add_key_value("Default Provider (URL)", default.url.as_str());
                if let Some(api_key) = default.api_key() {
                    info = info.add_key_value("Default API Key", truncate_key(api_key.as_str()));
                }
            }
            (Some(provider), _) | (_, Some(provider)) => {
                // Show single provider (either default or agent-specific)
                info = info.add_key_value("Provider (URL)", provider.url.as_str());
                if let Some(api_key) = provider.api_key() {
                    info = info.add_key_value("API Key", truncate_key(api_key.as_str()));
                }
            }
            _ => {
                // No provider available
            }
        }

        // Add conversation information if available
        if let Some(conversation) = conversation {
            info = info.extend(Info::from(&conversation));
        } else {
            info = info.extend(Info::new().add_title("CONVERSATION").add_key("ID"));
        }

        if porcelain {
            self.writeln(Porcelain::from(&info).into_long().skip(1))?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Runs a subcommand of `wissetty zsh` or of another shell
    async fn on_shell_command(
        &mut self,
        shell: Shell,
        command: ShellCommandGroup,
    ) -> anyhow::Result<()> {
        match command {
            ShellCommandGroup::Plugin => println!("{}", shell.plugin()?),
            ShellCommandGroup::Theme => println!("{}", shell.theme()),
            ShellCommandGroup::Doctor => self.on_shell_doctor(shell).await?,
            ShellCommandGroup::Rprompt => {
                print!("{}", self.shell_rprompt(shell).await);
            }
            ShellCommandGroup::Setup => self.on_shell_setup(shell).await?,
            ShellCommandGroup::Keyboard => {
                // Stop spinner before streaming output to avoid interference
                self.spinner.stop(None)?;
                shell.run_keyboard()?;
            }
            ShellCommandGroup::Format { buffer, placeholder } => {
                print!(
                    "{}",
                    crate::shell::paste::format_paste(&buffer, placeholder)
                );
            }
            ShellCommandGroup::PasteImage if self.config.paste_image => {
                // The plugin tells a message from a reference by its start
                let dir = self.api.environment().pasted_images_path();
                print!(
                    "{}",
                    paste_image(&dir).unwrap_or_else(|error| format!("{error:#}"))
                );
            }
            ShellCommandGroup::PasteImage => {}
        }
        Ok(())
    }

    /// Run diagnostics on the shell environment
    async fn on_shell_doctor(&mut self, shell: Shell) -> anyhow::Result<()> {
        // Stop spinner before streaming output to avoid interference
        self.spinner.stop(None)?;

        // Stream the diagnostic output in real-time
        shell.run_doctor()
    }

    /// Shows how to update this installation. Wissetty never checks for,
    /// downloads or installs new versions.
    fn on_update(&mut self) -> anyhow::Result<()> {
        // An unknown location lists every way to update
        let executable = std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .unwrap_or_default();
        self.writeln_title(TitleFormat::info(
            "Wissetty does not check for updates or install them.",
        ))?;
        self.writeln(crate::update::update_instructions(&executable))
    }

    /// Asks for the font and the editor that setup writes to the startup file
    fn ask_setup_options(spec: &ShellSpec) -> anyhow::Result<SetupOptions> {
        // Check nerd font support
        println!();
        println!(
            "{} {} {}",
            "󱙺".bold(),
            "WISSETTY 33.0k".bold(),
            " tonic-1.0".cyan()
        );

        let can_see_nerd_fonts =
            ForgeWidget::confirm("Can you see all the icons clearly without any overlap?")
                .with_default(true)
                .prompt()?;

        let disable_nerd_font = match can_see_nerd_fonts {
            Some(true) => {
                println!();
                false
            }
            Some(false) => {
                println!();
                println!("   {} Nerd Fonts will be disabled", "⚠".yellow());
                println!();
                println!("   You can enable them later by:");
                println!(
                    "   1. Installing a Nerd Font from: {}",
                    "https://www.nerdfonts.com/".dimmed()
                );
                println!("   2. Configuring your terminal to use a Nerd Font");
                println!(
                    "   3. Removing {} from your ~/{}",
                    "NERD_FONT=0".dimmed(),
                    spec.startup_file
                );
                println!();
                true
            }
            None => {
                // User interrupted, default to not disabling
                println!();
                false
            }
        };

        // Ask about editor preference
        let editor_options = vec![
            "Use system default ($EDITOR)",
            "VS Code (code --wait)",
            "Vim",
            "Neovim (nvim)",
            "Nano",
            "Emacs",
            "Sublime Text (subl --wait)",
            "Skip - I'll configure it later",
        ];

        let selected_editor = ForgeWidget::select(
            "Which editor would you like to use for editing prompts?",
            editor_options,
        )
        .prompt()?;

        let forge_editor = match selected_editor {
            Some("Use system default ($EDITOR)") => None,
            Some("VS Code (code --wait)") => Some("code --wait"),
            Some("Vim") => Some("vim"),
            Some("Neovim (nvim)") => Some("nvim"),
            Some("Nano") => Some("nano"),
            Some("Emacs") => Some("emacs"),
            Some("Sublime Text (subl --wait)") => Some("subl --wait"),
            Some("Skip - I'll configure it later") => None,
            _ => None,
        };

        // Setup shell integration with nerd font and editor configuration
        let mut options = SetupOptions::default().disable_nerd_font(disable_nerd_font);
        if let Some(editor) = forge_editor {
            options = options.editor(editor);
        }
        Ok(options)
    }

    /// Setup shell integration by updating the startup file
    async fn on_shell_setup(&mut self, shell: Shell) -> anyhow::Result<()> {
        let spec = shell.spec();
        let options = if spec.asks_for_exports {
            Self::ask_setup_options(spec)?
        } else {
            SetupOptions::default()
        };

        self.spinner
            .start(Some(&format!("Configuring {}", spec.name)))?;
        let result = shell.setup(&options)?;
        self.spinner.stop(None)?;

        // Log backup creation if one was made
        if let Some(backup_path) = result.backup_path {
            self.writeln_title(TitleFormat::debug(format!(
                "backup created at {}",
                backup_path.display()
            )))?;
        }

        self.writeln_title(TitleFormat::info(result.message))?;
        if let Some(warning) = result.warning {
            self.writeln_title(TitleFormat::warning(warning))?;
        }

        self.writeln_title(TitleFormat::debug(format!(
            "running wissetty {} doctor",
            spec.subcommand
        )))?;
        println!();
        let doctor_result = self.on_shell_doctor(shell).await;

        if doctor_result.is_ok() {
            self.writeln_title(TitleFormat::action(spec.reload_hint))?;
            self.writeln_title(TitleFormat::action(
                "run `: Hi` after restarting your shell to confirm everything works",
            ))?;
        }

        doctor_result
    }

    /// Handle the cmd command - generates shell command from natural language
    async fn on_cmd(&mut self, prompt: UserPrompt) -> anyhow::Result<()> {
        self.spinner.start(Some("Generating"))?;

        match self.api.generate_command(prompt).await {
            Ok(command) => {
                self.spinner.stop(None)?;
                self.writeln(command)?;
                Ok(())
            }
            Err(err) => {
                self.spinner.stop(None)?;
                Err(err)
            }
        }
    }

    async fn list_conversations(&mut self) -> anyhow::Result<()> {
        self.spinner.start(Some("Loading Conversations"))?;
        let max_conversations = self.config.max_conversations;
        let conversations = self.api.get_conversations(Some(max_conversations)).await?;
        let conversations = Conversation::user_initiated(conversations);
        self.spinner.stop(None)?;

        if conversations.is_empty() {
            self.writeln_title(TitleFormat::error(
                "No conversations found in this workspace.",
            ))?;
            return Ok(());
        }

        if let Some(conversation) = ConversationSelector::select_conversation(
            &conversations,
            self.state.conversation_id,
            None,
        )
        .await?
        {
            let conversation_id = conversation.id;
            self.state.conversation_id = Some(conversation_id);

            // Show conversation content
            self.on_show_last_message(conversation, false).await?;

            // Print log about conversation switching
            self.writeln_title(TitleFormat::info(format!(
                "Switched to conversation {}",
                conversation_id.into_string().bold()
            )))?;

            // Show conversation info
            self.on_info(false, Some(conversation_id)).await?;
        }
        Ok(())
    }

    async fn on_show_conversations(&mut self, porcelain: bool) -> anyhow::Result<()> {
        let max_conversations = self.config.max_conversations;
        let conversations = self.api.get_conversations(Some(max_conversations)).await?;
        let conversations = Conversation::user_initiated(conversations);

        if conversations.is_empty() {
            return Ok(());
        }

        let mut info = Info::new();

        for conv in conversations.into_iter() {
            if conv.context.is_none() {
                continue;
            }

            let title = conv
                .title
                .as_deref()
                .map(|t| t.to_string())
                .unwrap_or_else(|| markers::EMPTY.to_string());

            // Format time with format_duration (same as
            // conversation_selector.rs)
            let duration = chrono::Utc::now().signed_duration_since(
                conv.metadata.updated_at.unwrap_or(conv.metadata.created_at),
            );
            let duration =
                std::time::Duration::from_secs((duration.num_minutes() * 60).max(0) as u64);
            let time_ago = if duration.is_zero() {
                "now".to_string()
            } else {
                format!("{} ago", format_duration(duration))
            };

            // Add conversation: Title=<title>, Updated=<time_ago>, with ID as
            // section title
            info = info
                .add_title(conv.id)
                .add_key_value("Title", title)
                .add_key_value("Updated", time_ago);
        }

        // In porcelain mode, skip the top-level "SESSIONS" title
        if porcelain {
            let porcelain = Porcelain::from(&info)
                .drop_col(3)
                .truncate(1, 60)
                .uppercase_headers();
            self.writeln(porcelain)?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    async fn on_command(&mut self, command: AppCommand) -> anyhow::Result<bool> {
        match command {
            AppCommand::Conversations { id } => {
                if let Some(raw_id) = id {
                    let conversation_id = ConversationId::parse(&raw_id)
                        .context(format!("Invalid conversation ID: {raw_id}"))?;
                    let conversation = self.validate_conversation_exists(&conversation_id).await?;
                    self.state.conversation_id = Some(conversation_id);
                    self.on_show_last_message(conversation, false).await?;
                    self.writeln_title(TitleFormat::info(format!(
                        "Switched to conversation {}",
                        conversation_id.into_string().bold()
                    )))?;
                    self.on_info(false, Some(conversation_id)).await?;
                } else {
                    self.list_conversations().await?;
                }
            }
            AppCommand::ConversationTree => {
                let conversation_id = self
                    .state
                    .conversation_id
                    .ok_or_else(|| anyhow::anyhow!("No active conversation"))?;
                let parent = self.validate_conversation_exists(&conversation_id).await?;
                let children = self.fetch_related_conversations(&parent).await;

                if children.is_empty() {
                    self.writeln_title(TitleFormat::info("No child conversations found."))?;
                } else if let Some(conversation) = ConversationSelector::select_conversation(
                    &children,
                    self.state.conversation_id,
                    None,
                )
                .await?
                {
                    let conversation_id = conversation.id;
                    self.state.conversation_id = Some(conversation_id);
                    self.on_show_last_message(conversation, false).await?;
                    self.writeln_title(TitleFormat::info(format!(
                        "Switched to conversation {}",
                        conversation_id.into_string().bold()
                    )))?;
                    self.on_info(false, Some(conversation_id)).await?;
                }
            }
            AppCommand::Compact => {
                self.spinner.start(Some("Compacting"))?;
                self.on_compaction().await?;
            }
            AppCommand::Delete { id } => {
                self.handle_delete_conversation(id).await?;
            }
            AppCommand::Dump { html, .. } => {
                self.spinner.start(Some("Dumping"))?;
                self.on_dump(html).await?;
            }
            AppCommand::New => {
                self.on_new().await?;
            }
            AppCommand::Info => {
                self.on_info(false, self.state.conversation_id).await?;
            }
            AppCommand::Usage => {
                self.on_usage().await?;
            }
            AppCommand::Message(ref content) => {
                self.spinner.start(None)?;
                self.on_message(Some(content.clone())).await?;
            }
            AppCommand::Wissetty => {
                self.on_agent_change(AgentId::WISSETTY).await?;
            }
            AppCommand::Muse => {
                self.on_agent_change(AgentId::MUSE).await?;
            }
            AppCommand::Sage => {
                self.on_agent_change(AgentId::SAGE).await?;
            }
            AppCommand::Help => {
                let info = Info::commands(&self.command, '/');
                self.writeln(info)?;
            }
            AppCommand::Tools => {
                let agent_id = self.api.get_active_agent().await.unwrap_or_default();
                self.on_show_tools(agent_id, false).await?;
            }
            AppCommand::Update => {
                self.on_update()?;
            }
            AppCommand::Exit => {
                return Ok(true);
            }

            AppCommand::Custom(event) => {
                self.spinner.start(None)?;
                let mut event = Event::from(event);
                if self.cli.is_one_shot()
                    && let Some(output) = terminal_output::capture().await
                {
                    event = event.terminal_output(output);
                }
                self.on_custom_event(event).await?;
            }
            AppCommand::Model => {
                self.on_model_selection(None).await?;
            }
            AppCommand::Shell(ref command) => {
                self.api.execute_shell_command_raw(command).await?;
            }
            AppCommand::Commit { preview: true, max_diff_size, .. } => {
                self.on_commit_preview(max_diff_size).await?;
            }
            AppCommand::Commit { max_diff_size, .. } => {
                let args = CommitCommandGroup {
                    preview: false,
                    max_diff_size: max_diff_size.or(Some(100_000)),
                    diff: None,
                    text: Vec::new(),
                };
                let result = self.handle_commit_command(args).await?;
                if !result.git_output.is_empty() {
                    self.writeln(result.git_output.trim_end())?;
                } else {
                    self.writeln(result.message.trim_end())?;
                }
            }
            AppCommand::Agent => {
                if let Some(selected_agent) = self.select_agent(None).await? {
                    self.on_agent_change(selected_agent).await?;
                }
            }
            AppCommand::Login => {
                self.handle_provider_login(None).await?;
            }
            AppCommand::Logout => {
                return self.handle_provider_logout(None).await;
            }
            AppCommand::Retry => {
                self.spinner.start(None)?;
                self.on_message(None).await?;
            }
            AppCommand::AgentSwitch(agent_id) => {
                // Validate that the agent exists by checking against loaded
                // agents
                let agents = self.api.get_agent_infos().await?;
                let agent_id = AgentId::new(agent_id);
                let agent_exists = agents.iter().any(|agent| agent.id == agent_id);

                if agent_exists {
                    self.on_agent_change(agent_id).await?;
                } else {
                    return Err(anyhow::anyhow!(
                        "Agent '{agent_id}' not found or unavailable"
                    ));
                }
            }
            AppCommand::Config => {
                self.on_show_config(false).await?;
            }
            AppCommand::ConfigModel => {
                self.on_model_selection(None).await?;
            }
            AppCommand::ConfigReload => {
                self.writeln_title(TitleFormat::info(
                    "No session overrides in REPL mode. Use /model to switch the active model.",
                ))?;
            }
            AppCommand::ReasoningEffort => {
                self.on_reasoning_effort_selection(false).await?;
            }
            AppCommand::ConfigReasoningEffort => {
                self.on_reasoning_effort_selection(true).await?;
            }
            AppCommand::ConfigCommitModel => {
                self.on_config_commit_model().await?;
            }
            AppCommand::ConfigSuggestModel => {
                self.on_config_suggest_model().await?;
            }
            AppCommand::HooksEdit => {
                self.on_hooks_edit().await?;
            }
            AppCommand::Mcp => {
                self.on_show_mcp_servers(false).await?;
            }
            AppCommand::McpShow { name } => {
                if let Some(name) = self.mcp_server_or_select(name, false).await? {
                    self.on_show_mcp_server(&name).await?;
                }
            }
            AppCommand::McpLogin { name } => {
                if let Some(name) = self.mcp_server_or_select(name, true).await? {
                    self.handle_mcp_login(&name, false).await?;
                }
            }
            AppCommand::McpLogout { name } => {
                if let Some(name) = self.mcp_server_or_select(name, true).await? {
                    self.handle_mcp_logout(&name).await?;
                }
            }
            AppCommand::McpReload => {
                self.on_mcp_reload().await?;
                // The reload only drops the stored tools
                self.on_show_mcp_servers(false).await?;
            }
            AppCommand::McpEdit => {
                self.on_mcp_edit().await?;
            }
            AppCommand::McpToggle => {
                self.on_mcp_toggle().await?;
            }
            AppCommand::Worktree { action } => {
                self.on_worktree(self.state.conversation_id, action).await?;
            }
            AppCommand::Experiments => {
                self.on_experiments().await?;
            }
            AppCommand::Restricted { state } => {
                self.on_restricted(state, true).await?;
            }
            AppCommand::ConfigEdit => {
                self.on_config_edit().await?;
            }
            AppCommand::Skill => {
                self.on_show_skills(false, false).await?;
            }
            AppCommand::Hooks => {
                self.on_show_hooks(false).await?;
            }
            AppCommand::Permissions => {
                self.on_show_permissions(false).await?;
            }
            AppCommand::PermissionsEdit => {
                self.on_permissions_edit().await?;
            }
            AppCommand::PermissionsRemove => {
                self.on_permissions_remove().await?;
            }
            AppCommand::Edit { content } => {
                let initial = if content.is_empty() {
                    None
                } else {
                    Some(content.join(" ").trim().to_string())
                };
                self.on_edit_buffer(initial).await?;
            }
            AppCommand::CommitPreview => {
                self.on_commit_preview(None).await?;
            }
            AppCommand::Suggest { description } => {
                let desc = if description.is_empty() {
                    None
                } else {
                    Some(description.join(" ").trim().to_string())
                };
                self.on_suggest(desc).await?;
            }
            AppCommand::Clone { id } => {
                self.on_slash_clone(id).await?;
            }
            AppCommand::ConversationRename { name } => {
                self.on_slash_conversation_rename(RenameTarget::parse(&name)?)
                    .await?;
            }
            AppCommand::Copy => {
                self.on_copy().await?;
            }
        }

        Ok(false)
    }
    async fn on_compaction(&mut self) -> Result<(), anyhow::Error> {
        let conversation_id = self.init_conversation().await?;
        let compaction_result = self.api.compact_conversation(&conversation_id).await?;
        let token_reduction = compaction_result.token_reduction_percentage();
        let message_reduction = compaction_result.message_reduction_percentage();
        let content = TitleFormat::action(format!(
            "Context size reduced by {token_reduction:.1}% (tokens), {message_reduction:.1}% (messages)"
        ));
        self.writeln_title(content)?;
        if let Some(warning) = compaction_result.warning() {
            self.writeln_title(TitleFormat::warning(warning))?;
        }
        Ok(())
    }

    /// Deletes a conversation after a confirmation. Starts a new one if the
    /// active conversation was deleted.
    ///
    /// # Arguments
    /// * `id` - Conversation to delete. Without it a picker is shown.
    ///
    /// # Errors
    /// Fails if the ID is invalid, the conversation does not exist or it
    /// belongs to another directory.
    async fn handle_delete_conversation(&mut self, id: Option<String>) -> anyhow::Result<()> {
        let conversation_id = if let Some(id_str) = id {
            ConversationId::parse(&id_str)
                .map_err(|_| anyhow::anyhow!("Invalid conversation ID: {id_str}"))?
        } else {
            let conversations = self
                .api
                .get_conversations(Some(self.config.max_conversations))
                .await?;

            let conversations = Conversation::user_initiated(conversations);

            if conversations.is_empty() {
                self.writeln_title(TitleFormat::error("No conversations found."))?;
                return Ok(());
            }

            let selected = ConversationSelector::select_conversation(
                &conversations,
                self.state.conversation_id,
                None,
            )
            .await?;

            match selected {
                Some(conversation) => conversation.id,
                None => return Ok(()),
            }
        };

        self.validate_conversation_exists(&conversation_id).await?;

        let confirmed = ForgeWidget::confirm(format!(
            "Delete conversation {conversation_id} permanently?"
        ))
        .with_default(false)
        .prompt()?;
        if confirmed != Some(true) {
            return Ok(());
        }

        self.on_conversation_delete(conversation_id).await?;

        if self.state.conversation_id == Some(conversation_id) {
            self.on_new().await?;
        }
        Ok(())
    }

    /// Selects and sets the reasoning effort level interactively.
    ///
    /// # Arguments
    /// * `global` - If true, persists the change to the global config file. If
    ///   false, applies to the session (REPL has no separate session scope, so
    ///   this always writes to the config).
    async fn on_reasoning_effort_selection(&mut self, global: bool) -> anyhow::Result<()> {
        use std::str::FromStr;

        let prompt = if global {
            "Config Reasoning Effort"
        } else {
            "Reasoning Effort"
        };

        let selected = self.select_reasoning_effort(prompt, None).await?;

        if let Some(effort_str) = selected {
            let effort = forge_domain::Effort::from_str(&effort_str)
                .map_err(|_| anyhow::anyhow!("Invalid effort level: {effort_str}"))?;
            self.api
                .update_config(vec![ConfigOperation::SetReasoningEffort(effort.clone())])
                .await?;
            self.writeln_title(
                TitleFormat::action(effort_str).sub_title("is now the reasoning effort"),
            )?;
        }

        Ok(())
    }

    async fn select_reasoning_effort(
        &self,
        prompt: &str,
        query: Option<String>,
    ) -> anyhow::Result<Option<String>> {
        let effort_levels = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
        let current_effort = self.api.get_reasoning_effort().await.ok().flatten();
        let current_str = current_effort.as_ref().map(|e| e.to_string());
        let rows = effort_levels
            .iter()
            .map(|level| SelectRow::new(*level, *level))
            .collect();

        Ok(self
            .select_raw_row(prompt, query, rows, 0, current_str)?
            .map(|row| row.raw))
    }

    /// Selects and sets the commit model via interactive model picker.
    async fn on_config_commit_model(&mut self) -> anyhow::Result<()> {
        let selection = self.select_model(None, None).await?;
        if let Some((model, provider_id)) = selection {
            let commit_config = forge_domain::ModelConfig::new(provider_id.clone(), model.clone());
            self.api
                .update_config(vec![ConfigOperation::SetCommitConfig(Some(commit_config))])
                .await?;
            self.writeln_title(TitleFormat::action(model.as_str()).sub_title(format!(
                "is now the commit model for provider '{provider_id}'"
            )))?;
        }
        Ok(())
    }

    /// Selects and sets the suggest model via interactive model picker.
    async fn on_config_suggest_model(&mut self) -> anyhow::Result<()> {
        let selection = self.select_model(None, None).await?;
        if let Some((model, provider_id)) = selection {
            let suggest_config = forge_domain::ModelConfig::new(provider_id.clone(), model.clone());
            self.api
                .update_config(vec![ConfigOperation::SetSuggestConfig(suggest_config)])
                .await?;
            self.writeln_title(TitleFormat::action(model.as_str()).sub_title(format!(
                "is now the suggest model for provider '{provider_id}'"
            )))?;
        }
        Ok(())
    }

    /// Opens the global config file in the system editor.
    async fn on_config_edit(&mut self) -> anyhow::Result<()> {
        let config_path = ConfigReader::config_path();

        // Ensure parent directory exists
        if let Some(parent) = config_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // Create config file if it does not exist
        if !config_path.exists() {
            std::fs::File::create(&config_path)?;
        }

        open_in_editor(&config_path)?;

        self.writeln_title(TitleFormat::info(format!(
            "Config saved: {}",
            config_path.display()
        )))?;

        Ok(())
    }

    /// Opens an external editor to compose a prompt and sets it in the REPL
    /// buffer on exit.
    ///
    /// # Arguments
    /// * `initial` - Optional text to pre-populate the editor with.
    async fn on_edit_buffer(&mut self, initial: Option<String>) -> anyhow::Result<()> {
        use std::io::Write as _;

        let editor = env_var("WISSETTY_EDITOR")
            .or_else(|| std::env::var("EDITOR").ok())
            .unwrap_or_else(|| "nano".to_string());

        // Split the editor string into binary + pre-configured flags
        // (e.g. "code --wait" → binary="code", extra_args=["--wait"])
        let mut editor_parts = editor.split_whitespace();
        let editor_binary = editor_parts.next().unwrap_or("nano").to_string();
        let editor_flags: Vec<&str> = editor_parts.collect();

        // Create .wissetty directory for the temp file
        let project_dir = self.state.cwd.join(".wissetty");
        std::fs::create_dir_all(&project_dir)?;
        let temp_file = project_dir.join("WISSETTY_EDITMSG.md");

        // Write initial content
        let mut file = std::fs::File::create(&temp_file)?;
        if let Some(text) = initial {
            file.write_all(text.as_bytes())?;
        }
        drop(file);

        let status = std::process::Command::new(&editor_binary)
            .args(&editor_flags)
            .arg(&temp_file)
            .status()
            .map_err(|e| {
                anyhow::anyhow!(
                    "Failed to open editor '{}': {}. Set WISSETTY_EDITOR or EDITOR.",
                    editor_binary,
                    e
                )
            })?;

        if !status.success() {
            return Err(anyhow::anyhow!("Editor exited with error code: {}", status));
        }

        let content = std::fs::read_to_string(&temp_file)?;
        let content = content.trim().to_string();

        if content.is_empty() {
            self.writeln_title(TitleFormat::info("Editor closed with no content"))?;
            return Ok(());
        }

        // Pre-fill the REPL buffer so the user can review/edit before sending
        self.console.set_buffer(content);

        Ok(())
    }

    /// Generates a shell command from a natural language description and sets
    /// it in the REPL buffer.
    ///
    /// # Arguments
    /// * `description` - Optional natural language description. If `None`, an
    ///   interactive prompt is shown.
    async fn on_suggest(&mut self, description: Option<String>) -> anyhow::Result<()> {
        let description = match description {
            Some(d) if !d.is_empty() => d,
            _ => {
                let input = ForgeWidget::input("Describe the command you want")
                    .allow_empty(false)
                    .prompt()?;
                match input {
                    Some(d) if !d.is_empty() => d,
                    _ => {
                        self.writeln_title(TitleFormat::error(
                            "No description provided. Usage: :suggest <description>",
                        ))?;
                        return Ok(());
                    }
                }
            }
        };

        self.spinner.start(Some("Generating"))?;

        let prompt = UserPrompt::from(description);
        match self.api.generate_command(prompt).await {
            Ok(command) => {
                self.spinner.stop(None)?;
                self.writeln(command.clone())?;
                // Set the generated command in the buffer for review
                self.console.set_buffer(command);
                Ok(())
            }
            Err(err) => {
                self.spinner.stop(None)?;
                Err(err)
            }
        }
    }

    /// Generates a commit message and places the `git commit` command in the
    /// prompt, without committing.
    ///
    /// # Arguments
    /// * `max_diff_size` - Largest diff in bytes sent to the model. If `None`,
    ///   100,000 bytes are used.
    async fn on_commit_preview(&mut self, max_diff_size: Option<usize>) -> anyhow::Result<()> {
        let args = CommitCommandGroup {
            preview: true,
            max_diff_size: max_diff_size.or(Some(100_000)),
            diff: None,
            text: Vec::new(),
        };
        let result = self.handle_commit_command(args).await?;
        let flags = if result.has_staged_files { "" } else { " -a" };
        let commit_command = format!("!git commit{flags} -m '{}'", result.message);
        self.console.set_buffer(commit_command);
        Ok(())
    }

    /// Clones a conversation (current or selected) and switches to the clone.
    ///
    /// # Arguments
    /// * `id` - Optional conversation ID to clone. If `None`, the current
    ///   conversation is used; if no active conversation, an interactive picker
    ///   is shown.
    async fn on_slash_clone(&mut self, id: Option<String>) -> anyhow::Result<()> {
        let target_id = if let Some(id_str) = id {
            ConversationId::parse(&id_str)
                .map_err(|_| anyhow::anyhow!("Invalid conversation ID: {id_str}"))?
        } else {
            // Show conversation picker
            let conversations = self
                .api
                .get_conversations(Some(self.config.max_conversations))
                .await?;

            if conversations.is_empty() {
                self.writeln_title(TitleFormat::error(
                    "No conversations found. Start a conversation first.",
                ))?;
                return Ok(());
            }

            let selected = ConversationSelector::select_conversation(
                &conversations,
                self.state.conversation_id,
                None,
            )
            .await?;

            match selected {
                Some(conv) => conv.id,
                None => return Ok(()),
            }
        };

        // Fetch the conversation to clone
        let original = self
            .api
            .conversation(&target_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Conversation '{target_id}' not found"))?;

        let original_id = original.id;

        // Create the clone
        let new_id = ConversationId::generate();
        let mut cloned = original;
        cloned.id = new_id;
        self.api.upsert_conversation(cloned).await?;

        // Switch to the cloned conversation
        self.state.conversation_id = Some(new_id);

        self.writeln_title(
            TitleFormat::info("Cloned").sub_title(format!("[{original_id} → {new_id}]")),
        )?;

        Ok(())
    }

    /// Renames the current, a given or a selected conversation.
    ///
    /// # Arguments
    /// * `target` - The conversation and its new name. For a selected
    ///   conversation, a picker and a question for the name follow.
    ///
    /// # Errors
    /// Returns an error if the conversation cannot be renamed.
    async fn on_slash_conversation_rename(&mut self, target: RenameTarget) -> anyhow::Result<()> {
        let (conversation_id, name) = match target {
            RenameTarget::Current(name) => (self.init_conversation().await?, name),
            RenameTarget::Given(conversation_id, name) => (conversation_id, name),
            RenameTarget::Selected => {
                let conversations = self
                    .api
                    .get_conversations(Some(self.config.max_conversations))
                    .await?;

                if conversations.is_empty() {
                    self.writeln_title(TitleFormat::error("No conversations found."))?;
                    return Ok(());
                }

                let Some(conversation) = ConversationSelector::select_conversation(
                    &conversations,
                    self.state.conversation_id,
                    None,
                )
                .await?
                else {
                    return Ok(());
                };

                let mut input = ForgeWidget::input("New name").allow_empty(false);
                if let Some(title) = title_line(&conversation) {
                    input = input.with_default(title);
                }
                match input.prompt()? {
                    Some(name) if !name.is_empty() => (conversation.id, name),
                    _ => return Ok(()),
                }
            }
        };

        self.api
            .rename_conversation(&conversation_id, name.clone())
            .await?;
        self.writeln_title(TitleFormat::info(format!(
            "Conversation renamed to '{}'",
            name.bold()
        )))?;
        Ok(())
    }

    /// Copies the last AI response from the active conversation to the
    /// system clipboard, over SSH also to the one of the terminal.
    async fn on_copy(&mut self) -> anyhow::Result<()> {
        let conversation_id = match &self.state.conversation_id {
            Some(cid) => *cid,
            None => {
                self.writeln_title(TitleFormat::error(
                    "No active conversation. Start a conversation first.",
                ))?;
                return Ok(());
            }
        };

        let conversation = match self.api.conversation(&conversation_id).await? {
            Some(conv) => conv,
            None => {
                self.writeln_title(TitleFormat::error("Conversation not found."))?;
                return Ok(());
            }
        };

        let context = match &conversation.context {
            Some(ctx) => ctx.clone(),
            None => {
                self.writeln_title(TitleFormat::error("Conversation has no messages."))?;
                return Ok(());
            }
        };

        // Find the last assistant message
        let content = context.messages.iter().rev().find_map(|msg| match &**msg {
            forge_domain::ContextMessage::Text(forge_api::TextMessage {
                content,
                role: forge_domain::Role::Assistant,
                ..
            }) => Some(content.clone()),
            _ => None,
        });

        match content {
            None => {
                self.writeln_title(TitleFormat::error(
                    "No assistant message found in this conversation.",
                ))?;
            }
            Some(content) => {
                let size = format!(
                    "[{} lines, {} bytes]",
                    content.lines().count(),
                    content.len()
                );
                self.writeln_title(match clipboard::copy(&content) {
                    CopyOutcome::Native => TitleFormat::info(format!("Copied to clipboard {size}")),
                    CopyOutcome::Terminal => {
                        TitleFormat::info(format!("Sent to the terminal with OSC 52 {size}"))
                    }
                    CopyOutcome::Failed => TitleFormat::error(
                        "Failed to copy: no clipboard on this machine and no terminal for OSC 52",
                    ),
                })?;
            }
        }

        Ok(())
    }

    async fn select_agent(&self, query: Option<String>) -> Result<Option<AgentId>> {
        let rows = self.agent_select_rows().await?;
        let initial_raw = self
            .api
            .get_active_agent()
            .await
            .map(|current| current.as_str().to_string());

        Ok(self
            .select_raw_row("Agent", query, rows, 1, initial_raw)?
            .map(|row| AgentId::new(row.raw)))
    }

    async fn agent_select_rows(&self) -> Result<Vec<SelectRow>> {
        let info = self.build_agents_info(false).await?;
        let porcelain = Porcelain::from(&info)
            .drop_cols(&[0, 3])
            .truncate(3, 30)
            .uppercase_headers();

        Self::porcelain_rows(porcelain)
    }

    /// Select a model from all configured providers using porcelain-style
    /// tabular display matching the shell plugin's `:model` UI.
    ///
    /// Shows columns: MODEL, PROVIDER, CONTEXT WINDOW, TOOL SUPPORTED, IMAGE
    /// with a non-selectable header row.
    ///
    /// When `provider_filter` is `Some`, only models belonging to that provider
    /// are shown. This is used during onboarding so that after a provider is
    /// selected the model list is scoped to that provider only.
    ///
    /// # Returns
    /// - `Ok(Some((ModelId, ProviderId)))` if a model was selected, carrying
    ///   both the model and the provider it belongs to
    /// - `Ok(None)` if selection was canceled
    #[async_recursion::async_recursion]
    async fn select_model(
        &mut self,
        provider_filter: Option<ProviderId>,
        query: Option<String>,
    ) -> Result<Option<(ModelId, ProviderId)>> {
        // Check if provider is set otherwise first ask to select a provider
        if provider_filter.is_none() && self.api.get_session_config().await.is_none() {
            if !self.on_provider_selection().await? {
                return Ok(None);
            }

            // Provider activation may have already completed model selection.
            // If it did not, continue below and show the full cross-provider
            // model list.
            if self.api.get_session_config().await.is_some() {
                return Ok(None);
            }
        }

        // When a provider filter is specified (e.g. during onboarding after a
        // provider was just selected), only that provider is queried, so the
        // user cannot accidentally pick a model from a different provider and
        // problems with other providers do not get in the way. Otherwise fetch
        // models from ALL configured providers.
        self.spinner.start(Some("Loading"))?;
        let result = match provider_filter {
            Some(provider_id) => self
                .api
                .get_provider_models(&provider_id)
                .await
                .map(|models| AllProviderModels {
                    models: vec![ProviderModels { provider_id, models }],
                    failures: Vec::new(),
                }),
            None => self.api.get_all_provider_models().await,
        };
        self.spinner.stop(None)?;
        let AllProviderModels { models: mut all_provider_models, failures } = result?;
        self.warn_provider_failures(&failures)?;
        self.warn_empty_providers(&all_provider_models)?;

        if all_provider_models.is_empty() {
            return Ok(None);
        }

        // Sort models and providers (same as on_show_models)
        all_provider_models
            .iter_mut()
            .for_each(|pm| pm.models.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str())));
        all_provider_models.sort_by(|a, b| a.provider_id.as_ref().cmp(b.provider_id.as_ref()));

        // Build the same Info structure as on_show_models, then convert to
        // Porcelain for tabular display.
        let mut info = Info::new();
        for pm in &all_provider_models {
            let provider_display = pm.provider_id.to_string();
            for model in &pm.models {
                let id = model.id.to_string();
                info = info
                    .add_title(&id)
                    .add_key_value("Model", model.name.as_ref().unwrap_or(&id))
                    .add_key_value("Provider", &provider_display);

                if let Some(limit) = model.context_length {
                    let context = if limit >= 1_000_000 {
                        format!("{}M", limit / 1_000_000)
                    } else if limit >= 1000 {
                        format!("{}k", limit / 1000)
                    } else {
                        format!("{limit}")
                    };
                    info = info.add_key_value("Context Window", context);
                } else {
                    info = info.add_key_value("Context Window", markers::EMPTY);
                }

                if let Some(supported) = model.tools_supported {
                    info = info.add_key_value(
                        "Tool Supported",
                        if supported { status::YES } else { status::NO },
                    );
                } else {
                    info = info.add_key_value("Tools", markers::EMPTY);
                }

                info = info.add_key_value("Image", image_support(model));
            }
        }

        // Convert to porcelain format (same as on_show_models --porcelain)
        let porcelain_output = Porcelain::from(&info)
            .drop_col(0)
            .truncate(0, 40)
            .uppercase_headers();
        let porcelain_str = porcelain_output.to_string();

        // Split into header + data lines
        let all_lines: Vec<&str> = porcelain_str.lines().collect();
        if all_lines.is_empty() {
            return Ok(None);
        }

        // Build a flat list of (ModelId, ProviderId) for the data rows.
        // The first line is the header; data rows follow in the same order as
        // the Info entries (sorted by provider, then model within provider).
        let mut model_entries: Vec<(ModelId, ProviderId)> = Vec::new();
        for pm in &all_provider_models {
            for model in &pm.models {
                model_entries.push((model.id.clone(), pm.provider_id.clone()));
            }
        }

        let mut rows = Vec::with_capacity(all_lines.len());
        // Header row (non-selectable via header_lines=1)
        let Some(header) = all_lines.first() else {
            return Err(UIError::MissingHeaderLine.into());
        };
        rows.push(SelectRow::header(header.to_string()));
        // Data rows
        for (i, line) in all_lines.iter().skip(1).enumerate() {
            let Some((model_id, provider_id)) = model_entries.get(i) else {
                continue;
            };
            let dotted_id = model_id.as_str().replace(['-', '_'], ".");
            rows.push(SelectRow {
                raw: format!("{}\t{}", model_id.as_str(), provider_id.as_ref()),
                display: line.to_string(),
                search: format!(
                    "{} {} {} {}",
                    model_id.as_str(),
                    dotted_id,
                    provider_id.as_ref(),
                    line
                ),
                fields: vec![model_id.to_string(), provider_id.as_ref().to_string()],
            });
        }

        // Find starting cursor position for the current model.
        let current_model = self
            .get_agent_model(self.api.get_active_agent().await)
            .await;
        let current_provider = self
            .get_provider(self.api.get_active_agent().await)
            .await
            .ok()
            .map(|provider| provider.id);
        let initial_raw = current_model.as_ref().and_then(|current| {
            model_entries
                .iter()
                .find(|(model_id, provider_id)| {
                    model_id == current
                        && current_provider
                            .as_ref()
                            .map(|provider| provider_id == provider)
                            .unwrap_or(true)
                })
                .map(|(model_id, provider_id)| {
                    format!("{}\t{}", model_id.as_str(), provider_id.as_ref())
                })
        });

        let selected = self.select_raw_row("Model ❯ ", query, rows, 1, initial_raw)?;

        let Some(selected) = selected else {
            return Ok(None);
        };

        let mut parts = selected.raw.splitn(2, '\t');
        let selection = match (parts.next(), parts.next()) {
            (Some(model_id), Some(provider_id)) => Some((
                ModelId::new(model_id.to_string()),
                ProviderId::from(provider_id.to_string()),
            )),
            _ => None,
        };
        Ok(selection)
    }

    async fn handle_api_key_input(
        &mut self,
        provider_id: ProviderId,
        request: &ApiKeyRequest,
    ) -> anyhow::Result<()> {
        use anyhow::Context;
        self.spinner.stop(None)?;

        // Extract existing API key and URL params for prefilling
        let existing_url_params = request.existing_params.as_ref();

        // Collect URL parameters if required
        let url_params = request
            .required_params
            .iter()
            .map(|param| {
                let param_value = if let Some(options) = &param.options {
                    // Dropdown path: user selects from preset options
                    let starting = existing_url_params
                        .and_then(|p| p.get(&param.name))
                        .and_then(|v| options.iter().position(|o| o.as_str() == v.as_str()))
                        .unwrap_or(0);
                    ForgeWidget::select(format!("Select {}", param.name), options.clone())
                        .with_starting_cursor(starting)
                        .prompt()?
                        .context("Parameter selection cancelled")?
                } else {
                    // Free-text path
                    let label = if param.optional {
                        format!("Enter {} (optional, press Enter to skip)", param.name)
                    } else {
                        format!("Enter {}", param.name)
                    };
                    let mut input = ForgeWidget::input(label);

                    // Add default value if it exists in the credential
                    if let Some(params) = existing_url_params
                        && let Some(default_value) = params.get(&param.name)
                    {
                        input = input.with_default(default_value.as_str());
                    }

                    if param.optional {
                        input = input.allow_empty(true);
                    }

                    let param_value = input.prompt()?.context("Parameter input cancelled")?;

                    if !param.optional {
                        anyhow::ensure!(
                            !param_value.trim().is_empty(),
                            "{} cannot be empty",
                            param.name
                        );
                    }

                    param_value.trim_end_matches('/').to_string()
                };

                Ok((param.name.to_string(), param_value))
            })
            .collect::<anyhow::Result<HashMap<_, _>>>()?;

        let allows_local_api_key = matches!(
            provider_id.as_ref().as_ref(),
            "ollama" | "vllm" | "lm_studio" | "llama_cpp" | "jan_ai"
        );

        // Check if API key is already provided
        // For Google ADC, we use a marker to skip prompting
        // For other providers, we use the existing key as a default value
        // (autofill)
        let api_key_str = if let Some(default_key) = &request.api_key {
            let key_str = default_key.as_ref();

            // Skip prompting for markers that indicate non-API-key auth
            if key_str == "google_adc_marker" || key_str == "aws_profile_marker" {
                key_str.to_string()
            } else if allows_local_api_key {
                let input = ForgeWidget::input(format!(
                    "Enter your {provider_id} API key (press Enter to skip)"
                ))
                .allow_empty(true);
                let api_key = input.prompt()?.context("API key input cancelled")?;
                let api_key_str = api_key.trim();

                if api_key_str.is_empty() {
                    "local".to_string()
                } else {
                    api_key_str.to_string()
                }
            } else {
                // For other providers, show the existing key as default
                // (autofill)
                let input = ForgeWidget::input(format!("Enter your {provider_id} API key"))
                    .with_default(key_str);
                let api_key = input.prompt()?.context("API key input cancelled")?;
                let api_key_str = api_key.trim();
                anyhow::ensure!(!api_key_str.is_empty(), "API key cannot be empty");
                api_key_str.to_string()
            }
        } else if allows_local_api_key {
            let input = ForgeWidget::input(format!(
                "Enter your {provider_id} API key (press Enter to skip)"
            ))
            .allow_empty(true);
            let api_key = input.prompt()?.context("API key input cancelled")?;
            let api_key_str = api_key.trim();

            if api_key_str.is_empty() {
                "local".to_string()
            } else {
                api_key_str.to_string()
            }
        } else {
            // Prompt for API key input (no existing key)
            let input = ForgeWidget::input(format!("Enter your {provider_id} API key"));
            let api_key = input.prompt()?.context("API key input cancelled")?;
            let api_key_str = api_key.trim();
            anyhow::ensure!(!api_key_str.is_empty(), "API key cannot be empty");
            api_key_str.to_string()
        };

        // Update the context with collected data
        let response = AuthContextResponse::api_key(request.clone(), &api_key_str, url_params);

        self.api
            .complete_provider_auth(
                provider_id,
                response,
                Duration::from_secs(0), // No timeout needed since we have the data
            )
            .await?;

        Ok(())
    }

    fn display_oauth_device_info_new(
        &mut self,
        user_code: &str,
        verification_uri: &str,
        verification_uri_complete: Option<&str>,
    ) -> anyhow::Result<()> {
        use colored::Colorize;

        let display_uri = verification_uri_complete.unwrap_or(verification_uri);

        self.writeln("")?;
        self.writeln(format!(
            "{} Please visit: {}",
            "→".blue(),
            display_uri.blue().underline()
        ))?;
        // Try to copy code to clipboard automatically (not available on
        // Android)
        #[cfg(not(target_os = "android"))]
        let clipboard_copied = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(user_code))
            .is_ok();

        #[cfg(target_os = "android")]
        let clipboard_copied = false;

        if clipboard_copied {
            self.writeln(format!(
                "{} Code copied to clipboard: {}",
                "✓".green().bold(),
                user_code.bold().yellow()
            ))?;
        } else {
            self.writeln(format!(
                "{} Enter code: {}",
                "→".blue(),
                user_code.bold().yellow()
            ))?;
        }
        self.writeln("")?;

        // Try to open browser automatically
        if let Err(e) = open::that(display_uri) {
            self.writeln_title(TitleFormat::error(format!(
                "Failed to open browser automatically: {e}"
            )))?;
        }

        Ok(())
    }

    async fn handle_device_flow(
        &mut self,
        provider_id: ProviderId,
        request: &DeviceCodeRequest,
    ) -> Result<()> {
        use std::time::Duration;

        let user_code = request.user_code.clone();
        let verification_uri = request.verification_uri.clone();
        let verification_uri_complete = request.verification_uri_complete.clone();

        self.spinner.stop(None)?;
        // Display OAuth device information
        self.display_oauth_device_info_new(
            user_code.as_ref(),
            verification_uri.as_ref(),
            verification_uri_complete.as_ref().map(|v| v.as_ref()),
        )?;

        // Step 2: Complete authentication (polls if needed for OAuth flows)
        self.spinner.start(Some("Completing authentication..."))?;

        let response = AuthContextResponse::device_code(request.clone());

        self.api
            .complete_provider_auth(provider_id, response, Duration::from_secs(600))
            .await?;

        self.spinner.stop(None)?;

        Ok(())
    }

    async fn display_credential_success(&mut self, provider_id: ProviderId) -> anyhow::Result<()> {
        self.writeln_title(TitleFormat::info(format!(
            "{provider_id} configured successfully"
        )))?;

        Ok(())
    }

    async fn handle_code_flow(
        &mut self,
        provider_id: ProviderId,
        request: &CodeRequest,
    ) -> anyhow::Result<()> {
        use colored::Colorize;

        self.spinner.stop(None)?;

        self.writeln(format!(
            "{}",
            format!("Authenticate using your {provider_id} account").dimmed()
        ))?;

        let callback_server =
            match crate::oauth_callback::LocalhostOAuthCallbackServer::start(request) {
                Ok(Some(server)) => {
                    self.writeln(format!(
                        "{} Waiting for browser callback on {}",
                        "→".blue(),
                        server.redirect_uri().as_str().blue().underline()
                    ))?;
                    Some(server)
                }
                Ok(None) | Err(_) => {
                    // Not a localhost callback flow, or the listener could not
                    // be started — fall back to manual code
                    // paste.
                    None
                }
            };

        // Display authorization URL
        self.writeln(format!(
            "{} Please visit: {}",
            "→".blue(),
            request.authorization_url.as_str().blue().underline()
        ))?;

        // Try to open browser automatically
        let browser_opened = match open::that(request.authorization_url.as_str()) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "Failed to open browser");
                self.writeln_title(TitleFormat::warning(BROWSER_NOT_OPENED))?;
                false
            }
        };

        let code = if let Some(server) = callback_server {
            server.wait_for_code().await?
        } else {
            // Prompt user to paste authorization code
            let code =
                ForgeWidget::input(format!("Paste the authorization code for {provider_id}"))
                    .with_description(authorization_description(
                        request.authorization_url.as_str(),
                        browser_opened,
                    ))
                    .prompt()?
                    .ok_or_else(|| anyhow::anyhow!("Authorization code input cancelled"))?;

            if code.trim().is_empty() {
                anyhow::bail!("Authorization code cannot be empty");
            }

            code
        };

        self.spinner
            .start(Some("Exchanging authorization code..."))?;

        let response = AuthContextResponse::code(request.clone(), &code);

        self.api
            .complete_provider_auth(
                provider_id,
                response,
                Duration::from_secs(0), // No timeout needed since we have the data
            )
            .await?;

        self.spinner.stop(None)?;

        Ok(())
    }

    /// Helper method to select an authentication method when multiple are
    /// available
    async fn select_auth_method(
        &mut self,
        provider_id: ProviderId,
        auth_methods: &[AuthMethod],
    ) -> Result<Option<AuthMethod>> {
        use colored::Colorize;

        if auth_methods.is_empty() {
            return Err(UIError::NoAuthMethodsAvailable { provider: provider_id.clone() }.into());
        }

        // If only one auth method, use it directly
        if auth_methods.len() == 1 {
            let Some(method) = auth_methods.first() else {
                return Err(
                    UIError::NoAuthMethodsAvailable { provider: provider_id.clone() }.into(),
                );
            };
            return Ok(Some(method.clone()));
        }

        // Multiple auth methods - ask user to choose
        self.spinner.stop(None)?;

        self.writeln_title(TitleFormat::action(format!("Configure {provider_id}")))?;
        self.writeln("Multiple authentication methods available".dimmed())?;

        let method_names: Vec<String> = auth_methods
            .iter()
            .map(|method| match method {
                AuthMethod::ApiKey => "API Key".to_string(),
                AuthMethod::OAuthDevice(_) => "OAuth Device Flow".to_string(),
                AuthMethod::OAuthCode(_) => "OAuth Authorization Code".to_string(),
                AuthMethod::GoogleAdc => "Google Application Default Credentials (ADC)".to_string(),
                AuthMethod::AwsProfile => "AWS Profile (SSO/IAM)".to_string(),
                AuthMethod::CodexDevice(_) => "OpenAI Codex Device Flow".to_string(),
            })
            .collect();

        match ForgeWidget::select("Select authentication method:", method_names.clone())
            .with_help_message("Use arrow keys to navigate and Enter to select")
            .prompt()?
        {
            Some(selected_name) => {
                // Find the corresponding auth method
                let Some(index) = method_names.iter().position(|name| name == &selected_name)
                else {
                    return Err(UIError::AuthMethodNotFound.into());
                };
                let Some(method) = auth_methods.get(index) else {
                    return Err(UIError::AuthMethodNotFound.into());
                };
                Ok(Some(method.clone()))
            }
            None => Ok(None),
        }
    }

    /// Handle authentication flow for an unavailable provider
    async fn configure_provider(
        &mut self,
        provider_id: ProviderId,
        auth_methods: Vec<AuthMethod>,
    ) -> Result<Option<Provider<Url>>> {
        // Fail before the user enters a key that could not be saved
        self.api.check_credentials().await?;

        // Select auth method (or use the only one available)
        let auth_method = match self
            .select_auth_method(provider_id.clone(), &auth_methods)
            .await?
        {
            Some(method) => method,
            None => return Ok(None), // User cancelled
        };

        // Show warning for Claude Code provider about account ban risk
        if provider_id == ProviderId::CLAUDE_CODE {
            self.writeln_title(
                TitleFormat::warning(
                    "Using Claude Code subscription in third-party tools violates Anthropic's Terms of Service."
                )
                .sub_title("Your account may be suspended or banned. Continue at your own risk."),
            )?;

            let confirmed = ForgeWidget::confirm("Do you want to continue with this provider?")
                .with_default(false)
                .prompt()?;

            if !confirmed.unwrap_or(false) {
                return Ok(None);
            }
        }

        self.spinner.start(Some("Initiating authentication..."))?;
        // Initiate the authentication flow
        let auth_request = self
            .api
            .init_provider_auth(provider_id.clone(), auth_method)
            .await?;

        // Handle the specific authentication flow based on the request type
        match auth_request {
            AuthContextRequest::ApiKey(request) => {
                self.handle_api_key_input(provider_id.clone(), &request)
                    .await?;
            }
            AuthContextRequest::DeviceCode(request) => {
                self.handle_device_flow(provider_id.clone(), &request)
                    .await?;
            }
            AuthContextRequest::Code(request) => {
                self.handle_code_flow(provider_id.clone(), &request).await?;
            }
        }

        // Verify by fetching the configured provider
        let provider = self.api.get_provider(&provider_id).await?;

        self.display_credential_success(provider_id.clone()).await?;

        Ok(provider.into_configured())
    }

    /// Builds a porcelain-style provider selection list from a set of
    /// providers, displays it in the interactive picker, and returns the
    /// selected provider.
    ///
    /// The display matches the shell plugin's `_forge_select_provider`:
    /// columns NAME, HOST, TYPE, LOGGED IN (hiding the raw ID column).
    fn select_provider_from_list(
        &self,
        providers: Vec<AnyProvider>,
        prompt: &str,
        current_provider_id: Option<ProviderId>,
        query: Option<String>,
    ) -> Result<Option<AnyProvider>> {
        if providers.is_empty() {
            return Ok(None);
        }

        // Sort providers alphabetically by display name
        let mut sorted = providers;
        sorted.sort_by_key(|a| a.id().to_string());

        // Build Info structure (same as on_show_providers)
        let mut info = Info::new();
        for provider in &sorted {
            let id: &str = &provider.id();
            let display_name = provider.id().to_string();
            let domain = if let Some(url) = provider.url() {
                url.domain().map(|d| d.to_string()).unwrap_or_default()
            } else {
                markers::EMPTY.to_string()
            };
            let provider_type = provider.provider_type().to_string();
            let configured = provider.is_configured();
            info = info
                .add_title(id.to_case(Case::UpperSnake))
                .add_key_value("name", display_name)
                .add_key_value("id", id)
                .add_key_value("host", domain)
                .add_key_value("type", provider_type);
            if configured {
                info = info.add_key_value("logged in", status::YES);
            }
        }

        // Convert to porcelain, drop title (col 0) and raw id (col 2)
        let porcelain_output = Porcelain::from(&info)
            .drop_cols(&[0, 2])
            .uppercase_headers();
        let porcelain_str = porcelain_output.to_string();

        let all_lines: Vec<&str> = porcelain_str.lines().collect();
        if all_lines.is_empty() {
            return Ok(None);
        }

        let Some(header) = all_lines.first() else {
            return Err(UIError::MissingHeaderLine.into());
        };
        let mut rows = vec![SelectRow::header(header.to_string())];
        for (index, line) in all_lines.iter().skip(1).enumerate() {
            if let Some(provider) = sorted.get(index) {
                rows.push(SelectRow::new(
                    provider.id().as_ref().to_string(),
                    line.to_string(),
                ));
            }
        }

        let selected = self.select_raw_row(
            prompt,
            query,
            rows,
            1,
            current_provider_id.map(|current| current.as_ref().to_string()),
        )?;

        Ok(selected.and_then(|row| {
            sorted
                .into_iter()
                .find(|provider| provider.id().as_ref().as_ref() == row.raw)
        }))
    }

    /// Selects a provider, optionally configuring it if not already configured.
    async fn select_provider(
        &mut self,
        query: Option<String>,
        configured_only: bool,
    ) -> Result<Option<AnyProvider>> {
        let mut providers: Vec<AnyProvider> = self
            .api
            .get_providers()
            .await?
            .into_iter()
            .filter(|p| {
                let filter = forge_domain::ProviderType::Llm;
                match &p {
                    AnyProvider::Url(provider) => provider.provider_type == filter,
                    AnyProvider::Template(provider) => provider.provider_type == filter,
                }
            })
            .collect();

        if configured_only {
            providers.retain(|provider| provider.is_configured());
        }

        if providers.is_empty() {
            return Err(anyhow::anyhow!("No AI provider API keys configured"));
        }

        let current_provider_id = self
            .get_provider(self.api.get_active_agent().await)
            .await
            .ok()
            .map(|p| p.id);

        self.select_provider_from_list(providers, "Provider", current_provider_id, query)
    }

    // Helper method to handle model selection and update the conversation.
    // When `provider_filter` is `Some`, only models from that provider are
    // shown. The model and provider returned by the selector are always set
    // as one atomic operation.
    #[async_recursion::async_recursion]
    async fn on_model_selection(
        &mut self,
        provider_filter: Option<ProviderId>,
    ) -> Result<Option<ModelId>> {
        // Select a model; the selector returns both the model and its provider
        let selection = self.select_model(provider_filter, None).await?;

        // If no model was selected (user canceled), return early
        let (model, provider_id) = match selection {
            Some(pair) => pair,
            None => return Ok(None),
        };

        // Set model and provider atomically as a single config operation
        let mut operations = vec![ConfigOperation::SetSessionConfig(
            forge_domain::ModelConfig::new(provider_id, model.clone()),
        )];

        // Saved together with the model, because every write stores all
        // settings and `restricted` would then look like a choice of the user
        let is_first_setup = self.api.get_session_config().await.is_none()
            && is_terminal()
            && !ConfigReader::is_restricted_set()?;
        let restricted = if is_first_setup {
            let Some(restricted) = Self::ask_for_restricted_mode()? else {
                return Ok(None);
            };
            operations.push(ConfigOperation::SetRestricted(restricted));
            restricted
        } else {
            false
        };

        self.api.update_config(operations).await?;
        if is_first_setup {
            self.config = ForgeConfig::read()?;
        }

        self.writeln_title(TitleFormat::action(format!("Switched to model: {model}")))?;
        if restricted {
            self.show_restricted_mode()?;
        }

        Ok(Some(model))
    }

    /// Asks in the first setup whether the agent should ask before it acts.
    /// Returns nothing if the user cancels the question.
    fn ask_for_restricted_mode() -> Result<Option<bool>> {
        ForgeWidget::confirm(
            "Ask before the agent changes files, runs commands, opens web pages or calls MCP tools?",
        )
        .with_default(false)
        .with_description(
            "By default the agent does not ask before it acts.\n\
             Questions protect against mistakes, but they are not a security boundary.\n\
             Where Wissetty cannot ask, for example in a script, such actions are then rejected.\n\
             You can change this later with `restricted` in the configuration file.",
        )
        .prompt()
    }

    /// Confirms restricted mode and points out existing permission rules, which
    /// can allow everything.
    fn show_restricted_mode(&mut self) -> Result<()> {
        self.writeln_title(TitleFormat::action("Restricted mode is on"))?;
        let permissions = self.api.environment().permissions_path();
        if permissions.exists() {
            self.writeln_title(TitleFormat::warning(format!(
                "The rules in {} still apply and can allow everything, so check them",
                permissions.display()
            )))?;
        }
        Ok(())
    }

    async fn on_provider_selection(&mut self) -> Result<bool> {
        // Select a provider
        // If no provider was selected (user canceled), return early
        let any_provider = match self.select_provider(None, false).await? {
            Some(provider) => provider,
            None => return Ok(false),
        };

        self.activate_provider(any_provider).await?;
        // Check if provider was actually saved — if user cancelled model
        // selection inside activate_provider, nothing was written
        Ok(self.api.get_session_config().await.is_some())
    }

    /// Activates a provider by configuring it if needed, setting it as default,
    /// and ensuring a compatible model is selected.
    async fn activate_provider(&mut self, any_provider: AnyProvider) -> Result<()> {
        self.activate_provider_with_model(any_provider, None).await
    }

    /// Activates a provider with an optional pre-selected model.
    /// When `model` is provided, the interactive model selection prompt is
    /// skipped and the specified model is set directly.
    async fn activate_provider_with_model(
        &mut self,
        any_provider: AnyProvider,
        model: Option<ModelId>,
    ) -> Result<()> {
        // Trigger authentication for the selected provider only if not
        // configured
        let provider = if !any_provider.is_configured() {
            match self
                .configure_provider(any_provider.id(), any_provider.auth_methods().to_vec())
                .await?
            {
                Some(provider) => provider,
                None => return Ok(()),
            }
        } else {
            // Provider is already configured, convert it
            match any_provider.into_configured() {
                Some(provider) => provider,
                None => return Ok(()),
            }
        };

        // Set as default and handle model selection
        self.finalize_provider_activation(provider, model).await
    }

    /// Finalizes provider activation by setting it as default and ensuring
    /// a compatible model is selected.
    /// When `model` is `Some`, the interactive model selection is skipped and
    /// the provided model is validated and set directly.
    async fn finalize_provider_activation(
        &mut self,
        provider: Provider<Url>,
        model: Option<ModelId>,
    ) -> Result<()> {
        // If a model was pre-selected (e.g. from :model), validate and set it
        // directly without prompting
        if let Some(model) = model {
            let model_id = self
                .validate_model(model.as_str(), Some(&provider.id))
                .await?;
            self.api
                .update_config(vec![ConfigOperation::SetSessionConfig(
                    forge_domain::ModelConfig::new(provider.id.clone(), model_id.clone()),
                )])
                .await?;
            self.writeln_title(
                TitleFormat::action(format!("{}", provider.id))
                    .sub_title("is now the default provider"),
            )?;
            self.writeln_title(
                TitleFormat::action(model_id.as_str()).sub_title("is now the default model"),
            )?;
            return Ok(());
        }

        // Check if the current model is available for the new provider
        let current_model = self.api.get_session_config().await.map(|c| c.model);
        let (needs_model_selection, compatible_model) = match current_model {
            None => (true, None),
            Some(current_model) => {
                let models = self.api.get_provider_models(&provider.id).await?;
                let model_available = models.iter().any(|m| m.id == current_model);
                if model_available {
                    (false, Some(current_model))
                } else {
                    (true, None)
                }
            }
        };

        if needs_model_selection {
            let selected = self.on_model_selection(Some(provider.id.clone())).await?;
            if selected.is_none() {
                // User cancelled — preserve existing config untouched
                return Ok(());
            }
        } else {
            // The current model is compatible with the new provider — write
            // both atomically so the session always stores a
            // consistent pair.
            let model =
                compatible_model.expect("compatible_model is Some when !needs_model_selection");
            self.api
                .update_config(vec![ConfigOperation::SetSessionConfig(
                    forge_domain::ModelConfig::new(provider.id.clone(), model),
                )])
                .await?;

            self.writeln_title(
                TitleFormat::action(format!("{}", provider.id))
                    .sub_title("is now the default provider"),
            )?;
        }

        Ok(())
    }

    // Handle dispatching events from the CLI
    async fn handle_dispatch(&mut self, json: String) -> Result<()> {
        // Initialize the conversation
        let conversation_id = self.init_conversation().await?;

        // Parse the JSON to determine the event name and value
        let event: UserCommand = serde_json::from_str(&json)?;

        // Create the chat request with the event
        let chat = ChatRequest::new(event.into(), conversation_id);

        self.spinner.start(None)?;
        self.on_chat(chat).await
    }

    /// Initializes and returns a conversation ID for the current session.
    ///
    /// Handles conversation setup for both interactive and headless modes:
    /// - **Interactive**: Reuses existing conversation, loads from file, or
    ///   creates new
    /// - **Headless**: Uses environment variables or generates new conversation
    ///
    /// Displays initialization status and updates UI state with the
    /// conversation ID.
    async fn init_conversation(&mut self) -> Result<ConversationId> {
        if let Some(agent_id) = self.startup_agent.take() {
            self.api.set_active_agent(agent_id).await?;
        }

        let mut is_new = false;
        let id = if let Some(id) = self.state.conversation_id {
            id
        } else if let Some(id) = self.cli.conversation_id {
            // Use the provided conversation ID

            // Check if conversation exists, if not create it
            if self.api.conversation(&id).await?.is_none() {
                let conversation = Conversation::new(id);
                self.api.upsert_conversation(conversation).await?;
                is_new = true;
            }
            id
        } else if let Some(ref path) = self.cli.conversation {
            let content = ForgeFS::read_utf8(path).await?;

            // Try to parse as a dump file first (with "conversation" wrapper)
            let conversation: Conversation = if let Ok(dump) =
                serde_json::from_str::<ConversationDump>(&content)
            {
                dump.conversation
            } else {
                // Fall back to parsing as direct Conversation object
                serde_json::from_str(&content)
                    .context("Failed to parse conversation file. Expected either a ConversationDump or Conversation format")?
            };

            let id = conversation.id;
            self.api.upsert_conversation(conversation).await?;
            id
        } else {
            let conversation = Conversation::generate();
            let id = conversation.id;
            is_new = true;
            self.api.upsert_conversation(conversation).await?;
            id
        };

        // Print if the state is being reinitialized
        if self.state.conversation_id.is_none() {
            self.print_conversation_status(is_new, id)?;
        }

        // Always set the conversation id in state
        self.state.conversation_id = Some(id);

        Ok(id)
    }

    fn print_conversation_status(
        &mut self,
        new_conversation: bool,
        id: ConversationId,
    ) -> Result<(), anyhow::Error> {
        let mut title = if new_conversation {
            "Initialize".to_string()
        } else {
            "Continue".to_string()
        };

        title.push_str(format!(" {}", id.into_string()).as_str());

        self.writeln_title(TitleFormat::debug(title))?;
        Ok(())
    }

    /// Initialize the state of the UI
    async fn init_state(&mut self, first: bool) -> Result<()> {
        if let Err(error) = self.handle_migrate_credentials().await {
            self.warn_credentials(&error)?;
        }

        // Ensure we have a model selected before proceeding with initialization
        let active_agent = self.api.get_active_agent().await;

        // Validate provider is configured before loading agents
        // If provider is set in config but not configured (no credentials),
        // prompt user to login
        if self.api.get_session_config().await.is_none() && !self.on_provider_selection().await? {
            return Ok(());
        }

        let operating_model = self.get_agent_model(active_agent.clone()).await;
        if operating_model.is_none() {
            // Use the model returned from selection instead of re-fetching
            self.on_model_selection(None).await?;
        }

        if first {
            // For chat, we are trying to get active agent or setting it to
            // default. So for default values, `/info` doesn't show
            // active provider, model, etc. So my default, on new,
            // we should set the active agent.
            self.api
                .set_active_agent(active_agent.clone().unwrap_or_default())
                .await?;
            // Apply the MCP trust gate. Servers are NOT connected here —
            // connections remain lazy and happen on first tool use.
            self.api.init_mcp().await?;
        }

        // Execute independent operations in parallel to improve performance
        let (agents_result, commands_result) =
            tokio::join!(self.api.get_agent_infos(), self.api.get_commands());

        // Register agent commands with proper error handling and user feedback
        match agents_result {
            Ok(agents) => {
                let registration_result = self.command.register_agent_commands(agents);

                // Show warning for any skipped agents due to conflicts
                for skipped_command in registration_result.skipped_conflicts {
                    self.writeln_title(TitleFormat::error(format!(
                        "Skipped agent command '{skipped_command}' due to name conflict with built-in command"
                    )))?;
                }
            }
            Err(e) => {
                self.writeln_title(TitleFormat::error(format!(
                    "Failed to load agents for command registration: {e}"
                )))?;
            }
        }

        // Before the commands, whose error would end this function
        self.warn_invalid_agents().await?;
        self.warn_invalid_commands().await?;

        // Register all the commands
        self.command.register_all(commands_result?);

        self.state = UIState::new(self.api.environment());

        Ok(())
    }

    async fn on_message(&mut self, content: Option<String>) -> Result<()> {
        let conversation_id = self.init_conversation().await?;

        // Track if content was provided to decide whether to use piped input as
        // additional context
        let has_content = content.is_some();

        // Create a ChatRequest with the appropriate event type
        let mut event = match content {
            Some(text) => Event::new(text),
            None => Event::empty(),
        };

        // Only use CLI piped_input as additional context when BOTH --prompt and
        // piped input are provided. This handles the case: `echo
        // "context" | forge -p "question"` where piped input provides
        // context and --prompt provides the actual question.
        //
        // When only piped input is provided (no --prompt), it's already used as
        // the main content (passed via the `content` parameter). We
        // must NOT add it again as additional_context, otherwise the
        // input appears twice in the conversation. We detect this by
        // checking if cli.prompt exists - if it does, the content came
        // from --prompt and piped input should be additional context.
        let piped_input = self.cli.piped_input.clone();
        let has_explicit_prompt = self.cli.prompt.is_some();
        if let Some(piped) = piped_input
            && has_content
            && has_explicit_prompt
        {
            event = event.additional_context(piped);
        }

        // Follow-up requests of the same call have no content
        if has_content
            && has_explicit_prompt
            && let Some(output) = terminal_output::capture().await
        {
            event = event.terminal_output(output);
        }

        // Create the chat request with the event
        let chat = ChatRequest::new(event, conversation_id);

        self.on_chat(chat).await
    }

    /// Collects what the status row shows before the first request. Values that
    /// cannot be read are left out.
    async fn status_line(&self) -> StatusLine {
        let agent = self.api.get_active_agent().await;
        let provider = self.get_provider(agent.clone()).await.ok();
        let model = self.get_agent_model(agent.clone()).await;
        let directory = format_path_for_display(&self.api.environment(), &self.state.cwd);

        let mut status = StatusLine::default().directory(directory);
        status.agent = agent.map(|agent| agent.as_str().to_uppercase());
        status.provider = provider.map(|provider| provider.id.as_ref().to_string());
        status.model = model.map(|model| model.to_string());
        status.branch = get_git_branch(&self.state.cwd);
        status
    }

    /// Shows the attached images of a message. One that cannot be shown is left
    /// out, because the agent reports what is wrong with an attachment.
    fn show_attached_images(&mut self, text: &str) -> Result<()> {
        let Some(canvas) = self.canvas else {
            return Ok(());
        };
        for tag in Attachment::parse_all(text) {
            let path = self.state.cwd.join(&tag.path);
            match canvas.draw_file(&path, self.config.max_file_size_bytes) {
                Ok(picture) => self.writeln(picture)?,
                Err(error) => tracing::debug!(%error, "Attachment is not shown as an image"),
            }
        }
        Ok(())
    }

    /// Runs a turn and reports its status to the terminal.
    async fn on_chat(&mut self, chat: ChatRequest) -> Result<()> {
        // Before the key listener, which would read the answer of the terminal
        self.status_support.ask(self.is_interrupt_unhandled()).await;
        let turn = ProgramStatus::shared().start_turn();
        let result = self.run_turn(chat).await;
        turn.finish(result.is_ok());
        result
    }

    /// Returns whether no other code reacts to Ctrl+C during a turn.
    fn is_interrupt_unhandled(&self) -> bool {
        self.cli.subcommands.is_some() || self.cli.event.is_some()
    }

    async fn run_turn(&mut self, mut chat: ChatRequest) -> Result<()> {
        let started_at = Utc::now();
        self.turn_start = Some(Instant::now());
        self.canvas = None;
        if self.config.inline_images {
            // Before the key listener, which would read the answers of the
            // terminal
            self.canvas = self.image_support.canvas().await;
            if let Some(EventValue::Text(prompt)) = &chat.event.value {
                self.show_attached_images(prompt)?;
            }
        }
        // Before the key listener too, and before the user types during the
        // turn. It waits only a short time, and a late answer would disturb the
        // query for images, so it comes last.
        detect_theme_mode();
        let mut status = self.status_line().await;
        self.spinner.set_status(status.parts());
        let mut has_agent_view = false;
        let mut listener = None;
        let mut hint = None;
        if self.config.message_while_working || self.config.agent_view {
            let messages = self.config.message_while_working.then(MessageQueue::new);
            listener = KeyListener::new(
                messages.clone(),
                !self.cli.is_one_shot(),
                leave_alternate_screen,
            );
            if listener.is_some() {
                if let Some(messages) = messages {
                    chat = chat.messages(messages.clone());
                    self.messages = Some(messages);
                    let text = if self.cli.is_one_shot() {
                        "\":\" to write a message"
                    } else {
                        "Type to write a message"
                    };
                    hint = Some(text.to_string());
                    self.spinner.set_hint(hint.clone());
                }
                let detaches_commands =
                    self.config.message_while_working && self.config.message_during_command;
                chat = chat.detaches_commands(detaches_commands);
                if detaches_commands || self.config.agent_view {
                    end_on_signals(self.is_interrupt_unhandled(), clean_up_terminal);
                }
                if self.config.agent_view {
                    has_agent_view = true;
                    let thread = AgentThread::new(ThreadId::generate()).is_detached(true);
                    chat = chat.thread(thread);
                }
            }
        }
        self.layout = self.config.tool_layout.then(|| {
            ToolLayout::default()
                .is_verbose(self.cli.verbose)
                .has_agent_view(has_agent_view)
                .started_at(started_at)
        });
        if self.layout.is_some() && !has_agent_view {
            chat = chat.thread(AgentThread::new(ThreadId::generate()));
        }
        let panel = AgentPanel::new(
            self.spinner.clone(),
            self.api.clone(),
            hint,
            self.config.tool_layout,
        );
        let result = self.stream_chat(chat, listener, panel, &mut status).await;
        if result.is_err() {
            self.notify_end(Notification::Failed).await;
        }
        let result = result.and(self.show_undelivered());
        // Also after an error, so that a later spinner does not show it.
        self.spinner.set_status(Vec::new());
        result
    }

    /// Notifies the user about the end of a turn, unless it was short or was
    /// already reported.
    async fn notify_end(&mut self, notification: Notification) {
        let start = self.turn_start.take();
        let is_long = start.is_some_and(|start| start.elapsed() >= MIN_NOTIFIED_TURN);
        if self.config.notifications && is_long {
            notification.send().await;
        }
    }

    fn streaming_writer(&self) -> StreamingWriter<A> {
        StreamingWriter::new(self.spinner.clone(), self.api.clone(), self.answer_images())
            .has_reasoning_header(self.layout.is_some())
    }

    /// Returns how the images in an answer are shown, if the setting is on.
    fn answer_images(&self) -> Option<AnswerImages> {
        self.config.inline_images.then(|| AnswerImages {
            // The agent chooses these paths without asking for permission
            canvas: self.canvas.filter(|_| !self.config.restricted),
            directory: self.state.cwd.clone(),
            max_bytes: self.config.max_file_size_bytes,
        })
    }

    /// Shows the output that arrived before Ctrl+C, while the main screen was
    /// covered.
    async fn show_deferred(&mut self) -> Result<()> {
        self.finish_command_output()?;
        let mut writer = self.streaming_writer();
        let mut status = StatusLine::default();
        for message in std::mem::take(&mut self.deferred).into_iter().flatten() {
            if is_shown_later(&message) {
                self.handle_chat_response(message, &mut writer, &mut status)
                    .await?;
            }
        }
        writer.finish()
    }

    /// Closes the queue of the turn and shows the messages that the agent did
    /// not get, so that the user can send them again.
    fn show_undelivered(&mut self) -> Result<()> {
        if let Some(messages) = self.messages.take() {
            self.spinner.set_hint(None);
            messages.close();
            for text in messages.take_all() {
                self.show_user_message(TitleFormat::warning("Not delivered").sub_title(text))?;
            }
        }
        Ok(())
    }

    fn show_user_message(&mut self, title: TitleFormat) -> Result<()> {
        self.show_turn_title(title.kind(CallKind::User))
    }

    /// Shows a title that belongs to the running turn.
    fn show_turn_title(&mut self, title: TitleFormat) -> Result<()> {
        let message = title.clone().into();
        let text = self
            .layout
            .as_mut()
            .and_then(|layout| layout.show(&message, term_width()));
        match text {
            Some(text) => self.writeln(text),
            None => self.writeln_title(title),
        }
    }

    fn show_finished(&mut self) -> Result<()> {
        let Some(id) = self.state.conversation_id else {
            return Ok(());
        };
        let id = id.into_string();
        match &mut self.layout {
            Some(layout) => {
                let text = layout.finish(&id, Utc::now(), term_width());
                self.writeln(text)
            }
            None => self.writeln_title(TitleFormat::debug("Finished").sub_title(id)),
        }
    }

    /// Returns what the main screen shows for an event of a subagent.
    fn route(
        &self,
        panel: &mut AgentPanel<A>,
        thread: ThreadId,
        event: SubagentEvent,
    ) -> Option<ChatResponse> {
        let now = Utc::now();
        match &self.layout {
            None => panel.apply(thread, event, now),
            Some(layout) if layout.is_agent_view() => panel
                .apply(thread, event.clone(), now)
                .map(|_| ChatResponse::Subagent { thread, event }),
            Some(_) => Some(ChatResponse::Subagent { thread, event }),
        }
    }

    /// Lets the user write a message. Meanwhile the answer is read and
    /// deferred, because the agent waits until each part is read. Events of
    /// subagents go to the panel. Returns whether the stream has ended.
    async fn write_message(
        &mut self,
        key: char,
        listener: &KeyListener,
        writer: &mut StreamingWriter<A>,
        stream: &mut (impl Stream<Item = Result<ChatResponse>> + Unpin),
        panel: &mut AgentPanel<A>,
    ) -> Result<bool> {
        // In a `:` prompt the colon only opens the input
        let key = (!self.cli.is_one_shot()).then_some(key);
        let (text, is_ended) = self
            .read_input(stream, panel, move || ask_for_message(key))
            .await;
        listener.close_input(text.as_ref().ok().cloned().flatten());
        match text {
            Ok(Some(text)) => {
                writer.finish()?;
                self.show_user_message(TitleFormat::info("Queued").sub_title(&text))?;
                self.show_attached_images(&text)?;
            }
            Ok(None) => {}
            Err(error) => {
                writer.finish()?;
                self.writeln_title(TitleFormat::error(format!("{error:#}")))?;
            }
        }
        Ok(is_ended)
    }

    /// Lets the user change or withdraw a message that the agent does not have
    /// yet. Returns whether the stream has ended.
    async fn edit_message(
        &mut self,
        writer: &mut StreamingWriter<A>,
        stream: &mut (impl Stream<Item = Result<ChatResponse>> + Unpin),
        panel: &mut AgentPanel<A>,
    ) -> Result<bool> {
        let Some(messages) = self.messages.clone() else {
            return Ok(false);
        };
        let Some(waiting) = messages.open_edit() else {
            if let Some(text) = messages.snapshot().in_delivery {
                writer.finish()?;
                let title = TitleFormat::info("Already being sent").sub_title(text);
                self.show_user_message(title)?;
            }
            return Ok(false);
        };
        let (edit, is_ended) = self
            .read_input(stream, panel, move || ask_for_edit(waiting))
            .await;
        messages.close_edit(edit.as_ref().ok().cloned().flatten());

        let title = match edit {
            Ok(Some(MessageEdit::Replace { text, .. })) => {
                TitleFormat::info("Changed").sub_title(text)
            }
            Ok(Some(MessageEdit::Withdraw { .. })) => TitleFormat::info("Withdrawn"),
            Ok(None) => return Ok(is_ended),
            Err(error) => TitleFormat::error(format!("{error:#}")),
        };
        writer.finish()?;
        self.show_user_message(title)?;
        Ok(is_ended)
    }

    /// Runs an input that blocks its thread, without the spinner. Meanwhile the
    /// events of the turn are deferred. Returns the answer and whether the
    /// stream has ended.
    async fn read_input<T: Send + 'static>(
        &mut self,
        stream: &mut (impl Stream<Item = Result<ChatResponse>> + Unpin),
        panel: &mut AgentPanel<A>,
        ask: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> (Result<T>, bool) {
        let was_paused = self.spinner.is_paused();
        self.spinner.pause();

        let mut input = tokio::task::spawn_blocking(ask);
        let mut is_ended = false;
        let answer = loop {
            tokio::select! {
                answer = &mut input => break answer,
                message = stream.next(), if !is_ended => match message {
                    Some(Ok(ChatResponse::Subagent { thread, event })) => {
                        let message = self.route(panel, thread, event);
                        self.deferred.extend(message.map(Ok));
                    }
                    Some(message) => self.deferred.push_back(message),
                    None => is_ended = true,
                }
            }
        };

        if !was_paused {
            self.spinner.resume();
        }
        (answer.map_err(anyhow::Error::from).flatten(), is_ended)
    }

    /// Shows the messages that the agent does not have yet in the footer, and
    /// the unfinished line of a command. Returns whether there are any
    /// messages.
    fn show_waiting(&self) -> bool {
        let waiting = self.messages.as_ref().map(MessageQueue::snapshot);
        let mut rows = waiting_rows(&waiting.unwrap_or_default());
        let has_messages = !rows.is_empty();
        rows.extend(self.command_lines.unfinished());
        self.spinner.set_first_rows(rows);
        has_messages
    }

    /// Starts the spinner unless a command still uses the terminal, because its
    /// output would be written over the status line.
    fn start_spinner_beside_calls(&mut self, message: Option<&str>) -> Result<()> {
        if self.terminal_calls == 0 {
            self.spinner.start(message)?;
        }
        Ok(())
    }

    /// Prints finished lines of a command above the footer.
    fn show_command_lines(&mut self, lines: &[String]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let text = if self.layout.is_some() {
            let rows = lines
                .iter()
                .flat_map(|line| output_rows(line, term_width()));
            rows.collect::<Vec<_>>().join("\n")
        } else {
            lines.join("\n")
        };
        self.writeln(text)
    }

    /// Prints what a command wrote after its last line end.
    fn finish_command_output(&mut self) -> Result<()> {
        let rest = self.command_lines.finish();
        self.show_command_lines(rest.as_slice())
    }

    async fn stream_chat(
        &mut self,
        chat: ChatRequest,
        mut listener: Option<KeyListener>,
        mut panel: AgentPanel<A>,
        status: &mut StatusLine,
    ) -> Result<()> {
        // Tools of slow MCP servers are normally there for the next message.
        // Without one, wait for all servers first.
        if self.cli.is_one_shot() {
            self.api.get_tools(None).await?;
        }
        let mut stream = self.api.chat(chat).await?;

        // Always use streaming content writer
        let mut writer = self.streaming_writer();

        let mut frames = interval(FRAME_INTERVAL);
        frames.set_missed_tick_behavior(MissedTickBehavior::Delay);
        self.deferred.clear();
        self.command_lines = CommandLines::default();
        self.terminal_calls = 0;
        let mut is_ended = false;
        loop {
            if is_ended {
                panel.close();
            } else if let Some(listener) = &mut listener {
                panel.follow(listener);
            }
            let is_waiting = self.show_waiting();

            let next = if panel.is_covered() {
                None
            } else {
                self.deferred.pop_front()
            };
            let message = if let Some(message) = next {
                message
            } else if is_ended {
                break;
            } else {
                tokio::select! {
                    message = stream.next() => match message {
                        Some(Ok(ChatResponse::Subagent { thread, event })) => {
                            let message = self.route(&mut panel, thread, event);
                            self.deferred.extend(message.map(Ok));
                            continue;
                        }
                        Some(message) if panel.is_covered() => {
                            panel.defer(&message);
                            self.deferred.push_back(message);
                            continue;
                        }
                        Some(message) => message,
                        None => {
                            is_ended = true;
                            continue;
                        }
                    },
                    Some(key) = async { Some(listener.as_mut()?.next_key().await) } => {
                        if let Some(listener) = &mut listener
                            && let Some(key) = panel.press(key, listener)?
                        {
                            is_ended = match key {
                                Key::Message(key) => {
                                    self.write_message(
                                        key,
                                        listener,
                                        &mut writer,
                                        &mut stream,
                                        &mut panel,
                                    )
                                    .await?
                                }
                                _ => {
                                    self.edit_message(&mut writer, &mut stream, &mut panel)
                                        .await?
                                }
                            };
                        }
                        continue;
                    }
                    _ = frames.tick(), if panel.is_active() || is_waiting => {
                        if panel.is_active() {
                            panel.refresh(Utc::now())?;
                        }
                        continue;
                    }
                }
            };
            if matches!(message, Ok(ChatResponse::Interrupt { .. })) {
                // The question that follows uses the terminal
                panel.clear();
                listener = None;
                writer.finish()?;
                self.show_undelivered()?;
            }
            match message {
                Ok(message) => {
                    self.handle_chat_response(message, &mut writer, status)
                        .await?
                }
                Err(err) => {
                    writer.finish()?;
                    self.spinner.stop(None)?;
                    self.spinner.reset();
                    return Err(err);
                }
            }
        }

        writer.finish()?;
        self.spinner.stop(None)?;
        self.spinner.reset();

        Ok(())
    }

    /// Fetches related conversations for a given conversation in parallel.
    ///
    /// Returns a vector of related conversations that could be successfully
    /// fetched.
    async fn fetch_related_conversations(&self, conversation: &Conversation) -> Vec<Conversation> {
        let related_ids = conversation.related_conversation_ids();

        // Fetch all related conversations in parallel
        let related_futures: Vec<_> = related_ids
            .iter()
            .map(|id| {
                let api = self.api.clone();
                let id = *id;
                async move { api.conversation(&id).await }
            })
            .collect();

        future::join_all(related_futures)
            .await
            .into_iter()
            .filter_map(|result| result.ok().flatten())
            .collect()
    }

    /// Modified version of handle_dump that supports HTML format
    async fn on_dump(&mut self, html: bool) -> Result<()> {
        if let Some(conversation_id) = self.state.conversation_id {
            let conversation = self.api.conversation(&conversation_id).await?;
            if let Some(conversation) = conversation {
                let timestamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");

                // Collect related conversations from agent tool calls
                let related_conversations = self.fetch_related_conversations(&conversation).await;

                if html {
                    // Create a single HTML with all conversations
                    let html_content = if related_conversations.is_empty() {
                        // No related conversations, just render the main one
                        conversation.to_html()
                    } else {
                        // Render main conversation with related conversations
                        // in the same HTML
                        conversation.to_html_with_related(&related_conversations)
                    };

                    let path = format!("{timestamp}-dump.html");
                    tokio::fs::write(path.as_str(), &html_content).await?;

                    let subtitle = if related_conversations.is_empty() {
                        path.to_string()
                    } else {
                        format!("{} (+ {} related)", path, related_conversations.len())
                    };

                    self.writeln_title(
                        TitleFormat::action("Conversation HTML dump created".to_string())
                            .sub_title(subtitle),
                    )?;

                    if self.config.auto_open_dump {
                        open::that(path.as_str()).ok();
                    }
                } else {
                    let dump_data = ConversationDump {
                        conversation: conversation.clone(),
                        related_conversations: related_conversations.clone(),
                    };

                    let path = format!("{timestamp}-dump.json");
                    let content = serde_json::to_string_pretty(&dump_data)?;
                    tokio::fs::write(path.as_str(), content).await?;

                    let subtitle = if related_conversations.is_empty() {
                        path.to_string()
                    } else {
                        format!("{} (+ {} related)", path, related_conversations.len())
                    };

                    self.writeln_title(
                        TitleFormat::action("Conversation JSON dump created".to_string())
                            .sub_title(subtitle),
                    )?;

                    if self.config.auto_open_dump {
                        open::that(path.as_str()).ok();
                    }
                };
            } else {
                return Err(anyhow::anyhow!("Could not create dump"))
                    .context(format!("Conversation: {conversation_id} was not found"));
            }
        } else {
            return Err(anyhow::anyhow!("No conversation initiated yet"))
                .context("Could not create dump");
        }
        Ok(())
    }

    async fn handle_chat_response(
        &mut self,
        message: ChatResponse,
        writer: &mut StreamingWriter<A>,
        status: &mut StatusLine,
    ) -> Result<()> {
        if message.is_empty() {
            return Ok(());
        }
        if matches!(
            message,
            ChatResponse::TaskMessage { .. } | ChatResponse::ToolCallEnd(_)
        ) {
            self.finish_command_output()?;
        }
        let has_layout = self.layout.is_some();
        let message = match &mut self.layout {
            Some(layout) => {
                if let Some(text) = layout.show(&message, term_width()) {
                    writer.finish()?;
                    self.writeln(text)?;
                }
                match message {
                    ChatResponse::Subagent { event: SubagentEvent::Response(message), .. } => {
                        *message
                    }
                    message => message,
                }
            }
            None => message,
        };
        match message {
            ChatResponse::TaskMessage {
                content: ChatResponseContent::ToolInput(_) | ChatResponseContent::ToolOutput(_),
            } if has_layout => {}
            ChatResponse::TaskMessage { content } => match content {
                ChatResponseContent::ToolInput(title) => {
                    writer.finish()?;
                    self.writeln(title.display())?;
                }
                ChatResponseContent::ToolOutput(text) => {
                    writer.finish()?;
                    self.writeln(text)?;
                }
                ChatResponseContent::Markdown { text, partial: _ } => {
                    writer.write(&text)?;
                }
            },
            ChatResponse::ToolCallStart { tool_call, notifier, has_title, needs_terminal } => {
                // Scope guard to ensure notification happens even on error.
                // If writer.finish() or spinner.stop() fails, the guard's drop
                // will still notify orch, preventing the deadlock.
                struct NotifyGuard<'a>(&'a tokio::sync::Notify);
                impl<'a> Drop for NotifyGuard<'a> {
                    fn drop(&mut self) {
                        self.0.notify_one();
                    }
                }
                let _guard = NotifyGuard(&notifier);

                writer.finish()?;

                // Stop spinner only for tools that require stdout/stderr
                // access, or whose question about the permission comes next
                let is_command = tool_call.requires_stdout();
                // The announcement after the title belongs to the same call
                if needs_terminal && !has_title {
                    self.terminal_calls += 1;
                }
                if needs_terminal || (is_command && !has_title && self.config.restricted) {
                    self.spinner.stop(None)?;
                } else if is_command {
                    self.spinner.start(None)?;
                } else if has_layout && tool_call.name == ToolKind::FsSearch.name() {
                    self.start_spinner_beside_calls(Some("Searching"))?;
                }

                // Notify orch that the UI has rendered the tool header.
                // Orch awaits this before executing the tool, preventing tool
                // stdout from appearing before the tool name is printed.
                drop(_guard);
            }
            ChatResponse::CommandOutput(piece) => {
                let lines = self.command_lines.push(&piece);
                writer.finish()?;
                self.show_command_lines(&lines)?;
            }
            ChatResponse::ToolCallEnd(result) => {
                if ToolCatalog::requires_stdout(&result.name) {
                    self.terminal_calls = self.terminal_calls.saturating_sub(1);
                }
                for value in result.output.values {
                    if let (Some(canvas), ToolValue::Image(image)) = (self.canvas, value) {
                        writer.finish()?;
                        match canvas.draw_base64(image.data()) {
                            Ok(picture) => self.writeln(picture)?,
                            Err(error) => {
                                tracing::debug!(%error, "Result of a tool is not shown")
                            }
                        }
                    }
                }
                self.start_spinner_beside_calls(None)?;
                if !self.cli.verbose {
                    return Ok(());
                }
            }
            ChatResponse::RetryAttempt { cause, duration: _ } => {
                if !self
                    .config
                    .retry
                    .as_ref()
                    .is_some_and(|r| r.suppress_errors)
                {
                    writer.finish()?;
                    self.start_spinner_beside_calls(Some("Retrying"))?;
                    self.show_turn_title(TitleFormat::error(cause.as_str()))?;
                }
            }
            ChatResponse::Interrupt { reason } => {
                // The question notifies the user instead
                self.turn_start = None;
                writer.finish()?;
                self.spinner.stop(None)?;

                let title = match reason {
                    InterruptionReason::MaxRequestPerTurnLimitReached { limit } => {
                        format!("Maximum request ({limit}) per turn achieved")
                    }
                    InterruptionReason::MaxToolFailurePerTurnLimitReached { limit, .. } => {
                        format!("Maximum tool failure limit ({limit}) reached for this turn")
                    }
                };

                self.show_turn_title(TitleFormat::action(title))?;
                let continued = self.should_continue().await?;
                if !continued {
                    self.show_finished()?;
                }
            }
            ChatResponse::TaskReasoning { content } => {
                writer.write_dimmed(&content)?;
            }
            ChatResponse::ContextUsage { tokens, compaction_limit, context_window } => {
                status.tokens = Some(tokens);
                status.compaction_limit = compaction_limit;
                status.context_window = context_window;
                // The agent asks the model again only after all its subagents
                // have ended.
                status.clear_subagents();
                // The agent can switch the branch while it works.
                status.branch = get_git_branch(&self.state.cwd);
                self.spinner.set_status(status.parts());
            }
            ChatResponse::SubagentContextUsage { conversation_id, tokens, context_window } => {
                status
                    .subagents
                    .insert(conversation_id, (tokens, context_window));
                self.spinner.set_status(status.parts());
            }
            ChatResponse::SubagentFinished { conversation_id } => {
                status.remove_subagent(&conversation_id);
                self.spinner.set_status(status.parts());
            }
            // The panel or the layout shows these
            ChatResponse::Subagent { .. } => {}
            // The output of the tool already shows these
            ChatResponse::FileChanged(_) | ChatResponse::TodosChanged(_) => {}
            ChatResponse::GenerationSpeed { speed } => {
                status.set_speed(speed);
                self.spinner.set_status(status.parts());
            }
            ChatResponse::SubagentGenerationSpeed { conversation_id, speed } => {
                status.set_subagent_speed(conversation_id, speed);
                self.spinner.set_status(status.parts());
            }
            ChatResponse::TaskComplete => {
                writer.finish()?;
                self.spinner.stop(None)?;
                self.spinner.set_status(Vec::new());
                self.show_finished()?;
                self.notify_end(Notification::Finished).await;
                if let Some(format) = self.config.auto_dump.clone() {
                    let html = matches!(format, forge_config::AutoDumpFormat::Html);
                    self.on_dump(html).await?;
                }
            }
        }
        Ok(())
    }

    async fn should_continue(&mut self) -> anyhow::Result<bool> {
        if self.config.notifications {
            Notification::Waiting.send().await;
        }
        let question = ProgramStatus::shared().open_question(QuestionKind::Question);
        let should_continue = ForgeWidget::confirm("Do you want to continue anyway?")
            .with_default(true)
            .prompt()?;
        drop(question);

        if should_continue.unwrap_or(false) {
            self.spinner.start(None)?;
            Box::pin(self.on_message(None)).await?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    async fn on_show_conv_info(&mut self, conversation: Conversation) -> anyhow::Result<()> {
        self.spinner.start(Some("Loading Summary"))?;

        let mut info = Info::new();
        if self.config.tool_layout {
            info = info.extend(conversation_times(&conversation));
        }
        self.writeln(info.extend(&conversation))?;
        self.spinner.stop(None)?;

        Ok(())
    }

    async fn on_show_conv_stats(
        &mut self,
        conversation: Conversation,
        porcelain: bool,
    ) -> anyhow::Result<()> {
        let mut info = Info::new().add_title("CONVERSATION");

        // Add conversation ID
        info = info.add_key_value("ID", conversation.id.to_string());

        // The shell plugins read the title from the porcelain output
        if let Some(title) = title_line(&conversation) {
            info = info.add_key_value("Title", title);
        }

        // Calculate duration
        let created_at = conversation.metadata.created_at;
        let updated_at = conversation.metadata.updated_at.unwrap_or(created_at);
        let duration = updated_at.signed_duration_since(created_at);

        // Format duration
        let duration_str = if duration.num_hours() > 0 {
            format!("{}h {}m", duration.num_hours(), duration.num_minutes() % 60)
        } else if duration.num_minutes() > 0 {
            format!(
                "{}m {}s",
                duration.num_minutes(),
                duration.num_seconds() % 60
            )
        } else {
            format!("{}s", duration.num_seconds())
        };

        info = info.add_key_value("Total Duration", duration_str);

        // Add message statistics if context exists
        if let Some(context) = &conversation.context {
            info = info
                .add_key_value("Total Messages", context.total_messages().to_string())
                .add_key_value("User Messages", context.user_message_count().to_string())
                .add_key_value(
                    "Assistant Messages",
                    context.assistant_message_count().to_string(),
                )
                .add_key_value("Tool Calls", context.tool_call_count().to_string());
        }

        info = info.extend(token_stats(&conversation));

        if porcelain {
            use convert_case::Case;
            self.writeln(
                Porcelain::from(&info)
                    .into_long()
                    .skip(1)
                    .to_case(&[0, 1], Case::Snake)
                    .sort_by(&[0, 1]),
            )?;
        } else {
            self.writeln(info)?;
        }

        Ok(())
    }

    /// Clones a conversation with a new ID
    ///
    /// # Arguments
    /// * `original` - The conversation to clone
    /// * `porcelain` - If true, output only the new conversation ID
    async fn on_clone_conversation(
        &mut self,
        original: Conversation,
        porcelain: bool,
    ) -> anyhow::Result<()> {
        // Create a new conversation with a new ID but same content
        let new_id = ConversationId::generate();
        let mut cloned = original.clone();
        cloned.id = new_id;

        // Upsert the cloned conversation
        self.api.upsert_conversation(cloned.clone()).await?;

        // Output based on format
        if porcelain {
            println!("{new_id}");
        } else {
            self.writeln_title(
                TitleFormat::info("Cloned").sub_title(format!("[{} → {}]", original.id, cloned.id)),
            )?;
        }

        Ok(())
    }

    async fn on_custom_event(&mut self, event: Event) -> Result<()> {
        let conversation_id = self.init_conversation().await?;
        let chat = ChatRequest::new(event, conversation_id);
        self.on_chat(chat).await
    }

    async fn on_usage(&mut self) -> anyhow::Result<()> {
        self.spinner.start(Some("Loading Usage"))?;

        // Get usage from current conversation if available
        let conversation_usage = if let Some(conversation_id) = &self.state.conversation_id {
            self.api
                .conversation(conversation_id)
                .await
                .ok()
                .flatten()
                .and_then(|conv| conv.accumulated_usage())
        } else {
            None
        };

        let info = match conversation_usage {
            Some(usage) => Info::from(&usage),
            None => Info::new()
                .add_title("TOKEN USAGE")
                .add_value("No usage recorded for the current conversation"),
        };

        self.writeln(info)?;
        self.spinner.stop(None)?;
        Ok(())
    }

    /// Handle config command
    async fn handle_config_command(
        &mut self,
        command: crate::cli::ConfigCommand,
        porcelain: bool,
    ) -> Result<()> {
        match command {
            crate::cli::ConfigCommand::Set(args) => self.handle_config_set(args).await?,
            crate::cli::ConfigCommand::Get(args) => self.handle_config_get(args).await?,
            crate::cli::ConfigCommand::List => {
                self.on_show_config(porcelain).await?;
            }
            crate::cli::ConfigCommand::Path => {
                let path = ConfigReader::config_path();
                self.writeln(path.display().to_string())?;
            }
            crate::cli::ConfigCommand::Migrate => {
                crate::migrate::migrate_config()?;
            }
        }
        Ok(())
    }

    /// Handle config set command
    async fn handle_config_set(&mut self, args: crate::cli::ConfigSetArgs) -> Result<()> {
        use crate::cli::ConfigSetField;

        match args.field {
            ConfigSetField::Model { provider, model } => {
                let provider = self.api.get_provider(&provider).await?;
                self.activate_provider_with_model(provider, Some(model))
                    .await?;
            }
            ConfigSetField::Commit { provider, model } => {
                // Validate provider exists and model belongs to that specific
                // provider
                let validated_model = self.validate_model(model.as_str(), Some(&provider)).await?;
                let commit_config =
                    forge_domain::ModelConfig::new(provider.clone(), validated_model.clone());
                self.api
                    .update_config(vec![ConfigOperation::SetCommitConfig(Some(commit_config))])
                    .await?;
                self.writeln_title(
                    TitleFormat::action(validated_model.as_str())
                        .sub_title(format!("is now the commit model for provider '{provider}'")),
                )?;
            }
            ConfigSetField::Suggest { provider, model } => {
                // Validate provider exists and model belongs to that specific
                // provider
                let validated_model = self.validate_model(model.as_str(), Some(&provider)).await?;
                let suggest_config =
                    forge_domain::ModelConfig::new(provider.clone(), validated_model.clone());
                self.api
                    .update_config(vec![ConfigOperation::SetSuggestConfig(suggest_config)])
                    .await?;
                self.writeln_title(TitleFormat::action(validated_model.as_str()).sub_title(
                    format!("is now the suggest model for provider '{provider}'"),
                ))?;
            }
            ConfigSetField::ReasoningEffort { effort } => {
                self.api
                    .update_config(vec![ConfigOperation::SetReasoningEffort(effort.clone())])
                    .await?;
                self.writeln_title(
                    TitleFormat::action(effort.to_string())
                        .sub_title("is now the reasoning effort"),
                )?;
            }
        }

        Ok(())
    }

    /// Handle config get command
    async fn handle_config_get(&mut self, args: crate::cli::ConfigGetArgs) -> Result<()> {
        use crate::cli::ConfigGetField;

        match args.field {
            ConfigGetField::Model => {
                let model = self
                    .api
                    .get_session_config()
                    .await
                    .map(|c| c.model.as_str().to_string());
                match model {
                    Some(v) => self.writeln(v.to_string())?,
                    None => self.writeln("Model: Not set")?,
                }
            }
            ConfigGetField::Provider => {
                let provider = self
                    .api
                    .get_session_config()
                    .await
                    .map(|c| c.provider.to_string());
                match provider {
                    Some(v) => self.writeln(v.to_string())?,
                    None => self.writeln("Provider: Not set")?,
                }
            }
            ConfigGetField::Commit => {
                let commit_config = self.api.get_commit_config().await?;
                match commit_config {
                    Some(config) => {
                        self.writeln(config.provider.as_ref())?;
                        self.writeln(config.model.as_str().to_string())?;
                    }
                    None => self.writeln("Commit: Not set")?,
                }
            }
            ConfigGetField::Suggest => {
                let suggest_config = self.api.get_suggest_config().await?;
                match suggest_config {
                    Some(config) => {
                        self.writeln(config.provider.as_ref())?;
                        self.writeln(config.model.as_str().to_string())?;
                    }
                    None => self.writeln("Suggest: Not set")?,
                }
            }
            ConfigGetField::ReasoningEffort => {
                let effort = self.api.get_reasoning_effort().await?;
                match effort {
                    Some(e) => self.writeln(e.to_string())?,
                    None => self.writeln("ReasoningEffort: Not set")?,
                }
            }
        }

        Ok(())
    }

    /// Handle prompt command - returns model and conversation stats for shell
    /// integration
    async fn shell_rprompt(&mut self, shell: Shell) -> String {
        let cid = env_var("_WISSETTY_CONVERSATION_ID")
            .filter(|text| !text.trim().is_empty())
            .and_then(|str| ConversationId::from_str(str.as_str()).ok());

        let agent_id = env_var("_WISSETTY_ACTIVE_AGENT")
            .filter(|text| !text.trim().is_empty())
            .map(AgentId::new);

        // Make IO calls in parallel
        let (model_id, conversation, reasoning_effort) = tokio::join!(
            self.get_agent_model(agent_id.clone()),
            async {
                if let Some(cid) = cid {
                    self.api.conversation(&cid).await.ok().flatten()
                } else {
                    None
                }
            },
            async { self.api.get_reasoning_effort().await.ok().flatten() }
        );

        // Calculate total cost including related conversations
        let cost = if let Some(ref conv) = conversation {
            let related_conversations = self.fetch_related_conversations(conv).await;
            let all_conversations: Vec<_> = std::iter::once(conv)
                .chain(related_conversations.iter())
                .cloned()
                .collect();
            Conversation::total_cost(&all_conversations)
        } else {
            None
        };

        let use_nerd_font = nerd_font_enabled(|name| std::env::var(name).ok());

        // Read terminal width from COLUMNS (propagated by the shell plugin)
        // so the rprompt can pick a compact or full-length reasoning effort
        // label. Missing or unparseable values fall back to the full-length
        // form in the renderer.
        let terminal_width = std::env::var("COLUMNS")
            .ok()
            .and_then(|s| s.parse::<usize>().ok());

        let rprompt = ShellRPrompt::from_config(&self.config)
            .style(shell.spec().prompt_style)
            .agent(agent_id)
            .model(model_id)
            .token_count(conversation.and_then(|conversation| conversation.token_count()))
            .cost(cost)
            .reasoning_effort(reasoning_effort)
            .terminal_width(terminal_width)
            .use_nerd_font(use_nerd_font);

        rprompt.to_string()
    }

    /// Validates that a model exists, optionally scoped to a specific provider.
    /// When `provider` is `None`, models are fetched from the default provider.
    async fn validate_model(
        &self,
        model_str: &str,
        provider: Option<&forge_domain::ProviderId>,
    ) -> Result<ModelId> {
        let models = match provider {
            None => self.api.get_models().await?,
            Some(provider_id) => self.api.get_provider_models(provider_id).await?,
        };
        let model_id = ModelId::new(model_str);
        models
            .iter()
            .find(|m| m.id == model_id)
            .map(|_| model_id)
            .with_context(|| {
                let hints = models
                    .iter()
                    .take(10)
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let suggestion = if models.len() > 10 {
                    format!("{hints} (and {} more)", models.len() - 10)
                } else {
                    hints
                };
                format!("Model '{model_str}' not found. Available models: {suggestion}")
            })
    }

    /// Shows the last message from a conversation
    ///
    /// When `md` is true, the raw markdown content is printed without
    /// rendering. When `md` is false, the content is rendered through the
    /// markdown renderer.
    ///
    /// # Errors
    /// - If the conversation doesn't exist
    /// - If the conversation has no messages
    async fn on_show_last_message(&mut self, conversation: Conversation, md: bool) -> Result<()> {
        let context = conversation
            .context
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Conversation has no context"))?;

        // Find the last assistant message
        let message = context.messages.iter().rev().find_map(|msg| match &**msg {
            ContextMessage::Text(TextMessage { content, role: Role::Assistant, .. }) => {
                Some(content)
            }
            _ => None,
        });

        // Format and display the message using the message_display module
        if let Some(message) = message {
            if md {
                self.writeln(message)?;
            } else {
                self.writeln(self.markdown.render(message))?;
            }
        }

        Ok(())
    }

    /// Imports API keys from environment variables once and tells the user.
    /// Written to stderr because the shell plugin reads the commit message and
    /// lists from stdout.
    async fn handle_migrate_credentials(&mut self) -> Result<()> {
        // Perform the migration
        self.spinner.start(Some("Migrating credentials"))?;
        let result = self.api.migrate_env_credentials().await;
        self.spinner.stop(None)?;
        let result = result?;

        // Display results based on whether migration occurred
        if let Some(result) = result {
            let title = TitleFormat::warning(
                "Wissetty no longer reads API keys from environment variables.",
            )
            .sub_title(
                "Learn more: https://github.com/aigentist/wissetty/blob/main/docs/providers.md",
            );
            self.writeln_to_stderr(title.display().to_string())?;

            let count = result.migrated_providers.len();
            let message = if count == 1 {
                "Migrated 1 provider from environment variables".to_string()
            } else {
                format!("Migrated {count} providers from environment variables")
            };
            self.writeln_to_stderr(TitleFormat::info(message).display().to_string())?;
        }
        Ok(())
    }
}

/// Returns the tokens and the cost of all requests of a conversation, or
/// nothing when no usage is known.
///
/// # Arguments
///
/// * `conversation` - The conversation with the requests
fn token_stats(conversation: &Conversation) -> Info {
    let Some(usage) = conversation.accumulated_usage() else {
        return Info::new();
    };

    let info = Info::new()
        .add_title("TOKEN")
        .add_key_value("Prompt Tokens", usage.prompt_tokens.to_string())
        .add_key_value("Completion Tokens", usage.completion_tokens.to_string())
        .add_key_value("Total Tokens", usage.total_tokens.to_string());

    match usage.cost {
        Some(cost) => info.add_key_value("Cost", format!("${cost:.4}")),
        None => info,
    }
}

/// Returns the title of a conversation as one line of text, or nothing when it
/// has no title.
///
/// # Arguments
///
/// * `conversation` - The conversation with the title
fn title_line(conversation: &Conversation) -> Option<String> {
    let title = conversation
        .title
        .as_deref()?
        .replace(char::is_control, " ");
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_image_support_tells_unknown_from_unsupported() {
        use forge_domain::InputModality::{Image, Text};
        let fixture = [vec![Text, Image], vec![Text], vec![]];

        let actual = fixture.map(|modalities| {
            image_support(&forge_domain::Model::new("model").input_modalities(modalities))
        });

        let expected = ["[yes]", "[no]", "[empty]"];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_authorization_description_always_shows_the_address() {
        let fixture = "https://example.com/authorize?state=abc";

        let actual = [true, false].map(|opened| authorization_description(fixture, opened));

        let expected = [
            "Please visit: https://example.com/authorize?state=abc".to_string(),
            format!("{BROWSER_NOT_OPENED}\nPlease visit: https://example.com/authorize?state=abc"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_escape_control_characters_gives_one_plain_line() {
        let fixture = "a\u{1b}[2Jb\nc żółw";

        let actual = escape_control_characters(fixture);

        let expected = "a\\u{1b}[2Jb\\nc żółw";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_escape_text_for_terminal_keeps_lines_and_tabs() {
        let fixture = "a\tb\r\n\u{1b}[2Jc\rd\n\nend";

        let actual = escape_text_for_terminal(fixture);

        let expected = "a\tb\r\n\\u{1b}[2Jc\\rd\n\nend";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_title_line_is_one_line_of_text() {
        let fixture = [Some(" fix  the\nbug\u{1b} "), Some(" \n"), None];

        let actual = fixture
            .map(|title| title_line(&Conversation::generate().title(title.map(str::to_string))));

        let expected = [Some("fix  the bug".to_string()), None, None];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_token_stats_covers_all_requests() {
        let answer = |prompt, total| {
            MessageEntry::from(ContextMessage::assistant("Done", None, None, None)).usage(Usage {
                prompt_tokens: TokenCount::Actual(prompt),
                completion_tokens: TokenCount::Actual(100),
                total_tokens: TokenCount::Actual(total),
                cost: Some(0.01),
                ..Usage::default()
            })
        };
        let fixture = Conversation::generate().context(
            Context::default()
                .add_entry(answer(1000, 1100))
                .add_entry(answer(2000, 2100)),
        );

        let actual = Porcelain::from(&token_stats(&fixture))
            .into_long()
            .skip(1)
            .into_rows();

        let expected = [
            ["TOKEN", "prompt tokens", "3000"],
            ["TOKEN", "completion tokens", "200"],
            ["TOKEN", "total tokens", "3200"],
            ["TOKEN", "cost", "$0.0200"],
        ]
        .map(|row| row.map(|cell| Some(cell.to_string())).to_vec())
        .to_vec();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_conversation_times_have_dates() {
        let [created, turn, updated] = [1, 2, 3].map(|day| {
            chrono::NaiveDate::from_ymd_opt(2026, 12, day)
                .and_then(|date| date.and_hms_opt(20, 26, 46))
                .unwrap()
                .and_local_timezone(chrono::Local)
                .unwrap()
                .to_utc()
        });
        let mut fixture = Conversation::generate();
        fixture.metadata.created_at = created;
        fixture.metadata.updated_at = Some(updated);
        fixture.metrics.started_at = Some(turn);

        let actual = Porcelain::from(&conversation_times(&fixture))
            .into_long()
            .skip(1)
            .into_rows();

        let expected = [
            ["TIME", "created", "2026-12-01 20:26:46"],
            ["TIME", "last turn", "2026-12-02 20:26:46"],
            ["TIME", "updated", "2026-12-03 20:26:46"],
        ]
        .map(|row| row.map(|cell| Some(cell.to_string())).to_vec())
        .to_vec();
        assert_eq!(actual, expected);
    }

    // Note: Tests for confirm_delete_conversation are disabled because
    // ForgeSelect::confirm is not easily mockable in the current
    // architecture. The functionality is tested through integration tests
    // instead.

    use forge_domain::{
        CommandHookConfig, CommandHookStatus, Context, MessageEntry, Skill, TokenCount, Usage,
    };
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_filter_skills_custom_leaves_out_builtin_skills() {
        let builtin = Skill::new("create-skill", "prompt", "built in")
            .path("forge://skills/create-skill/SKILL.md")
            .builtin(true);
        let replaced = Skill::new("create-plan", "prompt", "from the disk")
            .path("/data/skills/create-plan/SKILL.md");
        let same_path_text =
            Skill::new("other", "prompt", "from the disk").path("forge://skills/other/SKILL.md");
        let fixture = vec![builtin, replaced.clone(), same_path_text.clone()];

        let actual = filter_skills(fixture, true);

        let expected = vec![replaced, same_path_text];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_hooks_info_groups_hooks_by_file_and_marks_their_status() {
        let config = CommandHookConfig::parse(
            r#"{"hooks": {
                "PreToolUse": [{"matcher": "shell", "hooks": [
                    {"type": "command", "command": "a\u001b[2J\nb", "timeout": 5},
                    {"type": "command", "command": "c"}
                ]}],
                "Stop": [{"hooks": [{"type": "command", "command": "d"}]}]
            }}"#,
        )
        .unwrap();
        let statuses = [
            CommandHookStatus::Active,
            CommandHookStatus::Rejected,
            CommandHookStatus::Unanswered,
        ];
        let fixture = vec![CommandHookFile {
            path: "/project/.wissetty/hooks.json".into(),
            hooks: config.hooks.into_iter().zip(statuses).collect(),
            warnings: vec![],
        }];

        let actual =
            strip_ansi_escapes::strip_str(hooks_info(&fixture, Path::new("/other")).to_string());

        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_filter_skills_lists_all_without_custom() {
        let fixture = vec![
            Skill::new("create-skill", "prompt", "built in").builtin(true),
            Skill::new("mine", "prompt", "from the disk"),
        ];

        let actual = filter_skills(fixture.clone(), false);

        assert_eq!(actual, fixture);
    }

    #[test]
    fn test_mcp_not_usable_tells_a_project_server_from_an_unknown_one() {
        let fixture = forge_domain::McpConfig {
            mcp_servers: std::collections::BTreeMap::from([(
                "Tracker".to_string().into(),
                forge_domain::McpServerConfig::new_http("https://example.com/mcp"),
            )]),
        };

        let actual = ["tracker", "nope"].map(|name| mcp_not_usable(name, &fixture));

        let expected = [
            "MCP server 'Tracker' is defined in the .mcp.json of this project, \
             which is not accepted, so it is not used."
                .to_string(),
            mcp_not_found("nope", &fixture),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_not_found_shows_configured_names() {
        let fixture: forge_domain::McpConfig = serde_json::from_str(
            r#"{"mcpServers":{"eurocash":{"url":"https://example.com/mcp"}}}"#,
        )
        .unwrap();

        let actual = mcp_not_found("EUROCASH", &fixture);

        let expected = "MCP server 'EUROCASH' not found. Configured servers: eurocash.";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_not_found_without_servers() {
        let fixture = forge_domain::McpConfig::default();

        let actual = mcp_not_found("nope", &fixture);

        let expected = "MCP server 'nope' not found. No servers are configured.";
        assert_eq!(actual, expected);
    }

    fn fixture_mcp_config() -> anyhow::Result<forge_domain::McpConfig> {
        Ok(serde_json::from_str(
            r#"{"mcpServers": {
                "my db": {"command": "npx", "args": ["db"], "env": {"TOKEN": "secret"}},
                "tracker": {
                    "url": "https://example.com/mcp",
                    "headers": {"Authorization": "secret"},
                    "disable": true
                }
            }}"#,
        )?)
    }

    #[test]
    fn test_mcp_server_rows_keep_names_and_hide_values() {
        let fixture = fixture_mcp_config().unwrap();

        let actual = mcp_server_rows(&fixture, false);

        let expected = vec![
            SelectRow::header("NAME     COMMAND OR URL"),
            SelectRow::new("my db", "my db    npx db TOKEN=***"),
            SelectRow::new("tracker", "tracker  https://example.com/mcp"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_server_rows_of_remote_servers() {
        let fixture = fixture_mcp_config().unwrap();

        let actual = mcp_server_rows(&fixture, true);

        let expected = vec![
            SelectRow::header("NAME     URL"),
            SelectRow::new("tracker", "tracker  https://example.com/mcp"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_server_rows_without_a_matching_server() {
        let mut fixture = fixture_mcp_config().unwrap();
        fixture
            .mcp_servers
            .retain(|name, _| name.as_str() == "my db");

        let actual = mcp_server_rows(&fixture, true);

        let expected = vec![];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_losses_on_screen_fit_the_terminal() {
        let fixture: Vec<_> = (1..=4).map(|number| format!("  ?? {number}")).collect();

        let actual = [24, 8].map(|height| losses_on_screen("Lost:", &fixture, height));

        let expected = [
            "Lost:\n  ?? 1\n  ?? 2\n  ?? 3\n  ?? 4",
            "Lost:\n  ?? 1\n  ?? 2\n  … and 2 more, answer no to see the full list",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_worktree_info_lists_all_and_marks_missing_directories() {
        let fixture = ActiveWorktree::new("/no/app-feat", "feat", "/no/app");
        let listed = [
            ListedWorktree::new("/no/app").branch("main"),
            ListedWorktree::new("/no/app-feat").branch("feat"),
            ListedWorktree::new("/"),
        ];

        let actual = worktree_info(Some(&fixture), &listed).to_string();
        let actual = console::strip_ansi_codes(&actual);

        let expected = [
            ("/no/app-feat (does not exist any more", 1),
            ("/no/app (main, directory is missing)", 1),
            ("/no/app-feat (feat, directory is missing)", 1),
            ("/ (no branch)", 1),
        ];
        let actual = expected.map(|(text, _)| (text, actual.matches(text).count()));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_toggle_rows_show_the_state() {
        let fixture = fixture_mcp_config().unwrap();

        let actual = mcp_toggle_rows(&fixture);

        let expected = [("my db", "[on]   my db"), ("tracker", "[off]  tracker")]
            .map(|(name, display)| SelectRow::new(name, display).search(display))
            .to_vec();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_server_info_hides_values() {
        let fixture = fixture_mcp_config().unwrap();

        let actual = fixture
            .mcp_servers
            .iter()
            .map(|(name, server)| {
                mcp_server_info(name, server, &Default::default(), None).to_string()
            })
            .collect::<String>();

        insta::assert_snapshot!(strip_ansi_escapes::strip_str(actual));
    }

    #[test]
    fn test_mcp_server_info_shows_one_status_for_an_inactive_server() {
        let fixture: forge_domain::McpServerConfig =
            serde_json::from_str(r#"{"command": "npx", "disable": true}"#).unwrap();

        let info = mcp_server_info(
            &"build".to_string().into(),
            &fixture,
            &Default::default(),
            Some("project file not accepted"),
        );
        let actual: Vec<String> = strip_ansi_escapes::strip_str(info.to_string())
            .lines()
            .filter(|line| line.contains("status"))
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();

        let expected = vec!["status inactive (project file not accepted)".to_string()];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_file_if_missing_creates_an_empty_mcp_config() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("new/.mcp.json");

        create_file_if_missing(&path, EMPTY_MCP_CONFIG).unwrap();

        let actual: forge_domain::McpConfig =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let expected = forge_domain::McpConfig::default();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_file_if_missing_keeps_an_existing_file() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join(".mcp.json");
        std::fs::write(&path, "mine").unwrap();

        create_file_if_missing(&path, EMPTY_MCP_CONFIG).unwrap();

        let actual = std::fs::read_to_string(path).unwrap();
        let expected = "mine";
        assert_eq!(actual, expected);
    }
}
