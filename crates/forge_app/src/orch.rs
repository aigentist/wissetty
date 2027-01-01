use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_recursion::async_recursion;
use derive_setters::Setters;
use forge_domain::{Agent, *};
use forge_template::Element;
use futures::future::join_all;
use tracing::warn;

use crate::agent::AgentService;
use crate::call_display::show_failure;
use crate::command_hooks::{hook_message, hook_warnings};
use crate::dto::openai::needs_reasoning_off;
use crate::error::Error;
use crate::transformers::{
    DropReasoningOnlyMessages, DropStaleReasoning, ModelSpecificReasoning, checks_reasoning_prefix,
};
use crate::{EnvironmentInfra, TemplateEngine};

/// Most times that stop hooks can keep the agent working in one turn.
const MAX_STOP_HOOK_CONTINUATIONS: usize = 8;

#[derive(Clone, Setters)]
#[setters(into)]
pub struct Orchestrator<S> {
    services: Arc<S>,
    sender: Option<ArcSender>,
    conversation: Conversation,
    tool_definitions: Vec<ToolDefinition>,
    models: Vec<Model>,
    agent: Agent,
    error_tracker: ToolErrorTracker,
    hook: Arc<Hook>,
    config: forge_config::ForgeConfig,
    is_subagent: bool,
    messages: Option<MessageQueue>,
    thread: Option<AgentThread>,
    detaches_commands: bool,
}

impl<S: AgentService + EnvironmentInfra<Config = forge_config::ForgeConfig>> Orchestrator<S> {
    pub fn new(
        services: Arc<S>,
        conversation: Conversation,
        agent: Agent,
        config: forge_config::ForgeConfig,
    ) -> Self {
        Self {
            conversation,
            services,
            agent,
            config,
            sender: Default::default(),
            tool_definitions: Default::default(),
            models: Default::default(),
            error_tracker: Default::default(),
            hook: Arc::new(Hook::default()),
            is_subagent: false,
            messages: None,
            thread: None,
            detaches_commands: false,
        }
    }

    /// Get a reference to the internal conversation
    pub fn get_conversation(&self) -> &Conversation {
        &self.conversation
    }

