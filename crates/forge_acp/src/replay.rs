//! Converts a saved conversation to the updates that show it again.

use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, ImageContent, SessionUpdate, ToolCallContent, ToolCallId,
    ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
};
use forge_domain::{
    ContextMessage, EventValue, Image, MessageEntry, Role, TextMessage, ToolCallFull, ToolResult,
    ToolValue,
};

use crate::convert;
use crate::updates::{end_status, text_content};

/// Shown in place of messages that are not saved anymore.
const MISSING: &str = "*Earlier messages were replaced by a summary and are not available.*";

/// Converts a saved conversation to updates, in the order in which it happened.
/// Messages that the user has not seen stay hidden.
///
/// # Arguments
/// * `messages` - The messages that the model gets
/// * `replaced` - The messages that summaries replaced, oldest first
pub fn history(messages: Vec<MessageEntry>, replaced: Vec<MessageEntry>) -> Vec<SessionUpdate> {
    let mut replay = Replay::default();
    let mut replaced = Some(replaced);
    for entry in messages {
        // A context has at most one summary, which stands for all of them
        if is_summary(&entry)
            && let Some(replaced) = replaced.take()
        {
            // Without a start of its own, the archive begins with a summary of
            // messages from before the archive existed
            if replaced.first().is_none_or(is_summary) {
                replay.agent_text(MISSING);
            }
            for entry in replaced {
                replay.message(entry.message);
            }
        } else {
            replay.message(entry.message);
        }
    }
    replay.finish()
}

fn is_summary(entry: &MessageEntry) -> bool {
    matches!(&entry.message, ContextMessage::Text(text) if text.summary.is_some())
}

fn image_block(image: &Image) -> ContentBlock {
    ContentBlock::Image(ImageContent::new(image.data(), image.mime_type().as_str()))
}

/// The updates so far, and the tool calls that still have no result.
#[derive(Default)]
struct Replay {
    updates: Vec<SessionUpdate>,
    open: Vec<(ToolCallId, ToolCallFull)>,
    calls: usize,
}

impl Replay {
    fn message(&mut self, message: ContextMessage) {
        match message {
            ContextMessage::Text(text) => match text.role {
                Role::User => self.user(text),
                Role::Assistant => self.assistant(text),
                Role::System => {}
            },
            ContextMessage::Tool(result) => self.result(&result),
            ContextMessage::Image(image) => self.image(&image),
        }
    }

    /// Shows what the user has typed. Other messages in the name of the user
    /// are instructions and context for the model.
    fn user(&mut self, message: TextMessage) {
        let text = match message.raw_content {
            Some(EventValue::Text(prompt)) => prompt.to_string(),
            Some(EventValue::Command(command)) => {
                let mut words = vec![format!("/{}", command.name)];
                words.extend(command.parameters);
                words.join(" ")
            }
            None => return,
        };
        self.text(SessionUpdate::UserMessageChunk, &text);
    }

    fn assistant(&mut self, message: TextMessage) {
        let thoughts: String = message
            .reasoning_details
            .into_iter()
            .flatten()
            .filter_map(|detail| detail.text)
            .collect();
        self.text(SessionUpdate::AgentThoughtChunk, &thoughts);
        self.agent_text(&message.content);
        for call in message.tool_calls.into_iter().flatten() {
            self.calls += 1;
            // Those of the model can repeat in one conversation
            let id = ToolCallId::from(format!("history-{}", self.calls));
            let started = convert::tool_call(id.to_string(), &call);
            self.updates.push(SessionUpdate::ToolCall(started));
            self.open.push((id, call));
        }
    }

    fn result(&mut self, result: &ToolResult) {
        let position = self
            .open
            .iter()
            .position(|(_, call)| call.call_id == result.call_id);
        let Some(position) = position else { return };
        let (id, _) = self.open.remove(position);
        let output = result.output.joined_text().unwrap_or_default();
        let mut content = text_content(&convert::plain_text(&output));
        content.extend(result.output.values.iter().filter_map(|value| match value {
            ToolValue::Image(image) => Some(ToolCallContent::from(image_block(image))),
            _ => None,
        }));
        let fields = ToolCallUpdateFields::new()
            .status(end_status(!result.is_error()))
            .content(content);
        self.updates
            .push(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                id, fields,
            )));
    }

    fn image(&mut self, image: &Image) {
        self.updates
            .push(SessionUpdate::UserMessageChunk(ContentChunk::new(
                image_block(image),
            )));
    }

    fn agent_text(&mut self, text: &str) {
        self.text(SessionUpdate::AgentMessageChunk, text);
    }

    /// Adds a text. Clients join neighbouring chunks of one kind, so an empty
    /// line keeps two messages apart.
    fn text(&mut self, kind: fn(ContentChunk) -> SessionUpdate, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let update = kind(ContentChunk::new(text.into()));
        let is_same_kind = self
            .updates
            .last()
            .is_some_and(|last| std::mem::discriminant(last) == std::mem::discriminant(&update));
        self.updates.push(if is_same_kind {
            kind(ContentChunk::new(format!("\n\n{text}").into()))
        } else {
            update
        });
    }

    /// Ends the calls that never got a result.
    fn finish(mut self) -> Vec<SessionUpdate> {
        let failed = self.open.into_iter().map(|(id, _)| {
            let fields = ToolCallUpdateFields::new().status(ToolCallStatus::Failed);
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id, fields))
        });
        self.updates.extend(failed);
        self.updates
    }
}

#[cfg(test)]
mod tests {
    use agent_client_protocol::v1::schema::{ToolCall, ToolKind};
    use forge_domain::{ContextSummary, ReasoningFull, ToolCallArguments, ToolOutput, UserCommand};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn user(text: &str) -> MessageEntry {
        let message = TextMessage::new(Role::User, format!("<task>{text}</task>"))
            .raw_content(EventValue::text(text));
        ContextMessage::Text(message).into()
    }

