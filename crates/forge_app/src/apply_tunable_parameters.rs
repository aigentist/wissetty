use forge_domain::{Agent, Conversation, ToolDefinition};

/// Applies tunable parameters from agent to conversation context
#[derive(Debug, Clone)]
pub struct ApplyTunableParameters {
    agent: Agent,
    tool_definitions: Vec<ToolDefinition>,
}

impl ApplyTunableParameters {
    pub const fn new(agent: Agent, tool_definitions: Vec<ToolDefinition>) -> Self {
        Self { agent, tool_definitions }
    }

    pub fn apply(self, mut conversation: Conversation) -> Conversation {
        let mut ctx = conversation.context.take().unwrap_or_default();

        // The context can still have the values of another agent, so a value
        // that this agent does not set is removed
        ctx.temperature = self.agent.temperature;
        ctx.top_p = self.agent.top_p;
        ctx.top_k = self.agent.top_k;
        ctx.max_tokens = self.agent.max_tokens.map(|limit| limit.value() as usize);
        ctx.reasoning = self.agent.reasoning;

        conversation.context(ctx.set_tools(self.tool_definitions))
    }
}

#[cfg(test)]
mod tests {
    use forge_domain::{
        AgentId, Context, ConversationId, MaxTokens, ModelId, ProviderId, ReasoningConfig,
        Temperature, ToolDefinition, TopK, TopP,
    };
    use pretty_assertions::assert_eq;

    use super::*;

    #[derive(schemars::JsonSchema)]
    struct TestToolInput;

    #[test]
    fn test_apply_sets_parameters() {
        let reasoning = ReasoningConfig::default().max_tokens(2000);

        let agent = Agent::new(
            AgentId::new("test"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .temperature(Temperature::new(0.7).unwrap())
        .max_tokens(MaxTokens::new(1000).unwrap())
        .top_k(TopK::new(50).unwrap())
        .top_p(TopP::new(0.9).unwrap())
        .reasoning(reasoning.clone());

        let tool_def = ToolDefinition::new("test_tool")
            .description("A test tool")
            .input_schema(schemars::schema_for!(TestToolInput));

        let conversation =
            Conversation::new(ConversationId::generate()).context(Context::default());

        let actual = ApplyTunableParameters::new(agent, vec![tool_def.clone()]).apply(conversation);

        let ctx = actual.context.unwrap();
        assert_eq!(ctx.temperature, Some(Temperature::new(0.7).unwrap()));
        assert_eq!(ctx.max_tokens, Some(1000));
        assert_eq!(ctx.top_k, Some(TopK::new(50).unwrap()));
        assert_eq!(ctx.top_p, Some(TopP::new(0.9).unwrap()));
        assert_eq!(ctx.reasoning, Some(reasoning));
        assert_eq!(ctx.tools, vec![tool_def]);
    }

    #[test]
    fn test_apply_removes_parameters_of_the_previous_agent() {
        let fixture = Conversation::new(ConversationId::generate()).context(
            Context::default()
                .temperature(Temperature::new(0.1).unwrap())
                .max_tokens(1000_usize)
                .top_k(TopK::new(50).unwrap())
                .top_p(TopP::new(0.9).unwrap())
                .reasoning(ReasoningConfig::default().max_tokens(2000_usize)),
        );
        let agent = Agent::new(
            AgentId::new("test"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        );

        let actual = ApplyTunableParameters::new(agent, vec![]).apply(fixture);

        let expected = Some(Context::default());
        assert_eq!(actual.context, expected);
    }
}
