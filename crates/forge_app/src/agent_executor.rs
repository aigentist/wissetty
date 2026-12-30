use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Context as _;
use convert_case::{Case, Casing};
use forge_domain::{
    Agent, AgentId, ChatRequest, ChatResponse, ChatResponseContent, Context, ContextMessage,
    Conversation, ConversationId, Event, ModelId, TitleFormat, ToolCallContext, ToolDefinition,
    ToolName, ToolOutput,
};
use forge_stream::MpscStream;
use forge_template::Element;
use futures::StreamExt;
use tokio::sync::RwLock;

use crate::error::Error;
use crate::{AgentRegistry, ConversationService, EnvironmentInfra, Services};

/// Tells the model that it is a fork. The history alone looks as if it were
/// still the caller.
const FORK_NOTICE: &str = "You are a fork: a copy of the agent above, started for one task. \
The conversation so far is background that you share with the original agent, which goes on \
with the rest of the work itself. Do only the task below, do not continue the earlier work and \
do not start another fork. Your last message is the only thing that the original agent gets \
from you, so put the complete result into it.";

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

#[derive(Clone)]
pub struct AgentExecutor<S> {
    services: Arc<S>,
    pub tool_agents: Arc<RwLock<Option<Vec<ToolDefinition>>>>,
}

impl<S: Services + EnvironmentInfra<Config = forge_config::ForgeConfig>> AgentExecutor<S> {
    pub fn new(services: Arc<S>) -> Self {
        Self { services, tool_agents: Arc::new(RwLock::new(None)) }
    }

    /// Returns a list of tool definitions for all available agents.
    pub async fn agent_definitions(&self) -> anyhow::Result<Vec<ToolDefinition>> {
        if let Some(tool_agents) = self.tool_agents.read().await.clone() {
            return Ok(tool_agents);
        }
        let agents = self.services.get_agents().await?;
        let tools: Vec<ToolDefinition> = agents.into_iter().map(Into::into).collect();
        *self.tool_agents.write().await = Some(tools.clone());
        Ok(tools)
    }

