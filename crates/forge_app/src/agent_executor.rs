use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use anyhow::Context as _;
use convert_case::{Case, Casing};
use forge_domain::{
    Agent, AgentId, AgentThread, ChatRequest, ChatResponse, ChatResponseContent, Context,
    ContextMessage, Conversation, ConversationId, Event, MAX_SUBAGENT_LEVEL, ModelId,
    SubagentEvent, TitleFormat, ToolCallContext, ToolName, ToolOutput,
};
use forge_stream::MpscStream;
use forge_template::Element;
use futures::StreamExt;

use crate::error::Error;
use crate::{AgentRegistry, ConversationService, EnvironmentInfra, Services};

/// Tells the model that it is a fork. The history alone looks as if it were
/// still the caller.
const FORK_NOTICE: &str = "You are a fork: a copy of the agent above, started for one task. \
The conversation so far is background that you share with the original agent, which waits \
for your result and then goes on with the rest of the work itself. Do only the task below, do not \
continue the earlier work and do not start another fork. Your last message is the only thing that \
the original agent gets from you, so put the complete result into it.";

/// Sessions of subagents that are working now. Every subagent has its own
/// executor, so this is kept for the whole process.
static RUNNING: LazyLock<Mutex<HashSet<ConversationId>>> = LazyLock::new(Default::default);

fn running() -> MutexGuard<'static, HashSet<ConversationId>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps a session from running twice at the same time, because both runs would
/// overwrite the history of each other.
struct RunningSession(ConversationId);

impl RunningSession {
    /// # Errors
    /// Fails when the session is still working.
    fn start(id: ConversationId) -> Result<Self, Error> {
        if running().insert(id) {
            Ok(Self(id))
        } else {
            Err(Error::SessionBusy { id })
        }
    }
}

impl Drop for RunningSession {
    fn drop(&mut self) {
        running().remove(&self.0);
    }
}

/// Returns the conversation of a fork: the context of the caller and the task.
///
/// # Arguments
///
/// * `source` - The context of the last request of the caller
/// * `files_accessed` - The files that the caller has read
/// * `model` - The model of the caller
/// * `task` - The task of the fork
fn fork_conversation(
    source: &Context,
    files_accessed: HashSet<String>,
    model: &ModelId,
    task: &str,
) -> Conversation {
    let mut context = source.clone().initiator("agent".to_string()).fork(true);
    // The caller has already counted the tokens of its requests
    for entry in &mut context.messages {
        entry.usage = None;
    }
    let message = Element::new("fork")
        .append(Element::new("notice").text(FORK_NOTICE))
        .append(Element::new("task").cdata(task));
    let context = context.add_message(ContextMessage::user(message.render(), Some(model.clone())));

    let mut conversation = Conversation::generate()
        .title(task.to_string())
        .context(context);
    conversation.metrics.files_accessed = files_accessed;
    conversation
}

/// Checks that a stored conversation can be continued with a new task. A fork
/// cannot, because another agent could send the copied history to another
/// provider.
///
/// # Errors
/// Fails when the conversation is a fork.
fn ensure_resumable(conversation: &Conversation) -> Result<(), Error> {
    match &conversation.context {
        Some(context) if context.fork => Err(Error::ForkFinished { id: conversation.id }),
        _ => Ok(()),
    }
}

pub(crate) fn agent_title(agent_id: &AgentId, kind: &str) -> String {
    let name = agent_id.as_str().to_case(Case::UpperSnake);
    format!("{name} [{kind}]")
}

/// Shows the title of a subagent. With a thread the UI makes it from the event
/// `Started`.
///
/// # Errors
/// Fails when the UI no longer receives messages.
async fn send_title(
    ctx: &ToolCallContext,
    agent_id: &AgentId,
    kind: &str,
    task: &str,
) -> anyhow::Result<()> {
    if ctx.thread().is_some() {
        return Ok(());
    }
    ctx.send_tool_input(TitleFormat::debug(agent_title(agent_id, kind)).sub_title(task))
        .await
}

/// Creates the thread of a subagent and reports its start, if the caller has a
/// thread.
///
/// # Errors
/// Fails when the UI no longer receives messages.
async fn start_thread(
    ctx: &ToolCallContext,
    agent: &AgentId,
    task: &str,
    is_fork: bool,
) -> anyhow::Result<Option<AgentThread>> {
    let Some(parent) = ctx.thread() else {
        return Ok(None);
    };
    let thread = parent.child();
    let event = SubagentEvent::Started {
        parent: parent.id,
        agent: agent.clone(),
        task: task.to_string(),
        is_fork,
    };
    ctx.send(ChatResponse::Subagent { thread: thread.id, event })
        .await?;
    Ok(Some(thread))
}

/// Reports the end of a subagent.
///
/// # Errors
/// Fails when the UI no longer receives messages.
async fn send_finished(
    ctx: &ToolCallContext,
    thread: Option<AgentThread>,
    conversation_id: ConversationId,
    is_error: bool,
) -> anyhow::Result<()> {
    // An attached subagent also has to leave the status line
    if !thread.is_some_and(|thread| thread.is_detached) {
        let finished = ChatResponse::SubagentFinished { conversation_id };
        ctx.send(in_thread(finished, thread)).await?;
    }
    if let Some(AgentThread { id: thread, .. }) = thread {
        let event = SubagentEvent::Finished { is_error };
        ctx.send(ChatResponse::Subagent { thread, event }).await?;
    }
    Ok(())
}

fn in_thread(message: ChatResponse, thread: Option<AgentThread>) -> ChatResponse {
    match thread {
        Some(AgentThread { id: thread, .. }) => {
            let event = SubagentEvent::Response(Box::new(message));
            ChatResponse::Subagent { thread, event }
        }
        None => message,
    }
}

/// Returns what the caller of a subagent sends to the UI for an event of the
/// subagent. With a detached thread this is every event, otherwise only a part
/// of them.
fn forwarded(
    message: ChatResponse,
    thread: Option<AgentThread>,
    conversation_id: ConversationId,
) -> Option<ChatResponse> {
    // Subagents can start subagents of their own
    if matches!(message, ChatResponse::Subagent { .. }) {
        return Some(message);
    }
    if thread.is_some_and(|thread| thread.is_detached) {
        return Some(in_thread(message, thread));
    }
    let message = match message {
        ChatResponse::TaskMessage { content: ChatResponseContent::ToolOutput(_) }
            if thread.is_some() =>
        {
            Some(message)
        }
        ChatResponse::TaskMessage { content: ChatResponseContent::ToolInput(_) }
        | ChatResponse::SubagentContextUsage { .. }
        | ChatResponse::SubagentGenerationSpeed { .. }
        | ChatResponse::SubagentFinished { .. }
        | ChatResponse::Subagent { .. }
        | ChatResponse::ToolCallStart { .. }
        | ChatResponse::ToolCallEnd(_)
        | ChatResponse::RetryAttempt { .. } => Some(message),
        ChatResponse::ContextUsage { tokens, context_window, .. } => {
            Some(ChatResponse::SubagentContextUsage { conversation_id, tokens, context_window })
        }
        ChatResponse::GenerationSpeed { speed } => {
            Some(ChatResponse::SubagentGenerationSpeed { conversation_id, speed })
        }
        ChatResponse::TaskMessage { .. }
        | ChatResponse::TaskReasoning { .. }
        | ChatResponse::TaskComplete
        // Only the main agent sends it
        | ChatResponse::CommandOutput(_)
        // The output of the tool already shows these to the user
        | ChatResponse::FileChanged(_)
        | ChatResponse::TodosChanged(_)
        | ChatResponse::Interrupt { .. } => None,
    };
    message.map(|message| in_thread(message, thread))
}

