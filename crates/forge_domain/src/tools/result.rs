use derive_setters::Setters;
use forge_template::Element;
use serde::{Deserialize, Serialize};

use crate::{ConversationId, Image, ToolCallFull, ToolCallId, ToolName};

/// Element with the reason why a hook blocked a tool call.
const HOOK_BLOCKED: &str = "hook_blocked";

const TASK_FAILED: &str = "task_failed";

/// Element with the ID that continues the session of a subagent.
const SESSION_ID: &str = "session_id";

/// Element of the result when the user cancelled a question.
const INTERRUPTED: &str = "interrupted";

const REFLECTION_PROMPT: &str =
    include_str!("../../../../templates/wissetty-partial-tool-error-reflection.md");

fn session_element(id: &ConversationId) -> String {
    Element::new(SESSION_ID).text(id).to_string()
}

/// Returns the text of an error and of its sources.
fn error_text(err: &anyhow::Error) -> String {
    let mut message = vec![err.to_string()];
    let mut source = err.source();
    if source.is_some() {
        message.push("\nCaused by:".to_string());
    }
    let mut i = 0;
    while let Some(err) = source {
        message.push(format!("    {i}: {err}"));
        source = err.source();
        i += 1;
    }
    message.join("\n")
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Setters)]
#[setters(into)]
pub struct ToolResult {
    pub name: ToolName,
    pub call_id: Option<ToolCallId>,
    #[setters(skip)]
    pub output: ToolOutput,
}

impl ToolResult {
    pub fn new(name: impl Into<ToolName>) -> ToolResult {
        Self {
            name: name.into(),
            call_id: Default::default(),
            output: Default::default(),
        }
    }

    pub fn success(mut self, content: impl Into<String>) -> Self {
        self.output = ToolOutput::text(content.into());

        self
    }

    pub fn failure(self, err: anyhow::Error) -> Self {
        self.output(Err(err))
    }

    pub fn is_error(&self) -> bool {
        self.output.is_error
    }

    pub fn output(mut self, result: Result<ToolOutput, anyhow::Error>) -> Self {
        match result {
            Ok(output) => {
                self.output = output;
            }
            Err(err) => {
                self.output = ToolOutput::text(
                    Element::new("tool_call_error")
                        .append(Element::new("cause").cdata(error_text(&err)))
                        .append(Element::new("reflection").text(REFLECTION_PROMPT)),
                )
                .is_error(true);
            }
        }
        self
    }
}

impl From<ToolCallFull> for ToolResult {
    fn from(value: ToolCallFull) -> Self {
        Self {
            name: value.name,
            call_id: value.call_id,
            output: Default::default(),
        }
    }
}

#[derive(Default, Debug, Clone, Serialize, Deserialize, Eq, PartialEq, Setters)]
#[setters(into, strip_option)]
pub struct ToolOutput {
    pub is_error: bool,
    pub values: Vec<ToolValue>,
}

impl ToolOutput {
    pub fn text(tool: impl ToString) -> Self {
        ToolOutput {
            is_error: Default::default(),
            values: vec![ToolValue::Text(tool.to_string())],
        }
    }

    pub fn ai(id: ConversationId, output: impl ToString) -> Self {
        ToolOutput {
            is_error: Default::default(),
            values: vec![ToolValue::AI { value: output.to_string(), conversation_id: id }],
        }
    }

    pub fn image(img: Image) -> Self {
        ToolOutput { is_error: false, values: vec![ToolValue::Image(img)] }
    }

    /// Adds the ID of its session to the text of each answer of a subagent, so
    /// that the model can continue the session. Not every provider gets the ID
    /// of the value itself.
    pub fn with_session_ids(mut self) -> Self {
        for value in &mut self.values {
            if let ToolValue::AI { value, conversation_id } = value {
                value.push_str("\n\n");
                value.push_str(&session_element(conversation_id));
            }
        }
        self
    }

