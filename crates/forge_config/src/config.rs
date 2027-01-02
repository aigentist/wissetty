use std::collections::HashMap;
use std::path::PathBuf;

use derive_setters::Setters;
use fake::Dummy;
use forge_domain::Experiment;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::reader::ConfigReader;
use crate::writer::ConfigWriter;
use crate::{
    AutoDumpFormat, Compact, Decimal, HttpConfig, ModelConfig, ReasoningConfig, RetryConfig, Update,
};

/// Wire protocol a provider uses for chat completions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Dummy)]
pub enum ProviderResponseType {
    OpenAI,
    OpenAIResponses,
    Anthropic,
    Bedrock,
    Google,
    OpenCode,
}

/// Category of a provider.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema, Dummy)]
#[serde(rename_all = "snake_case")]
pub enum ProviderTypeEntry {
    /// LLM provider for chat completions.
    #[default]
    Llm,
}

/// Authentication method supported by a provider.
///
/// Only the simple (non-OAuth) methods are available here; providers that
/// require OAuth device or authorization-code flows must be configured via the
/// file-based `provider.json` override instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Dummy)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAuthMethod {
    ApiKey,
    GoogleAdc,
}

/// A URL parameter variable for a provider, used to substitute template
/// variables in URL strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Dummy)]
#[serde(rename_all = "snake_case")]
pub struct ProviderUrlParam {
    /// The environment variable name used as the template variable key.
    pub name: String,
    /// Optional preset values for this parameter shown as suggestions in the
    /// UI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// Whether this parameter is optional. When `true`, the parameter may be
    /// left blank without causing an error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

/// Source of models for a provider: either a URL to fetch them from or a
/// static list defined inline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Dummy)]
#[serde(untagged)]
pub enum ModelListConfig {
    /// URL template used to fetch the model list dynamically.
    Url(String),
    /// A static list of models defined directly in the configuration.
    Hardcoded(Vec<forge_domain::Model>),
}

/// A single provider entry defined inline in `.wissetty.toml`.
///
/// Inline providers are merged with the built-in provider list. An entry with
/// the `id` of a built-in provider overrides it: an omitted `response_type` is
/// kept, but omitted `models`, `api_key_var` and `custom_headers` are not.
/// Entries with a new `id` are appended to the list.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Dummy)]
#[serde(rename_all = "snake_case")]
pub struct ProviderEntry {
    /// Unique provider identifier used in model paths (e.g. `"my_provider"`).
    pub id: String,
    /// Environment variable holding the API key for this provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_var: Option<String>,
    /// URL template for chat completions; may contain `{{VAR}}` placeholders
    /// that are substituted from the credential's url params.
    pub url: String,
    /// Model source: either a URL template for dynamic discovery or a static
    /// list of models defined inline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<ModelListConfig>,
    /// Wire protocol used by this provider. When omitted, an entry that
    /// overrides another one keeps its protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_type: Option<ProviderResponseType>,
    /// Environment variables whose values are substituted into `{{VAR}}`
    /// placeholders in the `url` and `models` templates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_param_vars: Vec<ProviderUrlParam>,
    /// Additional HTTP headers sent with every request to this provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_headers: Option<HashMap<String, String>>,
    /// Provider category; defaults to `llm` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_type: Option<ProviderTypeEntry>,
    /// Authentication methods supported by this provider; defaults to
    /// `["api_key"]` when omitted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_methods: Vec<ProviderAuthMethod>,
}

/// Top-level Wissetty configuration merged from all sources (defaults, file,
/// environment).
#[derive(Default, Debug, Setters, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Dummy)]
#[serde(rename_all = "snake_case")]
#[setters(strip_option)]
pub struct ForgeConfig {
    /// Retry settings applied at the system level to all IO operations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryConfig>,
    /// Maximum number of lines returned by a single file search operation.
    #[serde(default)]
    pub max_search_lines: usize,
    /// Maximum number of bytes returned by a single file search operation.
    #[serde(default)]
    pub max_search_result_bytes: usize,
    /// Maximum number of characters returned from a URL fetch.
    #[serde(default)]
    pub max_fetch_chars: usize,
    /// Maximum number of lines captured from the leading portion of shell
    /// command output.
    #[serde(default)]
    pub max_stdout_prefix_lines: usize,
    /// Maximum number of lines captured from the trailing portion of shell
    /// command output.
    #[serde(default)]
    pub max_stdout_suffix_lines: usize,
    /// Maximum number of characters per line in shell command output.
    #[serde(default)]
    pub max_stdout_line_chars: usize,
    /// Maximum number of characters per line when reading a file.
    #[serde(default)]
    pub max_line_chars: usize,
    /// Maximum number of lines read from a file in a single operation.
    #[serde(default)]
    pub max_read_lines: u64,
    /// Maximum number of files read in a single batch operation.
    #[serde(default)]
    pub max_file_read_batch_size: usize,
    /// HTTP client settings including proxy, TLS, and timeout configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpConfig>,
    /// Maximum file size in bytes permitted for read operations.
    #[serde(default)]
    pub max_file_size_bytes: u64,
    /// Maximum size in bytes of an image or PDF that is sent to the model. A
    /// larger PNG, JPEG or WebP is scaled down, other files are refused.
    #[serde(default)]
    pub max_image_size_bytes: u64,
    /// Maximum time in seconds a single tool call may run before being
    /// cancelled.
    #[serde(default)]
    pub tool_timeout_secs: u64,
    /// Whether to automatically open HTML dump files in the browser after
    /// creation.
    #[serde(default)]
    pub auto_open_dump: bool,
    /// File to which the body of every model request is appended; disabled when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_requests: Option<PathBuf>,
    /// Path to the conversation history file; defaults to the global history
    /// location when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_history_path: Option<PathBuf>,
    /// Maximum number of conversations shown in the conversation list.
    #[serde(default)]
    pub max_conversations: usize,
    /// Maximum number of file extensions included in the agent system prompt.
    #[serde(default)]
    pub max_extensions: usize,
    /// Format used when automatically creating a session dump after task
    /// completion; disabled when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_dump: Option<AutoDumpFormat>,
    /// Maximum number of files read concurrently during batch operations.
    #[serde(default)]
    pub max_parallel_file_reads: usize,
    /// Time-to-live in seconds for the cached model API list.
    #[serde(default)]
    pub model_cache_ttl_secs: u64,
    /// Default model and provider configuration used when not overridden by
    /// individual agents.    
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<ModelConfig>,
    /// Model and provider configuration used for commit message generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<ModelConfig>,
    /// Whether `wissetty commit` should override `GIT_COMMITTER_NAME` and
    /// `GIT_COMMITTER_EMAIL` with the Wissetty identity. Defaults to `true` via
    /// the embedded `.wissetty.toml` defaults.
    #[serde(default)]
    pub use_forge_committer: bool,
    /// Maximum number of recent commits included as context for commit message
    /// generation.
    #[serde(default)]
    pub max_commit_count: usize,
    /// Model and provider configuration used for shell command suggestion
    /// generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggest: Option<ModelConfig>,