    /// Executes an agent tool call by creating a new chat request for the
    /// Executes an agent tool call by creating a new chat request for the
    /// specified agent. If conversation_id is provided, the agent will reuse
    /// that conversation, maintaining context across invocations. Otherwise,
    /// a new conversation is created.
    pub async fn execute(
        &self,
        agent_id: AgentId,
        task: String,
        ctx: &ToolCallContext,
        conversation_id: Option<ConversationId>,
    ) -> anyhow::Result<ToolOutput> {
        ctx.send_tool_input(
            TitleFormat::debug(format!(
                "{} [Agent]",
                agent_id.as_str().to_case(Case::UpperSnake)
            ))
            .sub_title(task.as_str()),
        )
        .await?;

        // Reuse existing conversation if provided, otherwise create a new one
        let conversation = if let Some(conversation_id) = conversation_id {
            let conversation = self
                .services
                .conversation_service()
                .find_conversation(&conversation_id)
                .await?
                .ok_or(Error::ConversationNotFound { id: conversation_id })?;
            ensure_resumable(&conversation)?;
            conversation
        } else {
            // Create context with agent initiator since it's spawned by a
            // parent agent This is crucial for GitHub Copilot
            // billing optimization
            let context = forge_domain::Context::default().initiator("agent".to_string());
            let conversation = Conversation::generate()
                .title(task.clone())
                .context(context.clone());
            self.services
                .conversation_service()
                .upsert_conversation(conversation.clone())
                .await?;
            conversation
        };

        let output = self.run(agent_id, task, ctx, conversation.id).await;
        ctx.send(ChatResponse::SubagentFinished { conversation_id: conversation.id })
            .await?;
        output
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
    ) -> anyhow::Result<ToolOutput> {
        // Execute the request through the ForgeApp
        let app = crate::ForgeApp::new(self.services.clone()).is_subagent(true);
        let response_stream = app
            .chat(
                agent_id.clone(),
                ChatRequest::new(Event::new(task.clone()), conversation_id),
            )
            .await?;
        Self::collect(response_stream, agent_id, task, ctx, conversation_id).await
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
    /// Fails when the chat fails, is interrupted or ends without an answer.
    pub async fn fork(
        &self,
        agent: &Agent,
        task: String,
        ctx: &ToolCallContext,
        source: &Context,
    ) -> anyhow::Result<ToolOutput> {
        let name = agent.id.as_str().to_case(Case::UpperSnake);
        ctx.send_tool_input(TitleFormat::debug(format!("{name} [Fork]")).sub_title(task.as_str()))
            .await?;

        let files_accessed = ctx.with_metrics(|metrics| metrics.files_accessed.clone())?;
        let conversation = fork_conversation(source, files_accessed, &agent.model, &task);
        let conversation_id = conversation.id;
        self.services
            .conversation_service()
            .upsert_conversation(conversation.clone())
            .await?;

        let app = crate::ForgeApp::new(self.services.clone()).is_subagent(true);
        let output = match app.resume_prepared(conversation, agent.clone()).await {
            Ok(stream) => Self::collect(stream, agent.id.clone(), task, ctx, conversation_id).await,
            Err(error) => Err(error),
        };
        ctx.send(ChatResponse::SubagentFinished { conversation_id })
            .await?;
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
    ) -> anyhow::Result<ToolOutput> {
        // Collect responses from the agent
        let mut output = String::new();
        while let Some(message) = response_stream.next().await {
            let message = message?;
            if matches!(
                &message,
                ChatResponse::ToolCallStart { .. } | ChatResponse::ToolCallEnd(_)
            ) {
                output.clear();
            }
            match message {
                ChatResponse::TaskMessage { ref content } => match content {
                    ChatResponseContent::ToolInput(_) => ctx.send(message).await?,
                    ChatResponseContent::ToolOutput(_) => {}
                    ChatResponseContent::Markdown { text, partial } => {
                        if *partial {
                            output.push_str(text);
                        } else {
                            output = text.to_string();
                        }
                    }
                },
                ChatResponse::TaskReasoning { .. } => {}
                ChatResponse::TaskComplete => {}
                ChatResponse::ContextUsage { tokens, context_window, .. } => {
                    ctx.send(ChatResponse::SubagentContextUsage {
                        conversation_id,
                        tokens,
                        context_window,
                    })
                    .await?
                }
                ChatResponse::GenerationSpeed { speed } => {
                    ctx.send(ChatResponse::SubagentGenerationSpeed { conversation_id, speed })
                        .await?
                }
                // Subagents can start subagents of their own
                ChatResponse::SubagentContextUsage { .. }
                | ChatResponse::SubagentGenerationSpeed { .. }
                | ChatResponse::SubagentFinished { .. }
                | ChatResponse::Subagent { .. } => ctx.send(message).await?,
                ChatResponse::ToolCallStart { .. } => ctx.send(message).await?,
                ChatResponse::ToolCallEnd(_) => ctx.send(message).await?,
                ChatResponse::RetryAttempt { .. } => ctx.send(message).await?,
                ChatResponse::Interrupt { reason } => {
                    return Err(Error::AgentToolInterrupted(reason))
                        .context(format!(
                            "Tool call to '{}' failed.\n\
                             Note: This is an AGENTIC tool (powered by an LLM), not a traditional function.\n\
                             The failure occurred because the underlying LLM did not behave as expected.\n\
                             This is typically caused by model limitations, prompt issues, or reaching safety limits.",
                            agent_id.as_str()
                        ));
                }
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

    /// Checks whether a tool name refers to an agent, also when it is the
    /// former name of the default agent.
    pub async fn contains_tool(&self, tool_name: &ToolName) -> anyhow::Result<bool> {
        let agent_tools = self.agent_definitions().await?;
        let tool_name = ToolName::new(AgentId::new(tool_name));
        Ok(agent_tools.iter().any(|tool| tool.name == tool_name))
    }
}

#[cfg(test)]
mod tests {
    use forge_domain::Usage;
    use pretty_assertions::assert_eq;

    use super::*;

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
}
