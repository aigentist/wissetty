use forge_domain::{AgentId, ConversationId, InterruptionReason, ToolCallArgumentError, ToolName};

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("Invalid tool call arguments: {0}")]
    CallArgument(ToolCallArgumentError),

    #[error("Tool {0} not found")]
    NotFound(ToolName),

    #[error("Tool '{tool_name}' timed out after {timeout} seconds")]
    CallTimeout { tool_name: ToolName, timeout: u64 },

    #[error(
        "Tool '{name}' is not available. Please try again with one of these tools: [{supported_tools}]"
    )]
    NotAllowed {
        name: ToolName,
        supported_tools: String,
    },

    #[error(
        "Tool '{tool_name}' requires {required_modality} modality, but model only supports: {supported_modalities}"
    )]
    UnsupportedModality {
        tool_name: ToolName,
        required_modality: String,
        supported_modalities: String,
    },

    #[error("Empty tool response")]
    EmptyToolResponse,

    #[error("Agent execution was interrupted: {0:?}")]
    AgentToolInterrupted(InterruptionReason),

    #[error("Authentication still in progress")]
    AuthInProgress,

    #[error("Agent '{0}' not found")]
    AgentNotFound(forge_domain::AgentId),

    #[error(
        "Agent '{name}' is not available. Please try again with one of these agents: [{available}]"
    )]
    AgentNotCallable { name: String, available: String },

    #[error(
        "The session '{id}' belongs to another agent. Use the agent that you started it with, or leave out `session_id` to start a new agent"
    )]
    SessionOfOtherAgent { id: ConversationId },

    #[error("Agents can be nested only {limit} levels deep. Do the task yourself")]
    TooManyLevels { limit: u8 },

    #[error("Forks are turned off. Leave out `context` and describe the task completely")]
    ForkDisabled,

    #[error(
        "The session '{id}' is a finished fork and cannot be continued. Leave out `session_id` to start a new agent"
    )]
    ForkFinished { id: ConversationId },

    #[error(
        "The session ID '{id}' is not valid. Use the `session_id` from an earlier result, or leave it out to start a new agent"
    )]
    SessionIdInvalid { id: String },

    #[error(
        "The session '{id}' is still working on another task. Wait for its result before you continue it"
    )]
    SessionBusy { id: ConversationId },

    #[error(
        "A fork always starts from this conversation. Leave out `session_id`, or use `context: \"fresh\"` to continue an earlier agent"
    )]
    ForkWithSession,

    #[error(
        "A fork runs the same agent as this conversation. Use `agent_id: \"{agent}\"` for a fork, or `context: \"fresh\"` for the agent '{requested}'"
    )]
    ForkWithOtherAgent { agent: AgentId, requested: String },

    #[error(
        "Only the main conversation can start a fork. Do the task yourself, or use `context: \"fresh\"` with a complete description"
    )]
    ForkInSubagent,

    #[error("Conversation '{id}' not found")]
    ConversationNotFound { id: ConversationId },

    #[error("Prompt blocked by a hook: {0}")]
    PromptBlocked(String),

    #[error("No active provider configured")]
    NoActiveProvider,

    #[error("No active model configured")]
    NoActiveModel,
}
