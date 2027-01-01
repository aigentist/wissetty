use forge_domain::{PermissionQuestion, PolicyPermission};
use tokio::sync::{mpsc, oneshot};

/// A permission question that waits for the answer of a client.
#[derive(Debug)]
pub struct PermissionRequest {
    /// The question with the operation it is about
    pub question: PermissionQuestion,
    /// Takes the answer. Without one the operation does not run.
    pub answer: oneshot::Sender<PolicyPermission>,
}

/// Who answers the questions of a session.
#[derive(Clone, Debug, Default)]
pub enum Interaction {
    /// The user in the terminal
    #[default]
    Terminal,
    /// A client that gets the permission questions through a channel. All other
    /// questions stay without an answer, and commands get no input and print
    /// nothing.
    Client(mpsc::Sender<PermissionRequest>),
}

/// Sends a permission question to the client. Returns None if the client is
/// gone or drops the question.
pub(crate) async fn ask_client(
    client: &mpsc::Sender<PermissionRequest>,
    question: PermissionQuestion,
) -> Option<PolicyPermission> {
    let (answer, answered) = oneshot::channel();
    client
        .send(PermissionRequest { question, answer })
        .await
        .ok()?;
    answered.await.ok()
}
