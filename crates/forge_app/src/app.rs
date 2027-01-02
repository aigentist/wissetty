use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use chrono::Local;
use forge_config::ForgeConfig;
use forge_domain::*;
use forge_stream::MpscStream;
use url::Url;

use crate::apply_tunable_parameters::ApplyTunableParameters;
use crate::changed_files::ChangedFiles;
use crate::command_hooks::{hook_warnings, submit_prompt};
use crate::compact::{Compaction, Compactor};
use crate::dto::ToolsOverview;
use crate::hooks::{
    CompactionHandler, DoomLoopDetector, PendingTodosHandler, TitleGenerationHandler,
    TracingHandler,
};
use crate::init_conversation_metrics::InitConversationMetrics;
use crate::model_summary::{ModelNotes, SummaryWriter};
use crate::orch::Orchestrator;
use crate::provider_models::AllProviderModels;
use crate::services::{AgentRegistry, CustomInstructionsService, ProviderAuthService};
use crate::set_conversation_id::SetConversationId;
use crate::system_prompt::SystemPrompt;
use crate::tool_registry::ToolRegistry;
use crate::tool_resolver::ToolResolver;
use crate::user_prompt::UserPromptGenerator;
use crate::{
    AgentExt, AgentProviderResolver, ConversationService, EnvironmentInfra, FileDiscoveryService,
    ProviderService, Services,
};

/// Returns the environment of an agent that continues `conversation`. Its
/// current directory is in the active worktree, if there is one.
fn working_environment(environment: Environment, conversation: &Conversation) -> Environment {
    let cwd = conversation
        .metrics
        .working_directory(environment.cwd.clone());
    environment.cwd(cwd)
}

/// Builds a [`TemplateConfig`] from a [`ForgeConfig`].
///
/// Converts the configuration-layer field names into the domain-layer struct
/// expected by [`SystemContext`] for tool description template rendering.
pub(crate) fn build_template_config(config: &ForgeConfig) -> forge_domain::TemplateConfig {
    forge_domain::TemplateConfig {
        max_read_size: config.max_read_lines as usize,
        max_line_length: config.max_line_chars,
        max_image_size: config.max_image_size_bytes as usize,
        stdout_max_prefix_length: config.max_stdout_prefix_lines,
        stdout_max_suffix_length: config.max_stdout_suffix_lines,
        stdout_max_line_length: config.max_stdout_line_chars,
        fork_subagent: config.fork_subagent,
    }
}

/// ForgeApp handles the core chat functionality by orchestrating various
/// services. It encapsulates the complex logic previously contained in the
/// ForgeAPI chat method.
pub struct ForgeApp<S> {
    services: Arc<S>,
    tool_registry: ToolRegistry<S>,
    subagent_level: u8,
}

impl<S: Services + EnvironmentInfra<Config = forge_config::ForgeConfig>> ForgeApp<S> {
    /// Creates a new ForgeApp instance with the provided services.
    pub fn new(services: Arc<S>) -> Self {
        Self {
            tool_registry: ToolRegistry::new(services.clone()),
            services,
            subagent_level: 0,
        }
    }

    /// Sets how many agents are above the one that runs. With 0 the user sends
    /// the prompt. Otherwise an agent does, and the hooks for the prompt of the
    /// user and for the end of the turn do not run.
    pub fn subagent_level(mut self, level: u8) -> Self {
        self.subagent_level = level;
        self
    }