/// Checks whether a tool call starts or ends, also one of a nested subagent. A
/// call that is announced again after its title has already started.
fn is_tool_event(message: &ChatResponse) -> bool {
    match message {
        ChatResponse::ToolCallStart { has_title, .. } => !has_title,
        ChatResponse::ToolCallEnd(_) => true,
        ChatResponse::Subagent { event: SubagentEvent::Response(message), .. } => {
            is_tool_event(message)
        }
        _ => false,
    }
}

#[derive(Clone)]
pub struct AgentExecutor<S> {
    services: Arc<S>,
}

impl<S: Services + EnvironmentInfra<Config = forge_config::ForgeConfig>> AgentExecutor<S> {
    pub fn new(services: Arc<S>) -> Self {
        Self { services }
    }

    /// Returns the level of an agent that the caller starts.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::TooManyLevels`] when it would be nested too deep,
    /// which only the experiment `agent_environments` limits.
    fn next_level(&self, ctx: &ToolCallContext) -> anyhow::Result<u8> {
        let level = ctx.next_subagent_level();
        if level > MAX_SUBAGENT_LEVEL && self.services.get_config()?.agent_environments {
            return Err(Error::TooManyLevels { limit: MAX_SUBAGENT_LEVEL }.into());
        }
        Ok(level)
    }

    /// Finds the agent that another agent calls by this name, also when it is
    /// the former name of the default agent.
    ///
    /// # Arguments
    ///
    /// * `caller` - The agent that calls the other one
    /// * `name` - The name that the caller uses
    ///
    /// # Errors
    ///
    /// Fails when the agents cannot be read, and with
    /// [`Error::AgentNotCallable`] when the caller has no such agent. Only the
    /// experiment `agent_environments` checks this before the start.
    pub async fn callable_agent(&self, caller: &Agent, name: &str) -> anyhow::Result<AgentId> {
        let wanted = AgentId::new(name);
        if !self.services.get_config()?.agent_environments {
            return Ok(wanted);
        }
        let agents = caller.callable_agents(self.services.get_agents().await?);
        if agents.iter().any(|agent| agent.id == wanted) {
            return Ok(wanted);
        }
        let mut available = agents
            .iter()
            .map(|agent| agent.id.as_str())
            .collect::<Vec<_>>();
        available.sort_unstable();
        let available = available.join(", ");
        Err(Error::AgentNotCallable { name: name.to_string(), available }.into())
    }

    /// Executes an agent tool call by creating a new chat request for the
    /// specified agent. If conversation_id is provided, the agent will reuse
    /// that conversation, maintaining context across invocations. Otherwise,
    /// a new conversation is created. The text of the result has the ID of the
    /// conversation.
    ///
    /// # Errors
    ///
    /// Fails when the agent would be nested too deep, when the conversation
    /// does not exist, belongs to another agent, cannot be continued or is
    /// still working, and when the agent ends without an answer.
    pub async fn execute(
        &self,
        agent_id: AgentId,
        task: String,
        ctx: &ToolCallContext,
        conversation_id: Option<ConversationId>,
    ) -> anyhow::Result<ToolOutput> {
        let level = self.next_level(ctx)?;
        send_title(ctx, &agent_id, "Agent", &task).await?;

        let id = conversation_id.unwrap_or_else(ConversationId::generate);
        let _running = RunningSession::start(id)?;
        let binds_sessions = self.services.get_config()?.agent_environments;
        // The subagent works where its caller works
        let worktree = ctx.active_worktree()?;
        // Reuse existing conversation if provided, otherwise create a new one
        let conversation = if let Some(conversation_id) = conversation_id {
            let conversation = self
                .services
                .conversation_service()
                .find_conversation(&conversation_id)
                .await?
                .ok_or(Error::ConversationNotFound { id: conversation_id })?;
            ensure_resumable(&conversation)?;
            let agent = conversation.metrics.subagent.as_ref();
            if binds_sessions && agent.is_some_and(|agent| *agent != agent_id) {
                return Err(Error::SessionOfOtherAgent { id: conversation_id }.into());
            }
            self.services
                .conversation_service()
                .modify_conversation(&conversation_id, |conversation| {
                    conversation.metrics.change_worktree(worktree)
                })
                .await?;
            conversation
        } else {
            // Create context with agent initiator since it's spawned by a
            // parent agent This is crucial for GitHub Copilot
            // billing optimization
            let context = forge_domain::Context::default().initiator("agent".to_string());
            let mut conversation = Conversation::new(id)
                .title(task.clone())
                .context(context.clone());
            conversation.metrics.worktree = worktree;
            conversation.metrics.subagent = binds_sessions.then(|| agent_id.clone());
            self.services
                .conversation_service()
                .upsert_conversation(conversation.clone())
                .await?;
            conversation
        };

        let thread = start_thread(ctx, &agent_id, &task, false).await?;
        let output = self
            .run(agent_id, task, ctx, conversation.id, thread, level)
            .await;
        send_finished(ctx, thread, conversation.id, output.is_err()).await?;
        output.map(ToolOutput::with_session_ids)
    }

    /// Runs the task in the conversation of the subagent, forwards its events
    /// and returns its answer.
    ///
    /// # Errors
    ///
    /// Fails when the chat fails, is interrupted or ends without an answer.
    async fn run(
        &self,
        agent_id: AgentId,
        task: String,
        ctx: &ToolCallContext,
        conversation_id: ConversationId,
        thread: Option<AgentThread>,
        level: u8,
    ) -> anyhow::Result<ToolOutput> {
        // Execute the request through the ForgeApp
        let app = crate::ForgeApp::new(self.services.clone()).subagent_level(level);
        let mut request = ChatRequest::new(Event::new(task.clone()), conversation_id);
        request.thread = thread;
        let response_stream = app.chat(agent_id.clone(), request).await?;
        Self::collect(
            response_stream,
            agent_id,
            task,
            ctx,
            conversation_id,
            thread,
        )
        .await
    }

