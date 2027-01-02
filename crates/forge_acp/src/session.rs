//! A session of a client: one conversation in one directory.

use std::sync::PoisonError;

use agent_client_protocol::Error;
use agent_client_protocol::v1::schema::{
    SessionConfigOption, SessionUpdate, SetSessionConfigOptionRequest, StopReason,
};
use forge_api::{API, ClientRequest, MpscStream};
use forge_domain::{
    AgentThread, ChatRequest, ChatResponseContent, Command, CompactionResult, Conversation,
    ConversationId, Event, EventValue, ThreadId, UserCommand,
};
use tokio::sync::{Mutex, mpsc, watch};
use uuid::Uuid;

use crate::options::{Choice, Options};
use crate::replay;
use crate::turn::{self, Client, Events};
use crate::updates::Updates;

/// Name of the command that shortens the conversation.
pub const COMPACT: &str = "compact";

/// What a prompt asks for.
#[derive(Debug, PartialEq)]
enum Request {
    Compact,
    Custom(UserCommand),
    Text(String),
}

impl Request {
    /// Finds the command that a prompt starts with. A prompt with an unknown
    /// name is a normal text, because it can also start with a path.
    fn parse(prompt: String, commands: Vec<Command>) -> Self {
        let Some(line) = prompt.trim_start().strip_prefix('/') else {
            return Self::Text(prompt);
        };
        let (name, text) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if name == COMPACT {
            return Self::Compact;
        }
        match commands.into_iter().find(|command| command.name == name) {
            Some(command) => Self::Custom(UserCommand::from_prompt(
                command.name,
                command.prompt.unwrap_or_default(),
                text,
            )),
            None => Self::Text(prompt),
        }
    }
}

/// One conversation with its own application instance.
pub struct Session<A> {
    id: ConversationId,
    api: A,
    shows_retries: bool,
    options: std::sync::Mutex<Options>,
    requests: Mutex<mpsc::Receiver<ClientRequest>>,
    /// Cancels the running turn. Only a turn has a receiver.
    cancel: watch::Sender<bool>,
}

/// The reservation of a session for one turn.
pub struct Turn {
    is_cancelled: watch::Receiver<bool>,
    /// What was chosen when the client sent the prompt
    choice: Choice,
}

impl<A> Session<A> {
    /// Creates a session for a new or a saved conversation.
    ///
    /// # Arguments
    /// * `id` - The conversation
    /// * `api` - The application instance of this session
    /// * `requests` - Gets the questions of this instance
    /// * `shows_retries` - Whether the user sees why a request is repeated
    /// * `options` - What the user can choose
    pub fn new(
        id: ConversationId,
        api: A,
        requests: mpsc::Receiver<ClientRequest>,
        shows_retries: bool,
        options: Options,
    ) -> Self {
        Self {
            id,
            api,
            shows_retries,
            options: std::sync::Mutex::new(options),
            requests: Mutex::new(requests),
            cancel: watch::Sender::new(false),
        }
    }

    /// The conversation of this session.
    pub fn id(&self) -> ConversationId {
        self.id
    }

    /// Reserves the session for a turn. Returns none while another one runs.
    /// Must not be called at the same time from several threads.
    pub fn begin(&self) -> Option<Turn> {
        if self.cancel.receiver_count() > 0 {
            return None;
        }
        self.cancel.send_replace(false);
        Some(Turn {
            is_cancelled: self.cancel.subscribe(),
            choice: self.options().choice(),
        })
    }

    /// What the user can choose, with the chosen values.
    pub fn config(&self) -> Vec<SessionConfigOption> {
        self.options().to_config()
    }

    /// Changes one option for the next prompts and returns all of them. A
    /// running turn keeps its values.
    ///
    /// # Errors
    /// Returns an error if the option or the value is not offered.
    pub fn choose(
        &self,
        request: &SetSessionConfigOptionRequest,
    ) -> Result<Vec<SessionConfigOption>, Error> {
        let mut options = self.options();
        options.choose(&request.config_id.0, &request.value)?;
        Ok(options.to_config())
    }

    fn options(&self) -> std::sync::MutexGuard<'_, Options> {
        self.options.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Cancels the running turn, if there is one.
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }

    /// Cancels the running turn and waits until it has ended.
    pub async fn close(&self) {
        self.cancel();
        self.cancel.closed().await;
    }
}

impl<A: API> Session<A> {
    /// Returns the updates that show the saved conversation again, or none if
    /// it does not exist.
    ///
    /// # Errors
    /// Returns an error if the conversation cannot be read.
    pub async fn history(&self) -> anyhow::Result<Option<Vec<SessionUpdate>>> {
        let Some(conversation) = self.api.conversation(&self.id).await? else {
            return Ok(None);
        };
        let replaced = self.api.replaced_messages(&self.id).await?;
        let messages = conversation.context.unwrap_or_default().messages;
        Ok(Some(replay::history(messages, replaced)))
    }

