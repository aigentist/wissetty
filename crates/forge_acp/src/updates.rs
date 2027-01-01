//! Converts the events of a turn to the updates that a client shows.

use agent_client_protocol::v1::schema::{
    ContentChunk, SessionUpdate, StopReason, ToolCall, ToolCallContent, ToolCallId, ToolCallStatus,
    ToolCallUpdate, ToolCallUpdateFields,
};
use forge_domain::{
    Category, ChatResponse, ChatResponseContent, FileChange, InterruptionReason,
    PermissionQuestion, PolicyPermission, SubagentEvent, ThreadId, TitleFormat, ToolCallFull,
    ToolResult,
};

use crate::convert;

/// The tool call that runs now. The agent runs them one after the other.
struct OpenCall {
    id: ToolCallId,
    title: String,
    has_own_title: bool,
    output: String,
    /// The diffs of the files it has changed
    changes: Vec<ToolCallContent>,
    is_refused: bool,
}

/// A subagent that works now, shown as one tool call.
struct OpenSubagent {
    id: ToolCallId,
    thread: ThreadId,
    text: String,
    /// The diffs of the files it has changed
    changes: Vec<ToolCallContent>,
}

impl OpenSubagent {
    /// Shows a diff at once, so that a cancelled turn does not lose it.
    fn change(&mut self, change: &FileChange) -> SessionUpdate {
        add_change(&mut self.changes, change);
        let fields = ToolCallUpdateFields::new().content(self.changes.clone());
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(self.id.clone(), fields))
    }
}

/// Adds the diff of a file. A removed file looks like an emptied one in it, so
/// a line above says what happened.
fn add_change(content: &mut Vec<ToolCallContent>, change: &FileChange) {
    if change.after.is_none() {
        let text = format!("Removed {}", convert::path_text(&change.path));
        content.push(convert::code_block(&text));
    }
    content.extend(convert::change_content(change));
}

/// A permission question that is shown to the user.
#[derive(Clone, Debug, PartialEq)]
pub struct ShownQuestion {
    /// The tool call the question belongs to, with what the user must know
    pub call: ToolCallUpdate,
    /// Whether the tool call exists only for this question
    is_own_call: bool,
}

/// Remembers what is still open in a turn.
pub struct Updates {
    prefix: String,
    count: usize,
    shows_retries: bool,
    call: Option<OpenCall>,
    subagents: Vec<OpenSubagent>,
    questions: Vec<ToolCallId>,
    stop_reason: StopReason,
}

impl Updates {
    /// Creates the state for one turn.
    ///
    /// # Arguments
    /// * `prefix` - Start of the tool call IDs, unique in the session
    /// * `shows_retries` - Whether the user sees why a request is repeated
    pub fn new(prefix: impl Into<String>, shows_retries: bool) -> Self {
        Self {
            prefix: prefix.into(),
            count: 0,
            shows_retries,
            call: None,
            subagents: Vec::new(),
            questions: Vec::new(),
            stop_reason: StopReason::EndTurn,
        }
    }

    /// Why the turn has ended, when it was not cancelled.
    pub fn stop_reason(&self) -> StopReason {
        self.stop_reason
    }

    /// Converts an event of the agent. Tool calls are acknowledged, because
    /// the agent waits for that before it runs them.
    pub fn response(&mut self, response: ChatResponse) -> Vec<SessionUpdate> {
        match response {
            ChatResponse::TaskMessage { content } => match content {
                ChatResponseContent::ToolInput(title) => self.title(&title),
                ChatResponseContent::ToolOutput(text) => self.output(&text),
                ChatResponseContent::Markdown { text, .. } => message(text),
            },
            ChatResponse::TaskReasoning { content } if !content.is_empty() => {
                vec![SessionUpdate::AgentThoughtChunk(ContentChunk::new(
                    content.into(),
                ))]
            }
            ChatResponse::ToolCallStart { tool_call, notifier, .. } => {
                let updates = self.start_call(&tool_call);
                notifier.notify_one();
                updates
            }
            ChatResponse::ToolCallEnd(result) => self.end_call(&result),
            ChatResponse::FileChanged(change) => {
                if let Some(open) = &mut self.call {
                    add_change(&mut open.changes, &change);
                }
                Vec::new()
            }
            ChatResponse::TodosChanged(todos) => vec![SessionUpdate::Plan(convert::plan(&todos))],
            ChatResponse::Subagent { thread, event } => self.subagent(thread, event),
            ChatResponse::RetryAttempt { cause, .. } if self.shows_retries => {
                paragraph(&convert::plain_text(cause.as_str()))
            }
            ChatResponse::Interrupt { reason } => match reason {
                InterruptionReason::MaxRequestPerTurnLimitReached { limit } => {
                    self.stop_reason = StopReason::MaxTurnRequests;
                    paragraph(&format!("Maximum request ({limit}) per turn achieved"))
                }
                InterruptionReason::MaxToolFailurePerTurnLimitReached { limit, .. } => paragraph(
                    &format!("Maximum tool failure limit ({limit}) reached for this turn"),
                ),
            },
            // Sizes and speeds have no place in version 1 of the protocol
            _ => Vec::new(),
        }
    }

