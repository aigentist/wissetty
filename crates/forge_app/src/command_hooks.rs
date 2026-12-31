//! Calls of the command hooks around tools and prompts.

use forge_domain::{
    Agent, AgentId, ChatResponse, CommandHookEvent, CommandHookInput, Conversation, Event,
    EventValue, TitleFormat, ToolCallContext, ToolCallFull, ToolCatalog, ToolName, ToolOutput,
    ToolResult, ToolValue,
};
use serde_json::Value;

use crate::call_display::{blocked_messages, has_layout, show, show_error, show_failure};
use crate::error::Error;
use crate::{CommandHookService, EnvironmentInfra};

/// What happened to a tool call that did not fail.
pub(crate) enum ToolRun {
    /// The tool ran
    Executed(ToolOutput),
    /// The user or a permission rule did not allow the call
    Denied(ToolOutput),
}

/// Creates the message about a hook for the user. Only the first line of the
/// text is shown.
pub(crate) fn hook_message(title: TitleFormat, text: &str) -> ChatResponse {
    title
        .sub_title(text.lines().next().unwrap_or_default())
        .into()
}

/// Creates the messages about hooks that failed or were skipped.
pub(crate) fn hook_warnings(warnings: Vec<String>) -> impl Iterator<Item = ChatResponse> {
    warnings
        .into_iter()
        .map(|warning| TitleFormat::warning(warning).into())
}

/// Returns the name and the arguments of a call as the hooks get them. They do
/// not depend on how the model spelled them, so that a matcher finds every call
/// of a tool.
///
/// # Errors
///
/// Fails when the arguments do not fit a built-in tool.
fn hook_tool(call: &ToolCallFull) -> anyhow::Result<(ToolName, Value)> {
    if ToolCatalog::contains(&call.name) {
        let mut tool = serde_json::to_value(ToolCatalog::try_from(call.clone())?)?;
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .map_or_else(|| call.name.clone(), ToolName::new);
        let arguments = tool.get_mut("arguments").map(Value::take);
        return Ok((name, arguments.unwrap_or_default()));
    }
    let name = call.name.to_legacy_mcp_name();
    let arguments = serde_json::to_value(call.arguments.clone().normalize())?;
    Ok((name.unwrap_or_else(|| call.name.clone()), arguments))
}

/// Runs a tool call between its `PreToolUse` and `PostToolUse` hooks. The tool
/// does not run if the first ones block it, and runs another command if they
/// change it.
///
/// # Arguments
///
/// * `services` - Runs the hooks
/// * `agent` - Agent that calls the tool
/// * `context` - Context of the call
/// * `call` - The tool call
/// * `run` - Runs the tool, with the changed call if a hook changed it
pub(crate) async fn call_with_hooks<
    S: CommandHookService + EnvironmentInfra<Config = forge_config::ForgeConfig>,
