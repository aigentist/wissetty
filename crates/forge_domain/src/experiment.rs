use strum_macros::EnumIter;

/// A feature that is off until the user turns it on.
///
/// Each entry has a field with the name of [`Experiment::setting`] in the
/// configuration and a page in `docs/experimental/`. When a release makes an
/// experiment permanent or removes it, the entry and the field are deleted and
/// [`ENDED_EXPERIMENTS`] names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter)]
pub enum Experiment {
    /// Subagents that start with a copy of the conversation.
    ForkSubagent,
    /// Questions of the agent that it continues after.
    AskUser,
    /// Messages of the user while the agent works.
    MessageWhileWorking,
    /// Messages of the user also while a command of the agent runs.
    MessageDuringCommand,
    /// A git worktree of its own for the agent, on request.
    AgentWorktree,
    /// Pictures in the terminal instead of only their names.
    InlineImages,
    /// Rows and a live view for the threads of subagents.
    AgentView,
    /// The agent in the chat of an editor, over the Agent Client Protocol.
    Acp,
    /// One layout for the calls of tools and agents and for the reasoning.
    ToolLayout,
    /// A key that attaches the image of the clipboard.
    PasteImage,
    /// A line for the next prompt below the answer of a `:.` prompt.
    FollowUp,
    /// Notes of the model in the summary of a manual compaction.
    ModelSummary,
    /// Skills of their own for agents, and limits for what they use and call.
    AgentEnvironments,
}

impl Experiment {
    /// Returns the name shown to the user.
    pub fn name(&self) -> &'static str {
        match self {
            Experiment::ForkSubagent => "Forks",
            Experiment::AskUser => "Questions during the work",
            Experiment::MessageWhileWorking => "Messages while the agent works",
            Experiment::MessageDuringCommand => "Messages during commands",
            Experiment::AgentWorktree => "Worktree for the agent",
            Experiment::InlineImages => "Images in the terminal",
            Experiment::AgentView => "Agent view",
            Experiment::Acp => "Agent for editors",
            Experiment::ToolLayout => "Tool layout",
            Experiment::PasteImage => "Images from the clipboard",
            Experiment::FollowUp => "Follow-up prompts",
            Experiment::ModelSummary => "Summary by the model",
            Experiment::AgentEnvironments => "Agent environments",
        }
    }

    /// Returns one sentence about what the experiment does.
    pub fn description(&self) -> &'static str {
        match self {
            Experiment::ForkSubagent => "Subagents that know the conversation so far",
            Experiment::AskUser => "The agent asks you a question and continues with your answer",
            Experiment::MessageWhileWorking => "You write to the agent without stopping it",
            Experiment::MessageDuringCommand => {
                "You also write while a command runs, which then has no terminal"
            }
            Experiment::AgentWorktree => {
                "The agent works in its own git worktree when you ask for it"
            }
            Experiment::InlineImages => "Images of the conversation are shown in Kitty and Ghostty",
            Experiment::AgentView => "You see each subagent in a row and can watch it work",
            Experiment::Acp => "You use Wissetty in the chat of an editor that supports ACP",
            Experiment::ToolLayout => "Clear headers for tools and agents, with their output below",
            Experiment::PasteImage => "Alt+V attaches the image of the clipboard to your message",
            Experiment::FollowUp => {
                "After a prompt with \":.\" you write the next one until you press ESC"
            }
            Experiment::ModelSummary => {
                "/compact also asks the model for decisions, findings and the next step"
            }
            Experiment::AgentEnvironments => {
                "Agents have their own skills and call only the agents you choose"
            }
        }
    }

    /// Returns the name of its setting in the configuration file.
    pub fn setting(&self) -> &'static str {
        match self {
            Experiment::ForkSubagent => "fork_subagent",
            Experiment::AskUser => "ask_user",
            Experiment::MessageWhileWorking => "message_while_working",
            Experiment::MessageDuringCommand => "message_during_command",
            Experiment::AgentWorktree => "agent_worktree",
            Experiment::InlineImages => "inline_images",
            Experiment::AgentView => "agent_view",
            Experiment::Acp => "acp",
            Experiment::ToolLayout => "tool_layout",
            Experiment::PasteImage => "paste_image",
            Experiment::FollowUp => "follow_up",
            Experiment::ModelSummary => "model_summary",
            Experiment::AgentEnvironments => "agent_environments",
        }
    }
}

/// What a release did with an experiment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExperimentEnd {
    /// It became a permanent part that is always on.
    BuiltIn,
    /// It no longer exists.
    Removed {
        /// Why it was removed
        reason: &'static str,
    },
}

/// An experiment that a release made permanent or removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedExperiment {
    /// Name that the list showed while it was an experiment
    pub name: &'static str,
    /// Release that ended it, such as `1.3.0`
    pub version: &'static str,
    /// What happened to it
    pub end: ExperimentEnd,
}

/// Experiments that ended in this or the previous minor release. Their
/// settings are ignored, and the names of these settings must not be used
/// again.
pub const ENDED_EXPERIMENTS: &[EndedExperiment] = &[EndedExperiment {
    name: "MCP commands",
    version: "1.4.0",
    end: ExperimentEnd::BuiltIn,
}];
