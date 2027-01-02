use derive_setters::Setters;
use strum::IntoEnumIterator;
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
    /// Whether the user can choose [`PolicyPermission::AcceptAndRemember`]
    pub can_remember: bool,
}

impl PermissionQuestion {
    /// Creates a question whose answer can be remembered.
    ///
    /// # Arguments
    /// * `message` - The question on one line
    /// * `operation` - The complete operation as it will run
    pub fn new(message: impl Into<String>, operation: PermissionOperation) -> Self {
        Self { message: message.into(), operation, can_remember: true }
    }

    /// Returns the answers that the user can choose.
    pub fn answers(&self) -> Vec<PolicyPermission> {
        PolicyPermission::iter()
            .filter(|answer| self.can_remember || *answer != PolicyPermission::AcceptAndRemember)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_answers_offer_only_what_has_an_effect() {
        let operation =
            PermissionOperation::Execute { command: "ls".to_string(), cwd: PathBuf::from("/w") };
        let fixture = PermissionQuestion::new("Run ls?", operation);

        let actual = [true, false].map(|can| fixture.clone().can_remember(can).answers());

        let expected = [
            vec![
                PolicyPermission::Accept,
                PolicyPermission::Reject,
                PolicyPermission::AcceptAndRemember,
            ],
            vec![PolicyPermission::Accept, PolicyPermission::Reject],
        ];
        assert_eq!(actual, expected);
    }
}
