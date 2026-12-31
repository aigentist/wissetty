use derive_setters::Setters;
use strum_macros::{Display, EnumIter, EnumString};

use super::PermissionOperation;

/// Answer of the user to a [`PermissionQuestion`].
#[derive(Debug, Clone, PartialEq, Eq, Display, EnumIter, EnumString)]
pub enum PolicyPermission {
    /// Accept the operation
    #[strum(to_string = "Accept")]
    Accept,
    /// Reject the operation
    #[strum(to_string = "Reject")]
    Reject,
    /// Accept the operation and remember this choice for similar operations
    #[strum(to_string = "Accept and Remember")]
    AcceptAndRemember,
}

/// Asks the user whether an operation may run.
#[derive(Debug, Clone, PartialEq, Eq, Setters)]
#[setters(into)]
pub struct PermissionQuestion {
    /// The question on one line. Long commands are cut in it.
    pub message: String,
    /// The complete operation as it will run, also when a hook changed it
    pub operation: PermissionOperation,
}

impl PermissionQuestion {
    /// Creates a question.
    ///
    /// # Arguments
    /// * `message` - The question on one line
    /// * `operation` - The complete operation as it will run
    pub fn new(message: impl Into<String>, operation: PermissionOperation) -> Self {
        Self { message: message.into(), operation }
    }
}
