use std::sync::Arc;

use forge_config::ForgeConfig;
use forge_domain::{
    Agent, ChatCompletionMessage, CommandHookInput, CommandHookOutcome, Compact, Context,
    Conversation, Effort, MaxTokens, MessageEntry, ModelId, ProviderId, ReasoningConfig,
    ResultStream, Temperature, ToolCallContext, ToolCallFull, ToolResult, TopK, TopP,
};
use merge::Merge;

use crate::services::AppConfigService;
use crate::tool_registry::ToolRegistry;
use crate::user_prompt::add_message;
use crate::{CommandHookService, ConversationService, EnvironmentInfra, ProviderService, Services};

/// Agent service trait that provides core chat and tool call functionality.
/// This trait abstracts the essential operations needed by the Orchestrator.
#[async_trait::async_trait]
pub trait AgentService: Send + Sync + 'static {
    /// Execute a chat completion request
    async fn chat_agent(
        &self,
        id: &ModelId,
        context: Context,
        provider_id: Option<ProviderId>,
    ) -> ResultStream<ChatCompletionMessage, anyhow::Error>;

    /// Execute a tool call
    async fn call(
        &self,
        agent: &Agent,
        context: &ToolCallContext,
        call: ToolCallFull,
    ) -> ToolResult;

    /// Synchronize the on-going conversation
    async fn update(&self, conversation: Conversation) -> anyhow::Result<()>;

    /// Saves the on-going conversation after a compaction together with the
    /// messages that the summary replaced
    ///
    /// # Arguments
    ///
    /// * `conversation` - The compacted conversation
    /// * `replaced` - The messages that are no longer part of its context
    ///
    /// # Errors
    ///
    /// Fails when the conversation can't be saved
    async fn save_compacted(
        &self,
        conversation: Conversation,
        replaced: Vec<MessageEntry>,
    ) -> anyhow::Result<()>;

    /// Adds a message that the user wrote during the turn to the conversation,
    /// with the text of the prompt hooks and the attachments. Returns the
    /// conversation, which is not saved yet, and messages about hooks that
    /// failed.
    ///
    /// # Arguments
    ///
    /// * `agent` - Agent that gets the message
    /// * `conversation` - The conversation of the turn
    /// * `text` - The message
    ///
    /// # Errors
    ///
    /// Fails with [`crate::Error::PromptBlocked`] when a hook blocks the
    /// message, and with another error when it can't be prepared.
    async fn add_message(
        &self,
        agent: &Agent,
        conversation: Conversation,
        text: String,
    ) -> anyhow::Result<(Conversation, Vec<String>)>;

    /// Runs the command hooks for the end of a turn
    async fn run_stop_hooks(&self, input: CommandHookInput) -> CommandHookOutcome;
}

/// Blanket implementation of AgentService for any type that implements Services
#[async_trait::async_trait]
impl<T: Services + EnvironmentInfra<Config = forge_config::ForgeConfig>> AgentService for T {
    async fn chat_agent(
        &self,
        id: &ModelId,
        context: Context,
        provider_id: Option<ProviderId>,
    ) -> ResultStream<ChatCompletionMessage, anyhow::Error> {
        let provider_id = if let Some(provider_id) = provider_id {
            provider_id
        } else {
            self.get_session_config()
                .await
                .map(|c| c.provider)
                .ok_or_else(|| forge_domain::Error::NoDefaultSession)?
        };
        let provider = self.get_provider(provider_id).await?;

        self.chat(id, context, provider).await
    }

    async fn call(
        &self,
        agent: &Agent,
        context: &ToolCallContext,
        call: ToolCallFull,
    ) -> ToolResult {
        let registry = ToolRegistry::new(Arc::new(self.clone()));
        registry.call(agent, context, call).await
    }

    async fn update(&self, conversation: Conversation) -> anyhow::Result<()> {
        self.upsert_conversation(conversation).await
    }

    async fn save_compacted(
        &self,
        conversation: Conversation,
        replaced: Vec<MessageEntry>,
    ) -> anyhow::Result<()> {
        self.save_compacted_conversation(conversation, replaced)
            .await
    }

    async fn add_message(
        &self,
        agent: &Agent,
        conversation: Conversation,
        text: String,
    ) -> anyhow::Result<(Conversation, Vec<String>)> {
        add_message(Arc::new(self.clone()), agent, conversation, text).await
    }

    async fn run_stop_hooks(&self, input: CommandHookInput) -> CommandHookOutcome {
        self.run_command_hooks(input).await
    }
}