    // Helper function to get all tool results from a vector of tool calls
    #[async_recursion]
    async fn execute_tool_calls(
        &mut self,
        tool_calls: &[ToolCallFull],
        tool_context: &ToolCallContext,
    ) -> anyhow::Result<Vec<(ToolCallFull, ToolResult)>> {
        if tool_calls.len() > 1
            && tool_calls
                .iter()
                .any(|call| ToolCatalog::is_worktree(&call.name))
        {
            let text = "No call of this message was run. A worktree call changes where the other \
                        calls work, so it must be the only tool call of a message.";
            if self.config.tool_layout {
                for call in tool_calls {
                    show_failure(tool_context, call, "not run beside a worktree call").await;
                }
            }
            return Ok(tool_calls
                .iter()
                .map(|call| {
                    let output = ToolOutput::text(Element::new("not_run").text(text));
                    let result = ToolResult::from(call.clone()).output(Ok(output));
                    (call.clone(), result)
                })
                .collect());
        }

        let task_tool_name = ToolKind::Task.name();

        // Use a case-insensitive comparison since the model may send "Task" or
        // "task".
        let is_task = |tc: &ToolCallFull| {
            tc.name
                .as_str()
                .eq_ignore_ascii_case(task_tool_name.as_str())
        };

        // Partition into task tool calls (run in parallel) and all others (run
        // sequentially). Use a case-insensitive comparison since the model may
        // send "Task" or "task".
        let is_task_call =
            |tc: &&ToolCallFull| tc.name.as_str().to_lowercase() == task_tool_name.as_str();
        let (task_calls, other_calls): (Vec<_>, Vec<_>) = tool_calls.iter().partition(is_task_call);

        // Execute task tool calls in parallel — mirrors how direct
        // agent-as-tool calls work.
        let task_results: Vec<(ToolCallFull, ToolResult)> = join_all(
            task_calls
                .iter()
                .map(|tc| self.services.call(&self.agent, tool_context, (*tc).clone())),
        )
        .await
        .into_iter()
        .zip(task_calls.iter())
        .map(|(result, tc)| ((*tc).clone(), result))
        .collect();

        let system_tools = self
            .tool_definitions
            .iter()
            .map(|tool| &tool.name)
            .collect::<HashSet<_>>();

        // Process non-task tool calls sequentially (preserving UI notifier
        // handshake and hooks).
        let mut other_results: Vec<(ToolCallFull, ToolResult)> =
            Vec::with_capacity(other_calls.len());
        let mut is_cancelled = false;
        for tool_call in &other_calls {
            // The user ended the turn, but the model needs a result for every
            // call
            if is_cancelled {
                let text = "The user cancelled the question before this call";
                let output = ToolOutput::text(Element::new("not_run").text(text));
                let result = ToolResult::from((*tool_call).clone()).output(Ok(output));
                other_results.push(((*tool_call).clone(), result));
                continue;
            }

            // Send the start notification for system tools and not agent as a
            // tool. The registry also accepts other spellings of a name, so
            // compare the name it resolves to
            let name = normalize_tool_name(&tool_call.name);
            let is_system_tool = system_tools.contains(&name)
                || name
                    .to_legacy_mcp_name()
                    .is_some_and(|name| system_tools.contains(&name));
            if is_system_tool {
                // Wait for the UI to acknowledge it has rendered the tool
                // header before we execute the tool. This
                // prevents tool stdout from appearing before
                // the tool name is printed.
                tool_context.announce((*tool_call).clone()).await?;
            }

            // Fire the ToolcallStart lifecycle event
            let toolcall_start_event = LifecycleEvent::ToolcallStart(EventData::new(
                self.agent.clone(),
                self.agent.model.clone(),
                ToolcallStartPayload::new((*tool_call).clone()),
            ));
            self.hook
                .handle(&toolcall_start_event, &mut self.conversation)
                .await?;

            // Execute the tool
            let tool_result = self
                .services
                .call(&self.agent, tool_context, (*tool_call).clone())
                .await;

            // Fire the ToolcallEnd lifecycle event (fires on both success and
            // failure)
            let toolcall_end_event = LifecycleEvent::ToolcallEnd(EventData::new(
                self.agent.clone(),
                self.agent.model.clone(),
                ToolcallEndPayload::new((*tool_call).clone(), tool_result.clone()),
            ));
            self.hook
                .handle(&toolcall_end_event, &mut self.conversation)
                .await?;

            // Send the end notification for system tools and not agent as a
            // tool
            if is_system_tool {
                self.send(ChatResponse::ToolCallEnd(tool_result.clone()))
                    .await?;
            }
            is_cancelled = ToolCatalog::is_cancelled_question(&tool_result);
            other_results.push(((*tool_call).clone(), tool_result));
        }

        // Reconstruct results in the original order of tool_calls.
        let mut task_iter = task_results.into_iter();
        let mut other_iter = other_results.into_iter();
        let tool_call_records = tool_calls
            .iter()
            .map(|tc| {
                if is_task(tc) {
                    task_iter.next().expect("task result count mismatch")
                } else {
                    other_iter.next().expect("other result count mismatch")
                }
            })
            .collect();

        Ok(tool_call_records)
    }

    async fn send(&self, message: ChatResponse) -> anyhow::Result<()> {
        if let Some(sender) = &self.sender {
            sender.send(Ok(message)).await?
        }
        Ok(())
    }

    // Returns if agent supports tool or not.
    fn is_tool_supported(&self) -> anyhow::Result<bool> {
        let model_id = &self.agent.model;

        // Check if at agent level tool support is defined
        let tool_supported = match self.agent.tool_supported {
            Some(tool_supported) => tool_supported,
            None => {
                // If not defined at agent level, check model level

                let model = self.models.iter().find(|model| &model.id == model_id);
                model
                    .and_then(|model| model.tools_supported)
                    .unwrap_or_default()
            }
        };

        Ok(tool_supported)
    }