    // --- Workflow fields ---
    /// Configuration for automatic Wissetty updates. Reserved for future use:
    /// updates are disabled in this build and these settings have no effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates: Option<Update>,

    /// Output randomness for all agents; lower values are deterministic, higher
    /// values are creative (0.0–2.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Decimal>,

    /// Nucleus sampling threshold for all agents; limits token selection to the
    /// top cumulative probability mass (0.0–1.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<Decimal>,

    /// Top-k vocabulary cutoff for all agents; restricts sampling to the k
    /// highest-probability tokens (1–1000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,

    /// Maximum tokens the model may generate per response for all agents
    /// (1–100,000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,

    /// Maximum tool failures per turn before the orchestrator forces
    /// completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_failure_per_turn: Option<usize>,

    /// Maximum number of requests that can be made in a single turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_requests_per_turn: Option<usize>,

    /// Context compaction settings applied to all agents; falls back to each
    /// agent's individual setting when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact: Option<Compact>,

    /// Whether restricted mode is active; when enabled, tool execution requires
    /// explicit permission grants.
    #[serde(default)]
    pub restricted: bool,

    /// Whether tool use is supported in the current environment; when false,
    /// all tool calls are disabled.
    #[serde(default)]
    pub tool_supported: bool,

    /// Reasoning configuration applied to all agents; controls effort level,
    /// token budget, and visibility of the model's thinking process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningConfig>,

    /// Additional provider definitions merged with the built-in provider list.
    ///
    /// Entries with an `id` matching a built-in provider override its fields;
    /// entries with a new `id` are appended and become available for model
    /// selection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderEntry>,

    /// Currency symbol displayed in the shell rprompt next to the session cost
    /// (e.g. `"$"`, `"€"`, `"₹"`). Defaults to `"$"`.
    #[serde(default)]
    pub currency_symbol: String,

