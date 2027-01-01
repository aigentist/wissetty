use forge_domain::{Context, ContextMessage, ModelId, Transformer};

/// Drops the reasoning that was made for another system prompt, other tools or
/// other earlier messages.
///
/// Anthropic signs a thinking block together with everything before it. Without
/// any of the old blocks the request is valid, and only their reasoning is
/// lost. An answer that has nothing but reasoning is dropped as a whole.
pub(crate) struct DropStaleReasoning;

impl Transformer for DropStaleReasoning {
    type Value = Context;

    fn transform(&mut self, mut context: Self::Value) -> Self::Value {
        let stale = std::mem::take(&mut context.stale_reasoning);
        context.messages = context
            .messages
            .into_iter()
            .enumerate()
            .filter_map(|(index, mut entry)| {
                if index < stale
                    && let ContextMessage::Text(text) = &mut entry.message
                    && text.reasoning_details.take().is_some()
                    && text.content.is_empty()
                    && text.tool_calls.as_ref().is_none_or(Vec::is_empty)
                {
                    return None;
                }
                Some(entry)
            })
            .collect();
        context
    }
}

/// Returns whether the model rejects reasoning when anything before it has
/// changed. These are the Claude models from version 5.1 on.
///
/// # Arguments
/// * `model_id` - The model in the spelling of any provider, such as
///   `claude-opus-5-6` or `anthropic/claude-opus-5.6`
pub(crate) fn checks_reasoning_prefix(model_id: &ModelId) -> bool {
    let id = model_id.as_str().to_lowercase();
    ["opus", "sonnet", "haiku", "fable", "mythos"]
        .iter()
        .filter_map(|family| id.split_once(&format!("{family}-")))
        .any(|(_, version)| {
            let mut numbers = version
                .split(['-', '.', '@', ':'])
                // A longer number is the date of the model
                .map_while(|part| part.parse::<u8>().ok());
            (numbers.next(), numbers.next()) >= (Some(5), Some(1))
        })
}

#[cfg(test)]
mod tests {
    use forge_domain::{ReasoningFull, ToolCallFull};
    use pretty_assertions::assert_eq;

    use super::*;

    fn answer(text: &str, has_reasoning: bool, calls: Option<Vec<ToolCallFull>>) -> ContextMessage {
        let reasoning = has_reasoning.then(|| {
            vec![ReasoningFull { text: Some("Thought".to_string()), ..Default::default() }]
        });
        ContextMessage::assistant(text, None, reasoning, calls)
    }

    #[test]
    fn test_only_stale_reasoning_is_dropped() {
        let calls = || Some(vec![ToolCallFull::new("read")]);
        let fixture = Context::default()
            .add_message(ContextMessage::user("Question", None))
            .add_message(answer("", true, calls()))
            .add_message(answer("", true, None))
            .add_message(answer("Old", true, None))
            .add_message(answer("New", true, None))
            .stale_reasoning(4_usize);

        let actual = DropStaleReasoning.transform(fixture);

        let expected = Context::default()
            .add_message(ContextMessage::user("Question", None))
            .add_message(answer("", false, calls()))
            .add_message(answer("Old", false, None))
            .add_message(answer("New", true, None));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_models_that_check_the_prefix() {
        let fixture = [
            "claude-opus-5-6",
            "anthropic/claude-opus-5.6",
            "us.anthropic.claude-sonnet-5-6-v1:0",
            "claude-fable-5-1@20260801",
            "claude-haiku-5-5-20261001",
            "claude-opus-6",
            "claude-opus-5",
            "claude-opus-5-20260401",
            "claude-sonnet-4-6",
            "claude-opus-4-20250514",
            "claude-3-5-sonnet-20241022",
            "gpt-5.6",
        ];

        let actual: Vec<_> = fixture
            .into_iter()
            .filter(|id| checks_reasoning_prefix(&ModelId::new(*id)))
            .collect();

        let expected = fixture[..6].to_vec();
        assert_eq!(actual, expected);
    }
}