    async fn execute_chat_turn(
        &self,
        model_id: &ModelId,
        context: Context,
        reasoning_supported: bool,
    ) -> anyhow::Result<ChatCompletionMessageFull> {
        let tool_supported = self.is_tool_supported()?;
        let model = self.models.iter().find(|model| &model.id == model_id);
        // Some providers need to be told that reasoning is off, otherwise the
        // default of the model applies. Others get no reasoning config in this
        // case. Only the effort is kept, because the Responses API ignores
        // `enabled`.
        let advertised = model.is_some_and(|model| model.supports_reasoning_off);
        let reasoning_off = (context.reasoning.is_some()
            && !reasoning_supported
            && needs_reasoning_off(&self.agent.provider, model_id, advertised))
        .then(|| ReasoningConfig::default().effort(Effort::None));
        let text_only = model.is_some_and(|model| model.is_text_only());
        let mut transformers = DefaultTransformation::default()
            // First, because it counts the stored messages
            .pipe(DropStaleReasoning.when(|_| checks_reasoning_prefix(model_id)))
            .pipe(SortTools::new(self.agent.tool_order()))
            .pipe(NormalizeToolCallArguments::new())
            .pipe(TransformToolCalls::new().when(|_| !tool_supported))
            .pipe(ImageHandling::new().text_only(text_only))
            // Drop ALL reasoning (including config) when reasoning is not supported by the model
            .pipe(DropReasoningDetails.when(|_| !reasoning_supported))
            // Strip all reasoning from messages when the model has changed (signatures are
            // model-specific and invalid across models). No-op when model is unchanged.
            .pipe(ReasoningNormalizer::new(model_id.clone()))
            // Normalize Anthropic reasoning knobs per model family before provider conversion.
            .pipe(
                ModelSpecificReasoning::new(model_id.as_str())
                    .when(|_| model_id.as_str().to_lowercase().contains("claude")),
            )
            // Drop reasoning-only assistant turns; Anthropic and Bedrock both reject
            // messages whose final content block is `thinking`.
            .pipe(
                DropReasoningOnlyMessages
                    .when(|_| model_id.as_str().to_lowercase().contains("claude")),
            );
        let mut context = transformers.transform(context);
        context.reasoning = context.reasoning.or(reasoning_off);
        let response = self
            .services
            .chat_agent(model_id, context, Some(self.agent.provider.clone()))
            .await?;

        // Always stream content deltas
        response
            .into_full_streaming(!tool_supported, self.sender.clone())
            .await
    }