    /// The tool call that a question of now belongs to. None while a subagent
    /// works: it does not announce its calls, so the question could belong to
    /// any of them.
    pub fn asking_call(&self) -> Option<ToolCallId> {
        let open = self.call.as_ref().filter(|_| self.subagents.is_empty())?;
        Some(open.id.clone())
    }

    /// Prepares a permission question. The updates must be sent before it.
    pub fn ask(&mut self, question: &PermissionQuestion) -> (Vec<SessionUpdate>, ShownQuestion) {
        let title = convert::question_title(&question.message);
        let fields = ToolCallUpdateFields::new()
            .title(title.clone())
            .content(convert::operation_content(&question.operation));

        if let Some(id) = self.asking_call() {
            let call = ToolCallUpdate::new(id, fields);
            return (Vec::new(), ShownQuestion { call, is_own_call: false });
        }

        let id = self.next_id();
        self.questions.push(id.clone());
        let announced = ToolCall::new(id.clone(), title).status(ToolCallStatus::Pending);
        let call = ToolCallUpdate::new(id, fields);
        (
            vec![SessionUpdate::ToolCall(announced)],
            ShownQuestion { call, is_own_call: true },
        )
    }

    /// Takes the answer to a permission question.
    pub fn answered(
        &mut self,
        question: &ShownQuestion,
        answer: &PolicyPermission,
    ) -> Vec<SessionUpdate> {
        let id = &question.call.tool_call_id;
        let is_rejected = *answer == PolicyPermission::Reject;
        if question.is_own_call {
            self.questions.retain(|open| open != id);
            return vec![status(id.clone(), !is_rejected)];
        }
        if let Some(open) = self.call.as_mut().filter(|open| open.id == *id) {
            open.is_refused |= is_rejected;
        }
        Vec::new()
    }