    /// Returns the IDs of the sessions that the model can continue. A fork is
    /// not one of them.
    pub fn session_ids(&self) -> Vec<ConversationId> {
        self.values
            .iter()
            .filter_map(|value| match value {
                ToolValue::AI { value, conversation_id }
                    if value.contains(&session_element(conversation_id)) =>
                {
                    Some(*conversation_id)
                }
                _ => None,
            })
            .collect()
    }

    /// Creates the output of a task that a subagent could not complete.
    ///
    /// # Arguments
    ///
    /// * `task` - The task of the subagent
    /// * `err` - Why it failed
    pub fn failed_task(task: &str, err: &anyhow::Error) -> Self {
        Self::text(
            Element::new(TASK_FAILED)
                .append(Element::new("task").text(task))
                .append(Element::new("cause").text(error_text(err))),
        )
        .is_error(true)
    }

    /// Returns whether the first text is about a task that failed.
    pub fn is_failed_task(&self) -> bool {
        self.as_str()
            .is_some_and(|text| text.starts_with(&format!("<{TASK_FAILED}>")))
    }

    /// Creates the output of a call that a hook blocked.
    ///
    /// # Arguments
    ///
    /// * `reason` - Why the call was blocked, for the model
    pub fn hook_blocked(reason: &str) -> Self {
        Self::text(Element::new(HOOK_BLOCKED).cdata(reason))
    }

    /// Returns whether a hook blocked the call, so that the tool did not run.
    pub fn is_hook_blocked(&self) -> bool {
        self.as_str()
            .is_some_and(|text| text.starts_with(&format!("<{HOOK_BLOCKED}>")))
    }

    /// Creates the output of a question that the user cancelled.
    pub fn interrupted() -> Self {
        Self::text(Element::new(INTERRUPTED).text("No feedback provided"))
    }

    /// Returns whether the user cancelled the question of the call.
    pub fn is_interrupted(&self) -> bool {
        self.as_str()
            .is_some_and(|text| text.starts_with(&format!("<{INTERRUPTED}>")))
    }

    /// Adds a text to the end of the first value that has a text. Without such
    /// a value it becomes a new one.
    ///
    /// # Arguments
    ///
    /// * `text` - Text for the model
    pub fn append_text(&mut self, text: &str) {
        let first = self.values.iter_mut().find_map(|value| match value {
            ToolValue::Text(value) | ToolValue::AI { value, .. } => Some(value),
            ToolValue::Image(_) | ToolValue::Empty => None,
        });
        match first {
            Some(value) => {
                value.push_str("\n\n");
                value.push_str(text);
            }
            None => self.values.push(ToolValue::Text(text.to_string())),
        }
    }

    pub fn combine_mut(&mut self, value: ToolOutput) {
        self.values.extend(value.values);
    }

    pub fn combine(self, other: ToolOutput) -> Self {
        let mut items = self.values;
        items.extend(other.values);
        ToolOutput { values: items, is_error: self.is_error || other.is_error }
    }

    /// Returns the first item as a string if it exists
    pub fn as_str(&self) -> Option<&str> {
        self.values.iter().find_map(|item| item.as_str())
    }

    /// Returns all texts in their order as one text, with an empty line between
    /// them, or `None` if there is no text. It is for providers whose tool
    /// results are sent as a single text.
    pub fn joined_text(&self) -> Option<String> {
        let texts: Vec<_> = self.values.iter().filter_map(ToolValue::as_str).collect();
        (!texts.is_empty()).then(|| texts.join("\n\n"))
    }
}

impl<T> From<T> for ToolOutput
where
    T: Iterator<Item = ToolOutput>,
{
    fn from(item: T) -> Self {
        item.fold(ToolOutput::default(), |acc, item| acc.combine(item))
    }
}

/// Like serde_json::Value, ToolValue represents all the primitive values that
/// tools can produce.
#[derive(Default, Debug, Clone, Serialize, Deserialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum ToolValue {
    Text(String),
    AI {
        value: String,
        conversation_id: ConversationId,
    },
    Image(Image),
    #[default]
    Empty,
}