    /// Executes a chat request and returns a stream of responses.
    /// This method contains the core chat logic extracted from ForgeAPI.
    pub async fn chat(
        &self,
        agent_id: AgentId,
        mut chat: ChatRequest,
    ) -> Result<MpscStream<Result<ChatResponse, anyhow::Error>>> {
        let services = self.services.clone();

        // Get the conversation for the chat request
        let conversation = services
            .find_conversation(&chat.conversation_id)
            .await?
            .ok_or_else(|| forge_domain::Error::ConversationNotFound(chat.conversation_id))?;

        // Before anything is saved or sent, because a hook can block the prompt
        let mut warnings = if self.subagent_level > 0 {
            Vec::new()
        } else {
            submit_prompt(&*services, &conversation, agent_id.clone(), &mut chat.event).await?
        };

        // Discover files using the discovery service
        let forge_config = self.services.get_config()?;
        let environment = working_environment(services.get_environment(), &conversation);

        let files = services.list_current_directory().await?;

        let mut custom_instructions = services.get_custom_instructions().await;
        if let Some(worktree) = &conversation.metrics.worktree {
            custom_instructions.push(worktree.rules());
        }

        // Prepare agents with user configuration
        let agent_provider_resolver = AgentProviderResolver::new(services.clone());

        // Get agent and apply workflow config
        let agent = self
            .services
            .get_agent(&agent_id)
            .await?
            .filter(|agent| self.subagent_level > 0 || agent.parent.is_none())
            .ok_or(crate::Error::AgentNotFound(agent_id.clone()))?
            .apply_config(&forge_config);

        let agent_provider = agent_provider_resolver
            .get_provider(Some(agent.id.clone()))
            .await?;
        let agent_provider = self
            .services
            .provider_auth_service()
            .refresh_provider_credential(agent_provider)
            .await?;

        let models = services.models(agent_provider).await?;
        let selected_model = models.iter().find(|model| model.id == agent.model);
        let agent = agent.compaction_threshold(selected_model);

        // Get system and mcp tool definitions and resolve them for the agent
        let all_tool_definitions = self
            .tool_registry
            .list(&agent, selected_model.cloned())
            .await?;
        let tool_resolver = ToolResolver::new(all_tool_definitions);
        let mut tool_definitions: Vec<ToolDefinition> =
            tool_resolver.resolve(&agent).into_iter().cloned().collect();
        if self.subagent_level > 0 {
            let main_only = [ToolKind::AskUser.name(), ToolKind::Worktree.name()];
            tool_definitions.retain(|tool| !main_only.contains(&tool.name));
        }
        let current_time = Local::now();

        // Insert system prompt
        let conversation =
            SystemPrompt::new(self.services.clone(), environment.clone(), agent.clone())
                .custom_instructions(custom_instructions.clone())
                .tool_definitions(tool_definitions.clone())
                .models(models.clone())
                .files(files.clone())
                .max_extensions(forge_config.max_extensions)
                .template_config(build_template_config(&forge_config))
                .add_system_message(conversation)
                .await?;

        // Insert user prompt
        let (conversation, notices) = UserPromptGenerator::new(
            self.services.clone(),
            agent.clone(),
            chat.event.clone(),
            current_time,
        )
        .add_user_prompt(conversation)
        .await?;
        warnings.extend(notices);

        // Detect and render externally changed files notification
        let conversation = ChangedFiles::new(services.clone(), agent.clone())
            .update_file_stats(conversation)
            .await;

        let conversation = InitConversationMetrics::new(current_time).apply(conversation);
        let conversation = ApplyTunableParameters::new(agent.clone(), tool_definitions.clone())
            .apply(conversation);
        let conversation = SetConversationId.apply(conversation);

        self.launch(
            conversation,
            agent,
            tool_definitions,
            models,
            warnings,
            chat.messages,
            chat.thread,
            chat.detaches_commands,
        )
    }

    /// Continues a conversation whose context is already complete. The system
    /// prompt, the tools and the messages are sent as they are.
    ///
    /// # Arguments
    ///
    /// * `conversation` - The conversation with the next message of the user
    /// * `agent` - The agent with the applied configuration
    /// * `thread` - Thread of this run, if the UI shows subagents separately
    ///
    /// # Errors
    /// Returns an error if the provider or its models can't be read.
    pub async fn resume_prepared(
        &self,
        conversation: Conversation,
        agent: Agent,
        thread: Option<AgentThread>,
    ) -> Result<MpscStream<Result<ChatResponse, anyhow::Error>>> {
        let provider = AgentProviderResolver::new(self.services.clone())
            .get_provider(Some(agent.id.clone()))
            .await?;
        let models = self.services.models(provider).await?;
        let tools = conversation
            .context
            .as_ref()
            .map(|context| context.tools.clone())
            .unwrap_or_default();
        self.launch(
            conversation,
            agent,
            tools,
            models,
            Vec::new(),
            None,
            thread,
            false,
        )
    }