    // Create a helper method with the core functionality
    pub async fn run(&mut self) -> anyhow::Result<()> {
        let model_id = self.get_model();

        let mut context = self.conversation.context.clone().unwrap_or_default();

        // Fire the Start lifecycle event
        let start_event = LifecycleEvent::Start(EventData::new(
            self.agent.clone(),
            model_id.clone(),
            StartPayload,
        ));
        self.hook
            .handle(&start_event, &mut self.conversation)
            .await?;

        // Signals that the loop should suspend (task may or may not be
        // completed)
        let mut should_yield = false;

        // Signals that the task is completed
        let mut is_complete = false;

        let mut request_count = 0;

        // Set when a limit of this turn is reached. The loop must not continue
        // then, not even for a message of the End hook.
        let mut interruption = None;

        // Times that a stop hook has kept the agent working in this turn
        let mut stop_hook_continuations = 0;

        let context_window = self
            .models
            .iter()
            .find(|model| model.id == model_id)
            .and_then(|model| model.context_length);

        // Retrieve the number of requests allowed per tick.
        let max_requests_per_turn = self.agent.max_requests_per_turn;
        let tool_context = ToolCallContext::new(self.conversation.metrics.clone())
            .sender(self.sender.clone())
            .can_ask(self.config.ask_user && !self.is_subagent)
            .can_use_worktree(self.config.agent_worktree && !self.is_subagent)
            .for_conversation(self.conversation.id)
            .messages(self.messages.clone())
            .for_thread(self.thread)
            .is_subagent(self.is_subagent)
            .detaches_commands(self.detaches_commands);

        while !should_yield {
            // Set context for the current loop iteration
            self.conversation.context = Some(context.clone());
            self.services.update(self.conversation.clone()).await?;

            let request_event = LifecycleEvent::Request(EventData::new(
                self.agent.clone(),
                model_id.clone(),
                RequestPayload::new(request_count),
            ));
            self.hook
                .handle(&request_event, &mut self.conversation)
                .await?;
            // The hooks can compact the context or add a reminder
            if let Some(updated_context) = &self.conversation.context {
                context = updated_context.clone();
            }
            self.deliver_messages(&mut context, &tool_context).await?;

            // Only the main conversation can be forked
            let can_fork = self.config.fork_subagent
                && !self.is_subagent
                && context.initiator.as_deref() != Some("agent");
            let tool_context = tool_context
                .clone()
                .fork_context(can_fork.then(|| Arc::new(context.clone())));

            self.send(ChatResponse::ContextUsage {
                tokens: context.token_count(),
                compaction_limit: self.agent.compact.token_threshold,
                context_window,
            })
            .await?;

            let message = crate::retry::retry_with_config(
                &self.config.clone().retry.unwrap_or_default(),
                || {
                    self.execute_chat_turn(
                        &model_id,
                        context.clone(),
                        context.is_reasoning_supported(),
                    )
                },
                self.sender.as_ref().map(|sender| {
                    let sender = sender.clone();
                    let agent_id = self.agent.id.clone();
                    let model_id = model_id.clone();
                    move |error: &anyhow::Error, duration: Duration| {
                        let root_cause = error.root_cause();
                        // Log retry attempts - critical for debugging API
                        // failures
                        tracing::error!(
                            agent_id = %agent_id,
                            error = ?root_cause,
                            model = %model_id,
                            "Retry attempt due to error"
                        );
                        let retry_event =
                            ChatResponse::RetryAttempt { cause: error.into(), duration };
                        let _ = sender.try_send(Ok(retry_event));
                    }
                }),
            )
            .await?;

            // Tools and subagents can run for minutes before the next request
            if *message.usage.total_tokens > 0 {
                self.send(ChatResponse::ContextUsage {
                    tokens: message.usage.total_tokens,
                    compaction_limit: self.agent.compact.token_threshold,
                    context_window,
                })
                .await?;
            }

            // Fire the Response lifecycle event
            let response_event = LifecycleEvent::Response(EventData::new(
                self.agent.clone(),
                model_id.clone(),
                ResponsePayload::new(message.clone()),
            ));
            self.hook
                .handle(&response_event, &mut self.conversation)
                .await?;

            // Turn is completed, if finish_reason is 'stop'. Gemini models
            // return stop as finish reason with tool calls.
            is_complete =
                message.finish_reason == Some(FinishReason::Stop) && message.tool_calls.is_empty();

            // Process tool calls and update context
            let mut tool_call_records = self
                .execute_tool_calls(&message.tool_calls, &tool_context)
                .await?;

            // Before the next save, so that a saved conversation knows the
            // worktree that a tool created or removed
            tool_context.with_metrics(|metrics| {
                self.conversation.metrics = metrics.clone();
            })?;

            let is_cancelled = tool_call_records
                .iter()
                .any(|(_, result)| ToolCatalog::is_cancelled_question(result));

            // Should yield if a tool is asking for a follow-up. The user did
            // not see the question if a hook blocked it.
            should_yield = is_complete
                || is_cancelled
                || tool_call_records.iter().any(|(call, result)| {
                    ToolCatalog::should_yield(&call.name) && !result.output.is_hook_blocked()
                });

            // Update context from conversation after response / tool-call hooks
            // run
            if let Some(updated_context) = &self.conversation.context {
                context = updated_context.clone();
            }

            self.error_tracker.adjust_record(&tool_call_records);
            let allowed_max_attempts = self.error_tracker.limit();
            for (_, result) in tool_call_records.iter_mut() {
                if result.is_error() {
                    let attempts_left = self.error_tracker.remaining_attempts(&result.name);
                    // Add attempt information to the error message so the agent
                    // can reflect on it.
                    let context = serde_json::json!({
                        "attempts_left": attempts_left,
                        "allowed_max_attempts": allowed_max_attempts,
                    });
                    let text = TemplateEngine::default()
                        .render("wissetty-tool-retry-message.md", &context)?;
                    let message = Element::new("retry").text(text);

                    result.output.combine_mut(ToolOutput::text(message));
                }
            }

            context = context.append_message(
                message.content.clone(),
                message.thought_signature.clone(),
                message.reasoning.clone(),
                message.reasoning_details.clone(),
                message.usage,
                tool_call_records,
                message.phase,
            );

            if self.error_tracker.limit_reached() {
                interruption = Some(InterruptionReason::MaxToolFailurePerTurnLimitReached {
                    limit: *self.error_tracker.limit() as u64,
                    errors: self.error_tracker.errors().clone(),
                });
                // Should yield if too many errors are produced
                should_yield = true;
            }

            // Update context in the conversation
            context = SetModel::new(model_id.clone()).transform(context);
            self.conversation.context = Some(context.clone());
            self.services.update(self.conversation.clone()).await?;
            request_count += 1;

            if !should_yield && let Some(max_request_allowed) = max_requests_per_turn {
                // Check if agent has reached the maximum request per turn limit
                if request_count >= max_request_allowed {
                    // Log warning - important for understanding conversation
                    // interruptions
                    warn!(
                        agent_id = %self.agent.id,
                        model_id = %model_id,
                        request_count,
                        max_request_allowed,
                        "Agent has reached the maximum request per turn limit"
                    );
                    interruption = Some(InterruptionReason::MaxRequestPerTurnLimitReached {
                        limit: max_request_allowed as u64,
                    });
                    // force completion
                    should_yield = true;
                }
            }

            let can_continue = is_complete
                && interruption.is_none()
                && !is_cancelled
                && max_requests_per_turn.is_none_or(|max| request_count < max);
            if can_continue {
                self.wait_for_input().await;
                if self.deliver_messages(&mut context, &tool_context).await? {
                    // The turn does not end, so its hooks do not run yet
                    should_yield = false;
                    continue;
                }
            }

            // If completing (should_yield is due), fire End hook and check if
            // it adds messages
            if should_yield {
                let end_count_before = self.conversation.len();
                self.hook
                    .handle(
                        &LifecycleEvent::End(EventData::new(
                            self.agent.clone(),
                            model_id.clone(),
                            EndPayload,
                        )),
                        &mut self.conversation,
                    )
                    .await?;
                self.services.update(self.conversation.clone()).await?;
                // Check if End hook added messages - if so, continue the loop,
                // unless a limit is reached or the user ended the turn
                if interruption.is_none()
                    && !is_cancelled
                    && self.conversation.len() > end_count_before
                {
                    if let Some(limit) = max_requests_per_turn.filter(|max| request_count >= *max) {
                        interruption = Some(InterruptionReason::MaxRequestPerTurnLimitReached {
                            limit: limit as u64,
                        });
                    } else {
                        // Sync context and continue
                        if let Some(updated_context) = &self.conversation.context {
                            context = updated_context.clone();
                        }
                        should_yield = false;
                    }
                } else if is_complete
                    && interruption.is_none()
                    && max_requests_per_turn.is_none_or(|max| request_count < max)
                    && let Some(reason) = self
                        .run_stop_hooks(&message.content, stop_hook_continuations)
                        .await?
                {
                    stop_hook_continuations += 1;
                    let content = Element::new("stop_hook").cdata(reason);
                    context = context.add_message(ContextMessage::user(content, None));
                    should_yield = false;
                }

                // Messages can arrive while the hooks run
                if should_yield && can_continue && interruption.is_none() {
                    if let Some(updated_context) = &self.conversation.context {
                        context = updated_context.clone();
                    }
                    should_yield = !self
                        .deliver_last_messages(&mut context, &tool_context)
                        .await?;
                }
            }
        }
        if let Some(messages) = &self.messages {
            messages.close();
        }

        self.services.update(self.conversation.clone()).await?;

        // Notify the UI only now: it may start the next turn at once, which
        // loads the saved conversation
        if let Some(reason) = interruption {
            self.send(ChatResponse::Interrupt { reason }).await?;
        } else if is_complete {
            // Signal Task Completion
            self.send(ChatResponse::TaskComplete).await?;
        }

        Ok(())
    }

