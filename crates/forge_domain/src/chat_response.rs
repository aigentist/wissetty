use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Local;
use derive_more::Display;
use tokio::sync::Notify;
use uuid::Uuid;

use crate::{
    AgentId, ConversationId, GenerationSpeed, TokenCount, ToolCallFull, ToolName, ToolResult,
};

#[derive(Debug, Clone, PartialEq)]
pub enum ChatResponseContent {
    // Should be only used to send tool input events.
    ToolInput(TitleFormat),
    // Should be only used to send tool outputs.
    ToolOutput(String),
    Markdown { text: String, partial: bool },
}

impl From<ChatResponseContent> for ChatResponse {
    fn from(content: ChatResponseContent) -> Self {
        ChatResponse::TaskMessage { content }
    }
}

impl From<TitleFormat> for ChatResponse {
    fn from(title: TitleFormat) -> Self {
        ChatResponse::TaskMessage { content: ChatResponseContent::ToolInput(title) }
    }
}

impl From<TitleFormat> for ChatResponseContent {
    fn from(title: TitleFormat) -> Self {
        ChatResponseContent::ToolInput(title)
    }
}

impl ChatResponseContent {
    pub fn contains(&self, needle: &str) -> bool {
        self.as_str().contains(needle)
    }

    pub fn as_str(&self) -> &str {
        match self {
            ChatResponseContent::ToolOutput(text) | ChatResponseContent::Markdown { text, .. } => {
                text
            }
            ChatResponseContent::ToolInput(_) => "",
        }
    }
}

/// Identifies one run of an agent. A conversation can have several runs, also
/// at the same time.
#[derive(Debug, Clone, Copy, Display, PartialEq, Eq, Hash)]
pub struct ThreadId(Uuid);

impl ThreadId {
    /// Creates a new id.
    pub fn generate() -> Self {
        Self(Uuid::new_v4())
    }
}

/// What happens in the thread of a subagent.
#[derive(Debug, Clone)]
pub enum SubagentEvent {
    /// The subagent starts to work.
    Started {
        /// Thread of the agent that has started it.
        parent: ThreadId,
        /// The agent that does the task.
        agent: AgentId,
        /// The task as the caller has written it.
        task: String,
        /// Whether it is a copy of its caller.
        is_fork: bool,
    },
    /// An event of the subagent itself.
    Response(Box<ChatResponse>),
    /// A piece of the output of its running command.
    CommandOutput(String),
    /// The subagent has ended. Follows each `Started`, also after an error.
    Finished {
        /// Whether it has ended without an answer.
        is_error: bool,
    },
}

/// Events that are emitted by the agent for external consumption. This includes
/// events for all internal state changes.
#[derive(Debug, Clone)]
pub enum ChatResponse {
    TaskMessage {
        content: ChatResponseContent,
    },
    TaskReasoning {
        content: String,
    },
    TaskComplete,
    /// Size of the context, sent before each request to the model and again
    /// when the answer reports its usage.
    ContextUsage {
        /// Tokens in the context of the request.
        tokens: TokenCount,
        /// Number of tokens at which the automatic compaction starts.
        compaction_limit: Option<usize>,
        /// Size of the context window of the model in tokens.
        context_window: Option<u64>,
    },
    /// Size of the context of a subagent, sent like `ContextUsage`.
    SubagentContextUsage {
        /// Conversation of the subagent.
        conversation_id: ConversationId,
        /// Tokens in the context of the request.
        tokens: TokenCount,
        /// Size of the context window of the model in tokens.
        context_window: Option<u64>,
    },
    /// A subagent has ended, also after an error.
    SubagentFinished {
        /// Conversation of the subagent.
        conversation_id: ConversationId,
    },
    /// Speed of the current answer, sent about once per second while it is
    /// generated and once when it ends, also after an error.
    GenerationSpeed {
        /// The speed, `None` when it is not known.
        speed: Option<GenerationSpeed>,
    },
    /// Speed of the current answer of a subagent, sent like `GenerationSpeed`.
    SubagentGenerationSpeed {
        /// Conversation of the subagent.
        conversation_id: ConversationId,
        /// The speed, `None` when it is not known.
        speed: Option<GenerationSpeed>,
    },
    /// An event of a subagent, sent instead of the other events for subagents
    /// when the request has a thread.
    Subagent {
        /// Thread of the subagent.
        thread: ThreadId,
        /// What happened in it.
        event: SubagentEvent,
    },
    ToolCallStart {
        tool_call: ToolCallFull,
        notifier: Arc<Notify>,
    },
    ToolCallEnd(ToolResult),
    RetryAttempt {
        cause: Cause,
        duration: Duration,
    },
    Interrupt {
        reason: InterruptionReason,
    },
}