    /// Runs the agent loop for a prepared conversation in the background and
    /// returns its events.
    #[allow(clippy::too_many_arguments)]
    fn launch(
        &self,
        conversation: Conversation,
        agent: Agent,
        tool_definitions: Vec<ToolDefinition>,
        models: Vec<Model>,
        warnings: Vec<String>,
        messages: Option<MessageQueue>,
        thread: Option<AgentThread>,
        detaches_commands: bool,
    ) -> Result<MpscStream<Result<ChatResponse, anyhow::Error>>> {
        let services = self.services.clone();
        let environment = working_environment(services.get_environment(), &conversation);
        let forge_config = services.get_config()?;
        let max_tool_failure_per_turn = agent.max_tool_failure_per_turn.unwrap_or(3);

        // Create the orchestrator with all necessary dependencies
        let tracing_handler = TracingHandler::new();
        let title_handler = TitleGenerationHandler::new(services.clone());

        // Build the on_end hook, conditionally adding PendingTodosHandler based
        // on config
        let on_end_hook = if forge_config.verify_todos {
            tracing_handler
                .clone()
                .and(title_handler.clone())
                .and(PendingTodosHandler::new())
        } else {
            tracing_handler.clone().and(title_handler.clone())
        };

        let hook = Hook::default()
            .on_start(tracing_handler.clone().and(title_handler))
            .on_request(
                // The reminder of the detector comes last, so it is not
                // summarized
                tracing_handler
                    .clone()
                    .and(CompactionHandler::new(
                        services.clone(),
                        agent.clone(),
                        environment.clone(),
                    ))
                    .and(DoomLoopDetector::default()),
            )
            .on_response(tracing_handler.clone())
            .on_toolcall_start(tracing_handler.clone())
            .on_toolcall_end(tracing_handler)
            .on_end(on_end_hook);

        let orch = Orchestrator::new(
            services.clone(),
            conversation,
            agent,
            self.services.get_config()?,
        )
        .error_tracker(ToolErrorTracker::new(max_tool_failure_per_turn))
        .tool_definitions(tool_definitions)
        .models(models)
        .hook(Arc::new(hook))
        .subagent_level(self.subagent_level)
        .messages(messages)
        .thread(thread)
        .detaches_commands(detaches_commands);

        // Create and return the stream
        let stream = MpscStream::spawn(
            |tx: tokio::sync::mpsc::Sender<Result<ChatResponse, anyhow::Error>>| {
                async move {
                    for warning in hook_warnings(warnings) {
                        // A closed stream ends the run itself
                        let _ = tx.send(Ok(warning)).await;
                    }
                    let mut orch = orch.sender(tx.clone());

                    // A successful run has saved the conversation itself.
                    // Saving it again could overwrite the next turn, which may
                    // already have started.
                    if let Err(err) = orch.run().await {
                        let conversation = orch.get_conversation().clone();
                        if let Err(e) = services.upsert_conversation(conversation).await {
                            tracing::error!("Failed to save conversation: {}", e);
                        }

                        if let Err(e) = tx.send(Err(err)).await {
                            tracing::error!("Failed to send error to stream: {}", e);
                        }
                    }
                }
            },
        );

        Ok(stream)
    }

