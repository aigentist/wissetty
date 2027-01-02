use std::sync::{Arc, Mutex};

use derive_setters::Setters;
use tokio::sync::Notify;

use crate::{
    ActiveWorktree, AgentThread, ArcSender, ChatResponse, Context, ConversationId, Environment,
    MessageQueue, Metrics, ThreadId, TitleFormat, Todo, TodoItem, ToolCallFull, ToolKind,
    normalize_tool_name,
};

/// How deep subagents can be nested below the main agent
pub const MAX_SUBAGENT_LEVEL: u8 = 3;

/// Provides additional context for tool calls.
#[derive(Debug, Clone, Setters)]
pub struct ToolCallContext {
    sender: Option<ArcSender>,
    metrics: Arc<Mutex<Metrics>>,
    #[setters(rename = "for_conversation")]
    conversation_id: ConversationId,
    /// The context of the last request, when the conversation can be forked
    fork_context: Option<Arc<Context>>,
    /// Whether the agent can ask the user a question with `ask_user`
    can_ask: bool,
    /// Whether the agent can create and remove its worktree
    can_use_worktree: bool,
    /// Messages that the user writes during the turn
    messages: Option<MessageQueue>,
    /// Thread of the agent, if the UI shows each subagent on its own
    #[setters(rename = "for_thread")]
    thread: Option<AgentThread>,
    /// Number of agents above this one, which is 0 for the main agent
    subagent_level: u8,
    /// Whether commands of the main agent run without the terminal
    detaches_commands: bool,
}

impl ToolCallContext {
    /// Creates a new ToolCallContext with default values and a new
    /// conversation id
    pub fn new(metrics: Metrics) -> Self {
        Self {
            sender: None,
            metrics: Arc::new(Mutex::new(metrics)),
            conversation_id: ConversationId::generate(),
            fork_context: None,
            can_ask: false,
            can_use_worktree: false,
            messages: None,
            thread: None,
            subagent_level: 0,
            detaches_commands: false,
        }
    }

    /// Returns the id of the conversation in which the tool is called.
    pub fn conversation_id(&self) -> ConversationId {
        self.conversation_id
    }

    /// Returns the context of the last request of the conversation, or nothing
    /// when the conversation cannot be forked.
    pub fn get_fork_context(&self) -> Option<Arc<Context>> {
        self.fork_context.clone()
    }

    /// Returns whether the agent can ask the user a question with `ask_user`.
    pub fn allows_questions(&self) -> bool {
        self.can_ask
    }

    /// Returns the thread of the agent, or nothing when the UI does not show
    /// subagents on their own.
    pub fn thread(&self) -> Option<AgentThread> {
        self.thread
    }

    /// Returns the thread whose commands run without the terminal. Only
    /// subagents have one, and only when the UI shows their output itself.
    pub fn detached_thread(&self) -> Option<ThreadId> {
        self.thread
            .filter(|thread| self.subagent_level > 0 && thread.is_detached)
            .map(|thread| thread.id)
    }

    /// Returns whether commands of the agent run without the terminal, because
    /// the UI shows their output itself.
    pub fn runs_commands_detached(&self) -> bool {
        let is_main_detached = self.detaches_commands && self.subagent_level == 0;
        is_main_detached || self.detached_thread().is_some()
    }

    /// Returns the level of an agent that this one starts, or nothing when it
    /// would be nested deeper than [`MAX_SUBAGENT_LEVEL`].
    pub fn next_subagent_level(&self) -> Option<u8> {
        self.subagent_level
            .checked_add(1)
            .filter(|level| *level <= MAX_SUBAGENT_LEVEL)
    }

    /// Returns whether the agent can create and remove its worktree.
    pub fn allows_worktree(&self) -> bool {
        self.can_use_worktree
    }

    /// Returns the worktree in which the agent works, if there is one.
    ///
    /// # Errors
    ///
    /// Returns an error if the metrics lock cannot be acquired.
    pub fn active_worktree(&self) -> anyhow::Result<Option<ActiveWorktree>> {
        self.with_metrics(|metrics| metrics.worktree.clone())
    }

    /// Returns `environment` with the directory in which the agent works as its
    /// current directory: the active worktree, or else the one it already has.
    ///
    /// # Arguments
    ///
    /// * `environment` - The environment of the session
    ///
    /// # Errors
    ///
    /// Returns an error if the metrics lock cannot be acquired.
    pub fn working_environment(&self, environment: Environment) -> anyhow::Result<Environment> {
        let session = environment.cwd.clone();
        let cwd = self.with_metrics(|metrics| metrics.working_directory(session))?;
        Ok(environment.cwd(cwd))
    }

    /// Waits until the user has finished the message they are writing, so that
    /// no tool runs that the message may be about.
    pub async fn wait_for_input(&self) {
        if let Some(messages) = &self.messages {
            messages.wait_for_input().await;
        }
    }

    /// Send a message through the sender if available
    pub async fn send(&self, agent_message: impl Into<ChatResponse>) -> anyhow::Result<()> {
        if let Some(sender) = &self.sender {
            sender.send(Ok(agent_message.into())).await?
        }
        Ok(())
    }

    /// Send tool input title - MUST ONLY be used for presenting tool input
    /// information
    pub async fn send_tool_input(&self, title: impl Into<TitleFormat>) -> anyhow::Result<()> {
        let title = title.into();
        self.send(ChatResponse::TaskMessage {
            content: crate::ChatResponseContent::ToolInput(title),
        })
        .await
    }