    /// Conversion rate applied to costs before display in the shell rprompt.
    /// The raw USD cost is multiplied by this value, allowing costs to be shown
    /// in a local currency. Defaults to `1.0` (no conversion).
    #[serde(default)]
    pub currency_conversion_rate: Decimal,

    /// Enables the pending todos hook that checks for incomplete todo items
    /// when a task ends and reminds the LLM about them.
    #[serde(default)]
    pub verify_todos: bool,

    /// Turns off the command hooks from every `hooks.json`, both the user's and
    /// the project's. The files are not read then.
    #[serde(default)]
    pub disable_hooks: bool,

    /// Reserved for a future local fuzzy-matching fallback in the patch tool.
    /// Currently has no effect: when the search text is not found exactly, the
    /// patch fails and the file is left unchanged.
    #[serde(default)]
    pub fuzzy_search_fallback: bool,

    /// Whether the `task` tool offers the Sage research agent to the other
    /// agents. The Sage agent itself, the `:sage` command and agents with
    /// `sage` in their tools work with both values. Defaults to `false`.
    #[serde(default)]
    pub research_subagent: bool,

    /// Experimental: whether the main agent can start a fork with the `task`
    /// tool. A fork is a subagent that starts with a copy of the
    /// conversation. Defaults to `false`.
    #[serde(default)]
    pub fork_subagent: bool,

    /// Experimental: whether the main agent can ask the user a question during
    /// its work and continue with the answer. Defaults to `false`.
    #[serde(default)]
    pub ask_user: bool,

    /// Experimental: whether the user can send a message to the agent while it
    /// works, on Linux and macOS. Defaults to `false`.
    #[serde(default)]
    pub message_while_working: bool,

    /// Experimental: whether the user can also write while a shell command of
    /// the main agent runs. The command then has no terminal. Needs
    /// `message_while_working`. Defaults to `false`.
    #[serde(default)]
    pub message_during_command: bool,

    /// Experimental: whether the main agent can create a git worktree next to
    /// the repository and work there when it is asked to. Defaults to `false`.
    #[serde(default)]
    pub agent_worktree: bool,

    /// Experimental: whether images of the conversation are shown in the
    /// terminal, if it is Kitty or Ghostty. Defaults to `false`.
    #[serde(default)]
    pub inline_images: bool,

    /// Whether the terminal notifies you when a longer turn ends and when a
    /// question waits for your answer. Defaults to `true`.
    #[serde(default)]
    pub notifications: bool,

    /// Experimental: whether each subagent has a row below the status line and
    /// a live view, instead of writing to the main output. Commands of
    /// subagents then run without a terminal. Defaults to `false`.
    #[serde(default)]
    pub agent_view: bool,

    /// Experimental: whether `wissetty acp` runs the agent for an editor over
    /// the Agent Client Protocol. Defaults to `false`.
    #[serde(default)]
    pub acp: bool,

    /// Experimental: whether each call of a tool or an agent has a header with
    /// its output indented below, calls of subagents are indented, failed calls
    /// are marked and reasoning has a header. Defaults to `false`.
    #[serde(default)]
    pub tool_layout: bool,

    /// Experimental: whether Alt+V attaches the image of the clipboard to the
    /// message, in the interactive mode and in the shells. Defaults to `false`.
    #[serde(default)]
    pub paste_image: bool,

    /// Experimental: whether a prompt with `:.` in the shell opens a line for
    /// the next prompt below the answer, until ESC ends it. Defaults to
    /// `false`.
    #[serde(default)]
    pub follow_up: bool,

    /// Experimental: whether a manual compaction also asks the model of the
    /// agent for notes about decisions, findings and the next step, which the
    /// summary then contains. Defaults to `false`.
    #[serde(default)]
    pub model_summary: bool,

    /// Experimental: whether an agent can have a directory with its own skills
    /// and limits for the skills it uses and the agents it calls. Agents then
    /// also continue only their own sessions and are nested at most 3 levels
    /// deep. Defaults to `false`.
    #[serde(default)]
    pub agent_environments: bool,

    /// Whether the wissetty agent has the `task` tool to delegate work to
    /// other agents. It never has the `sage` tool, with either value.
    #[serde(default)]
    pub subagents: bool,