    /// Compacts the context of the main agent for the given conversation and
    /// persists it. Returns metrics about the compaction (original vs.
    /// compacted tokens and messages).
    ///
    /// # Errors
    /// Returns an error if the conversation cannot be read or saved, or if it
    /// changed while the model wrote its part of the summary.
    pub async fn compact_conversation(
        &self,
        active_agent_id: AgentId,
        conversation_id: &ConversationId,
    ) -> Result<CompactionResult> {
        // Get the conversation
        let mut conversation = self
            .services
            .find_conversation(conversation_id)
            .await?
            .ok_or_else(|| forge_domain::Error::ConversationNotFound(*conversation_id))?;

        // Get the context from the conversation
        let context = match conversation.context.as_ref() {
            Some(context) => context.clone(),
            None => {
                // No context to compact, return zero metrics
                return Ok(CompactionResult::new(0, 0, 0, 0));
            }
        };

        let forge_config = self.services.get_config()?;

        // Get agent and apply workflow config
        let agent = self.services.get_agent(&active_agent_id).await?;

        let Some(agent) = agent else {
            // Without an agent nothing is compacted
            return Ok(CompactionResult::from_contexts(&context, &context));
        };

        let agent = agent.apply_config(&forge_config);

        // Apply compaction using the Compactor
        let environment = working_environment(self.services.get_environment(), &conversation);
        let mut missing_notes = None;
        let compaction = if forge_config.model_summary {
            let (compaction, failure) = self
                .compact_with_model(agent, environment, &context, &forge_config)
                .await?;
            missing_notes = failure;

            // The request takes long enough for a change by another process
            conversation = self
                .services
                .find_conversation(conversation_id)
                .await?
                .filter(|current| current.context.as_ref() == Some(&context))
                .context(
                    "The conversation changed during the compaction. Nothing was compacted.",
                )?;
            compaction
        } else {
            Compactor::new(agent.compact, environment).compact(context.clone(), true)?
        };
        let mut result = CompactionResult::from_contexts(&context, &compaction.context);
        result.missing_notes = missing_notes;

        // Update the conversation with the compacted context
        conversation.context = Some(compaction.context);

        // Save the updated conversation and keep the replaced messages
        self.services
            .save_compacted_conversation(conversation, compaction.replaced)
            .await?;

        Ok(result)
    }

    /// Compacts a context with a summary that also has notes of the model of
    /// the agent. Without them the summary has only the facts, and the reason
    /// is returned too. Nothing is sent if there is nothing to summarize.
    async fn compact_with_model(
        &self,
        agent: Agent,
        environment: Environment,
        context: &Context,
        config: &ForgeConfig,
    ) -> Result<(Compaction, Option<String>)> {
        let unwritten = Compactor::new(agent.compact.clone(), environment.clone())
            .compact(context.clone(), true)?;
        if unwritten.replaced.is_empty() {
            return Ok((unwritten, None));
        }

        let (agent, notes) = match self.prepare_model(&agent).await {
            Ok((agent, models)) => {
                let retry = config.retry.clone().unwrap_or_default();
                let notes = SummaryWriter::new(self.services.clone())
                    .write(&agent, &models, context.clone(), &retry)
                    .await;
                (agent, notes)
            }
            Err(error) => {
                tracing::warn!(?error, "The model for the summary is not available");
                let reason = format!("the model is not available: {error:#}");
                (agent, ModelNotes::default().failure(reason))
            }
        };

        let failure = notes.failure.clone();
        let compaction = Compactor::new(agent.compact, environment)
            .model_notes(notes)
            .compact(context.clone(), true)?;
        Ok((compaction, failure))
    }

    /// Returns the agent with the compaction limit for its model, and the
    /// models of its provider. The login of the provider is refreshed.
    async fn prepare_model(&self, agent: &Agent) -> Result<(Agent, Vec<Model>)> {
        let provider = AgentProviderResolver::new(self.services.clone())
            .get_provider(Some(agent.id.clone()))
            .await?;
        let provider = self
            .services
            .provider_auth_service()
            .refresh_provider_credential(provider)
            .await?;
        let models = self.services.models(provider).await?;
        let selected_model = models.iter().find(|model| model.id == agent.model);
        let agent = agent.clone().compaction_threshold(selected_model);
        Ok((agent, models))
    }

