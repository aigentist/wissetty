//! Runs one turn: sends the events of the agent to the client and the answers
//! of the user to the agent.

use std::future::Future;
use std::pin::pin;

use agent_client_protocol::v1::schema::{
    PermissionOption, PermissionOptionId, SessionUpdate, StopReason, ToolCallUpdate,
};
use forge_api::{MpscStream, PermissionRequest};
use forge_domain::ChatResponse;
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use tokio::sync::{mpsc, watch};

use crate::convert;
use crate::updates::Updates;

/// The other side of a session.
pub trait Client: Sync {
    /// Shows something. Does not wait for the delivery.
    fn update(&self, update: SessionUpdate);

    /// Lets the user choose one of the options. Returns none if there is no
    /// answer.
    fn ask(
        &self,
        call: ToolCallUpdate,
        options: Vec<PermissionOption>,
    ) -> impl Future<Output = Option<PermissionOptionId>> + Send;
}

/// The events of a turn.
pub type Events = MpscStream<anyhow::Result<ChatResponse>>;

/// Runs a turn until the agent has ended or the user cancels it. In both cases
/// nothing of it works any longer when this returns.
///
/// # Arguments
/// * `client` - Shows the updates and answers the questions
/// * `chat` - Starts the agent
/// * `permissions` - Permission questions of the session
/// * `cancel` - Becomes true when the user cancels the turn
/// * `updates` - State of the conversion for this turn
///
/// # Errors
/// Returns the error that has ended the turn.
pub async fn run(
    client: &impl Client,
    chat: impl Future<Output = anyhow::Result<Events>>,
    permissions: &mut mpsc::Receiver<PermissionRequest>,
    cancel: &mut watch::Receiver<bool>,
    mut updates: Updates,
) -> anyhow::Result<StopReason> {
    let send = |updates: Vec<SessionUpdate>| {
        for update in updates {
            client.update(update);
        }
    };
    let mut events: Option<Events> = None;
    let result = {
        let mut chat = pin!(chat);
        let mut questions = FuturesUnordered::new();
        loop {
            tokio::select! {
                // First the end, so that no result of a cancelled turn is
                // shown, then the answers, which let the agent continue
                biased;
                () = cancelled(cancel) => break Ok(StopReason::Cancelled),
                Some((question, choice, answer)) = questions.next() => {
                    // The cancel can arrive while the answer is taken
                    if *cancel.borrow() {
                        break Ok(StopReason::Cancelled);
                    }
                    let choice: Option<PermissionOptionId> = choice;
                    let permission = convert::permission_answer(choice.as_ref());
                    send(updates.answered(&question, &permission));
                    let answer: tokio::sync::oneshot::Sender<_> = answer;
                    // The tool may have reached its time limit
                    let _ = answer.send(permission);
                }
                started = chat.as_mut(), if events.is_none() => match started {
                    Ok(started) => events = Some(started),
                    Err(error) => break Err(error),
                },
                event = next(&mut events), if events.is_some() => match event {
                    Some(Ok(event)) => send(updates.response(event)),
                    Some(Err(error)) => break Err(error),
                    None => break Ok(updates.stop_reason()),
                },
                Some(request) = permissions.recv() => {
                    let PermissionRequest { question, mut answer } = request;
                    // Left over from a turn that was cancelled
                    if answer.is_closed() {
                        continue;
                    }
                    let (announced, question) = updates.ask(&question);
                    send(announced);
                    questions.push(async move {
                        let asked = client.ask(question.call.clone(), convert::permission_options());
                        let choice = tokio::select! {
                            choice = asked => choice,
                            // Withdraws the question
                            () = answer.closed() => None,
                        };
                        (question, choice, answer)
                    });
                }
            }
        }
    };

    if let Some(events) = events {
        events.cancel().await;
    }
    send(updates.finish());
    result
}

/// Waits until the turn is cancelled, also because its session is gone.
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|is_cancelled| *is_cancelled).await;
}