    /// When `true`, all system messages in the conversation are merged into a
    /// single leading system message before the request is sent. Enable this
    /// for providers that reject requests containing system messages after
    /// user or assistant turns (e.g. vLLM, NVIDIA NIM).
    #[serde(default)]
    pub merge_system_messages: bool,
}

impl ForgeConfig {
    /// Reads and merges configuration from all sources, returning the resolved
    /// [`ForgeConfig`].
    ///
    /// # Errors
    ///
    /// Returns an error if the config path cannot be resolved, the file cannot
    /// be read, or deserialization fails.
    pub fn read() -> crate::Result<ForgeConfig> {
        ConfigReader::default()
            .read_legacy()
            .read_defaults()
            .read_global()
            .read_env()
            .read_choice()
            .build()
    }

    /// Returns whether an experiment is on.
    ///
    /// # Arguments
    /// * `experiment` - The experiment to look up
    pub fn is_experiment_on(&self, experiment: Experiment) -> bool {
        match experiment {
            Experiment::ForkSubagent => self.fork_subagent,
            Experiment::AskUser => self.ask_user,
            Experiment::MessageWhileWorking => self.message_while_working,
            Experiment::MessageDuringCommand => self.message_during_command,
            Experiment::AgentWorktree => self.agent_worktree,
            Experiment::InlineImages => self.inline_images,
            Experiment::AgentView => self.agent_view,
            Experiment::Acp => self.acp,
            Experiment::ToolLayout => self.tool_layout,
            Experiment::PasteImage => self.paste_image,
            Experiment::FollowUp => self.follow_up,
            Experiment::ModelSummary => self.model_summary,
            Experiment::AgentEnvironments => self.agent_environments,
        }
    }

    /// Turns an experiment on or off, without saving the configuration.
    ///
    /// # Arguments
    /// * `experiment` - The experiment to change
    /// * `on` - The new state
    pub fn set_experiment(&mut self, experiment: Experiment, on: bool) {
        match experiment {
            Experiment::ForkSubagent => self.fork_subagent = on,
            Experiment::AskUser => self.ask_user = on,
            Experiment::MessageWhileWorking => self.message_while_working = on,
            Experiment::MessageDuringCommand => self.message_during_command = on,
            Experiment::AgentWorktree => self.agent_worktree = on,
            Experiment::InlineImages => self.inline_images = on,
            Experiment::AgentView => self.agent_view = on,
            Experiment::Acp => self.acp = on,
            Experiment::ToolLayout => self.tool_layout = on,
            Experiment::PasteImage => self.paste_image = on,
            Experiment::FollowUp => self.follow_up = on,
            Experiment::ModelSummary => self.model_summary = on,
            Experiment::AgentEnvironments => self.agent_environments = on,
        }
    }