    /// Returns all tools by their origin, as an agent gets them.
    ///
    /// # Arguments
    /// * `agent_id` - The agent, or nothing for the active one
    ///
    /// # Errors
    /// Returns an error if the tools, agents or settings can't be read.
    pub async fn list_tools(&self, agent_id: Option<AgentId>) -> Result<ToolsOverview> {
        self.tool_registry.tools_overview(agent_id).await
    }

    /// Gets available models for the default provider with automatic credential
    /// refresh.
    pub async fn get_models(&self) -> Result<Vec<Model>> {
        let agent_provider_resolver = AgentProviderResolver::new(self.services.clone());
        let provider = agent_provider_resolver.get_provider(None).await?;
        self.fetch_models(provider).await
    }

    /// Gets available models of a single configured provider. No other
    /// provider's model endpoint is contacted, so their failures cannot affect
    /// the result.
    ///
    /// # Errors
    /// Returns an error if the provider is not configured or its models cannot
    /// be loaded.
    pub async fn get_provider_models(&self, provider_id: ProviderId) -> Result<Vec<Model>> {
        let provider = self.services.get_provider(provider_id).await?;
        self.fetch_models(provider).await
    }

    /// Gets available models from all configured providers concurrently.
    ///
    /// Providers that fail are reported in [`AllProviderModels::failures`].
    ///
    /// # Errors
    /// Returns the first failure if every configured provider fails.
    pub async fn get_all_provider_models(&self) -> Result<AllProviderModels> {
        let futures = self
            .services
            .get_all_providers()
            .await?
            .into_iter()
            .filter_map(|any_provider| any_provider.into_configured())
            .map(|provider| async move {
                let provider_id = provider.id.clone();
                (provider_id, self.fetch_models(provider).await)
            });

        AllProviderModels::from_results(futures::future::join_all(futures).await)
    }

    /// Gets the models of all configured providers that are known within a
    /// time limit. Saved lists are used, and no login is refreshed: several
    /// refreshes at once, or one that the limit stops, could lose a new token.
    /// Providers that fail are left out.
    ///
    /// # Arguments
    /// * `limit` - Longest time to wait
    pub async fn get_known_provider_models(&self, limit: Duration) -> Vec<ProviderModels> {
        let end = tokio::time::Instant::now() + limit;
        let providers = match tokio::time::timeout_at(end, self.services.get_all_providers()).await
        {
            Ok(Ok(providers)) => providers,
            Ok(Err(error)) => {
                tracing::warn!(?error, "Failed to load the providers");
                return Vec::new();
            }
            Err(_) => {
                tracing::warn!("The providers were not loaded in time");
                return Vec::new();
            }
        };
        let futures = providers
            .into_iter()
            .filter_map(|any_provider| any_provider.into_configured())
            .map(|provider| async move {
                let provider_id = provider.id.clone();
                match tokio::time::timeout_at(end, self.services.models(provider)).await {
                    Ok(Ok(models)) => Some(ProviderModels { provider_id, models }),
                    Ok(Err(error)) => {
                        tracing::warn!(%provider_id, ?error, "Failed to load provider models");
                        None
                    }
                    Err(_) => {
                        tracing::warn!(%provider_id, "The provider did not answer in time");
                        None
                    }
                }
            });
        futures::future::join_all(futures)
            .await
            .into_iter()
            .flatten()
            .collect()
    }