async fn next(events: &mut Option<Events>) -> Option<anyhow::Result<ChatResponse>> {
    match events {
        Some(events) => events.next().await,
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use agent_client_protocol::v1::schema::ToolCallStatus;
    use forge_domain::{
        ChatResponseContent, PermissionOperation, PermissionQuestion, PolicyPermission,
        ToolCallFull, ToolOutput, ToolResult,
    };
    use pretty_assertions::assert_eq;
    use tokio::sync::{Notify, oneshot};

    use super::*;

    /// Writes down what the client gets, one word for each message.
    #[derive(Default)]
    struct FakeClient {
        log: Arc<Mutex<Vec<String>>>,
        /// The option the user chooses, none leaves the question open
        choice: Option<&'static str>,
        /// Cancels the turn when a question arrives
        cancel_on_question: Option<watch::Sender<bool>>,
    }

    impl FakeClient {
        fn choosing(choice: &'static str) -> Self {
            Self { choice: Some(choice), ..Default::default() }
        }

        fn write(&self, entry: impl Into<String>) {
            self.log.lock().unwrap().push(entry.into());
        }

        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl Client for FakeClient {
        fn update(&self, update: SessionUpdate) {
            self.write(match update {
                SessionUpdate::AgentMessageChunk(_) => "text",
                SessionUpdate::ToolCall(_) => "call",
                SessionUpdate::ToolCallUpdate(update) => match update.fields.status {
                    Some(ToolCallStatus::Completed) => "completed",
                    Some(ToolCallStatus::Failed) => "failed",
                    _ => "changed",
                },
                _ => "other",
            });
        }

        async fn ask(
            &self,
            _call: ToolCallUpdate,
            _options: Vec<PermissionOption>,
        ) -> Option<PermissionOptionId> {
            self.write("question");
            if let Some(cancel) = &self.cancel_on_question {
                cancel.send_replace(true);
            }
            match self.choice {
                Some("") => None,
                Some(choice) => Some(choice.into()),
                None => std::future::pending().await,
            }
        }
    }

    struct Fixture {
        permissions: mpsc::Receiver<PermissionRequest>,
        asker: mpsc::Sender<PermissionRequest>,
        cancel: watch::Sender<bool>,
    }

    impl Fixture {
        fn new() -> Self {
            let (asker, permissions) = mpsc::channel(4);
            Self { permissions, asker, cancel: watch::Sender::new(false) }
        }

        async fn run(
            &mut self,
            client: &FakeClient,
            chat: impl Future<Output = anyhow::Result<Events>>,
        ) -> anyhow::Result<StopReason> {
            let mut cancel = self.cancel.subscribe();
            let updates = Updates::new("t", true);
            run(client, chat, &mut self.permissions, &mut cancel, updates).await
        }
    }

    fn request() -> (PermissionRequest, oneshot::Receiver<PolicyPermission>) {
        let operation =
            PermissionOperation::Execute { command: "ls".to_string(), cwd: PathBuf::from("/work") };
        let (answer, receiver) = oneshot::channel();
        let question = PermissionQuestion::new("Run ls?", operation);
        (PermissionRequest { question, answer }, receiver)
    }

    fn text(text: &str) -> ChatResponse {
        ChatResponseContent::Markdown { text: text.to_string(), partial: true }.into()
    }

    /// Runs a tool that needs a permission, as the agent does. The answer goes
    /// to `answers`.
    async fn asking_tool(
        asker: mpsc::Sender<PermissionRequest>,
        answers: Arc<Mutex<Vec<Option<PolicyPermission>>>>,
    ) -> anyhow::Result<Events> {
        Ok(MpscStream::spawn(|events| async move {
            let notifier = Arc::new(Notify::new());
            let tool_call = ToolCallFull::new("shell");
            let start = ChatResponse::ToolCallStart {
                tool_call,
                notifier: notifier.clone(),
                has_title: false,
                needs_terminal: true,
            };
            events.send(Ok(start)).await.unwrap();
            notifier.notified().await;
            let (request, answer) = request();
            asker.send(request).await.unwrap();
            let answer = answer.await.ok();
            answers.lock().unwrap().push(answer);
            let result = ToolResult::new("shell").output(Ok(ToolOutput::text("done")));
            events
                .send(Ok(ChatResponse::ToolCallEnd(result)))
                .await
                .unwrap();
            events.send(Ok(text("Ready"))).await.unwrap();
        }))
    }

    #[tokio::test]
    async fn test_updates_keep_their_order() {
        let mut fixture = Fixture::new();
        let client = FakeClient::choosing("Accept");
        let answers = Arc::new(Mutex::new(Vec::new()));

        let reason = fixture
            .run(&client, asking_tool(fixture.asker.clone(), answers.clone()))
            .await
            .unwrap();

        let actual = (reason, client.log(), answers.lock().unwrap().clone());
        let expected = (
            StopReason::EndTurn,
            ["call", "question", "completed", "text"]
                .map(String::from)
                .to_vec(),
            vec![Some(PolicyPermission::Accept)],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_failed_and_unknown_answers_reject() {
        let mut actual = Vec::new();
        for choice in ["", "else"] {
            let mut fixture = Fixture::new();
            let client = FakeClient::choosing(choice);
            let answers = Arc::new(Mutex::new(Vec::new()));
            fixture
                .run(&client, asking_tool(fixture.asker.clone(), answers.clone()))
                .await
                .unwrap();
            actual.push((client.log(), answers.lock().unwrap().clone()));
        }
        let rejected = (
            ["call", "question", "failed", "text"]
                .map(String::from)
                .to_vec(),
            vec![Some(PolicyPermission::Reject)],
        );
        let expected = vec![rejected.clone(), rejected];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_cancel_during_a_question() {
        let mut fixture = Fixture::new();
        let client = FakeClient {
            cancel_on_question: Some(fixture.cancel.clone()),
            ..Default::default()
        };
        let answers = Arc::new(Mutex::new(Vec::new()));

        let reason = fixture
            .run(&client, asking_tool(fixture.asker.clone(), answers.clone()))
            .await
            .unwrap();

        // The tool was stopped and did not get an answer
        let actual = (reason, client.log(), answers.lock().unwrap().clone());
        let expected = (
            StopReason::Cancelled,
            ["call", "question", "failed"].map(String::from).to_vec(),
            vec![],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_question_of_a_cancelled_turn_is_not_shown_later() {
        let mut fixture = Fixture::new();
        let client = FakeClient::choosing("Accept");
        let (left_over, receiver) = request();
        drop(receiver);
        fixture.asker.send(left_over).await.unwrap();

        let chat = async {
            Ok(MpscStream::spawn(|events| async move {
                tokio::task::yield_now().await;
                events.send(Ok(text("Hello"))).await.unwrap();
            }))
        };
        let reason = fixture.run(&client, chat).await.unwrap();

        let actual = (reason, client.log());
        let expected = (StopReason::EndTurn, vec!["text".to_string()]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_cancel_wins_over_a_ready_result() {
        let mut fixture = Fixture::new();
        let client = FakeClient::default();
        let (events, ready) = {
            let ready = Arc::new(Notify::new());
            let sent = ready.clone();
            let events = MpscStream::spawn(|events| async move {
                events.send(Ok(text("Late"))).await.unwrap();
                sent.notify_one();
            });
            (events, ready)
        };
        ready.notified().await;

        let cancel = fixture.cancel.clone();
        let chat = async move {
            cancel.send_replace(true);
            Ok(events)
        };
        let reason = fixture.run(&client, chat).await.unwrap();

        let actual = (reason, client.log());
        let expected = (StopReason::Cancelled, vec![]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_cancel_while_the_chat_starts() {
        /// Reports that the work was dropped.
        struct Work(Arc<AtomicBool>);

        impl Drop for Work {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let mut fixture = Fixture::new();
        let is_dropped = Arc::new(AtomicBool::new(false));
        let work = Work(is_dropped.clone());
        let cancel = fixture.cancel.clone();
        let chat = async move {
            let _work = work;
            cancel.send_replace(true);
            std::future::pending().await
        };

        let reason = fixture.run(&FakeClient::default(), chat).await.unwrap();

        let actual = (reason, is_dropped.load(Ordering::Acquire));
        let expected = (StopReason::Cancelled, true);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_error_ends_the_turn() {
        let mut fixture = Fixture::new();
        let client = FakeClient::default();
        let chat = async {
            Ok(MpscStream::spawn(|events| async move {
                let start = ChatResponse::ToolCallStart {
                    tool_call: ToolCallFull::new("shell"),
                    notifier: Arc::new(Notify::new()),
                    has_title: false,
                    needs_terminal: true,
                };
                events.send(Ok(start)).await.unwrap();
                events.send(Err(anyhow::anyhow!("no key"))).await.unwrap();
            }))
        };

        let error = fixture.run(&client, chat).await.unwrap_err();

        let actual = (error.to_string(), client.log());
        let expected = (
            "no key".to_string(),
            ["call", "failed"].map(String::from).to_vec(),
        );
        assert_eq!(actual, expected);
    }
}
