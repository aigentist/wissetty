//! Runs one turn: sends the events of the agent to the client and the answers
//! of the user to the agent.

use std::future::Future;
use std::pin::pin;

use agent_client_protocol::v1::schema::{
    PermissionOption, PermissionOptionId, SessionUpdate, StopReason, ToolCallId, ToolCallUpdate,
};
use forge_api::{
    ClientAnswer, ClientQuestion, ClientRequest, MpscStream, PermissionRequest, QuestionRequest,
};
use forge_domain::{ChatResponse, PolicyPermission};
use futures::StreamExt;
use futures::future::Either;
use futures::stream::FuturesUnordered;
use tokio::sync::{mpsc, oneshot, watch};

use crate::convert;
use crate::updates::{ShownQuestion, Updates};

/// The other side of a session.
pub trait Client: Sync {
    /// Shows something. Does not wait for the delivery.
    fn update(&self, update: SessionUpdate);

    /// Lets the user choose one of the options for a permission. Returns none
    /// if there is no answer.
    fn ask_permission(
        &self,
        call: ToolCallUpdate,
        options: Vec<PermissionOption>,
    ) -> impl Future<Output = Option<PermissionOptionId>> + Send;

    /// Lets the user answer a question of the agent. Returns none if there is
    /// no answer.
    ///
    /// # Arguments
    /// * `call` - The tool call that asks, if it is known
    /// * `question` - The question with its choices
    fn ask_question(
        &self,
        call: Option<ToolCallId>,
        question: ClientQuestion,
    ) -> impl Future<Output = Option<ClientAnswer>> + Send;
}

/// A question that the user has answered or that was withdrawn.
enum Answered {
    Permission {
        question: Box<ShownQuestion>,
        choice: Option<PermissionOptionId>,
        answer: oneshot::Sender<PolicyPermission>,
    },
    Question {
        reply: Option<ClientAnswer>,
        answer: oneshot::Sender<ClientAnswer>,
    },
}

/// The events of a turn.
pub type Events = MpscStream<anyhow::Result<ChatResponse>>;