    /// Waits until the user has finished the message they are writing.
    async fn wait_for_input(&self) {
        if let Some(messages) = &self.messages {
            messages.wait_for_input().await;
        }
    }

    /// Adds the messages that the user wrote during the turn to the context and
    /// saves the conversation after each. Returns whether one was added. A
    /// message that a hook blocks is only shown.
    async fn deliver_messages(
        &mut self,
        context: &mut Context,
        tool_context: &ToolCallContext,
    ) -> anyhow::Result<bool> {
        let Some(messages) = self.messages.clone() else {
            return Ok(false);
        };
        let mut is_added = false;
        while let Some(text) = messages.next().await {
            let conversation = self.conversation.clone().context(context.clone());
            let added = self
                .services
                .add_message(&self.agent, conversation, text.clone())
                .await;
            let (conversation, warnings) = match added {
                Ok(added) => added,
                Err(err) => {
                    let Some(Error::PromptBlocked(reason)) = err.downcast_ref() else {
                        return Err(err);
                    };
                    messages.delivered();
                    self.send(hook_message(
                        TitleFormat::error("Message blocked by hook"),
                        reason,
                    ))
                    .await?;
                    continue;
                }
            };
            self.conversation = conversation;
            if let Some(updated_context) = &self.conversation.context {
                *context = updated_context.clone();
            }
            // The metrics of the tools replace those of the conversation later
            tool_context.with_metrics(|metrics| {
                *metrics = self.conversation.metrics.clone();
            })?;
            self.services.update(self.conversation.clone()).await?;
            messages.delivered();
            is_added = true;

            for warning in hook_warnings(warnings) {
                self.send(warning).await?;
            }
            let title = TitleFormat::info("Delivered").sub_title(text);
            self.send(title.kind(CallKind::User).into()).await?;
        }
        Ok(is_added)
    }