    fn assistant(text: &str) -> MessageEntry {
        ContextMessage::assistant(text, None, None, None).into()
    }

    fn summary() -> MessageEntry {
        let message =
            TextMessage::new(Role::User, "Summary").summary(ContextSummary::new(Vec::new()));
        ContextMessage::Text(message).into()
    }

    fn asked(text: &str) -> SessionUpdate {
        SessionUpdate::UserMessageChunk(ContentChunk::new(text.into()))
    }

    fn answered(text: &str) -> SessionUpdate {
        SessionUpdate::AgentMessageChunk(ContentChunk::new(text.into()))
    }

    #[test]
    fn test_replaced_messages_stand_at_the_summary() {
        let messages = vec![user("1"), summary(), user("4"), assistant("d")];
        let replaced = vec![
            assistant("a"),
            user("2"),
            assistant("b"),
            summary(),
            user("3"),
            assistant("c"),
        ];
        let actual = history(messages, replaced);
        let expected = vec![
            asked("1"),
            answered("a"),
            asked("2"),
            answered("b"),
            asked("3"),
            answered("c"),
            asked("4"),
            answered("d"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_note_where_the_replaced_messages_are_missing() {
        let messages = || vec![user("1"), summary(), user("3")];
        let actual = [
            history(messages(), vec![]),
            history(messages(), vec![summary(), user("2"), assistant("b")]),
        ];
        let expected = [
            vec![asked("1"), answered(MISSING), asked("3")],
            vec![
                asked("1"),
                answered(MISSING),
                asked("2"),
                answered("b"),
                asked("3"),
            ],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_only_what_the_user_has_seen_is_shown() {
        let command = UserCommand::new("fix", "Fix it", vec!["all".to_string(), "now".to_string()]);
        let typed =
            TextMessage::new(Role::User, "Fix it").raw_content(EventValue::Command(command));
        let fixture = vec![
            ContextMessage::system("Instructions").into(),
            ContextMessage::Text(typed).into(),
            ContextMessage::Image(Image::new_base64("QUJD".to_string(), "image/png")).into(),
            ContextMessage::user("Attached file", None).into(),
            assistant("One"),
            ContextMessage::user("Do the open tasks", None).into(),
            assistant("Two"),
        ];
        let actual = history(fixture, vec![]);
        let expected = vec![
            asked("/fix all now"),
            SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Image(
                ImageContent::new("QUJD", "image/png"),
            ))),
            answered("One"),
            answered("\n\nTwo"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_image_of_a_tool_result_is_shown() {
        let call = ToolCallFull::new("read").call_id("1");
        let image = Image::new_base64("QUJD".to_string(), "image/png");
        let result = ToolResult::new("read")
            .call_id(forge_domain::ToolCallId::new("1"))
            .output(Ok(ToolOutput::image(image)));
        let fixture = vec![
            ContextMessage::assistant("", None, None, Some(vec![call])).into(),
            ContextMessage::Tool(result).into(),
        ];
        let actual = history(fixture, vec![]).pop();
        let image = ContentBlock::Image(ImageContent::new("QUJD", "image/png"));
        let fields = ToolCallUpdateFields::new()
            .status(ToolCallStatus::Completed)
            .content(vec![ToolCallContent::from(image)]);
        let expected = Some(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "history-1",
            fields,
        )));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_reasoning_and_tool_calls() {
        let call = |command: &str| {
            ToolCallFull::new("shell")
                .call_id("same")
                .arguments(ToolCallArguments::from(json!({ "command": command })))
        };
        let result = |output| {
            let result = ToolResult::new("shell")
                .call_id(forge_domain::ToolCallId::new("same"))
                .output(output);
            MessageEntry::from(ContextMessage::Tool(result))
        };
        let reply = |command| {
            let thought = ReasoningFull::default().text("Hm".to_string());
            let message =
                ContextMessage::assistant("", None, Some(vec![thought]), Some(vec![call(command)]));
            MessageEntry::from(message)
        };
        let fixture = vec![
            reply("ls"),
            result(Ok(ToolOutput::text("a.txt"))),
            reply("no"),
            result(Err(anyhow::anyhow!("denied"))),
            reply("sleep"),
        ];

        let actual: Vec<_> = history(fixture, vec![])
            .into_iter()
            .map(|update| match update {
                // The text of an error belongs to the domain
                SessionUpdate::ToolCallUpdate(mut update)
                    if update.fields.status == Some(ToolCallStatus::Failed) =>
                {
                    update.fields.content = None;
                    SessionUpdate::ToolCallUpdate(update)
                }
                other => other,
            })
            .collect();

        let thought = || SessionUpdate::AgentThoughtChunk(ContentChunk::new("Hm".into()));
        let started = |id: &'static str, command: &str| {
            SessionUpdate::ToolCall(
                ToolCall::new(id, "shell")
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::InProgress)
                    .raw_input(json!({ "command": command })),
            )
        };
        let ended = |id: &'static str, fields| {
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id, fields))
        };
        let failed = || ToolCallUpdateFields::new().status(ToolCallStatus::Failed);
        let expected = vec![
            thought(),
            started("history-1", "ls"),
            ended(
                "history-1",
                ToolCallUpdateFields::new()
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::from("```\na.txt\n```")]),
            ),
            thought(),
            started("history-2", "no"),
            ended("history-2", failed()),
            thought(),
            started("history-3", "sleep"),
            ended("history-3", failed()),
        ];
        assert_eq!(actual, expected);
    }
}