/// Runs a turn until the agent has ended or the user cancels it. In both cases
/// nothing of it works any longer when this returns.
///
/// # Arguments
/// * `client` - Shows the updates and answers the questions
/// * `chat` - Starts the agent
/// * `requests` - Questions of the session
/// * `cancel` - Becomes true when the user cancels the turn
/// * `updates` - State of the conversion for this turn
///
/// # Errors
/// Returns the error that has ended the turn.
pub async fn run(
    client: &impl Client,
    chat: impl Future<Output = anyhow::Result<Events>>,
    requests: &mut mpsc::Receiver<ClientRequest>,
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
                Some(answered) = questions.next() => {
                    // The cancel can arrive while the answer is taken
                    if *cancel.borrow() {
                        break Ok(StopReason::Cancelled);
                    }
                    // The tool may have reached its time limit, so nobody has
                    // to take the answer
                    match answered {
                        Answered::Permission { question, choice, answer } => {
                            let permission = convert::permission_answer(choice.as_ref());
                            send(updates.answered(&question, &permission));
                            let _ = answer.send(permission);
                        }
                        Answered::Question { reply: Some(reply), answer } => {
                            let _ = answer.send(reply);
                        }
                        Answered::Question { reply: None, .. } => {}
                    }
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
                Some(request) = requests.recv() => match request {
                    // Left over from a turn that was cancelled
                    ClientRequest::Permission(request) if request.answer.is_closed() => {}
                    ClientRequest::Question(request) if request.answer.is_closed() => {}
                    ClientRequest::Permission(PermissionRequest { question, mut answer }) => {
                        let options = convert::permission_options(&question);
                        let (announced, question) = updates.ask(&question);
                        send(announced);
                        questions.push(Either::Left(async move {
                            let asked = client.ask_permission(question.call.clone(), options);
                            let choice = until_closed(asked, &mut answer).await;
                            Answered::Permission { question: Box::new(question), choice, answer }
                        }));
                    }
                    ClientRequest::Question(QuestionRequest { question, mut answer }) => {
                        let asked = client.ask_question(updates.asking_call(), question);
                        questions.push(Either::Right(async move {
                            let reply = until_closed(asked, &mut answer).await;
                            Answered::Question { reply, answer }
                        }));
                    }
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

/// Waits for the answer of the user. Withdraws the question when nobody needs
/// its answer any longer.
async fn until_closed<T, A>(
    asked: impl Future<Output = Option<T>>,
    answer: &mut oneshot::Sender<A>,
) -> Option<T> {
    tokio::select! {
        reply = asked => reply,
        () = answer.closed() => None,
    }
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
    use forge_api::QuestionKind;
    use forge_domain::{
        ChatResponseContent, PermissionOperation, PermissionQuestion, ToolCallFull, ToolOutput,
        ToolResult,
    };
    use pretty_assertions::assert_eq;
    use tokio::sync::Notify;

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

        async fn ask_permission(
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

        async fn ask_question(
            &self,
            call: Option<ToolCallId>,
            question: ClientQuestion,
        ) -> Option<ClientAnswer> {
            let call = call.map(|id| id.to_string()).unwrap_or_default();
            self.write(format!("{} {call}", question.text));
            if let Some(cancel) = &self.cancel_on_question {
                cancel.send_replace(true);
            }
            match self.choice {
                Some("") => None,
                Some(text) => Some(ClientAnswer::Text(text.to_string())),
                None => std::future::pending().await,
            }
        }
    }

    struct Fixture {
        requests: mpsc::Receiver<ClientRequest>,
        asker: mpsc::Sender<ClientRequest>,
        cancel: watch::Sender<bool>,
    }

    impl Fixture {
        fn new() -> Self {
            let (asker, requests) = mpsc::channel(4);
            Self { requests, asker, cancel: watch::Sender::new(false) }
        }

        async fn run(
            &mut self,
            client: &FakeClient,
            chat: impl Future<Output = anyhow::Result<Events>>,
        ) -> anyhow::Result<StopReason> {
            let mut cancel = self.cancel.subscribe();
            let updates = Updates::new("t", true);
            run(client, chat, &mut self.requests, &mut cancel, updates).await
        }
    }

    fn request() -> (ClientRequest, oneshot::Receiver<PolicyPermission>) {
        let operation =
            PermissionOperation::Execute { command: "ls".to_string(), cwd: PathBuf::from("/work") };
        let (answer, receiver) = oneshot::channel();
        let question = PermissionQuestion::new("Run ls?", operation);
        let request = PermissionRequest { question, answer };
        (ClientRequest::Permission(request), receiver)
    }

    fn question() -> (ClientRequest, oneshot::Receiver<ClientAnswer>) {
        let (answer, receiver) = oneshot::channel();
        let question = ClientQuestion { text: "Name?".to_string(), kind: QuestionKind::Text };
        let request = QuestionRequest { question, answer };
        (ClientRequest::Question(request), receiver)
    }

    fn text(text: &str) -> ChatResponse {
        ChatResponseContent::Markdown { text: text.to_string(), partial: true }.into()
    }

    /// Runs a tool that asks the user, as the agent does. The answer goes
    /// to `answers`.
    async fn asking_tool<T: Send + 'static>(
        asker: mpsc::Sender<ClientRequest>,
        answers: Arc<Mutex<Vec<Option<T>>>>,
        (request, answer): (ClientRequest, oneshot::Receiver<T>),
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
            .run(
                &client,
                asking_tool(fixture.asker.clone(), answers.clone(), request()),
            )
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
                .run(
                    &client,
                    asking_tool(fixture.asker.clone(), answers.clone(), request()),
                )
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
    async fn test_question_of_the_agent_belongs_to_its_call() {
        let mut actual = Vec::new();
        for choice in ["Ann", ""] {
            let mut fixture = Fixture::new();
            let client = FakeClient::choosing(choice);
            let answers = Arc::new(Mutex::new(Vec::new()));
            let chat = asking_tool(fixture.asker.clone(), answers.clone(), question());
            fixture.run(&client, chat).await.unwrap();
            actual.push((client.log(), answers.lock().unwrap().clone()));
        }

        let log = ["call", "Name? t-1", "completed", "text"].map(String::from);
        let expected = vec![
            (
                log.to_vec(),
                vec![Some(ClientAnswer::Text("Ann".to_string()))],
            ),
            (log.to_vec(), vec![None]),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_cancel_during_a_question_of_the_agent() {
        let mut fixture = Fixture::new();
        let client = FakeClient {
            cancel_on_question: Some(fixture.cancel.clone()),
            ..Default::default()
        };
        let answers = Arc::new(Mutex::new(Vec::new()));

        let chat = asking_tool(fixture.asker.clone(), answers.clone(), question());
        let reason = fixture.run(&client, chat).await.unwrap();

        let actual = (reason, client.log(), answers.lock().unwrap().clone());
        let expected = (
            StopReason::Cancelled,
            ["call", "Name? t-1", "failed"].map(String::from).to_vec(),
            vec![],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_question_is_withdrawn_when_its_tool_has_ended() {
        let mut fixture = Fixture::new();
        // The user never answers
        let client = FakeClient::default();
        let asker = fixture.asker.clone();
        let chat = async {
            Ok(MpscStream::spawn(|events| async move {
                let (request, mut answer) = question();
                asker.send(request).await.unwrap();
                tokio::task::yield_now().await;
                answer.close();
                drop(answer);
                events.send(Ok(text("Ready"))).await.unwrap();
            }))
        };

        let actual = fixture.run(&client, chat).await.unwrap();

        let expected = StopReason::EndTurn;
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
            .run(
                &client,
                asking_tool(fixture.asker.clone(), answers.clone(), request()),
            )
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
