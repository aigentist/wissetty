use std::fmt::Display;

use forge_domain::{PermissionQuestion, PolicyPermission};
use tokio::sync::{mpsc, oneshot};

/// Something that waits for the answer of a client.
#[derive(Debug)]
pub enum ClientRequest {
    /// Whether an operation may run
    Permission(PermissionRequest),
    /// A question of the agent
    Question(QuestionRequest),
}

/// A permission question that waits for the answer of a client.
#[derive(Debug)]
pub struct PermissionRequest {
    /// The question with the operation it is about
    pub question: PermissionQuestion,
    /// Takes the answer. Without one the operation does not run.
    pub answer: oneshot::Sender<PolicyPermission>,
}

/// A question of the agent that waits for the answer of a client.
#[derive(Debug)]
pub struct QuestionRequest {
    /// The question with its choices
    pub question: ClientQuestion,
    /// Takes the answer. Dropped when the user does not answer.
    pub answer: oneshot::Sender<ClientAnswer>,
}

/// A question of the agent for the user of a client.
#[derive(Clone, Debug, PartialEq)]
pub struct ClientQuestion {
    /// The question itself
    pub text: String,
    /// How the user answers it
    pub kind: QuestionKind,
}

/// How the user answers a question.
#[derive(Clone, Debug, PartialEq)]
pub enum QuestionKind {
    /// With a text
    Text,
    /// With one of these rows
    One(Vec<String>),
    /// With any number of these rows
    Many(Vec<String>),
}

/// The answer to a question of the agent.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientAnswer {
    /// The text that the user has written
    Text(String),
    /// The positions of the chosen rows
    Rows(Vec<usize>),
}

/// Who answers the questions of a session.
#[derive(Clone, Debug, Default)]
pub enum Interaction {
    /// The user in the terminal
    #[default]
    Terminal,
    /// A client that gets the questions through a channel. Questions about the
    /// trust in a project stay without an answer, and commands get no input
    /// and print nothing.
    Client {
        /// Takes the questions
        requests: mpsc::Sender<ClientRequest>,
        /// Whether the client can show questions of the agent. Permission
        /// questions are always sent.
        can_answer: bool,
    },
}

/// Sends a permission question to the client. Returns None if the client is
/// gone or drops the question.
pub(crate) async fn ask_permission(
    client: &mpsc::Sender<ClientRequest>,
    question: PermissionQuestion,
) -> Option<PolicyPermission> {
    let (answer, answered) = oneshot::channel();
    let request = PermissionRequest { question, answer };
    client.send(ClientRequest::Permission(request)).await.ok()?;
    answered.await.ok()
}

/// Lets the user of the client write a text. Returns None without an answer.
pub(crate) async fn ask_text(client: &mpsc::Sender<ClientRequest>, text: &str) -> Option<String> {
    match ask(client, text, QuestionKind::Text).await? {
        ClientAnswer::Text(text) => Some(text),
        ClientAnswer::Rows(_) => None,
    }
}

/// Lets the user of the client choose from the options. Returns None without a
/// valid answer.
///
/// # Arguments
/// * `kind` - Creates the kind of the question from the rows
pub(crate) async fn ask_rows<T: Clone + Display>(
    client: &mpsc::Sender<ClientRequest>,
    text: &str,
    options: Vec<T>,
    kind: fn(Vec<String>) -> QuestionKind,
) -> Option<Vec<T>> {
    if options.is_empty() {
        return None;
    }
    let rows = options.iter().map(ToString::to_string).collect();
    match ask(client, text, kind(rows)).await? {
        ClientAnswer::Rows(rows) => rows.iter().map(|row| options.get(*row).cloned()).collect(),
        ClientAnswer::Text(_) => None,
    }
}

async fn ask(
    client: &mpsc::Sender<ClientRequest>,
    text: &str,
    kind: QuestionKind,
) -> Option<ClientAnswer> {
    let (answer, answered) = oneshot::channel();
    let question = ClientQuestion { text: text.to_string(), kind };
    let request = QuestionRequest { question, answer };
    client.send(ClientRequest::Question(request)).await.ok()?;
    answered.await.ok()
}
