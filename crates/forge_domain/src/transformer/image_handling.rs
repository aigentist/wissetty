use super::Transformer;
use crate::{Context, ContextMessage, Image};

/// Transformer that handles image processing in tool results
/// Converts image outputs from tool results into separate user messages with
/// image attachments. For a model without image input, a text note takes the
/// place of every image and PDF, also of those that the user attached.
pub struct ImageHandling {
    text_only: bool,
}

impl Default for ImageHandling {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageHandling {
    /// Creates a transformer that keeps the images.
    pub fn new() -> Self {
        Self { text_only: false }
    }

    /// Sets whether the model rejects images.
    ///
    /// # Arguments
    /// * `text_only` - `true` replaces each image by a text note
    pub fn text_only(mut self, text_only: bool) -> Self {
        self.text_only = text_only;
        self
    }
}

fn omitted_note(image: &Image) -> String {
    format!(
        "[Image of type {} omitted: this model does not support image input]",
        image.mime_type()
    )
}

impl Transformer for ImageHandling {
    type Value = Context;

    fn transform(&mut self, mut value: Self::Value) -> Self::Value {
        if self.text_only {
            for message in &mut value.messages {
                if let ContextMessage::Image(image) = &**message {
                    let note = omitted_note(image);
                    **message = ContextMessage::user(note, None);
                }
            }
        }

        // The images follow the results of their round of tool calls. A later
        // place would move with every answer, which breaks the prompt cache and
        // the signatures of thinking blocks.
        let mut messages = Vec::with_capacity(value.messages.len());
        let mut pending = Vec::new();
        let mut next_id = 0;
        for mut message in value.messages {
            if let ContextMessage::Tool(tool_result) = &mut *message {
                for output_value in &mut tool_result.output.values {
                    let crate::ToolValue::Image(image) = output_value else {
                        continue;
                    };
                    if self.text_only {
                        *output_value = crate::ToolValue::Text(omitted_note(image));
                        continue;
                    }
                    let image = std::mem::take(image);
                    *output_value = crate::ToolValue::Text(format!(
                        "[The image with ID {next_id} will be sent as an attachment in the next message]"
                    ));
                    pending.push(
                        ContextMessage::user(
                            format!("[Here is the image attachment for ID {next_id}]"),
                            None,
                        )
                        .into(),
                    );
                    pending.push(ContextMessage::Image(image).into());
                    next_id += 1;
                }
            } else {
                messages.append(&mut pending);
            }
            messages.push(message);
        }
        messages.append(&mut pending);
        value.messages = messages;

        value
    }
}

#[cfg(test)]
mod tests {
    use insta::assert_yaml_snapshot;
    use pretty_assertions::assert_eq;
    use serde::Serialize;

    use super::*;
    use crate::{ToolCallId, ToolName, ToolOutput, ToolResult, ToolValue};

    #[derive(Serialize)]
    struct TransformationSnapshot {
        transformation: String,
        before: Context,
        after: Context,
    }

    impl TransformationSnapshot {
        fn new(transformation: &str, before: Context, after: Context) -> Self {
            Self { transformation: transformation.to_string(), before, after }
        }
    }

    fn create_context_with_mixed_tool_outputs() -> Context {
        let image = Image::new_base64("test_image_data".to_string(), "image/png");

        Context::default().add_tool_results(vec![ToolResult {
            name: ToolName::new("mixed_tool"),
            call_id: Some(ToolCallId::new("call_456")),
            output: ToolOutput {
                values: vec![
                    ToolValue::Text("First text output".to_string()),
                    ToolValue::Image(image),
                    ToolValue::Text("Second text output".to_string()),
                    ToolValue::Empty,
                ],
                is_error: false,
            },
        }])
    }

    fn create_context_with_multiple_images() -> Context {
        let image1 = Image::new_base64("image1_data".to_string(), "image/png");
        let image2 = Image::new_base64("image2_data".to_string(), "image/jpeg");

        Context::default()
            .add_message(ContextMessage::user("User message", None))
            .add_tool_results(vec![
                ToolResult {
                    name: ToolName::new("image_tool_1"),
                    call_id: Some(ToolCallId::new("call_1")),
                    output: ToolOutput::image(image1),
                },
                ToolResult {
                    name: ToolName::new("image_tool_2"),
                    call_id: Some(ToolCallId::new("call_2")),
                    output: ToolOutput::image(image2),
                },
            ])
    }