    /// Announces a tool that is about to use the terminal, and waits until the
    /// UI has printed everything that was sent before.
    ///
    /// # Arguments
    ///
    /// * `tool_call` - The call that the UI prepares the terminal for.
    ///
    /// # Errors
    ///
    /// Returns an error if the UI no longer receives messages.
    pub async fn announce(&self, tool_call: ToolCallFull) -> anyhow::Result<()> {
        self.announce_call(tool_call, false).await
    }

    /// Announces a tool again after its title was sent, and waits until the UI
    /// has printed the title.
    ///
    /// # Errors
    ///
    /// Returns an error if the UI no longer receives messages.
    pub async fn announce_after_title(&self, tool_call: ToolCallFull) -> anyhow::Result<()> {
        self.announce_call(tool_call, true).await
    }

    async fn announce_call(&self, tool_call: ToolCallFull, has_title: bool) -> anyhow::Result<()> {
        if self.sender.is_some() {
            let notifier = Arc::new(Notify::new());
            let is_detached = self.runs_commands_detached()
                && normalize_tool_name(&tool_call.name) == ToolKind::Shell.name();
            let needs_terminal = tool_call.requires_stdout() && !is_detached;
            let start = ChatResponse::ToolCallStart {
                tool_call,
                notifier: notifier.clone(),
                has_title,
                needs_terminal,
            };
            self.send(start).await?;
            notifier.notified().await;
        }
        Ok(())
    }

    /// Execute a closure with access to the metrics
    pub fn with_metrics<F, R>(&self, f: F) -> anyhow::Result<R>
    where
        F: FnOnce(&mut Metrics) -> R,
    {
        let mut metrics = self
            .metrics
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire metrics lock"))?;
        Ok(f(&mut metrics))
    }

    /// Execute a fallible closure with access to the metrics
    pub fn try_with_metrics<F, R>(&self, f: F) -> anyhow::Result<R>
    where
        F: FnOnce(&mut Metrics) -> anyhow::Result<R>,
    {
        let mut metrics = self
            .metrics
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire metrics lock"))?;
        f(&mut metrics)
    }

    /// Returns all known todos (active and historical completed todos).
    ///
    /// # Errors
    ///
    /// Returns an error if the metrics lock cannot be acquired.
    pub fn get_todos(&self) -> anyhow::Result<Vec<Todo>> {
        self.with_metrics(|metrics| metrics.get_todos().to_vec())
    }

    /// Applies incremental todo changes using content as the matching key.
    ///
    /// # Arguments
    ///
    /// * `changes` - Todo items to add, update, or remove (via `cancelled`
    ///   status).
    ///
    /// # Errors
    ///
    /// Returns an error if the metrics lock cannot be acquired or todo
    /// validation fails.
    pub fn update_todos(&self, changes: Vec<TodoItem>) -> anyhow::Result<Vec<Todo>> {
        self.try_with_metrics(|metrics| metrics.apply_todo_changes(changes))
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_create_context() {
        let metrics = Metrics::default();
        let context = ToolCallContext::new(metrics);
        assert!(context.sender.is_none());
    }

    #[test]
    fn test_with_sender() {
        let metrics = Metrics::default();
        let context = ToolCallContext::new(metrics);
        assert!(context.sender.is_none());
    }

    #[test]
    fn test_only_commands_of_the_main_agent_are_detached_by_the_request() {
        let fixture = |detaches_commands, level: u8, thread: Option<bool>| {
            let thread =
                thread.map(|detached| AgentThread::new(ThreadId::generate()).is_detached(detached));
            ToolCallContext::new(Metrics::default())
                .detaches_commands(detaches_commands)
                .subagent_level(level)
                .for_thread(thread)
                .runs_commands_detached()
        };

        let actual = [
            fixture(false, 0, None),
            fixture(false, 0, Some(true)),
            fixture(true, 0, None),
            fixture(true, 0, Some(false)),
            fixture(true, 1, Some(false)),
            fixture(false, 1, Some(true)),
        ];

        let expected = [false, false, true, true, false, true];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_announce_says_whether_the_call_needs_the_terminal() {
        let mut actual = Vec::new();
        for (detaches_commands, tool) in [
            (false, "shell"),
            (true, "shell"),
            (true, "ask_user"),
            (true, "read"),
        ] {
            let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
            let fixture = ToolCallContext::new(Metrics::default())
                .sender(Some(sender))
                .detaches_commands(detaches_commands);
            let ui = async {
                let message = receiver.recv().await.unwrap().unwrap();
                if let ChatResponse::ToolCallStart { notifier, needs_terminal, .. } = message {
                    notifier.notify_one();
                    actual.push(needs_terminal);
                }
            };
            let (result, ()) = tokio::join!(fixture.announce(ToolCallFull::new(tool)), ui);
            result.unwrap();
        }

        let expected = vec![true, false, true, false];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_announce_waits_for_the_ui() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let fixture = ToolCallContext::new(Metrics::default()).sender(Some(sender));
        let announce =
            tokio::spawn(async move { fixture.announce(ToolCallFull::new("ask_user")).await });

        let message = receiver.recv().await.unwrap().unwrap();
        tokio::task::yield_now().await;
        let before = announce.is_finished();
        if let ChatResponse::ToolCallStart { notifier, .. } = message {
            notifier.notify_one();
        }
        announce.await.unwrap().unwrap();

        let actual = before;
        let expected = false;
        assert_eq!(actual, expected);
    }
}
