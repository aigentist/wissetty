/// How the output of a command is shown while the command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputDisplay {
    Silent,
    Plain,
    /// Each line stands behind `│`, below the header of the call.
    Indented {
        depth: usize,
    },
}

/// Returns what stands before each line below the header of a call.
/// The calls of the main agent have `depth` 0.
pub fn detail_prefix(depth: usize) -> String {
    format!("{}│ ", "  ".repeat(depth.saturating_add(1)))
}

/// Output from a command execution
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub command: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.exit_code.is_none_or(|code| code >= 0)
    }
}