impl ChatResponse {
    /// Returns `true` if the response contains no meaningful content.
    ///
    /// A response is considered empty if it's a `TaskMessage` or
    /// `TaskReasoning` with empty string content. All other variants are
    /// considered non-empty.
    pub fn is_empty(&self) -> bool {
        match self {
            ChatResponse::TaskMessage { content, .. } => match content {
                ChatResponseContent::ToolInput(_) => false,
                ChatResponseContent::ToolOutput(content) => content.is_empty(),
                ChatResponseContent::Markdown { text, .. } => text.is_empty(),
            },
            ChatResponse::TaskReasoning { content } => content.is_empty(),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterruptionReason {
    MaxToolFailurePerTurnLimitReached {
        limit: u64,
        errors: HashMap<ToolName, usize>,
    },
    MaxRequestPerTurnLimitReached {
        limit: u64,
    },
}

#[derive(Clone)]
pub struct Cause(String);

impl Cause {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.as_str())
    }
}

impl From<&anyhow::Error> for Cause {
    fn from(value: &anyhow::Error) -> Self {
        Self(format!("{value:?}"))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Category {
    Action,
    Info,
    Debug,
    Error,
    /// A call that a hook did not allow
    Blocked,
    Completion,
    Warning,
}

/// What a call does. Decides the colour of its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallKind {
    /// Reads something, or asks the user
    Read,
    /// Creates or changes a file
    Change,
    /// Removes a file
    Remove,
    /// Runs a command
    Run,
    /// Starts another agent
    Agent,
    /// Calls the tool of an MCP server
    Mcp,
}

/// Header of a call in the experimental layout `tool_layout`.
#[derive(Clone, derive_setters::Setters, Debug, PartialEq)]
#[setters(into, strip_option)]
pub struct CallHeader {
    /// What the call does
    pub kind: CallKind,
    /// Name of the tool or agent
    pub name: String,
    /// What it is called with
    pub parameters: Option<String>,
}

impl CallHeader {
    /// Creates a header without parameters.
    pub fn new(kind: CallKind, name: impl Into<String>) -> Self {
        Self { kind, name: name.into(), parameters: None }
    }
}

#[derive(Clone, derive_setters::Setters, Debug, PartialEq)]
#[setters(into, strip_option)]
pub struct TitleFormat {
    pub title: String,
    pub sub_title: Option<String>,
    pub category: Category,
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Header in the experimental layout, ignored by the default one
    pub header: Option<CallHeader>,
}

impl TitleFormat {
    /// Adds a header with the title as name and the subtitle as parameters.
    pub fn kind(mut self, kind: CallKind) -> Self {
        let mut header = CallHeader::new(kind, &self.title);
        header.parameters = self.sub_title.clone();
        self.header = Some(header);
        self
    }

    /// Create a status for a call that a hook has blocked
    pub fn blocked(message: impl Into<String>) -> Self {
        Self { category: Category::Blocked, ..Self::error(message) }
    }

    /// Create a status for executing a tool
    pub fn info(message: impl Into<String>) -> Self {
        Self {
            title: message.into(),
            sub_title: None,
            category: Category::Info,
            timestamp: Local::now().into(),
            header: None,
        }
    }

    /// Create a status for executing a tool
    pub fn action(message: impl Into<String>) -> Self {
        Self {
            title: message.into(),
            sub_title: None,
            category: Category::Action,
            timestamp: Local::now().into(),
            header: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            title: message.into(),
            sub_title: None,
            category: Category::Error,
            timestamp: Local::now().into(),
            header: None,
        }
    }

    pub fn debug(message: impl Into<String>) -> Self {
        Self {
            title: message.into(),
            sub_title: None,
            category: Category::Debug,
            timestamp: Local::now().into(),
            header: None,
        }
    }

    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            title: message.into(),
            sub_title: None,
            category: Category::Warning,
            timestamp: Local::now().into(),
            header: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_title_format_with_timestamp() {
        let timestamp = DateTime::parse_from_rfc3339("2023-10-26T10:30:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let title = TitleFormat {
            title: "Test Action".to_string(),
            sub_title: Some("Subtitle".to_string()),
            category: Category::Action,
            timestamp,
            header: None,
        };

        assert_eq!(title.title, "Test Action");
        assert_eq!(title.sub_title, Some("Subtitle".to_string()));
        assert_eq!(title.category, Category::Action);
        assert_eq!(title.timestamp, timestamp);
    }
}