    /// Refreshes the provider's credential and loads the models it serves now.
    async fn fetch_models(&self, provider: Provider<Url>) -> Result<Vec<Model>> {
        let provider = self
            .services
            .provider_auth_service()
            .refresh_provider_credential(provider)
            .await?;

        self.services.latest_models(provider).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::StreamExt;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::test_services::{OFFLINE_PROVIDER, Parts, Reply, TestServices};

    fn answer(text: &str) -> Reply {
        Ok(vec![
            ChatCompletionMessage::assistant(Content::part(text)).finish_reason(FinishReason::Stop),
        ])
    }

    /// Services with a saved conversation whose model answers only the
    /// prepared requests.
    fn services(conversation: &Conversation) -> Parts {
        let agent = Agent::new(
            AgentId::WISSETTY,
            ProviderId::ANTHROPIC,
            ModelId::new("test-model"),
        )
        .tool_supported(true)
        .tools(vec![ToolKind::Worktree.name()])
        .system_prompt(Template::new("You are a test agent"));
        Parts::default()
            .agent(agent)
            .config(
                ForgeConfig::default()
                    .agent_worktree(true)
                    .max_parallel_file_reads(1usize)
                    .tool_timeout_secs(60u64),
            )
            .conversation(conversation.clone())
            .is_silent(true)
    }

    async fn chat(
        services: &TestServices,
        id: ConversationId,
        prompt: &str,
    ) -> MpscStream<Result<ChatResponse>> {
        ForgeApp::new(Arc::new(services.clone()))
            .chat(AgentId::WISSETTY, ChatRequest::new(Event::new(prompt), id))
            .await
            .unwrap()
    }

    /// Returns the role and the text of the saved messages after the system
    /// prompt.
    fn saved_messages(services: &TestServices, id: &ConversationId) -> Vec<(Role, String)> {
        let context = services.saved(id).context.unwrap_or_default();
        context
            .messages
            .iter()
            .filter_map(|message| match &message.message {
                ContextMessage::Text(text) if text.role != Role::System => {
                    Some((text.role, text.content.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// Returns what the provider compares with its prompt cache: the tools
    /// and the texts of the messages.
    fn cached_content(request: &Context) -> (Vec<ToolDefinition>, Vec<String>) {
        let texts = request
            .messages
            .iter()
            .filter_map(|message| message.content())
            .map(str::to_string)
            .collect();
        (request.tools.clone(), texts)
    }

    /// Checks that a file added after the first prompt does not change what
    /// the second request repeats.
    async fn check_start_of_next_request(subagent_level: u8) {
        let conversation = Conversation::generate().title("test".to_string());
        let parts = services(&conversation)
            .replies("first", [answer("one")])
            .replies("second", [answer("two")]);
        let fixture = TestServices::new(parts);
        fixture.add_file("old.rs");

        for prompt in ["first", "second"] {
            ForgeApp::new(Arc::new(fixture.clone()))
                .subagent_level(subagent_level)
                .chat(
                    AgentId::WISSETTY,
                    ChatRequest::new(Event::new(prompt), conversation.id),
                )
                .await
                .unwrap()
                .collect::<Vec<_>>()
                .await;
            fixture.add_file("new.md");
        }
        let requests = fixture.requests();
        let (tools, mut texts) = cached_content(&requests[1]);
        let expected = cached_content(&requests[0]);
        texts.truncate(expected.1.len());
        let actual = (tools, texts);

        assert!(expected.1.iter().any(|text| text.contains("old.rs")));
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_user_cannot_start_a_private_agent() {
        let conversation = Conversation::generate().title("test".to_string());
        let parent = AgentId::new("review");
        let id = Agent::private_id(&parent, &AgentId::new("helper"));
        let agent = Agent::new(
            id.clone(),
            ProviderId::ANTHROPIC,
            ModelId::new("test-model"),
        )
        .parent(parent);
        let fixture = TestServices::new(services(&conversation).agents(vec![agent]));

        let actual = ForgeApp::new(Arc::new(fixture))
            .chat(
                id.clone(),
                ChatRequest::new(Event::new("first"), conversation.id),
            )
            .await
            .err()
            .map(|error| error.to_string());

        let expected = Some(crate::Error::AgentNotFound(id).to_string());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_new_file_keeps_the_start_of_the_next_request() {
        check_start_of_next_request(0).await;
    }

    #[tokio::test]
    async fn test_new_file_keeps_the_start_of_the_next_request_of_a_subagent() {
        check_start_of_next_request(1).await;
    }

    #[tokio::test]
    async fn test_other_directory_gets_its_own_files() {
        let worktree = ActiveWorktree::new("/project/topic", "topic", "/project");
        let mut conversation = Conversation::generate()
            .title("test".to_string())
            .context(Context::default().workspace_files(WorkspaceFiles::new("/project")));
        conversation.metrics.worktree = Some(worktree);
        let parts = services(&conversation).replies("first", [answer("one")]);
        let fixture = TestServices::new(parts);
        fixture.add_file("main.rs");

        chat(&fixture, conversation.id, "first")
            .await
            .collect::<Vec<_>>()
            .await;
        let context = fixture.saved(&conversation.id).context.unwrap();
        let actual = context.workspace_files.unwrap();

        let expected = WorkspaceFiles::new("/project/topic")
            .files(vec![File { path: "main.rs".to_string(), is_dir: false }])
            .extensions(Extension::new(Vec::new(), 0, 1, 1, "100"));
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_manual_compaction_saves_the_replaced_messages() {
        let context = (0..20).fold(
            Context::default().add_message(ContextMessage::user("first", None)),
            |context, index| {
                context.add_message(ContextMessage::assistant(
                    format!("answer {index}"),
                    None,
                    None,
                    None,
                ))
            },
        );
        let conversation = Conversation::generate().context(context.clone());
        let fixture = TestServices::new(services(&conversation));

        let result = ForgeApp::new(Arc::new(fixture.clone()))
            .compact_conversation(AgentId::WISSETTY, &conversation.id)
            .await
            .unwrap();
        let actual = fixture.replaced();

        // The summary takes the place of the replaced messages
        let count = result.original_messages + 1 - result.compacted_messages;
        let expected = context.messages[1..=count].to_vec();
        assert!(count > 1);
        assert_eq!(actual, expected);
    }

    /// Returns a saved conversation whose first answer can be summarized, and
    /// services that ask the model for notes.
    fn long_conversation() -> (Conversation, Parts) {
        let context = (0..5).fold(Context::default(), |context, index| {
            context
                .add_message(ContextMessage::user(format!("Q{index}"), None))
                .add_message(ContextMessage::assistant(
                    format!("A{index}"),
                    None,
                    None,
                    None,
                ))
        });
        let conversation = Conversation::generate()
            .title("test".to_string())
            .context(context);
        let parts = services(&conversation).config(ForgeConfig::default().model_summary(true));
        (conversation, parts)
    }

    async fn compact(services: &TestServices, id: &ConversationId) -> Result<CompactionResult> {
        ForgeApp::new(Arc::new(services.clone()))
            .compact_conversation(AgentId::WISSETTY, id)
            .await
    }

    /// Returns the notes in the summary of the saved conversation.
    fn saved_notes(services: &TestServices, id: &ConversationId) -> Option<String> {
        let messages = services.saved(id).context.unwrap_or_default().messages;
        messages.iter().find_map(|entry| match &entry.message {
            ContextMessage::Text(text) => text.summary.as_ref()?.notes.clone(),
            _ => None,
        })
    }

    #[tokio::test]
    async fn test_manual_compaction_keeps_a_title_from_another_process() {
        let (conversation, parts) = long_conversation();
        let renamed = conversation.clone().title("renamed".to_string());
        let parts = parts
            .saved_elsewhere(renamed)
            .replies("about to be shortened", [answer("Chose SQLite")]);
        let fixture = TestServices::new(parts);

        let result = compact(&fixture, &conversation.id).await.unwrap();

        let actual = (
            fixture.saved(&conversation.id).title,
            saved_notes(&fixture, &conversation.id),
            result.missing_notes,
        );
        let expected = (
            Some("renamed".to_string()),
            Some("Chose SQLite".to_string()),
            None,
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_manual_compaction_keeps_messages_from_another_process() {
        let (conversation, parts) = long_conversation();
        let context = conversation.context.clone().unwrap();
        let continued = conversation
            .clone()
            .context(context.add_message(ContextMessage::user("New", None)));
        let parts = parts
            .saved_elsewhere(continued.clone())
            .replies("about to be shortened", [answer("Chose SQLite")]);
        let fixture = TestServices::new(parts);

        let result = compact(&fixture, &conversation.id).await;

        let actual = fixture.saved(&conversation.id).context;
        let expected = continued.context;
        assert!(result.is_err());
        assert_eq!(actual, expected);
        assert!(fixture.replaced().is_empty());
    }

    #[tokio::test]
    async fn test_manual_compaction_works_without_the_provider() {
        let (conversation, parts) = long_conversation();
        let agent = Agent::new(AgentId::SAGE, OFFLINE_PROVIDER, ModelId::new("test-model"));
        let fixture = TestServices::new(parts.agent(agent));

        let result = ForgeApp::new(Arc::new(fixture.clone()))
            .compact_conversation(AgentId::SAGE, &conversation.id)
            .await
            .unwrap();

        let actual = (result.missing_notes, fixture.requests().len());
        let expected = (
            Some("the model is not available: The provider is offline".to_string()),
            0,
        );
        assert_eq!(actual, expected);
        assert!(!fixture.replaced().is_empty());
    }

    #[tokio::test]
    async fn test_manual_compaction_sends_nothing_without_old_messages() {
        let (conversation, parts) = long_conversation();
        let context = Context::default().add_message(ContextMessage::user("Q", None));
        let short = conversation.context(context);
        let fixture = TestServices::new(parts.conversation(short.clone()));

        let result = compact(&fixture, &short.id).await.unwrap();

        let actual = (result.missing_notes, fixture.requests().len());
        let expected = (None, 0);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_next_turn_continues_after_a_cancel() {
        let conversation = Conversation::generate().title("test".to_string());
        let id = conversation.id;
        let parts = services(&conversation).replies("second", [answer("done")]);
        let fixture = TestServices::new(parts);

        let stream = chat(&fixture, id, "first").await;
        let is_saved = async {
            while saved_messages(&fixture, &id).is_empty() {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), is_saved)
            .await
            .unwrap();
        stream.cancel().await;
        let cancelled = saved_messages(&fixture, &id);
        let responses = chat(&fixture, id, "second").await.collect::<Vec<_>>().await;
        let actual = (cancelled, saved_messages(&fixture, &id));

        assert!(responses.iter().all(Result::is_ok));
        let first = (Role::User, "first".to_string());
        let expected = (
            vec![first.clone()],
            vec![
                first,
                (Role::User, "second".to_string()),
                (Role::Assistant, "done".to_string()),
            ],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_cancel_keeps_a_new_worktree() {
        let conversation = Conversation::generate().title("test".to_string());
        let call = ToolCallFull::new(ToolKind::Worktree.name())
            .arguments(json!({"action": "create", "branch": "topic"}));
        let reply = ChatCompletionMessage::assistant(Content::part("")).add_tool_call(call);
        let parts = services(&conversation).replies("first", [Ok(vec![reply])]);
        let fixture = TestServices::new(parts);

        let mut stream = chat(&fixture, conversation.id, "first").await;
        while let Some(response) = stream.next().await {
            match response.unwrap() {
                ChatResponse::ToolCallStart { notifier, .. } => notifier.notify_one(),
                ChatResponse::ToolCallEnd(_) => break,
                _ => {}
            }
        }
        stream.cancel().await;
        let actual = fixture.saved(&conversation.id).metrics.worktree;

        let expected = Some(ActiveWorktree::new("/project/topic", "topic", "/project"));
        assert_eq!(actual, expected);
    }
}