    /// Marks everything that is still open as failed.
    pub fn finish(&mut self) -> Vec<SessionUpdate> {
        let call = self.call.take().map(|call| {
            // The title may still be the one of a permission question
            let mut fields = ToolCallUpdateFields::new()
                .title(call.title)
                .status(ToolCallStatus::Failed);
            // A hook can still run after the tool has changed the file
            if !call.changes.is_empty() {
                fields = fields.content(call.changes);
            }
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(call.id, fields))
        });
        let subagents = self.subagents.drain(..).map(|subagent| subagent.id);
        let others = subagents
            .chain(self.questions.drain(..))
            .map(|id| status(id, false));
        call.into_iter().chain(others).collect()
    }

    fn next_id(&mut self) -> ToolCallId {
        self.count += 1;
        ToolCallId::from(format!("{}-{}", self.prefix, self.count))
    }

    fn start_call(&mut self, call: &ToolCallFull) -> Vec<SessionUpdate> {
        // Calls run one after the other, so this is `ask_user`: it announces
        // its open call again, only with the name, to wait for the interface
        if self.call.is_some() {
            return Vec::new();
        }
        let id = self.next_id();
        let started = convert::tool_call(id.to_string(), call);
        let title = started.title.clone();
        self.call = Some(OpenCall {
            id,
            title,
            has_own_title: false,
            output: String::new(),
            changes: Vec::new(),
            is_refused: false,
        });
        vec![SessionUpdate::ToolCall(started)]
    }

    fn end_call(&mut self, result: &ToolResult) -> Vec<SessionUpdate> {
        let Some(open) = self.call.take() else {
            return Vec::new();
        };
        let content = if !open.changes.is_empty() {
            open.changes
        } else if open.output.is_empty() {
            let output = result.output.joined_text().unwrap_or_default();
            text_content(&convert::plain_text(&output))
        } else {
            text_content(&open.output)
        };
        let is_done = !result.is_error() && !open.is_refused;
        // Replaces the title and the content of a permission question
        let fields = ToolCallUpdateFields::new()
            .title(open.title)
            .status(end_status(is_done))
            .content(content);
        vec![SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            open.id, fields,
        ))]
    }

    fn title(&mut self, title: &TitleFormat) -> Vec<SessionUpdate> {
        let text = convert::title_text(title);
        match (&mut self.call, &title.category) {
            (_, Category::Warning) => paragraph(&text),
            // The result of the call says the same to the user
            (Some(open), Category::Error) => {
                open.is_refused = true;
                Vec::new()
            }
            // The first title names the call, a later one tells what happened
            (Some(open), _) if !open.has_own_title => {
                open.has_own_title = true;
                open.title = text.clone();
                let fields = ToolCallUpdateFields::new().title(text);
                vec![SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    open.id.clone(),
                    fields,
                ))]
            }
            (None, Category::Debug) => Vec::new(),
            _ => paragraph(&text),
        }
    }

    fn output(&mut self, text: &str) -> Vec<SessionUpdate> {
        let text = convert::plain_text(text);
        match &mut self.call {
            Some(open) => {
                open.output.push_str(&text);
                Vec::new()
            }
            None => paragraph(&text),
        }
    }

    fn subagent(&mut self, thread: ThreadId, event: SubagentEvent) -> Vec<SessionUpdate> {
        if let SubagentEvent::Started { agent, task, .. } = event {
            let id = self.next_id();
            self.subagents.push(OpenSubagent {
                id: id.clone(),
                thread,
                text: String::new(),
                changes: Vec::new(),
            });
            let first_line = task.lines().next().unwrap_or_default();
            let title = convert::plain_text(&format!("{agent}: {first_line}"));
            let started = ToolCall::new(id, title)
                .status(ToolCallStatus::InProgress)
                .content(vec![ToolCallContent::from(convert::plain_text(&task))]);
            return vec![SessionUpdate::ToolCall(started)];
        }

        let position = self.subagents.iter().position(|open| open.thread == thread);
        match event {
            SubagentEvent::Response(response) => {
                if let ChatResponse::FileChanged(change) = &*response {
                    return position
                        .and_then(|index| self.subagents.get_mut(index))
                        .map(|subagent| subagent.change(change))
                        .into_iter()
                        .collect();
                }
                let subagent = position.and_then(|index| self.subagents.get_mut(index));
                collect_answer(subagent, *response);
                Vec::new()
            }
            SubagentEvent::Finished { is_error } => position
                .map(|index| self.subagents.remove(index))
                .map(|subagent| {
                    let mut fields = ToolCallUpdateFields::new().status(end_status(!is_error));
                    if !subagent.text.is_empty() {
                        let mut content = subagent.changes;
                        content.push(ToolCallContent::from(subagent.text));
                        fields = fields.content(content);
                    }
                    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(subagent.id, fields))
                })
                .into_iter()
                .collect(),
            SubagentEvent::Started { .. } | SubagentEvent::CommandOutput(_) => Vec::new(),
        }
    }
}

/// Keeps the last text of a subagent, which is its answer.
fn collect_answer(subagent: Option<&mut OpenSubagent>, response: ChatResponse) {
    let mut unknown = String::new();
    let text = subagent.map_or(&mut unknown, |subagent| &mut subagent.text);
    match response {
        ChatResponse::TaskMessage {
            content: ChatResponseContent::Markdown { text: part, partial },
        } => {
            if !partial {
                text.clear();
            }
            text.push_str(&part);
        }
        ChatResponse::ToolCallStart { notifier, .. } => {
            text.clear();
            notifier.notify_one();
        }
        ChatResponse::ToolCallEnd(_) => text.clear(),
        _ => {}
    }
}

pub(crate) fn end_status(is_done: bool) -> ToolCallStatus {
    if is_done {
        ToolCallStatus::Completed
    } else {
        ToolCallStatus::Failed
    }
}

fn status(id: ToolCallId, is_done: bool) -> SessionUpdate {
    let fields = ToolCallUpdateFields::new().status(end_status(is_done));
    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id, fields))
}

pub(crate) fn text_content(text: &str) -> Vec<ToolCallContent> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    vec![convert::code_block(text)]
}

fn message(text: String) -> Vec<SessionUpdate> {
    if text.is_empty() {
        return Vec::new();
    }
    vec![SessionUpdate::AgentMessageChunk(ContentChunk::new(
        text.into(),
    ))]
}