    /// Delivers messages until one is added or no more can arrive. Returns
    /// whether one was added.
    async fn deliver_last_messages(
        &mut self,
        context: &mut Context,
        tool_context: &ToolCallContext,
    ) -> anyhow::Result<bool> {
        let Some(messages) = self.messages.clone() else {
            return Ok(false);
        };
        loop {
            messages.wait_for_input().await;
            if self.deliver_messages(context, tool_context).await? {
                return Ok(true);
            }
            if messages.close_if_empty() {
                return Ok(false);
            }
        }
    }

    /// Runs the stop hooks after a complete answer.
    ///
    /// Returns the text for the model if a hook wants the agent to go on. After
    /// too many continuations the turn ends anyway, with a warning.
    async fn run_stop_hooks(
        &self,
        answer: &str,
        continuations: usize,
    ) -> anyhow::Result<Option<String>> {
        if self.is_subagent {
            return Ok(None);
        }
        let outcome = self
            .services
            .run_stop_hooks(CommandHookInput::new(
                self.conversation.id,
                self.conversation
                    .metrics
                    .working_directory(self.services.get_environment().cwd),
                self.agent.id.clone(),
                CommandHookEvent::Stop {
                    stop_hook_active: continuations > 0,
                    last_assistant_message: Some(answer.to_string()),
                },
            ))
            .await;
        for warning in hook_warnings(outcome.warnings.clone()) {
            self.send(warning).await?;
        }
        let Some(reason) = &outcome.block else {
            return Ok(None);
        };
        if continuations >= MAX_STOP_HOOK_CONTINUATIONS {
            let title = format!("Stop hook ignored after {continuations} continuations");
            self.send(hook_message(TitleFormat::warning(title), reason))
                .await?;
            return Ok(None);
        }
        self.send(hook_message(TitleFormat::info("Continued by hook"), reason))
            .await?;
        Ok(outcome.into_text())
    }

    fn get_model(&self) -> ModelId {
        self.agent.model.clone()
    }
}