    /// Runs a task in a copy of the conversation of the caller. The copy is
    /// the context of the last request of the caller with one more message, so
    /// the provider can reuse its prompt cache.
    ///
    /// # Arguments
    ///
    /// * `agent` - The agent of the caller, which also runs the fork
    /// * `task` - The task of the fork
    /// * `ctx` - The tool context of the caller
    /// * `source` - The context of the last request of the caller
    ///
    /// # Errors
    ///
    /// Fails when the fork would be nested too deep, and when the chat fails,
    /// is interrupted or ends without an answer.
    pub async fn fork(
        &self,
        agent: &Agent,
        task: String,
        ctx: &ToolCallContext,
        source: &Context,
    ) -> anyhow::Result<ToolOutput> {
        let level = self.next_level(ctx)?;
        send_title(ctx, &agent.id, "Fork", &task).await?;

        let files_accessed = ctx.with_metrics(|metrics| metrics.files_accessed.clone())?;
        let mut conversation = fork_conversation(source, files_accessed, &agent.model, &task);
        conversation.metrics.worktree = ctx.active_worktree()?;
        let conversation_id = conversation.id;
        self.services
            .conversation_service()
            .upsert_conversation(conversation.clone())
            .await?;

        let thread = start_thread(ctx, &agent.id, &task, true).await?;
        let app = crate::ForgeApp::new(self.services.clone()).subagent_level(level);
        let output = match app
            .resume_prepared(conversation, agent.clone(), thread)
            .await
        {
            Ok(stream) => {
                let agent_id = agent.id.clone();
                Self::collect(stream, agent_id, task, ctx, conversation_id, thread).await
            }
            Err(error) => Err(error),
        };
        send_finished(ctx, thread, conversation_id, output.is_err()).await?;
        output
    }

    /// Forwards the events of a subagent and returns its answer.
    ///
    /// # Errors
    ///
    /// Fails when the chat fails, is interrupted or ends without an answer.
    async fn collect(
        mut response_stream: MpscStream<anyhow::Result<ChatResponse>>,
        agent_id: AgentId,
        task: String,
        ctx: &ToolCallContext,
        conversation_id: ConversationId,
        thread: Option<AgentThread>,
    ) -> anyhow::Result<ToolOutput> {
        // Collect responses from the agent
        let mut output = String::new();
        while let Some(message) = response_stream.next().await {
            let message = message?;
            if is_tool_event(&message) {
                output.clear();
            }
            let mut interruption = None;
            match &message {
                ChatResponse::TaskMessage {
                    content: ChatResponseContent::Markdown { text, partial },
                } => {
                    if *partial {
                        output.push_str(text);
                    } else {
                        output = text.to_string();
                    }
                }
                ChatResponse::Interrupt { reason } => interruption = Some(reason.clone()),
                _ => {}
            }
            if let Some(message) = forwarded(message, thread, conversation_id) {
                ctx.send(message).await?;
            }
            if let Some(reason) = interruption {
                return Err(Error::AgentToolInterrupted(reason)).context(format!(
                    "Tool call to '{}' failed.\n\
                     Note: This is an AGENTIC tool (powered by an LLM), not a traditional function.\n\
                     The failure occurred because the underlying LLM did not behave as expected.\n\
                     This is typically caused by model limitations, prompt issues, or reaching safety limits.",
                    agent_id.as_str()
                ));
            }
        }
        if !output.is_empty() {
            // Create tool output
            Ok(ToolOutput::ai(
                conversation_id,
                Element::new("task_completed")
                    .attr("task", &task)
                    .append(Element::new("output").text(output)),
            ))
        } else {
            Err(Error::EmptyToolResponse.into())
        }
    }