    #[test]
    fn test_image_handling_empty_context() {
        let fixture = Context::default();
        let mut transformer = ImageHandling::new();
        let actual = transformer.transform(fixture);
        let expected = Context::default();

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_image_handling_no_images() {
        let fixture = Context::default()
            .add_message(ContextMessage::system("System message"))
            .add_tool_results(vec![ToolResult {
                name: ToolName::new("text_tool"),
                call_id: Some(ToolCallId::new("call_text")),
                output: ToolOutput::text("Just text output".to_string()),
            }]);

        let mut transformer = ImageHandling::new();
        let actual = transformer.transform(fixture.clone());
        let expected = fixture;

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_image_handling_text_only_replaces_image_by_note() {
        let fixture = create_context_with_mixed_tool_outputs();

        let actual = ImageHandling::new().text_only(true).transform(fixture);

        let expected = Context::default().add_tool_results(vec![ToolResult {
            name: ToolName::new("mixed_tool"),
            call_id: Some(ToolCallId::new("call_456")),
            output: ToolOutput {
                values: vec![
                    ToolValue::Text("First text output".to_string()),
                    ToolValue::Text(
                        "[Image of type image/png omitted: this model does not support image input]"
                            .to_string(),
                    ),
                    ToolValue::Text("Second text output".to_string()),
                    ToolValue::Empty,
                ],
                is_error: false,
            },
        }]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_image_handling_replaces_attachments_only_for_text_only_models() {
        let fixture = Context::default()
            .add_message(ContextMessage::user("Compare both", None))
            .add_message(ContextMessage::Image(Image::new_base64(
                "pdf_data".to_string(),
                "application/pdf",
            )))
            .add_message(ContextMessage::Image(Image::new_base64(
                "image_data".to_string(),
                "image/png",
            )));

        let actual = [true, false].map(|text_only| {
            ImageHandling::new()
                .text_only(text_only)
                .transform(fixture.clone())
        });

        let note = |mime_type: &str| {
            ContextMessage::user(
                format!(
                    "[Image of type {mime_type} omitted: this model does not support image input]"
                ),
                None,
            )
        };
        let expected = [
            Context::default()
                .add_message(ContextMessage::user("Compare both", None))
                .add_message(note("application/pdf"))
                .add_message(note("image/png")),
            fixture,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_image_handling_single_image() {
        let fixture = create_context_with_multiple_images();
        let mut transformer = ImageHandling::new();
        let actual = transformer.transform(fixture.clone());

        let snapshot = TransformationSnapshot::new("ImageHandling", fixture, actual);
        assert_yaml_snapshot!(snapshot);
    }

    #[test]
    fn test_image_handling_multiple_images_in_single_tool_result() {
        let image1 = Image::new_base64("image1_data".to_string(), "image/png");
        let image2 = Image::new_base64("image2_data".to_string(), "image/jpeg");

        let fixture = Context::default().add_tool_results(vec![ToolResult {
            name: ToolName::new("multi_image_tool"),
            call_id: Some(ToolCallId::new("call_multi")),
            output: ToolOutput {
                values: vec![
                    ToolValue::Text("Before images".to_string()),
                    ToolValue::Image(image1),
                    ToolValue::Text("Between images".to_string()),
                    ToolValue::Image(image2),
                    ToolValue::Text("After images".to_string()),
                ],
                is_error: false,
            },
        }]);

        let mut transformer = ImageHandling::new();
        let actual = transformer.transform(fixture.clone());

        let snapshot = TransformationSnapshot::new("ImageHandling", fixture, actual);
        assert_yaml_snapshot!(snapshot);
    }

    #[test]
    fn test_image_handling_preserves_error_flag() {
        let image = Image::new_base64("error_image_data".to_string(), "image/png");

        let fixture = Context::default().add_tool_results(vec![ToolResult {
            name: ToolName::new("error_tool"),
            call_id: Some(ToolCallId::new("call_error")),
            output: ToolOutput {
                values: vec![
                    ToolValue::Text("Error occurred".to_string()),
                    ToolValue::Image(image),
                ],
                is_error: true,
            },
        }]);

        let mut transformer = ImageHandling::new();
        let actual = transformer.transform(fixture.clone());

        let snapshot = TransformationSnapshot::new("ImageHandling", fixture, actual);
        assert_yaml_snapshot!(snapshot);
    }

    #[test]
    fn test_image_handling_mixed_content_with_images() {
        let fixture = create_context_with_mixed_tool_outputs();
        let mut transformer = ImageHandling::new();
        let actual = transformer.transform(fixture.clone());

        let snapshot = TransformationSnapshot::new("ImageHandling", fixture, actual);
        assert_yaml_snapshot!(snapshot);
    }

    #[test]
    fn test_image_handling_preserves_non_tool_messages() {
        let image = Image::new_base64("test_image".to_string(), "image/png");

        let fixture = Context::default()
            .add_message(ContextMessage::system("System message"))
            .add_message(ContextMessage::user("User message", None))
            .add_message(ContextMessage::assistant(
                "Assistant message",
                None,
                None,
                None,
            ))
            .add_tool_results(vec![ToolResult {
                name: ToolName::new("image_tool"),
                call_id: Some(ToolCallId::new("call_preserve")),
                output: ToolOutput::image(image),
            }]);

        let mut transformer = ImageHandling::new();
        let actual = transformer.transform(fixture.clone());

        let snapshot = TransformationSnapshot::new("ImageHandling", fixture, actual);
        assert_yaml_snapshot!(snapshot);
    }

    #[test]
    fn test_image_keeps_its_place_in_the_next_request() {
        let result = |id: &str| ToolResult {
            name: ToolName::new("image_tool"),
            call_id: Some(ToolCallId::new(id)),
            output: ToolOutput::image(Image::new_base64(id.to_string(), "image/png")),
        };
        let fixture = Context::default()
            .add_message(ContextMessage::user("Look", None))
            .add_tool_results(vec![result("call_1"), result("call_2")]);
        let continued = fixture
            .clone()
            .add_message(ContextMessage::assistant("Seen", None, None, None))
            .add_tool_results(vec![result("call_3")]);

        let first = ImageHandling::new().transform(fixture).messages;
        let mut actual = ImageHandling::new().transform(continued).messages;
        actual.truncate(first.len());

        let expected = first;
        assert_eq!(actual, expected);
    }
}
