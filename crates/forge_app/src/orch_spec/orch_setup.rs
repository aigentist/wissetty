use std::collections::HashMap;
use std::path::PathBuf;

use chrono::{DateTime, Local};
use derive_setters::Setters;
use forge_config::ForgeConfig;
use forge_domain::{
    ActiveWorktree, Agent, AgentId, Attachment, ChatCompletionMessage, ChatResponse,
    CommandHookEvent, CommandHookOutcome, Context, Conversation, Environment, Event, File,
    MessageEntry, Metrics, Model, ModelId, ProviderId, Role, Template, ToolCallFull,
    ToolDefinition, ToolResult,
};

use crate::ShellOutput;
use crate::orch_spec::orch_runner::Runner;

// User prompt
const USER_PROMPT: &str = r#"
  <{{event.name}}>{{event.value}}</{{event.name}}>
  <system_date>{{current_date}}</system_date>
"#;

/// When the user sends a message during the turn
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MessageMoment {
    /// While the model answers
    Answer,
    /// While the last prepared tool runs
    ToolCall,
    /// While the stop hooks run
    StopHook,
}

#[derive(Setters)]
#[setters(into)]
pub struct TestContext {
    pub mock_tool_call_responses: Vec<(ToolCallFull, ToolResult)>,
    pub mock_assistant_responses: Vec<ChatCompletionMessage>,
    pub mock_shell_outputs: Vec<ShellOutput>,
    /// Worktree that every tool call stores in the metrics
    pub mock_worktree: Option<ActiveWorktree>,
    /// Results of the stop hooks, in order. Without one the turn ends.
    pub mock_stop_hooks: Vec<CommandHookOutcome>,
    /// Messages of the user during the turn, each sent at the first moment of
    /// its kind
    pub mock_messages: Vec<(MessageMoment, &'static str)>,
    /// Results of the prompt hooks for these messages, in order
    pub mock_prompt_hooks: Vec<CommandHookOutcome>,
    pub is_subagent: bool,
    pub templates: HashMap<String, String>,
    pub files: Vec<File>,
    pub env: Environment,
    pub current_time: DateTime<Local>,
    pub title: Option<String>,
    pub model: ModelId,
    pub models: Vec<Model>,
    pub attachments: Vec<Attachment>,

    /// Context of the conversation before this turn
    pub initial_context: Option<Context>,

    // Initial metrics to apply to the conversation
    pub initial_metrics: Option<Metrics>,

    // Final output of the test is store in the context
    pub output: TestOutput,
    pub agent: Agent,
    pub tools: Vec<ToolDefinition>,
    /// ForgeConfig used to populate TemplateConfig for
    /// system prompt rendering in tests.
    pub config: ForgeConfig,
}

impl Default for TestContext {
    fn default() -> Self {
        Self {
            model: ModelId::new("openai/gpt-1"),
            models: Default::default(),
            output: TestOutput::default(),
            current_time: Local::now(),
            mock_assistant_responses: Default::default(),
            mock_tool_call_responses: Default::default(),
            mock_shell_outputs: Default::default(),
            mock_worktree: None,
            mock_stop_hooks: Default::default(),
            mock_messages: Default::default(),
            mock_prompt_hooks: Default::default(),
            is_subagent: false,
            templates: Default::default(),
            files: Default::default(),
            attachments: Default::default(),
            initial_context: None,
            initial_metrics: None,
            env: Environment {
                os: "MacOS".to_string(),
                cwd: PathBuf::from("/Users/user"),
                home: Some(PathBuf::from("/Users/user")),
                shell: "bash".to_string(),
                base_path: PathBuf::from("/Users/user/projects"),
            },
            config: ForgeConfig::default()
                .tool_supported(true)
                .max_extensions(15),
            title: Some("test-conversation".into()),
            agent: Agent::new(
                AgentId::new("wissetty"),
                ProviderId::ANTHROPIC,
                ModelId::new("claude-3-5-sonnet-20241022"),
            )
            .system_prompt(Template::new("You are Forge"))
            .user_prompt(Template::new(USER_PROMPT))
            .tools(vec![("fs_read").into(), ("fs_write").into()]),
            tools: vec![
                ToolDefinition::new("fs_read"),
                ToolDefinition::new("fs_write"),
            ],
        }
    }
}

impl TestContext {
    pub async fn run(&mut self, event: impl AsRef<str>) -> anyhow::Result<()> {
        self.run_event(Event::new(event.as_ref())).await
    }

    pub async fn run_event(&mut self, event: impl Into<Event>) -> anyhow::Result<()> {
        Runner::run(self, event.into()).await
    }
}

// The final output produced after running the orchestrator to completion
#[derive(Default, Debug)]
pub struct TestOutput {
    pub conversation_history: Vec<Conversation>,
    pub chat_responses: Vec<anyhow::Result<ChatResponse>>,
    pub requests: Vec<Context>,
    pub stop_hook_events: Vec<CommandHookEvent>,
    /// Whether each tool call was allowed to ask the user
    pub allowed_questions: Vec<bool>,
    /// Whether the agent could change its worktree, for each tool call
    pub allowed_worktrees: Vec<bool>,
    /// Messages of the user that the model did not get
    pub undelivered_messages: Vec<String>,
}

impl TestOutput {
    pub fn system_messages(&self) -> Option<Vec<&str>> {
        self.conversation_history
            .last()
            .and_then(|c| c.context.as_ref())
            .and_then(|c| {
                c.messages
                    .iter()
                    .filter(|c| c.has_role(Role::System))
                    .map(|m| m.content())
                    .collect()
            })
    }

    pub fn context_messages(&self) -> Vec<MessageEntry> {
        self.conversation_history
            .last()
            .and_then(|c| c.context.as_ref())
            .map(|c| c.messages.clone())
            .clone()
            .unwrap_or_default()
    }

    pub fn tools(&self) -> Vec<ToolDefinition> {
        self.conversation_history
            .last()
            .and_then(|c| c.context.as_ref())
            .map(|c| c.tools.clone())
            .clone()
            .unwrap_or_default()
    }
}