/// Extension trait for applying workflow-level configuration overrides to an
/// [`Agent`].
///
/// This lives in the application layer because the configuration is built
/// from [`ForgeConfig`] and applied to domain agents at runtime.
pub trait AgentExt {
    /// Applies workflow-level configuration overrides to this agent.
    ///
    /// The agent's own values take priority. A value from `config` is only
    /// applied when the agent has no value set.
    ///
    /// # Arguments
    /// * `config` - The top-level Forge configuration.
    fn apply_config(self, config: &ForgeConfig) -> Agent;
}

impl AgentExt for Agent {
    fn apply_config(self, config: &ForgeConfig) -> Agent {
        let mut agent = self;

        agent.temperature = agent.temperature.or_else(|| {
            config
                .temperature
                .and_then(|d| Temperature::new(d.0 as f32).ok())
        });
        agent.top_p = agent
            .top_p
            .or_else(|| config.top_p.and_then(|d| TopP::new(d.0 as f32).ok()));
        agent.top_k = agent
            .top_k
            .or_else(|| config.top_k.and_then(|k| TopK::new(k).ok()));
        agent.max_tokens = agent
            .max_tokens
            .or_else(|| config.max_tokens.and_then(|m| MaxTokens::new(m).ok()));

        if agent.max_tool_failure_per_turn.is_none()
            && let Some(max_tool_failure_per_turn) = config.max_tool_failure_per_turn
        {
            agent.max_tool_failure_per_turn = Some(max_tool_failure_per_turn);
        }

        agent.tool_supported = agent.tool_supported.or(Some(config.tool_supported));

        if agent.max_requests_per_turn.is_none()
            && let Some(max_requests_per_turn) = config.max_requests_per_turn
        {
            agent.max_requests_per_turn = Some(max_requests_per_turn);
        }

        // Apply workflow compact configuration to agents
        if let Some(ref workflow_compact) = config.compact {
            // Convert forge_config::Compact to forge_domain::Compact, then
            // merge. Agent settings take priority over workflow
            // settings.
            let mut merged_compact = Compact {
                retention_window: Some(workflow_compact.retention_window),
                eviction_window: Some(workflow_compact.eviction_window.value()),
                token_threshold: workflow_compact.token_threshold,
                token_threshold_percentage: workflow_compact
                    .token_threshold_percentage
                    .map(|percentage| percentage.value()),
                turn_threshold: workflow_compact.turn_threshold,
                message_threshold: workflow_compact.message_threshold,
                on_turn_end: workflow_compact.on_turn_end,
            };
            merged_compact.merge(agent.compact.clone());
            agent.compact = merged_compact;
        }

        // Apply workflow reasoning configuration to agents.
        // Agent-level fields take priority; config fills in any unset fields.
        if let Some(ref config_reasoning) = config.reasoning {
            use forge_config::Effort as ConfigEffort;
            let config_as_domain = ReasoningConfig {
                effort: config_reasoning.effort.as_ref().map(|e| match e {
                    ConfigEffort::None => Effort::None,
                    ConfigEffort::Minimal => Effort::Minimal,
                    ConfigEffort::Low => Effort::Low,
                    ConfigEffort::Medium => Effort::Medium,
                    ConfigEffort::High => Effort::High,
                    ConfigEffort::XHigh => Effort::XHigh,
                    ConfigEffort::Max => Effort::Max,
                }),
                max_tokens: config_reasoning.max_tokens,
                exclude: config_reasoning.exclude,
                enabled: config_reasoning.enabled,
            };
            // Start from the agent's own settings and fill unset fields from
            // config.
            let mut merged = agent.reasoning.clone().unwrap_or_default();
            merged.merge(config_as_domain);
            agent.reasoning = Some(merged);
        }

        agent
    }
}

#[cfg(test)]
mod tests {
    use forge_config::{Effort as ConfigEffort, ReasoningConfig as ConfigReasoningConfig};
    use forge_domain::{AgentId, Effort, ModelId, ProviderId, ReasoningConfig};
    use pretty_assertions::assert_eq;

    use super::*;