    /// Writes the configuration to the user config file.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration cannot be serialized or written to
    /// disk.
    pub fn write(&self) -> crate::Result<()> {
        let path = ConfigReader::config_path();
        ConfigWriter::new(self.clone()).write(&path)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use strum::IntoEnumIterator;

    use super::*;
    use crate::UpdateFrequency;
    use crate::reader::ConfigReader;

    #[test]
    fn test_f32_temperature_round_trip() {
        let fixture = ForgeConfig { temperature: Some(Decimal(0.1)), ..Default::default() };

        let toml = toml_edit::ser::to_string_pretty(&fixture).unwrap();

        assert!(
            toml.contains("temperature = 0.1\n"),
            "expected `temperature = 0.1` in TOML output, got:\n{toml}"
        );
    }

    #[test]
    fn test_f32_top_p_round_trip() {
        let fixture = ForgeConfig { top_p: Some(Decimal(0.9)), ..Default::default() };

        let toml = toml_edit::ser::to_string_pretty(&fixture).unwrap();

        assert!(
            toml.contains("top_p = 0.9\n"),
            "expected `top_p = 0.9` in TOML output, got:\n{toml}"
        );
    }

    #[test]
    fn test_f32_temperature_deserialize_round_trip() {
        let fixture = ForgeConfig { temperature: Some(Decimal(0.1)), ..Default::default() };

        let toml = toml_edit::ser::to_string_pretty(&fixture).unwrap();

        let actual = ConfigReader::default().read_toml(&toml).build().unwrap();

        assert_eq!(actual.temperature, fixture.temperature);
    }

    #[test]
    fn test_provider_static_model_list_deserialization() {
        let fixture = r#"
[[providers]]
id = "ollama"
url = "http://127.0.0.1:8000/v1/chat/completions"
response_type = "OpenAI"
auth_methods = ["api_key"]

[[providers.models]]
id = "Qwen3.6-35B-A3b-q3-mlx"
name = "Qwen3.5-35B"
description = "Qwen local reasoning model with advanced problem-solving capabilities"
context_length = 262144
tools_supported = true
supports_parallel_tool_calls = true
supports_reasoning = true
input_modalities = ["text"]

[[providers.models]]
id = "llama3.2-3b"
name = "Llama 3.2 3B"
description = "Meta Llama 3.2 3B lightweight local model"
context_length = 131072
tools_supported = true
supports_parallel_tool_calls = false
supports_reasoning = false
input_modalities = ["text"]
"#;

        let actual = ConfigReader::default().read_toml(fixture).build().unwrap();

        let expected = vec![ProviderEntry {
            id: "ollama".to_string(),
            url: "http://127.0.0.1:8000/v1/chat/completions".to_string(),
            response_type: Some(ProviderResponseType::OpenAI),
            auth_methods: vec![ProviderAuthMethod::ApiKey],
            models: Some(ModelListConfig::Hardcoded(vec![
                forge_domain::Model::new("Qwen3.6-35B-A3b-q3-mlx")
                    .name("Qwen3.5-35B".to_string())
                    .description(
                        "Qwen local reasoning model with advanced problem-solving capabilities"
                            .to_string(),
                    )
                    .context_length(262144)
                    .tools_supported(true)
                    .supports_parallel_tool_calls(true)
                    .supports_reasoning(true)
                    .input_modalities(vec![forge_domain::InputModality::Text]),
                forge_domain::Model::new("llama3.2-3b")
                    .name("Llama 3.2 3B".to_string())
                    .description("Meta Llama 3.2 3B lightweight local model".to_string())
                    .context_length(131072)
                    .tools_supported(true)
                    .supports_parallel_tool_calls(false)
                    .supports_reasoning(false)
                    .input_modalities(vec![forge_domain::InputModality::Text]),
            ])),
            ..Default::default()
        }];

        assert_eq!(actual.providers, expected);
    }

    #[test]
    fn test_provider_url_model_list_deserialization() {
        let fixture = r#"
[[providers]]
id = "my_provider"
url = "http://example.com/v1/chat/completions"
models = "http://example.com/v1/models"
"#;

        let actual = ConfigReader::default().read_toml(fixture).build().unwrap();

        let expected = vec![ProviderEntry {
            id: "my_provider".to_string(),
            url: "http://example.com/v1/chat/completions".to_string(),
            models: Some(ModelListConfig::Url(
                "http://example.com/v1/models".to_string(),
            )),
            ..Default::default()
        }];

        assert_eq!(actual.providers, expected);
    }

    #[test]
    fn test_updates_are_disabled_by_default() {
        let actual = ConfigReader::default().read_defaults().build().unwrap();

        let expected = Some(
            Update::default()
                .frequency(UpdateFrequency::Never)
                .auto_update(false),
        );
        assert_eq!(actual.updates, expected);
    }

    #[test]
    fn test_experiment_reads_and_changes_the_field_of_its_setting() {
        let fixture = ConfigReader::default().read_defaults().build().unwrap();

        for experiment in Experiment::iter() {
            let mut actual = fixture.clone();
            actual.set_experiment(experiment, true);

            let expected = ConfigReader::default()
                .read_defaults()
                .read_toml(&format!("{} = true", experiment.setting()))
                .build()
                .unwrap();
            assert_eq!(actual, expected);
            assert_eq!(
                [&fixture, &actual].map(|config| config.is_experiment_on(experiment)),
                [false, true]
            );
        }
    }

    #[test]
    fn test_removed_options_in_existing_config_are_ignored() {
        let toml = "auto_install_vscode_extension = true\n";

        let actual = ConfigReader::default()
            .read_defaults()
            .read_toml(toml)
            .build()
            .unwrap();

        let expected = ConfigReader::default().read_defaults().build().unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_removed_compact_options_keep_the_other_values() {
        let toml = r#"
[compact]
max_tokens = 2000
model = "some-model"
retention_window = 9
token_threshold = 50000
"#;

        let actual = ConfigReader::default()
            .read_defaults()
            .read_toml(toml)
            .build()
            .unwrap();

        let defaults = ConfigReader::default().read_defaults().build().unwrap();
        let compact = defaults
            .compact
            .clone()
            .unwrap()
            .retention_window(9_usize)
            .token_threshold(50000_usize);
        let expected = defaults.compact(compact);
        assert_eq!(actual, expected);
    }
}