    /// Runs a turn.
    ///
    /// # Arguments
    /// * `client` - Shows the updates and answers the questions
    /// * `text` - The message of the user
    /// * `turn` - The reservation from [`Session::begin`]
    ///
    /// # Errors
    /// Returns the error that has ended the turn.
    pub async fn prompt(
        &self,
        client: &impl Client,
        text: String,
        mut turn: Turn,
    ) -> anyhow::Result<StopReason> {
        let updates = Updates::new(Uuid::new_v4().to_string(), self.shows_retries);
        let mut requests = self.requests.lock().await;
        turn::run(
            client,
            self.chat(text, turn.choice),
            &mut requests,
            &mut turn.is_cancelled,
            updates,
        )
        .await
    }

    /// The custom commands of the user and of the project. Without them if they
    /// cannot be loaded.
    pub async fn commands(&self) -> Vec<Command> {
        self.api.get_commands().await.unwrap_or_else(|error| {
            tracing::warn!(error = format!("{error:#}"), "The commands were not loaded");
            Vec::new()
        })
    }

    async fn chat(&self, text: String, choice: Choice) -> anyhow::Result<Events> {
        self.api.set_active_agent(choice.agent).await?;
        self.api.set_agent_override(choice.settings).await;
        // Only now, so that a session without a prompt leaves nothing behind
        if self.api.conversation(&self.id).await?.is_none() {
            self.api
                .upsert_conversation(Conversation::new(self.id))
                .await?;
        }
        let event = match Request::parse(text, self.commands().await) {
            Request::Compact => {
                let result = self.api.compact_conversation(&self.id).await?;
                return Ok(compacted(result));
            }
            Request::Custom(command) => command.into(),
            Request::Text(text) => Event::new(EventValue::text(text)),
        };
        let thread = AgentThread::new(ThreadId::generate()).is_detached(true);
        let request = ChatRequest::new(event, self.id).thread(thread);
        self.api.chat(request).await
    }
}

/// Tells the user how much shorter the conversation is.
fn compacted(result: CompactionResult) -> Events {
    let mut text = format!(
        "Context size reduced by {:.1}% (tokens), {:.1}% (messages)",
        result.token_reduction_percentage(),
        result.message_reduction_percentage()
    );
    if let Some(warning) = result.warning() {
        text.push_str("\n\n");
        text.push_str(&warning);
    }
    MpscStream::spawn(|events| async move {
        let content = ChatResponseContent::Markdown { text, partial: false };
        let _ = events.send(Ok(content.into())).await;
    })
}

#[cfg(test)]
mod tests {
    use forge_domain::ChatResponse;
    use futures::StreamExt;
    use pretty_assertions::assert_eq;

    use super::*;

    fn fixture() -> Session<()> {
        let (_, requests) = mpsc::channel(1);
        let id = ConversationId::generate();
        Session::new(id, (), requests, true, Options::default())
    }

    #[tokio::test]
    async fn test_compaction_without_the_model_gives_the_reason() {
        let fixture = CompactionResult::new(1000, 500, 20, 10).missing_notes("it is offline");

        let actual: Vec<_> = compacted(fixture)
            .filter_map(|event| async move {
                match event.unwrap() {
                    ChatResponse::TaskMessage {
                        content: ChatResponseContent::Markdown { text, .. },
                    } => Some(text),
                    _ => None,
                }
            })
            .collect()
            .await;

        let expected = vec![
            "Context size reduced by 50.0% (tokens), 50.0% (messages)\n\n\
             The summary was made without the model, because it is offline"
                .to_string(),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_prompt_with_a_known_name_is_a_command() {
        let fixture = || {
            vec![
                Command::default().name("review").prompt("Review it"),
                Command::default().name(COMPACT).prompt("Never used"),
            ]
        };
        let actual = [
            "/review",
            " /review\nsrc main",
            "/compact",
            "/reviews",
            "/home/me/a.txt is wrong",
            "Use /review",
            "/",
        ]
        .map(|prompt| Request::parse(prompt.to_string(), fixture()));
        let text = |text: &str| Request::Text(text.to_string());
        let expected = [
            Request::Custom(UserCommand::from_prompt("review", "Review it", "")),
            Request::Custom(UserCommand::from_prompt("review", "Review it", "src main")),
            Request::Compact,
            text("/reviews"),
            text("/home/me/a.txt is wrong"),
            text("Use /review"),
            text("/"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_only_one_turn_at_a_time() {
        let fixture = fixture();
        let first = fixture.begin();
        let second = fixture.begin().is_some();
        drop(first);
        let actual = (second, fixture.begin().is_some());
        let expected = (false, true);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cancel_does_not_reach_the_next_turn() {
        let fixture = fixture();
        let first = fixture.begin().unwrap();
        fixture.cancel();
        let is_first_cancelled = *first.is_cancelled.borrow();
        drop(first);
        fixture.cancel();
        let actual = (
            is_first_cancelled,
            *fixture.begin().unwrap().is_cancelled.borrow(),
        );
        let expected = (true, false);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_close_waits_for_the_turn() {
        let fixture = fixture();
        let mut turn = fixture.begin().unwrap();
        let work = async move {
            turn.is_cancelled
                .wait_for(|is_cancelled| *is_cancelled)
                .await
                .unwrap();
            tokio::task::yield_now().await;
            drop(turn);
            "ended"
        };
        let mut work = std::pin::pin!(work);
        let actual = tokio::select! {
            biased;
            () = fixture.close() => "closed too early",
            result = &mut work => result,
        };
        fixture.close().await;
        let expected = "ended";
        assert_eq!(actual, expected);
    }
}