/// Shows a text of the application apart from the answer of the model.
fn paragraph(text: &str) -> Vec<SessionUpdate> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    message(format!("\n\n{}\n\n", text.trim()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use agent_client_protocol::v1::schema::{
        Diff, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, ToolKind,
    };
    use forge_domain::{
        AgentId, PermissionOperation, SyntaxError, Todo, TodoStatus, ToolCallArguments, ToolOutput,
    };
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use tokio::sync::Notify;

    use super::*;

    fn fixture() -> Updates {
        Updates::new("t", true)
    }

    fn shell() -> ToolCallFull {
        ToolCallFull::new("shell").arguments(ToolCallArguments::from(json!({"command": "ls"})))
    }

    fn start(call: ToolCallFull) -> ChatResponse {
        ChatResponse::ToolCallStart {
            tool_call: call,
            notifier: Arc::new(Notify::new()),
            has_title: false,
            needs_terminal: true,
        }
    }

    fn end(text: &str) -> ChatResponse {
        ChatResponse::ToolCallEnd(ToolResult::new("shell").output(Ok(ToolOutput::text(text))))
    }

    fn markdown(text: &str, partial: bool) -> ChatResponse {
        ChatResponseContent::Markdown { text: text.to_string(), partial }.into()
    }

    fn question() -> PermissionQuestion {
        PermissionQuestion::new(
            "Run ls?",
            PermissionOperation::Execute { command: "ls".to_string(), cwd: PathBuf::from("/work") },
        )
    }

    fn started(thread: ThreadId) -> ChatResponse {
        let event = SubagentEvent::Started {
            parent: ThreadId::generate(),
            agent: AgentId::new("sage"),
            task: "Find it\nquickly".to_string(),
            is_fork: false,
        };
        ChatResponse::Subagent { thread, event }
    }

    fn inner(thread: ThreadId, response: ChatResponse) -> ChatResponse {
        let event = SubagentEvent::Response(Box::new(response));
        ChatResponse::Subagent { thread, event }
    }

    fn update(id: &'static str, fields: ToolCallUpdateFields) -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id, fields))
    }

    fn chunk(text: &str) -> SessionUpdate {
        SessionUpdate::AgentMessageChunk(ContentChunk::new(text.into()))
    }

    fn run(updates: &mut Updates, responses: Vec<ChatResponse>) -> Vec<SessionUpdate> {
        responses
            .into_iter()
            .flat_map(|response| updates.response(response))
            .collect()
    }

    #[test]
    fn test_text_and_reasoning() {
        let actual = run(
            &mut fixture(),
            vec![
                ChatResponse::TaskReasoning { content: "Hm".to_string() },
                ChatResponse::TaskReasoning { content: String::new() },
                markdown("Hel", true),
                markdown("", true),
                markdown("lo", true),
                ChatResponse::TaskComplete,
            ],
        );
        let expected = vec![
            SessionUpdate::AgentThoughtChunk(ContentChunk::new("Hm".into())),
            chunk("Hel"),
            chunk("lo"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_tool_call_with_result() {
        let actual = run(
            &mut fixture(),
            vec![
                start(shell()),
                TitleFormat::debug("Execute").sub_title("ls").into(),
                end("\u{1b}[1ma.txt\u{1b}[0m"),
            ],
        );
        let expected = vec![
            SessionUpdate::ToolCall(
                ToolCall::new("t-1", "shell")
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::InProgress)
                    .raw_input(json!({"command": "ls"})),
            ),
            update(
                "t-1",
                ToolCallUpdateFields::new().title("Execute ls".to_string()),
            ),
            update(
                "t-1",
                ToolCallUpdateFields::new()
                    .title("Execute ls".to_string())
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::from("```\na.txt\n```")]),
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_later_title_does_not_rename_the_call() {
        let mut fixture = fixture();
        run(
            &mut fixture,
            vec![start(shell()), TitleFormat::debug("Execute ls").into()],
        );
        let actual = run(
            &mut fixture,
            vec![
                TitleFormat::debug("Permissions Update")
                    .sub_title("rules.yaml")
                    .into(),
                end("a.txt"),
            ],
        );
        let expected = vec![
            chunk("\n\nPermissions Update rules.yaml\n\n"),
            update(
                "t-1",
                ToolCallUpdateFields::new()
                    .title("Execute ls".to_string())
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::from("```\na.txt\n```")]),
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_shown_output_replaces_the_text_for_the_model() {
        let mut fixture = fixture();
        run(&mut fixture, vec![start(shell())]);
        let output = ChatResponseContent::ToolOutput("diff".to_string());
        let actual = run(&mut fixture, vec![output.into(), end("<file/>")]);
        let expected = vec![update(
            "t-1",
            ToolCallUpdateFields::new()
                .title("shell".to_string())
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::from("```\ndiff\n```")]),
        )];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_tool_call_is_acknowledged_each_time() {
        let mut fixture = fixture();
        let notifier = Arc::new(Notify::new());
        let mut actual = Vec::new();
        for tool_call in [shell(), ToolCallFull::new("shell")] {
            let response = ChatResponse::ToolCallStart {
                tool_call,
                notifier: notifier.clone(),
                has_title: false,
                needs_terminal: true,
            };
            actual.push(fixture.response(response).len());
            notifier.notified().await;
        }
        actual.push(fixture.response(end("done")).len());
        actual.push(fixture.finish().len());
        let expected = vec![1, 0, 1, 0];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_question_belongs_to_the_open_call() {
        let mut fixture = fixture();
        run(&mut fixture, vec![start(shell())]);

        let (announced, shown) = fixture.ask(&question());
        let answered = fixture.answered(&shown, &PolicyPermission::Reject);
        let actual = (
            announced,
            shown.call,
            answered,
            fixture.response(end("denied")),
        );

        let expected = (
            vec![],
            ToolCallUpdate::new(
                "t-1",
                ToolCallUpdateFields::new()
                    .title("Run ls?".to_string())
                    .content(convert::operation_content(&question().operation)),
            ),
            vec![],
            vec![update(
                "t-1",
                ToolCallUpdateFields::new()
                    .title("shell".to_string())
                    .status(ToolCallStatus::Failed)
                    .content(vec![ToolCallContent::from("```\ndenied\n```")]),
            )],
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_question_of_a_subagent_has_its_own_call() {
        let mut fixture = fixture();
        run(&mut fixture, vec![started(ThreadId::generate())]);

        let (announced, shown) = fixture.ask(&question());
        let actual = (
            announced,
            shown.call.tool_call_id.to_string(),
            fixture.answered(&shown, &PolicyPermission::Accept),
        );

        let expected = (
            vec![SessionUpdate::ToolCall(
                ToolCall::new("t-2", "Run ls?").status(ToolCallStatus::Pending),
            )],
            "t-2".to_string(),
            vec![update(
                "t-2",
                ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
            )],
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_subagent_is_one_tool_call_with_its_answer() {
        let thread = ThreadId::generate();
        let actual = run(
            &mut fixture(),
            vec![
                started(thread),
                inner(thread, markdown("I look", true)),
                inner(thread, start(shell())),
                inner(thread, markdown("Fou", true)),
                inner(thread, markdown("nd", true)),
                ChatResponse::Subagent {
                    thread,
                    event: SubagentEvent::Finished { is_error: false },
                },
            ],
        );
        let expected = vec![
            SessionUpdate::ToolCall(
                ToolCall::new("t-1", "sage: Find it")
                    .status(ToolCallStatus::InProgress)
                    .content(vec![ToolCallContent::from("Find it\nquickly")]),
            ),
            update(
                "t-1",
                ToolCallUpdateFields::new()
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::from("Found")]),
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_titles_outside_of_a_call() {
        let actual = run(
            &mut fixture(),
            vec![
                TitleFormat::debug("Hidden").into(),
                TitleFormat::warning("Hook failed").into(),
            ],
        );
        let expected = vec![chunk("\n\nHook failed\n\n")];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_finish_closes_everything_open() {
        let mut fixture = fixture();
        run(
            &mut fixture,
            vec![start(shell()), started(ThreadId::generate())],
        );
        fixture.ask(&question());

        let actual = (fixture.finish(), fixture.finish());

        let failed = || ToolCallUpdateFields::new().status(ToolCallStatus::Failed);
        let expected = (
            vec![
                update("t-1", failed().title("shell".to_string())),
                update("t-2", failed()),
                update("t-3", failed()),
            ],
            vec![],
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_request_limit_is_the_stop_reason() {
        let mut fixture = fixture();
        let reason = InterruptionReason::MaxRequestPerTurnLimitReached { limit: 5 };
        let shown = fixture.response(ChatResponse::Interrupt { reason });
        let actual = (shown, fixture.stop_reason());
        let expected = (
            vec![chunk("\n\nMaximum request (5) per turn achieved\n\n")],
            StopReason::MaxTurnRequests,
        );
        assert_eq!(actual, expected);
    }

    fn finished(thread: ThreadId) -> ChatResponse {
        let event = SubagentEvent::Finished { is_error: false };
        ChatResponse::Subagent { thread, event }
    }

    fn diff(path: &str, before: Option<&str>, after: &str) -> ToolCallContent {
        Diff::new(path, after)
            .old_text(before.map(str::to_string))
            .into()
    }

    #[test]
    fn test_changed_files_replace_the_output() {
        let mut fixture = fixture();
        run(&mut fixture, vec![start(ToolCallFull::new("write"))]);
        let error = SyntaxError { line: 2, column: 5, message: "no `}`".to_string() };
        let actual = run(
            &mut fixture,
            vec![
                ChatResponseContent::ToolOutput("text".to_string()).into(),
                ChatResponse::FileChanged(FileChange::new("/w/a.rs").before("a").after("b")),
                ChatResponse::FileChanged(
                    FileChange::new("/w/b.rs").after("c").errors(vec![error]),
                ),
                ChatResponse::FileChanged(FileChange::new("/w/c.rs").before("d")),
                end("<file/>"),
            ],
        );
        let expected = vec![update(
            "t-1",
            ToolCallUpdateFields::new()
                .title("write".to_string())
                .status(ToolCallStatus::Completed)
                .content(vec![
                    diff("/w/a.rs", Some("a"), "b"),
                    diff("/w/b.rs", None, "c"),
                    convert::code_block("Syntax errors:\n2:5 no `}`"),
                    convert::code_block("Removed /w/c.rs"),
                    diff("/w/c.rs", Some("d"), ""),
                ]),
        )];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_changes_of_a_subagent_are_shown_at_once() {
        let mut fixture = fixture();
        let thread = ThreadId::generate();
        run(&mut fixture, vec![started(thread)]);
        let removed = ChatResponse::FileChanged(FileChange::new("/w/a.rs").before("a"));
        let actual = run(
            &mut fixture,
            vec![
                inner(thread, removed),
                inner(thread, markdown("Done", false)),
                finished(thread),
            ],
        );
        let changes = || {
            vec![
                convert::code_block("Removed /w/a.rs"),
                diff("/w/a.rs", Some("a"), ""),
            ]
        };
        let mut content = changes();
        content.push(ToolCallContent::from("Done"));
        let expected = vec![
            update("t-1", ToolCallUpdateFields::new().content(changes())),
            update(
                "t-1",
                ToolCallUpdateFields::new()
                    .status(ToolCallStatus::Completed)
                    .content(content),
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cancel_during_a_hook_keeps_the_changes() {
        let mut fixture = fixture();
        let changed = ChatResponse::FileChanged(FileChange::new("/w/a.rs").after("a"));
        run(
            &mut fixture,
            vec![start(ToolCallFull::new("write")), changed],
        );
        let actual = fixture.finish();
        let expected = vec![update(
            "t-1",
            ToolCallUpdateFields::new()
                .title("write".to_string())
                .status(ToolCallStatus::Failed)
                .content(vec![diff("/w/a.rs", None, "a")]),
        )];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cancel_keeps_the_changes_of_a_subagent() {
        let mut fixture = fixture();
        let thread = ThreadId::generate();
        let changed = ChatResponse::FileChanged(FileChange::new("/w/a.rs").after("a"));
        run(&mut fixture, vec![started(thread), inner(thread, changed)]);
        let actual = fixture.finish();
        // Fields without a value stay as they are in the client
        let expected = vec![update(
            "t-1",
            ToolCallUpdateFields::new().status(ToolCallStatus::Failed),
        )];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_only_the_main_agent_has_a_plan() {
        let thread = ThreadId::generate();
        let todos = || {
            ChatResponse::TodosChanged(vec![
                Todo::new("Read").status(TodoStatus::Completed),
                Todo::new("Write").status(TodoStatus::InProgress),
                Todo::new("Test"),
            ])
        };
        let mut fixture = fixture();
        run(&mut fixture, vec![started(thread)]);
        let actual = run(&mut fixture, vec![inner(thread, todos()), todos()]);
        let entry = |text: &str, status| PlanEntry::new(text, PlanEntryPriority::Medium, status);
        let expected = vec![SessionUpdate::Plan(Plan::new(vec![
            entry("Read", PlanEntryStatus::Completed),
            entry("Write", PlanEntryStatus::InProgress),
            entry("Test", PlanEntryStatus::Pending),
        ]))];
        assert_eq!(actual, expected);
    }
}