>(
    services: &S,
    agent: &Agent,
    context: &ToolCallContext,
    call: &ToolCallFull,
    run: impl AsyncFnOnce(Option<ToolCallFull>) -> anyhow::Result<ToolRun>,
) -> ToolResult {
    let result = ToolResult::from(call.clone());
    let has_layout = has_layout(services, context);
    let fail = async |err: anyhow::Error| {
        if has_layout {
            show_error(context, call, &err).await;
        }
        result.clone().failure(err)
    };
    let (tool_name, mut tool_input) = match hook_tool(call) {
        Ok(tool) => tool,
        Err(err) => return fail(err).await,
    };
    let tool_use_id = call.call_id.clone();
    let environment = match context.working_environment(services.get_environment()) {
        Ok(environment) => environment,
        Err(err) => return fail(err).await,
    };
    let cwd = environment.cwd.clone();
    let input = |event| {
        CommandHookInput::new(
            context.conversation_id(),
            cwd.clone(),
            agent.id.clone(),
            event,
        )
    };

    let pre = services
        .run_command_hooks(input(CommandHookEvent::PreToolUse {
            tool_name: tool_name.clone(),
            tool_input: tool_input.clone(),
            tool_use_id: tool_use_id.clone(),
        }))
        .await;
    show(context, hook_warnings(pre.warnings)).await;
    if let Some(reason) = pre.block {
        if has_layout {
            let has_arguments = services.get_config().is_ok_and(|config| config.restricted);
            let messages = blocked_messages(call, &environment, has_arguments, &reason);
            show(context, messages).await;
        } else {
            let message = hook_message(TitleFormat::error("Blocked by hook"), &reason);
            show(context, [message]).await;
        }
        return result.output(Ok(ToolOutput::hook_blocked(&reason)));
    }

    let changed = pre.command.map(|command| {
        if let Some(fields) = tool_input.as_object_mut() {
            fields.insert("command".to_string(), command.into());
        }
        call.clone().arguments(tool_input.clone())
    });
    context.wait_for_input().await;
    let (mut result, is_executed) = match run(changed).await {
        Ok(ToolRun::Executed(output)) => {
            // Each failed task has already been shown
            if has_layout && output.is_error && !output.is_failed_task() {
                show_failure(context, call, output.as_str().unwrap_or_default()).await;
            }
            (result.output(Ok(output)), true)
        }
        Ok(ToolRun::Denied(output)) => (result.output(Ok(output)), false),
        Err(err) => (fail(err).await, false),
    };
    if is_executed && !result.is_error() {
        let texts: Vec<_> = result
            .output
            .values
            .iter()
            .filter_map(ToolValue::as_str)
            .collect();
        let post = services
            .run_command_hooks(input(CommandHookEvent::PostToolUse {
                tool_name,
                tool_input,
                tool_use_id,
                tool_response: texts.join("\n"),
            }))
            .await;
        show(context, hook_warnings(post.warnings.clone())).await;
        if let Some(reason) = &post.block {
            let message = hook_message(TitleFormat::warning("Hook feedback"), reason);
            show(context, [message]).await;
        }
        // The tool has run, so a block can only tell the model why
        if let Some(text) = post.into_text() {
            result.output.append_text(&text);
        }
    }
    if let Some(text) = pre.context {
        result.output.append_text(&text);
    }
    result
}

/// Returns the text the user sent: the prompt, or the command with its
/// parameters, and then the piped input.
fn prompt_text(event: &Event) -> Option<String> {
    let typed = event.value.as_ref().map(|value| match value {
        EventValue::Text(text) => text.to_string(),
        EventValue::Command(command) => std::iter::once(format!("/{}", command.name))
            .chain(command.parameters.iter().cloned())
            .collect::<Vec<_>>()
            .join(" "),
    });
    let texts: Vec<_> = typed
        .into_iter()
        .chain(event.additional_context.clone())
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n\n"))
}