    fn fixture_agent() -> Agent {
        Agent::new(
            AgentId::new("test"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
    }

    /// When the agent has no reasoning config, the config's reasoning is
    /// applied in full.
    #[test]
    fn test_reasoning_applied_from_config_when_agent_has_none() {
        let config = ForgeConfig::default().reasoning(
            ConfigReasoningConfig::default()
                .enabled(true)
                .effort(ConfigEffort::Medium),
        );

        let actual = fixture_agent().apply_config(&config).reasoning;

        let expected = Some(
            ReasoningConfig::default()
                .enabled(true)
                .effort(Effort::Medium),
        );

        assert_eq!(actual, expected);
    }

    /// When the agent already has reasoning fields set, those fields take
    /// priority; config only fills in fields the agent left unset.
    #[test]
    fn test_reasoning_agent_fields_take_priority_over_config() {
        let config = ForgeConfig::default().reasoning(
            ConfigReasoningConfig::default()
                .enabled(true)
                .effort(ConfigEffort::Low)
                .max_tokens(1024_usize),
        );

        // Agent overrides effort but leaves enabled and max_tokens unset.
        let agent = fixture_agent().reasoning(ReasoningConfig::default().effort(Effort::High));

        let actual = agent.apply_config(&config).reasoning;

        let expected = Some(
            ReasoningConfig::default()
                .effort(Effort::High) // agent's value wins
                .enabled(true) // filled in from config
                .max_tokens(1024_usize), // filled in from config
        );

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_agent_enabled_overrides_config_disabled() {
        let config = ForgeConfig::default().reasoning(
            ConfigReasoningConfig::default()
                .enabled(false)
                .effort(ConfigEffort::None),
        );

        let agent = fixture_agent().reasoning(
            ReasoningConfig::default()
                .enabled(true)
                .effort(Effort::High),
        );

        let actual = agent.apply_config(&config).reasoning;

        let expected = Some(
            ReasoningConfig::default()
                .enabled(true)
                .effort(Effort::High),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_config_disables_reasoning_when_agent_leaves_it_unset() {
        let fixture = ForgeConfig::default().reasoning(
            ConfigReasoningConfig::default()
                .enabled(false)
                .effort(ConfigEffort::Medium),
        );

        let actual = fixture_agent().apply_config(&fixture).reasoning;

        let expected = Some(
            ReasoningConfig::default()
                .enabled(false)
                .effort(Effort::Medium),
        );
        assert_eq!(actual, expected);
    }

    fn fixture_model_config() -> ForgeConfig {
        ForgeConfig::default()
            .temperature(forge_config::Decimal(0.5))
            .top_p(forge_config::Decimal(0.25))
            .top_k(30_u32)
            .max_tokens(20480_u32)
            .tool_supported(true)
    }

    fn fixture_agent_with_model_settings() -> Agent {
        fixture_agent()
            .temperature(Temperature::new(0.0).unwrap())
            .top_p(TopP::new(0.75).unwrap())
            .top_k(TopK::new(5).unwrap())
            .max_tokens(MaxTokens::new(1000).unwrap())
            .tool_supported(false)
    }

    #[test]
    fn test_model_settings_of_agent_override_config() {
        let fixture = fixture_agent_with_model_settings();

        let actual = fixture.clone().apply_config(&fixture_model_config());

        let expected = fixture;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_model_settings_filled_from_config() {
        let fixture = fixture_agent();

        let actual = fixture.apply_config(&fixture_model_config());

        let expected = fixture_agent()
            .temperature(Temperature::new(0.5).unwrap())
            .top_p(TopP::new(0.25).unwrap())
            .top_k(TopK::new(30).unwrap())
            .max_tokens(MaxTokens::new(20480).unwrap())
            .tool_supported(true);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_model_settings_of_agent_kept_without_config() {
        let fixture = fixture_agent_with_model_settings();

        let actual = fixture.clone().apply_config(&ForgeConfig::default());

        let expected = fixture;
        assert_eq!(actual, expected);
    }

    /// Configuration that sets both windows and all limits used below
    fn fixture_compact_config() -> ForgeConfig {
        ForgeConfig::default().compact(
            forge_config::Compact::default()
                .retention_window(10_usize)
                .eviction_window(forge_config::Percentage::new(0.3).unwrap())
                .token_threshold(80000_usize)
                .token_threshold_percentage(0.65_f64)
                .turn_threshold(20_usize),
        )
    }

    /// The domain settings that match `fixture_compact_config`
    fn fixture_configured_compact() -> Compact {
        Compact::new()
            .retention_window(10_usize)
            .eviction_window(0.3)
            .token_threshold(80000_usize)
            .token_threshold_percentage(0.65)
            .turn_threshold(20_usize)
    }

    #[test]
    fn test_compact_uses_config_when_agent_has_no_settings() {
        let fixture = fixture_agent();

        let actual = fixture.apply_config(&fixture_compact_config()).compact;

        let expected = fixture_configured_compact();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_compact_agent_overrides_only_the_values_it_sets() {
        let fixture = fixture_agent().compact(
            Compact::new()
                .retention_window(5_usize)
                .token_threshold_percentage(0.25),
        );

        let actual = fixture.apply_config(&fixture_compact_config()).compact;

        let expected = fixture_configured_compact()
            .retention_window(5_usize)
            .token_threshold_percentage(0.25);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_compact_agent_zero_overrides_config() {
        let fixture = fixture_agent().compact(
            Compact::new()
                .retention_window(0_usize)
                .eviction_window(0.0),
        );

        let actual = fixture.apply_config(&fixture_compact_config()).compact;

        let expected = fixture_configured_compact()
            .retention_window(0_usize)
            .eviction_window(0.0);
        assert_eq!(actual, expected);
    }
}