impl ToolValue {
    pub fn text(text: String) -> Self {
        ToolValue::Text(text)
    }

    pub fn image(img: Image) -> Self {
        ToolValue::Image(img)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            ToolValue::Text(text) => Some(text),
            ToolValue::Image(_) => None,
            ToolValue::Empty => None,
            ToolValue::AI { value, .. } => Some(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_append_text_uses_the_first_value_with_text() {
        let id = ConversationId::generate();
        let image = ToolValue::Image(Image::new_base64("data".to_string(), "image/png"));
        let fixture = [
            vec![
                image.clone(),
                ToolValue::AI { value: "answer".to_string(), conversation_id: id },
                ToolValue::Text("second".to_string()),
            ],
            vec![image.clone()],
        ];

        let actual = fixture.map(|values| {
            let mut output = ToolOutput::default().values(values);
            output.append_text("note");
            output.values
        });

        let expected = [
            vec![
                image.clone(),
                ToolValue::AI { value: "answer\n\nnote".to_string(), conversation_id: id },
                ToolValue::Text("second".to_string()),
            ],
            vec![image, ToolValue::Text("note".to_string())],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_session_ids_are_in_the_text_of_each_answer() {
        let ids = [ConversationId::generate(), ConversationId::generate()];
        let fork = ToolOutput::ai(ConversationId::generate(), "fork");
        let fixture = ToolOutput::ai(ids[0], "first")
            .combine(ToolOutput::ai(ids[1], "second"))
            .combine(ToolOutput::text("note"));

        let mut actual = fixture.with_session_ids().combine(fork);
        actual.append_text("text of a hook");

        let expected = ToolOutput::default().values(vec![
            ToolValue::AI {
                value: format!(
                    "first\n\n<session_id>{}</session_id>\n\ntext of a hook",
                    ids[0]
                ),
                conversation_id: ids[0],
            },
            ToolValue::AI {
                value: format!("second\n\n<session_id>{}</session_id>", ids[1]),
                conversation_id: ids[1],
            },
            ToolValue::Text("note".to_string()),
            actual.values[3].clone(),
        ]);
        assert_eq!(actual, expected);
        assert_eq!(actual.session_ids(), ids);
    }

    #[test]
    fn test_joined_text_has_all_texts_in_their_order() {
        let image = ToolValue::Image(Image::new_base64("data".to_string(), "image/png"));
        let answer = ToolValue::AI {
            value: "answer".to_string(),
            conversation_id: ConversationId::generate(),
        };
        let fixture = [
            vec![
                answer,
                image.clone(),
                ToolValue::Empty,
                ToolValue::Text("note".to_string()),
            ],
            vec![ToolValue::Text("single\n".to_string())],
            vec![image, ToolValue::Empty],
        ];

        let actual = fixture.map(|values| ToolOutput::default().values(values).joined_text());

        let expected = [
            Some("answer\n\nnote".to_string()),
            Some("single\n".to_string()),
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_success_and_failure_content() {
        let success = ToolResult::new(ToolName::new("test_tool")).success("success message");
        assert!(!success.is_error());
        assert_eq!(success.output.as_str().unwrap(), "success message");

        let failure = ToolResult::new(ToolName::new("test_tool")).failure(
            anyhow::anyhow!("error 1")
                .context("error 2")
                .context("error 3"),
        );
        assert!(failure.is_error());
        insta::assert_snapshot!(failure.output.as_str().unwrap());
    }

    #[test]
    fn test_failed_task_names_the_task_and_every_cause() {
        let fixture = anyhow::anyhow!("no connection").context("request failed");

        let actual = ToolOutput::failed_task("read \"x[y[0]]>\"\nand sum up", &fixture);

        let expected = ToolOutput::text(
            "<task_failed>\n<task>read \"x[y[0]]&gt;\"\nand sum up</task>\n\
             <cause>request failed\n\nCaused by:\n    0: no connection</cause>\n</task_failed>",
        )
        .is_error(true);
        assert_eq!(actual, expected);
    }
}