/// Runs the `UserPromptSubmit` hooks and adds their text to the event. Nothing
/// runs when a conversation is resumed without a prompt.
///
/// Returns the messages about hooks that failed.
///
/// # Arguments
///
/// * `services` - Runs the hooks
/// * `conversation` - Conversation of the prompt
/// * `agent_id` - Agent that gets the prompt
/// * `event` - The prompt
///
/// # Errors
///
/// Fails with the reason when a hook blocks the prompt.
pub(crate) async fn submit_prompt<S: CommandHookService + EnvironmentInfra>(
    services: &S,
    conversation: &Conversation,
    agent_id: AgentId,
    event: &mut Event,
) -> Result<Vec<String>, Error> {
    let Some(prompt) = prompt_text(event) else {
        return Ok(Vec::new());
    };
    let outcome = services
        .run_command_hooks(CommandHookInput::new(
            conversation.id,
            conversation
                .metrics
                .working_directory(services.get_environment().cwd),
            agent_id,
            CommandHookEvent::UserPromptSubmit { prompt },
        ))
        .await;
    if let Some(reason) = outcome.block {
        // There is no stream yet that could show the warnings
        let lines: Vec<_> = std::iter::once(reason).chain(outcome.warnings).collect();
        return Err(Error::PromptBlocked(lines.join("\n")));
    }
    if let Some(text) = outcome.context {
        event.additional_context = Some(match event.additional_context.take() {
            Some(piped) => format!("{piped}\n\n{text}"),
            None => text,
        });
    }
    Ok(outcome.warnings)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::path::PathBuf;
    use std::sync::Mutex;

    use fake::{Fake, Faker};
    use forge_config::ForgeConfig;
    use forge_domain::{
        ActiveWorktree, Category, ChatResponseContent, CommandHookFile, CommandHookOutcome,
        ConfigOperation, Environment, MessageQueue, ModelId, ProviderId, Template, UserCommand,
    };
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    /// Returns the prepared outcomes in order, then empty ones, and records the
    /// events.
    #[derive(Default)]
    struct MockHooks {
        outcomes: Mutex<VecDeque<CommandHookOutcome>>,
        events: Mutex<Vec<CommandHookEvent>>,
        directories: Mutex<Vec<PathBuf>>,
        config: ForgeConfig,
    }

    impl MockHooks {
        fn new(outcomes: impl IntoIterator<Item = CommandHookOutcome>) -> Self {
            Self {
                outcomes: Mutex::new(outcomes.into_iter().collect()),
                ..Default::default()
            }
        }

        fn events(self) -> Vec<CommandHookEvent> {
            self.events.into_inner().unwrap()
        }
    }

    #[async_trait::async_trait]
    impl CommandHookService for MockHooks {
        async fn run_command_hooks(&self, input: CommandHookInput) -> CommandHookOutcome {
            self.events.lock().unwrap().push(input.event);
            self.directories.lock().unwrap().push(input.cwd);
            self.outcomes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default()
        }

        async fn list_command_hooks(&self) -> anyhow::Result<Vec<CommandHookFile>> {
            unimplemented!()
        }
    }

    impl EnvironmentInfra for MockHooks {
        type Config = ForgeConfig;

        fn get_env_var(&self, _key: &str) -> Option<String> {
            None
        }

        fn get_env_vars(&self) -> BTreeMap<String, String> {
            BTreeMap::new()
        }

        fn get_environment(&self) -> Environment {
            let environment: Environment = Faker.fake();
            environment.cwd(PathBuf::from("/project"))
        }

        fn get_config(&self) -> anyhow::Result<ForgeConfig> {
            Ok(self.config.clone())
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            Ok(())
        }
    }

    fn shell_call() -> ToolCallFull {
        ToolCallFull::new("Shell")
            .call_id("1")
            .arguments(json!({"command": "ls"}))
    }

    async fn call(
        services: &MockHooks,
        call: ToolCallFull,
        run: impl AsyncFnOnce(Option<ToolCallFull>) -> anyhow::Result<ToolRun>,
    ) -> ToolResult {
        let agent = Agent::new("muse", ProviderId::ANTHROPIC, ModelId::new("model"));
        let context = ToolCallContext::new(Default::default());
        call_with_hooks(services, &agent, &context, &call, run).await
    }

    async fn executed(_changed: Option<ToolCallFull>) -> anyhow::Result<ToolRun> {
        Ok(ToolRun::Executed(ToolOutput::text("files")))
    }

    fn event_names(events: &[CommandHookEvent]) -> Vec<&'static str> {
        events
            .iter()
            .map(|event| match event {
                CommandHookEvent::PreToolUse { .. } => "pre",
                CommandHookEvent::PostToolUse { .. } => "post",
                CommandHookEvent::UserPromptSubmit { .. } => "prompt",
                CommandHookEvent::Stop { .. } => "stop",
            })
            .collect()
    }

    #[tokio::test]
    async fn test_blocked_tool_does_not_run() {
        let fixture = MockHooks::new([CommandHookOutcome::default().block("Not here")]);

        let result = call(&fixture, shell_call(), async |_| panic!("The tool ran")).await;

        let actual = (result, event_names(&fixture.events()));
        let expected = (
            ToolResult::from(shell_call()).output(Ok(ToolOutput::hook_blocked("Not here"))),
            vec!["pre"],
        );
        assert_eq!(actual, expected);
    }

    /// Returns the category, name and parameters of each title, and each
    /// output.
    async fn shown(
        services: &MockHooks,
        call: ToolCallFull,
        run: impl AsyncFnOnce(Option<ToolCallFull>) -> anyhow::Result<ToolRun>,
    ) -> Vec<(Option<Category>, String)> {
        let agent = Agent::new("muse", ProviderId::ANTHROPIC, ModelId::new("model"));
        let (sender, mut receiver) = tokio::sync::mpsc::channel(10);
        let context = ToolCallContext::new(Default::default()).sender(Some(sender));
        call_with_hooks(services, &agent, &context, &call, run).await;
        drop(context);

        let mut messages = Vec::new();
        while let Some(message) = receiver.recv().await {
            let ChatResponse::TaskMessage { content } = message.unwrap() else {
                continue;
            };
            messages.push(match content {
                ChatResponseContent::ToolInput(title) => {
                    let texts = [Some(title.title), title.sub_title];
                    let text = texts.into_iter().flatten().collect::<Vec<_>>().join(" ");
                    (Some(title.category), text)
                }
                content => (None, content.as_str().to_string()),
            });
        }
        messages
    }

    #[tokio::test]
    async fn test_layout_shows_the_blocked_call_and_the_reason() {
        let mut fixture = MockHooks::new([CommandHookOutcome::default().block("Not here")]);
        fixture.config.tool_layout = true;
        let search = ToolCallFull::new("mcp_docs_tool_search").call_id("1");

        let actual = shown(&fixture, search, async |_| panic!("The tool ran")).await;

        let expected = vec![
            (
                Some(Category::Blocked),
                "MCP mcp_docs_tool_search".to_string(),
            ),
            (None, "Not here".to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_only_the_layout_shows_failed_calls() {
        let mut actual = Vec::new();
        for tool_layout in [true, false] {
            let mut fixture = MockHooks::default();
            fixture.config.tool_layout = tool_layout;
            let error = async |_| Err(anyhow::anyhow!("no such file").context("Failed to read"));
            let output = async |_| {
                let output = ToolOutput::text("not found\nmore").is_error(true);
                Ok(ToolRun::Executed(output))
            };
            actual.push(shown(&fixture, shell_call(), error).await);
            actual.push(shown(&fixture, shell_call(), output).await);
        }

        let failed = |reason: &str| vec![(Some(Category::Error), format!("Shell {reason}"))];
        let expected = vec![
            failed("Failed to read: no such file"),
            failed("not found"),
            vec![],
            vec![],
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_hooks_get_the_directory_of_the_worktree() {
        let fixture = MockHooks::default();
        let agent = Agent::new("muse", ProviderId::ANTHROPIC, ModelId::new("model"));
        let mut conversation = Conversation::generate();
        conversation.metrics.worktree =
            Some(ActiveWorktree::new("/project-feat", "feat", "/project"));
        let context = ToolCallContext::new(conversation.metrics.clone());

        call_with_hooks(&fixture, &agent, &context, &shell_call(), executed).await;
        submit_prompt(
            &fixture,
            &conversation,
            agent.id.clone(),
            &mut Event::new("Hello"),
        )
        .await
        .unwrap();

        let actual = fixture.directories.into_inner().unwrap();
        let expected = vec![PathBuf::from("/project-feat"); 3];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_tool_waits_for_the_open_input() {
        let fixture = MockHooks::default();
        let messages = MessageQueue::new();
        messages.open_input(|| Some(()));
        let agent = Agent::new("muse", ProviderId::ANTHROPIC, ModelId::new("model"));
        let context = ToolCallContext::new(Default::default()).messages(Some(messages.clone()));
        let shell_call = shell_call();
        let mut call = std::pin::pin!(call_with_hooks(
            &fixture,
            &agent,
            &context,
            &shell_call,
            executed
        ));

        let is_waiting = futures::poll!(&mut call).is_pending();
        messages.close_input(None);
        let result = call.await;

        let actual = (is_waiting, result);
        let expected = (
            true,
            ToolResult::from(shell_call.clone()).output(Ok(ToolOutput::text("files"))),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_changed_command_runs_and_reaches_the_post_hook() {
        let mut actual = vec![];
        for outcome in [
            CommandHookOutcome::default().command("rtk ls"),
            CommandHookOutcome::default(),
        ] {
            let fixture = MockHooks::new([outcome]);
            let mut ran = None;
            let result = call(&fixture, shell_call(), async |changed| {
                ran = changed;
                executed(None).await
            })
            .await;
            let ran = ran.map(|call| ToolCatalog::try_from(call).unwrap());
            let posted = fixture.events().into_iter().find_map(|event| match event {
                CommandHookEvent::PostToolUse { tool_input, .. } => {
                    Some(tool_input["command"].clone())
                }
                _ => None,
            });
            actual.push((result, ran, posted));
        }

        let result = ToolResult::from(shell_call()).output(Ok(ToolOutput::text("files")));
        let changed = shell_call().arguments(json!({"command": "rtk ls"}));
        let expected = vec![
            (
                result.clone(),
                Some(ToolCatalog::try_from(changed).unwrap()),
                Some(json!("rtk ls")),
            ),
            (result, None, Some(json!("ls"))),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_text_of_both_hooks_is_added_to_the_result() {
        let fixture = MockHooks::new([
            CommandHookOutcome::default().context("before"),
            CommandHookOutcome::default()
                .block("Run the linter")
                .context("after"),
        ]);

        let result = call(&fixture, shell_call(), executed).await;

        let actual = result.output.as_str().unwrap().to_string();
        let expected = "files\n\nRun the linter\nafter\n\nbefore";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_hooks_get_the_normalized_call() {
        let fixture = MockHooks::default();

        call(&fixture, shell_call(), executed).await;
        let mcp = ToolCallFull::new("mcp__github__search").arguments(json!({"q": "a"}));
        call(&fixture, mcp, executed).await;

        let actual: Vec<_> = fixture
            .events()
            .into_iter()
            .filter_map(|event| match event {
                CommandHookEvent::PostToolUse { tool_name, tool_input, tool_response, .. } => {
                    let argument = tool_input.get("command").or(tool_input.get("q")).cloned();
                    Some((tool_name.to_string(), argument, tool_response))
                }
                _ => None,
            })
            .collect();
        let expected = vec![
            ("shell".to_string(), Some(json!("ls")), "files".to_string()),
            (
                "mcp_github_tool_search".to_string(),
                Some(json!("a")),
                "files".to_string(),
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_post_hook_runs_only_after_a_successful_run() {
        let fixture = MockHooks::default();

        call(&fixture, shell_call(), async |_| {
            Ok(ToolRun::Denied(ToolOutput::text("denied")))
        })
        .await;
        call(&fixture, shell_call(), async |_| {
            Err(anyhow::anyhow!("failed"))
        })
        .await;
        call(&fixture, shell_call(), async |_| {
            Ok(ToolRun::Executed(ToolOutput::text("error").is_error(true)))
        })
        .await;

        let actual = event_names(&fixture.events());
        let expected = vec!["pre", "pre", "pre"];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_wrong_arguments_fail_without_a_hook() {
        let fixture = MockHooks::default();

        let result = call(&fixture, ToolCallFull::new("shell"), executed).await;

        let actual = (result.is_error(), fixture.events());
        let expected = (true, vec![]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_prompt_text() {
        let command = UserCommand::new(
            "fix",
            Template::new("Fix it"),
            vec!["a".to_string(), "b".to_string()],
        );
        let fixture = [
            Event::new("Hello"),
            Event::new("Hello").additional_context("piped"),
            Event::from(command),
            Event::empty(),
        ];

        let actual = fixture.map(|event| prompt_text(&event));

        let expected = [
            Some("Hello".to_string()),
            Some("Hello\n\npiped".to_string()),
            Some("/fix a b".to_string()),
            None,
        ];
        assert_eq!(actual, expected);
    }

    async fn submit(
        outcome: CommandHookOutcome,
        mut event: Event,
    ) -> (Result<Vec<String>, String>, Option<String>, usize) {
        let services = MockHooks::new([outcome]);
        let actual = submit_prompt(
            &services,
            &Conversation::generate(),
            AgentId::new("muse"),
            &mut event,
        )
        .await
        .map_err(|err| err.to_string());
        (actual, event.additional_context, services.events().len())
    }

    #[tokio::test]
    async fn test_context_of_a_prompt_hook_keeps_the_piped_text() {
        let outcome = CommandHookOutcome::default()
            .context("branch: main")
            .warnings(vec!["slow".to_string()]);
        let event = Event::new("Hello").additional_context("piped");

        let actual = submit(outcome, event).await;

        let expected = (
            Ok(vec!["slow".to_string()]),
            Some("piped\n\nbranch: main".to_string()),
            1,
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_blocked_prompt_is_an_error() {
        let outcome = CommandHookOutcome::default().block("No secrets");

        let actual = submit(outcome, Event::new("Hello")).await;

        let expected = (
            Err("Prompt blocked by a hook: No secrets".to_string()),
            None,
            1,
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_resume_runs_no_prompt_hook() {
        let outcome = CommandHookOutcome::default().block("No secrets");

        let actual = submit(outcome, Event::empty()).await;

        let expected = (Ok(vec![]), None, 0);
        assert_eq!(actual, expected);
    }
}