    /// Checks whether a tool name refers to an agent, also to one that the
    /// caller cannot call.
    ///
    /// # Arguments
    ///
    /// * `tool_name` - The name of the tool
    ///
    /// # Errors
    ///
    /// Fails when the agents cannot be read.
    pub async fn contains_tool(&self, tool_name: &ToolName) -> anyhow::Result<bool> {
        let id = AgentId::new(tool_name);
        let agents = self.services.get_agents().await?;
        Ok(agents.iter().any(|agent| agent.id == id))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use forge_config::ForgeConfig;
    use forge_domain::{
        Category, ChatCompletionMessage, Compact, Content, FinishReason, InputModality, Model,
        OutputDisplay, ProviderId, ThreadId, ToolCallFull, ToolCallId, ToolResult, ToolValue,
        Usage,
    };
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::test_services::{OFFLINE_PROVIDER, Parts, Reply, TestServices};

    fn source() -> Context {
        Context::default()
            .conversation_id(ConversationId::generate())
            .add_message(ContextMessage::system("system"))
            .add_message(ContextMessage::user("question", None))
    }

    #[test]
    fn test_fork_only_adds_the_task() {
        let model = ModelId::new("test-model");
        let source = source();
        let mut fixture = source.clone();
        fixture.messages[1].usage = Some(Usage::default());

        let actual = fork_conversation(&fixture, HashSet::new(), &model, "a < b, x[y[0]]> 1");

        let message = format!(
            "<fork>\n<notice>{FORK_NOTICE}</notice>\n<task><![CDATA[a < b, x[y[0]]> 1]]></task>\n</fork>"
        );
        let expected = source
            .initiator("agent".to_string())
            .fork(true)
            .add_message(ContextMessage::user(message, Some(model)));
        assert_eq!(actual.context, Some(expected));
    }

    #[test]
    fn test_fork_knows_the_files_that_the_caller_has_read() {
        let fixture = HashSet::from(["/project/main.rs".to_string()]);
        let model = ModelId::new("test-model");

        let actual = fork_conversation(&source(), fixture.clone(), &model, "task");

        assert_eq!(actual.metrics.files_accessed, fixture);
    }

    #[test]
    fn test_only_a_fork_cannot_be_resumed() {
        let model = ModelId::new("test-model");
        let fork = fork_conversation(&source(), HashSet::new(), &model, "task");
        let mut fork_clone = fork.clone();
        fork_clone.id = ConversationId::generate();
        let fresh = Conversation::generate().context(source().initiator("agent".to_string()));
        let mut fresh_clone = fresh.clone();
        fresh_clone.id = ConversationId::generate();
        let fixture = [&fork, &fork_clone, &fresh, &fresh_clone];

        let actual = fixture.map(|conversation| {
            ensure_resumable(conversation)
                .err()
                .map(|error| error.to_string())
        });

        let expected = [
            Some(Error::ForkFinished { id: fork.id }.to_string()),
            Some(Error::ForkFinished { id: fork_clone.id }.to_string()),
            None,
            None,
        ];
        assert_eq!(actual, expected);
    }

    fn agent(id: AgentId) -> Agent {
        Agent::new(id, ProviderId::ANTHROPIC, ModelId::new("test-model"))
            .tool_supported(true)
            .tools(vec![ToolName::new("task"), ToolName::new("shell")])
    }

    fn config() -> ForgeConfig {
        ForgeConfig::default()
            .fork_subagent(true)
            .max_parallel_file_reads(1usize)
            .tool_timeout_secs(60u64)
            .max_stdout_prefix_lines(10usize)
            .max_stdout_suffix_lines(10usize)
            .max_stdout_line_chars(100usize)
    }

    fn config_with_environments() -> ForgeConfig {
        config().agent_environments(true)
    }

    /// Services with a main agent, a helper, and an agent that cannot start.
    fn services() -> Parts {
        let mut offline = agent(AgentId::new("offline"));
        offline.provider = OFFLINE_PROVIDER;
        Parts::default()
            .agents(vec![
                agent(AgentId::WISSETTY),
                agent(AgentId::new("helper")),
                offline,
            ])
            .config(config())
            .pieces(vec!["one\n", "two\n"])
            .exit_code(0)
    }

    /// Services whose main agent can also call the helper directly.
    fn services_with_agent_tool() -> Parts {
        let mut main = agent(AgentId::WISSETTY);
        main.tools
            .get_or_insert_default()
            .push(ToolName::new("helper"));
        services().agents(vec![main, agent(AgentId::new("helper"))])
    }

    fn call(name: &str, arguments: serde_json::Value) -> Reply {
        let call = ToolCallFull::new(name)
            .call_id(ToolCallId::generate())
            .arguments(arguments);
        Ok(vec![
            ChatCompletionMessage::assistant(Content::part("I call a tool"))
                .reasoning(Content::part("hm"))
                .add_tool_call(call),
        ])
    }

    fn task(agent: &str, tasks: &[&str]) -> Reply {
        call("task", json!({"agent_id": agent, "tasks": tasks}))
    }

    /// Continues the session of a helper.
    fn resume(id: ConversationId, task: &str) -> Reply {
        let id = id.to_string();
        call(
            "task",
            json!({"agent_id": "helper", "tasks": [task], "session_id": id}),
        )
    }

    fn fork(tasks: &[&str]) -> Reply {
        let agent = AgentId::WISSETTY;
        call(
            "task",
            json!({"agent_id": agent.as_str(), "tasks": tasks, "context": "fork"}),
        )
    }

    fn shell() -> Reply {
        call("shell", json!({"command": "ls"}))
    }

    fn answer(text: &str) -> Reply {
        Ok(vec![
            ChatCompletionMessage::assistant(Content::part(text)).finish_reason(FinishReason::Stop),
        ])
    }

    /// What the UI gets for a prompt.
    #[derive(Default)]
    struct Shown {
        events: Vec<String>,
        threads: HashMap<ThreadId, String>,
    }

    impl Shown {
        /// Describes an event. A thread has the name of its task.
        fn describe(&mut self, response: ChatResponse) -> String {
            match response {
                ChatResponse::TaskMessage { content: ChatResponseContent::ToolInput(title) } => {
                    let task = title.sub_title.unwrap_or_default();
                    let kind = match title.category {
                        Category::Error => "failed",
                        Category::Completion => "completed",
                        _ => "title",
                    };
                    format!("{kind} {} {task}", title.title)
                }
                ChatResponse::TaskMessage { content } => format!("text {}", content.as_str()),
                ChatResponse::TaskReasoning { content } => format!("reasoning {content}"),
                ChatResponse::TaskComplete => "complete".to_string(),
                ChatResponse::ContextUsage { .. } => "context".to_string(),
                ChatResponse::SubagentContextUsage { .. } => "subagent context".to_string(),
                ChatResponse::GenerationSpeed { .. } => "speed".to_string(),
                ChatResponse::SubagentGenerationSpeed { .. } => "subagent speed".to_string(),
                ChatResponse::SubagentFinished { .. } => "subagent finished".to_string(),
                ChatResponse::ToolCallStart { tool_call, notifier, has_title, .. } => {
                    notifier.notify_one();
                    let kind = if has_title { "wait" } else { "start" };
                    format!("{kind} {}", tool_call.name)
                }
                ChatResponse::CommandOutput(piece) => format!("output {}", piece.trim()),
                ChatResponse::ToolCallEnd(result) => format!("end {}", result.name),
                ChatResponse::FileChanged(change) => format!("changed {}", change.path.display()),
                ChatResponse::TodosChanged(todos) => format!("todos {}", todos.len()),
                ChatResponse::RetryAttempt { .. } => "retry".to_string(),
                ChatResponse::Interrupt { .. } => "interrupt".to_string(),
                ChatResponse::Subagent { thread, event } => {
                    let event = match event {
                        SubagentEvent::Started { parent, agent, task, is_fork } => {
                            let kind = if is_fork { "fork" } else { "agent" };
                            let parent = self.threads[&parent].clone();
                            let previous = self.threads.insert(thread, task);
                            assert!(previous.is_none());
                            format!("started {kind} {agent} by {parent}")
                        }
                        SubagentEvent::Response(response) => self.describe(*response),
                        SubagentEvent::CommandOutput(piece) => format!("output {}", piece.trim()),
                        SubagentEvent::Finished { is_error } => format!("finished {is_error}"),
                    };
                    format!("[{}] {event}", self.threads[&thread])
                }
            }
        }
    }

    fn detached() -> AgentThread {
        AgentThread::new(ThreadId::generate()).is_detached(true)
    }

    fn attached() -> AgentThread {
        AgentThread::new(ThreadId::generate())
    }

    /// Runs the prompt for the main agent. Returns the events and the
    /// results of its tool calls.
    async fn run(
        services: &TestServices,
        thread: Option<AgentThread>,
    ) -> (Vec<String>, Vec<ToolResult>) {
        let conversation = Conversation::generate().title("test".to_string());
        services
            .upsert_conversation(conversation.clone())
            .await
            .unwrap();
        let mut request = ChatRequest::new(Event::new("main prompt"), conversation.id);
        request.thread = thread;
        send(services, request).await
    }

    /// Sends the prompt to the main agent. Returns the events and the results
    /// of all tool calls in its conversation.
    async fn send(services: &TestServices, request: ChatRequest) -> (Vec<String>, Vec<ToolResult>) {
        let (id, thread) = (request.conversation_id, request.thread);
        let mut shown = Shown::default();
        if let Some(thread) = thread {
            shown.threads.insert(thread.id, "main".to_string());
        }

        let app = crate::ForgeApp::new(Arc::new(services.clone()));
        let mut stream = app.chat(AgentId::WISSETTY, request).await.unwrap();
        while let Some(response) = stream.next().await {
            let event = shown.describe(response.unwrap());
            shown.events.push(event);
        }

        (shown.events, results(services, &id))
    }

    /// Returns the results of all tool calls in the conversation.
    fn results(services: &TestServices, id: &ConversationId) -> Vec<ToolResult> {
        let context = services.saved(id).context.unwrap();
        let messages = context.messages.iter();
        messages
            .filter_map(|message| match &message.message {
                ContextMessage::Tool(result) => Some(result.clone()),
                _ => None,
            })
            .collect()
    }

    /// Returns the events of the thread with the task.
    fn of_thread(events: &[String], task: &str) -> Vec<String> {
        let prefix = format!("[{task}] ");
        events
            .iter()
            .filter_map(|event| event.strip_prefix(&prefix))
            .map(str::to_string)
            .collect()
    }

    fn with_command(start: Reply) -> TestServices {
        TestServices::new(
            services()
                .replies("main prompt", [start, answer("done")])
                .replies("look", [shell(), answer("found")]),
        )
    }

    /// Returns the texts of the results with `ID` as the ID of each session.
    fn texts(results: &[ToolResult]) -> Vec<(bool, String)> {
        results
            .iter()
            .flat_map(|result| {
                let values = result.output.values.iter();
                values.filter_map(|value| {
                    let mut text = value.as_str()?.to_string();
                    if let ToolValue::AI { conversation_id, .. } = value {
                        text = text.replace(&conversation_id.to_string(), "ID");
                    }
                    Some((result.is_error(), text))
                })
            })
            .collect()
    }

    const MAIN_CALL: [&str; 4] = ["context", "reasoning hm", "text I call a tool", "speed"];
    const MAIN_ANSWER: [&str; 4] = ["context", "text done", "speed", "complete"];

    #[tokio::test]
    async fn test_task_sends_every_event_with_its_thread() {
        let fixture = with_command(task("helper", &["look"]));

        let (actual, _) = run(&fixture, Some(detached())).await;

        let expected = [
            &MAIN_CALL[..],
            &[
                "[look] started agent helper by main",
                "[look] context",
                "[look] reasoning hm",
                "[look] text I call a tool",
                "[look] speed",
                "[look] start shell",
                "[look] title Execute [bash] ls",
                "[look] output one",
                "[look] output two",
                "[look] end shell",
                "[look] context",
                "[look] text found",
                "[look] speed",
                "[look] complete",
                "[look] finished false",
            ],
            &MAIN_ANSWER,
        ]
        .concat();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fork_sends_every_event_with_its_thread() {
        let fixture = with_command(fork(&["look"]));

        let (actual, _) = run(&fixture, Some(detached())).await;

        let expected = [
            &MAIN_CALL[..],
            &[
                "[look] started fork wissetty by main",
                "[look] context",
                "[look] reasoning hm",
                "[look] text I call a tool",
                "[look] speed",
                "[look] start shell",
                "[look] title Execute [bash] ls",
                "[look] output one",
                "[look] output two",
                "[look] end shell",
                "[look] context",
                "[look] text found",
                "[look] speed",
                "[look] complete",
                "[look] finished false",
            ],
            &MAIN_ANSWER,
        ]
        .concat();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_events_without_a_thread() {
        let fixture = [
            ("title HELPER [Agent] look", task("helper", &["look"])),
            ("title WISSETTY [Fork] look", fork(&["look"])),
        ];

        for (title, start) in fixture {
            let (actual, _) = run(&with_command(start), None).await;

            let expected = [
                &MAIN_CALL[..],
                &[
                    title,
                    "subagent context",
                    "subagent speed",
                    "start shell",
                    "title Execute [bash] ls",
                    "end shell",
                    "subagent context",
                    "subagent speed",
                    "subagent finished",
                ],
                &MAIN_ANSWER,
            ]
            .concat();
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_only_commands_of_detached_subagents_send_their_output() {
        let thread = Some(detached());
        let fixture = [
            (thread, shell()),
            (None, task("helper", &["look"])),
            (Some(attached()), task("helper", &["look"])),
            (thread, task("helper", &["look"])),
            (thread, fork(&["look"])),
        ];

        let mut actual = Vec::new();
        for (thread, start) in fixture {
            let services = with_command(start);
            run(&services, thread).await;
            actual.extend(services.has_sender());
        }

        let expected = vec![false, false, false, true, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_a_thread_counts_the_agents_above_it() {
        let fixture = detached();

        let actual = fixture.child().child();

        let expected = AgentThread { id: actual.id, depth: 2, is_detached: true };
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_attached_subagents_send_a_part_of_their_events_with_the_thread() {
        let fixture = TestServices::new(
            services()
                .replies("main prompt", [task("helper", &["look"]), answer("done")])
                .replies("look", [task("helper", &["deeper"]), answer("found")])
                .replies("deeper", [shell(), answer("deep")]),
        );

        let (actual, _) = run(&fixture, Some(attached())).await;

        let expected = [
            &MAIN_CALL[..],
            &[
                "[look] started agent helper by main",
                "[look] subagent context",
                "[look] subagent speed",
                "[deeper] started agent helper by look",
                "[deeper] subagent context",
                "[deeper] subagent speed",
                "[deeper] start shell",
                "[deeper] title Execute [bash] ls",
                "[deeper] end shell",
                "[deeper] subagent context",
                "[deeper] subagent speed",
                "[deeper] subagent finished",
                "[deeper] finished false",
                "[look] subagent context",
                "[look] subagent speed",
                "[look] subagent finished",
                "[look] finished false",
            ],
            &MAIN_ANSWER,
        ]
        .concat();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_only_threads_get_the_output_of_a_tool() {
        let output = || ChatResponse::TaskMessage {
            content: ChatResponseContent::ToolOutput("a".to_string()),
        };
        let fixture = [None, Some(attached()), Some(detached())];

        let actual =
            fixture.map(|thread| forwarded(output(), thread, ConversationId::generate()).is_some());

        let expected = [false, true, true];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_nested_subagent_keeps_its_own_thread() {
        let fixture = TestServices::new(
            services()
                .replies("main prompt", [task("helper", &["look"]), answer("done")])
                .replies("look", [task("helper", &["deeper"]), answer("found")])
                .replies("deeper", [shell(), answer("deep")]),
        );

        let (actual, _) = run(&fixture, Some(detached())).await;

        let expected = [
            &MAIN_CALL[..],
            &[
                "[look] started agent helper by main",
                "[look] context",
                "[look] reasoning hm",
                "[look] text I call a tool",
                "[look] speed",
                "[deeper] started agent helper by look",
                "[deeper] context",
                "[deeper] reasoning hm",
                "[deeper] text I call a tool",
                "[deeper] speed",
                "[deeper] start shell",
                "[deeper] title Execute [bash] ls",
                "[deeper] output one",
                "[deeper] output two",
                "[deeper] end shell",
                "[deeper] context",
                "[deeper] text deep",
                "[deeper] speed",
                "[deeper] complete",
                "[deeper] finished false",
                "[look] context",
                "[look] text found",
                "[look] speed",
                "[look] complete",
                "[look] finished false",
            ],
            &MAIN_ANSWER,
        ]
        .concat();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_subagent_that_fails_is_finished_with_an_error() {
        let offline = || {
            TestServices::new(
                services().replies("main prompt", [task("offline", &["look"]), answer("done")]),
            )
        };
        let failing = |start| {
            TestServices::new(
                services()
                    .replies("main prompt", [start, answer("done")])
                    .replies("look", [Err("no connection")]),
            )
        };
        let fixture = [
            offline(),
            failing(task("helper", &["look"])),
            failing(fork(&["look"])),
        ];

        let mut actual = Vec::new();
        for services in fixture {
            let (events, results) = run(&services, Some(detached())).await;
            let is_error = results.iter().all(ToolResult::is_error);
            actual.push((of_thread(&events, "look"), is_error));
        }

        let run = |agent: &str, events: &[&str]| {
            let started = format!("started {agent} by main");
            let events = [&[started.as_str()], events, &["finished true"]].concat();
            (events.into_iter().map(str::to_string).collect(), true)
        };
        let expected = vec![
            run("agent offline", &[]),
            run("agent helper", &["context"]),
            run("fork wissetty", &["context"]),
        ];
        assert_eq!(actual, expected);
    }

    /// Text of the result of a task that cannot reach the model.
    const BAD: &str =
        "<task_failed>\n<task>bad</task>\n<cause>no connection</cause>\n</task_failed>";

    #[tokio::test]
    async fn test_failed_task_keeps_the_results_of_the_others() {
        let tasks = ["bad", "good"];
        let session = "\n\n<session_id>ID</session_id>";
        let fixture = [
            (task("helper", &tasks), session),
            (fork(&tasks), ""),
            (call("helper", json!({"tasks": tasks})), session),
        ];

        for (start, session) in fixture {
            let services = TestServices::new(
                services_with_agent_tool()
                    .replies("main prompt", [start, answer("done")])
                    .replies("good", [answer("found")])
                    .replies("bad", [Err("no connection")]),
            );

            let (_, results) = run(&services, None).await;
            let actual = texts(&results);

            let good =
                "<task_completed\n  task=\"good\"\n>\n<output>found</output>\n</task_completed>";
            let expected = vec![
                (false, BAD.to_string()),
                (false, format!("{good}{session}")),
            ];
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_call_is_an_error_when_all_tasks_fail() {
        let fixture = TestServices::new(
            services()
                .replies(
                    "main prompt",
                    [task("helper", &["bad", "worse"]), answer("done")],
                )
                .replies("bad", [Err("no connection")])
                .replies("worse", [Err("no answer")]),
        );

        let (_, results) = run(&fixture, None).await;
        let mut actual = texts(&results);
        // The last text is the note with the remaining attempts
        actual.pop();

        let worse = "<task_failed>\n<task>worse</task>\n<cause>no answer</cause>\n</task_failed>";
        let expected = vec![(true, BAD.to_string()), (true, worse.to_string())];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_interruption_is_shown_before_the_end_of_the_thread() {
        let mut fixture =
            services().replies("main prompt", [task("limited", &["look"]), answer("done")]);
        fixture = fixture
            .replies("look", [shell()])
            .agent(agent(AgentId::new("limited")).max_requests_per_turn(1usize));

        let (events, _) = run(&TestServices::new(fixture), Some(detached())).await;
        let actual = of_thread(&events, "look").split_off(9);

        let expected = ["end shell", "interrupt", "finished true"];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_result_of_the_tool_does_not_depend_on_the_thread() {
        let nested = || {
            TestServices::new(
                services()
                    .replies("main prompt", [task("helper", &["look"]), answer("done")])
                    .replies("look", [task("helper", &["deeper"]), Ok(vec![])])
                    .replies("deeper", [shell(), answer("deep")]),
            )
        };
        let failing = || {
            TestServices::new(
                services()
                    .replies("main prompt", [task("helper", &["look"]), answer("done")])
                    .replies("look", [Err("no connection")]),
            )
        };
        let fixture: [&dyn Fn() -> TestServices; 4] = [
            &|| with_command(task("helper", &["look"])),
            &|| with_command(fork(&["look"])),
            &nested,
            &failing,
        ];

        for services in fixture {
            let (_, actual) = run(&services(), Some(detached())).await;
            let (_, attached) = run(&services(), Some(attached())).await;
            let (_, expected) = run(&services(), None).await;
            assert_eq!(texts(&actual), texts(&expected));
            assert_eq!(texts(&attached), texts(&expected));
        }
    }

    #[tokio::test]
    async fn test_read_is_described_for_the_model_of_the_subagent() {
        let text = Model::new("text-model").input_modalities(vec![InputModality::Text]);
        let vision = Model::new("vision-model")
            .input_modalities(vec![InputModality::Text, InputModality::Image]);
        let fixture = [(&text, &vision), (&vision, &text)];

        let mut actual = Vec::new();
        for (main, helper) in fixture {
            let with_model = |id: AgentId, model: &Model| {
                agent(id)
                    .model(model.id.clone())
                    .tools(vec![ToolName::new("task"), ToolName::new("read")])
            };
            let services = TestServices::new(
                services()
                    .agents(vec![
                        with_model(AgentId::WISSETTY, main),
                        with_model(AgentId::new("helper"), helper),
                    ])
                    .active_agent(AgentId::WISSETTY)
                    .models(vec![text.clone(), vision.clone()])
                    .replies("main prompt", [task("helper", &["look"]), answer("done")])
                    .replies("look", [answer("found")]),
            );
            run(&services, None).await;
            let requests = services.requests();
            let offers_images = requests.iter().map(|request| {
                let mut tools = request.tools.iter();
                let read = tools.find(|tool| tool.name == ToolName::new("read"));
                read.unwrap().description.contains("GIF images")
            });
            actual.push(offers_images.collect::<Vec<_>>());
        }

        // The main agent, the subagent, and the main agent again
        let expected = vec![vec![false, true, false], vec![true, false, true]];
        assert_eq!(actual, expected);
    }

    fn layout_services() -> Parts {
        services().config(config().tool_layout(true))
    }

    #[tokio::test]
    async fn test_layout_shows_how_a_command_failed() {
        let fixture = [
            (Some(0), None),
            (Some(101), Some("failed Execute exit code 101")),
            (None, Some("failed Execute ended by a signal")),
        ];

        for (exit_code, failure) in fixture {
            let new = |parts: Parts| {
                let replies = [shell(), answer("done")];
                TestServices::new(parts.exit_code(exit_code).replies("main prompt", replies))
            };
            let (actual, results) = run(&new(layout_services()), Some(attached())).await;
            let (default, default_results) = run(&new(services()), Some(attached())).await;

            let expected = |shown: &[&'static str]| {
                let call = ["start shell", "title Execute [bash] ls"];
                [&MAIN_CALL[..], &call, shown, &["end shell"], &MAIN_ANSWER].concat()
            };
            let shown: Vec<_> = ["wait shell"].into_iter().chain(failure).collect();
            assert_eq!(actual, expected(&shown));
            assert_eq!(default, expected(&[]));
            assert_eq!(texts(&results), texts(&default_results));
        }
    }

    #[tokio::test]
    async fn test_layout_shows_failed_tasks_of_the_main_agent() {
        let new = |parts: Parts, start| {
            TestServices::new(
                parts
                    .replies("main prompt", [start, answer("done")])
                    .replies("look", [Err("no connection")]),
            )
        };
        let fixture = [
            (
                task("helper", &["look"]),
                "failed HELPER [Agent] no connection",
            ),
            (fork(&["look"]), "failed WISSETTY [Fork] no connection"),
        ];

        for (start, failure) in fixture {
            let mut actual = Vec::new();
            let mut shown_texts = Vec::new();
            for (parts, thread) in [
                (layout_services(), attached()),
                (layout_services(), detached()),
                (services(), attached()),
            ] {
                let (events, results) = run(&new(parts, start.clone()), Some(thread)).await;
                let failures = events.into_iter().filter(|event| event.contains("failed "));
                actual.push(failures.collect::<Vec<_>>());
                shown_texts.push(texts(&results));
            }

            let failure = vec![failure.to_string()];
            let expected = vec![failure.clone(), failure, vec![]];
            assert_eq!(actual, expected);
            assert_eq!(shown_texts, vec![shown_texts[0].clone(); 3]);
        }
    }

    #[tokio::test]
    async fn test_layout_shows_failures_of_nested_agents() {
        let mut actual = Vec::new();
        for thread in [attached(), detached()] {
            let services = TestServices::new(
                layout_services()
                    .replies("main prompt", [task("helper", &["look"]), answer("done")])
                    .replies("look", [task("helper", &["deeper"]), answer("found")])
                    .replies("deeper", [Err("no connection")]),
            );
            let (events, _) = run(&services, Some(thread)).await;
            let failure = "[look] failed HELPER [Agent] no connection";
            actual.push(events.iter().any(|event| event == failure));
        }

        let expected = vec![true, true];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_layout_decides_how_output_is_shown() {
        let nested = || task("helper", &["look"]);
        let fixture = [
            (services(), None, shell()),
            (layout_services(), None, shell()),
            (layout_services(), Some(attached()), nested()),
            (layout_services(), Some(detached()), nested()),
        ];

        let mut actual = Vec::new();
        for (parts, thread, start) in fixture {
            let services = TestServices::new(
                parts
                    .replies("main prompt", [start, answer("done")])
                    .replies("look", [shell(), answer("found")]),
            );
            run(&services, thread).await;
            actual.extend(services.displays());
        }

        let expected = vec![
            OutputDisplay::Plain,
            OutputDisplay::Indented { depth: 0 },
            OutputDisplay::Indented { depth: 1 },
            OutputDisplay::Plain,
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_parallel_tasks_have_their_own_threads() {
        let start = task("helper", &["look", "read"]);
        let fixture = TestServices::new(
            services()
                .replies("main prompt", [start, answer("done")])
                .replies("look", [shell(), answer("found")])
                .replies("read", [answer("known")]),
        );

        let (events, _) = run(&fixture, Some(detached())).await;
        let actual = ["look", "read"].map(|task| of_thread(&events, task));

        let expected = [
            vec![
                "started agent helper by main",
                "context",
                "reasoning hm",
                "text I call a tool",
                "speed",
                "start shell",
                "title Execute [bash] ls",
                "output one",
                "output two",
                "end shell",
                "context",
                "text found",
                "speed",
                "complete",
                "finished false",
            ],
            vec![
                "started agent helper by main",
                "context",
                "text known",
                "speed",
                "complete",
                "finished false",
            ],
        ];
        assert_eq!(actual, expected);
    }

    /// Returns the user messages of the conversation that contain one of the
    /// tasks, as the tasks.
    fn tasks_of(
        services: &TestServices,
        id: &ConversationId,
        tasks: &[&'static str],
    ) -> Vec<&'static str> {
        let context = services.saved(id).context.unwrap();
        let messages = context.messages.iter();
        messages
            .filter(|message| message.has_role(forge_domain::Role::User))
            .filter_map(|message| {
                let text = message.content()?;
                tasks.iter().find(|task| text.contains(**task)).copied()
            })
            .collect()
    }

    #[tokio::test]
    async fn test_both_ways_to_call_an_agent_continue_its_session() {
        let conversation = Conversation::generate().title("test".to_string());
        let id = conversation.id;
        let direct = json!({"tasks": ["look"], "session_id": id.to_string()});

        for start in [resume(id, "look"), call("helper", direct)] {
            let fixture = TestServices::new(
                services_with_agent_tool()
                    .conversation(conversation.clone())
                    .replies("main prompt", [start, answer("done")])
                    .replies("look", [answer("found")]),
            );

            let (_, results) = run(&fixture, None).await;
            let actual = (
                results[0].output.session_ids(),
                tasks_of(&fixture, &id, &["look"]),
                fixture.saved_count(),
            );

            let expected = (vec![id], vec!["look"], 2);
            assert_eq!(actual, expected);
        }
    }

    /// Returns both ways in which an agent calls the helper.
    fn helper_calls(session: Option<&ConversationId>) -> [Reply; 2] {
        let mut arguments = json!({"tasks": ["look"]});
        if let Some(id) = session {
            arguments["session_id"] = json!(id.to_string());
        }
        let direct = arguments.clone();
        arguments["agent_id"] = json!("helper");
        [call("task", arguments), call("helper", direct)]
    }

    #[tokio::test]
    async fn test_agent_outside_the_list_cannot_be_called() {
        let conversation = Conversation::generate().title("test".to_string());
        let mut main = agent(AgentId::WISSETTY).agents(vec![AgentId::SAGE]);
        main.tools
            .get_or_insert_default()
            .push(ToolName::new("helper"));
        let agents = vec![main, agent(AgentId::SAGE), agent(AgentId::new("helper"))];

        for session in [None, Some(&conversation.id)] {
            for start in helper_calls(session) {
                let fixture = TestServices::new(
                    services()
                        .config(config_with_environments())
                        .agents(agents.clone())
                        .conversation(conversation.clone())
                        .replies("main prompt", [start, answer("done")]),
                );

                let (_, results) = run(&fixture, None).await;
                let text = results[0].output.joined_text().unwrap();
                let error = Error::AgentNotCallable {
                    name: "helper".to_string(),
                    available: "sage".to_string(),
                };
                let actual = (
                    results[0].is_error(),
                    text.contains(&error.to_string()),
                    fixture.saved_count(),
                );

                let expected = (true, true, 2);
                assert_eq!(actual, expected, "{text}");
            }
        }
    }

    #[tokio::test]
    async fn test_unknown_agent_saves_no_session_with_the_experiment() {
        let fixture = TestServices::new(
            services()
                .config(config_with_environments())
                .replies("main prompt", [task("helpr", &["look"]), answer("done")]),
        );

        let (_, results) = run(&fixture, None).await;
        let actual = (results[0].is_error(), fixture.saved_count());

        let expected = (true, 1);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_session_is_continued_only_by_its_agent() {
        let owners = [None, Some("helper"), Some("other")];

        let mut actual = Vec::new();
        for config in [config_with_environments(), config()] {
            for owner in owners {
                let mut conversation = Conversation::generate().title("test".to_string());
                conversation.metrics.subagent = owner.map(AgentId::new);
                let id = conversation.id;
                for start in helper_calls(Some(&id)) {
                    let fixture = TestServices::new(
                        services_with_agent_tool()
                            .config(config.clone())
                            .conversation(conversation.clone())
                            .replies("main prompt", [start, answer("done")])
                            .replies("look", [answer("found")]),
                    );
                    let (_, results) = run(&fixture, None).await;
                    let error = Error::SessionOfOtherAgent { id }.to_string();
                    let text = results[0].output.joined_text().unwrap();
                    actual.push((results[0].is_error(), text.contains(&error)));
                }
            }
        }

        let (runs, refused) = ((false, false), (true, true));
        let with = [runs, runs, runs, runs, refused, refused];
        let without = [runs; 6];
        let expected = [with, without].concat();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_session_records_its_agent_only_with_the_experiment() {
        let mut actual = Vec::new();
        for config in [config_with_environments(), config()] {
            let fixture = TestServices::new(
                services()
                    .config(config)
                    .replies("main prompt", [task("helper", &["look"]), answer("done")])
                    .replies("look", [answer("found")]),
            );
            let (_, results) = run(&fixture, None).await;
            let id = results[0].output.session_ids()[0];
            let session = fixture.find_conversation(&id).await.unwrap().unwrap();
            actual.push(session.metrics.subagent);
        }

        let expected = vec![Some(AgentId::new("helper")), None];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_agents_are_nested_at_most_three_levels_deep() {
        let first = [task("helper", &["level one"]), fork(&["level one"])];
        let error = Error::TooManyLevels { limit: 3 }.to_string();

        let mut actual = Vec::new();
        for config in [config_with_environments(), config()] {
            for start in first.clone() {
                let fixture = TestServices::new(
                    services()
                        .config(config.clone())
                        .replies("main prompt", [start, answer("done")])
                        .replies("level one", [task("helper", &["level two"]), answer("1")])
                        .replies("level two", [task("helper", &["level three"]), answer("2")])
                        .replies(
                            "level three",
                            [task("helper", &["level four"]), answer("3")],
                        )
                        .replies("level four", [answer("4")]),
                );

                let (_, results) = run(&fixture, None).await;
                let errors = fixture
                    .requests()
                    .iter()
                    .flat_map(|request| &request.messages)
                    .filter_map(|message| match &message.message {
                        ContextMessage::Tool(result) if result.is_error() => {
                            result.output.joined_text()
                        }
                        _ => None,
                    })
                    .map(|text| text.contains(&error))
                    .collect::<Vec<_>>();
                actual.push((results[0].is_error(), errors, fixture.saved_count()));
            }
        }

        let limited = (false, vec![true], 4);
        let unlimited = (false, vec![], 5);
        let expected = vec![limited.clone(), limited, unlimited.clone(), unlimited];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_wrong_session_id_starts_no_agent() {
        let fixture = [
            call(
                "task",
                json!({"agent_id": "helper", "tasks": ["look"], "session_id": "first"}),
            ),
            call("helper", json!({"tasks": ["look"], "session_id": "first"})),
        ];

        for start in fixture {
            let services = TestServices::new(
                services_with_agent_tool().replies("main prompt", [start, answer("done")]),
            );

            let (_, results) = run(&services, None).await;
            let text = results[0].output.joined_text().unwrap();
            let error = Error::SessionIdInvalid { id: "first".to_string() };
            let actual = (
                results[0].is_error(),
                text.contains(&error.to_string()),
                services.saved_count(),
            );

            let expected = (true, true, 1);
            assert_eq!(actual, expected, "{text}");
        }
    }

    #[tokio::test]
    async fn test_session_runs_only_one_task_at_a_time() {
        let conversation = Conversation::generate().title("test".to_string());
        let id = conversation.id;
        let start = json!({
            "agent_id": "helper", "tasks": ["look", "read"], "session_id": id.to_string()
        });
        let fixture = TestServices::new(
            services()
                .conversation(conversation)
                .replies("main prompt", [call("task", start), answer("done")])
                .replies("look", [shell(), answer("found")]),
        );

        let (_, results) = run(&fixture, None).await;
        let busy = Error::SessionBusy { id }.to_string();
        let actual = (
            results[0].is_error(),
            results[0].output.session_ids(),
            results[0].output.joined_text().unwrap().contains(&busy),
            tasks_of(&fixture, &id, &["look", "read"]),
            RunningSession::start(id).is_ok(),
        );

        let expected = (false, vec![id], true, vec!["look"], true);
        assert_eq!(actual, expected);
    }

    /// Replaces everything that the conversation can lose with a summary.
    async fn compact(services: &TestServices, id: &ConversationId) {
        let mut conversation = services.saved(id);
        let settings = Compact::new().retention_window(0usize);
        let compactor = crate::compact::Compactor::new(settings, services.get_environment());
        let context = conversation.context.take().unwrap();
        conversation.context = Some(compactor.compact(context, true).unwrap().context);
        services.upsert_conversation(conversation).await.unwrap();
    }

    #[tokio::test]
    async fn test_next_prompt_continues_the_whole_tree_of_agents() {
        for is_compacted in [false, true] {
            let fixture = TestServices::new(
                services()
                    .replies("main prompt", [task("helper", &["look"]), answer("done")])
                    .replies("look", [task("helper", &["deeper"]), answer("found")])
                    .replies("deeper", [answer("deep")]),
            );
            let main = Conversation::generate().title("test".to_string());
            let id = main.id;
            fixture.upsert_conversation(main).await.unwrap();
            send(&fixture, ChatRequest::new(Event::new("main prompt"), id)).await;
            let child = results(&fixture, &id)[0].output.session_ids()[0];
            let grandchild = results(&fixture, &child)[0].output.session_ids()[0];

            let mut knows_ids = Vec::new();
            for (agent, session) in [(id, child), (child, grandchild)] {
                if is_compacted {
                    compact(&fixture, &agent).await;
                    assert!(results(&fixture, &agent).is_empty());
                    let context = fixture.saved(&agent).context.unwrap();
                    let session = session.to_string();
                    let mut texts = context.messages.iter().filter_map(|m| m.content());
                    knows_ids.push(texts.any(|text| text.contains(&session)));
                }
            }
            fixture.add_replies("next", [resume(child, "clarify"), answer("done")]);
            fixture.add_replies("clarify", [resume(grandchild, "detail"), answer("clear")]);
            fixture.add_replies("detail", [answer("exact")]);
            send(&fixture, ChatRequest::new(Event::new("next"), id)).await;

            let last = |id| results(&fixture, id).pop().unwrap().output.session_ids();
            let actual = (
                knows_ids,
                last(&id),
                last(&child),
                tasks_of(&fixture, &child, &["clarify"]),
                tasks_of(&fixture, &grandchild, &["deeper", "detail"]),
                fixture.saved_count(),
            );

            let expected = (
                if is_compacted {
                    vec![true, true]
                } else {
                    vec![]
                },
                vec![child],
                vec![grandchild],
                vec!["clarify"],
                vec!["deeper", "detail"],
                3,
            );
            assert_eq!(actual, expected);
        }
    }
}
