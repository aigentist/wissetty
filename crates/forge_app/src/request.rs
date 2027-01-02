use forge_domain::{
    Agent, Context, DefaultTransformation, DropReasoningDetails, Effort, ImageHandling, Model,
    NormalizeToolCallArguments, ReasoningConfig, ReasoningNormalizer, SortTools,
    TransformToolCalls, Transformer,
};

use crate::dto::openai::needs_reasoning_off;
use crate::transformers::{
    DropReasoningOnlyMessages, DropStaleReasoning, ModelSpecificReasoning, checks_reasoning_prefix,
};

/// Returns whether the agent calls tools natively. The setting of the agent
/// comes before the one of its model.
///
/// # Arguments
/// * `agent` - The agent that sends the request
/// * `models` - The models of its provider
pub(crate) fn is_tool_supported(agent: &Agent, models: &[Model]) -> bool {
    agent
        .tool_supported
        .or_else(|| find_model(agent, models)?.tools_supported)
        .unwrap_or_default()
}

/// Turns the stored context into the one that is sent to the model of the
/// agent. Requests with the same stored messages get the same beginning, so
/// that the prompt cache of the provider can be used.
///
/// # Arguments
/// * `agent` - The agent that sends the request
/// * `models` - The models of its provider
/// * `context` - The stored context with its system prompt and tools
pub(crate) fn prepare_request(agent: &Agent, models: &[Model], context: Context) -> Context {
    let model_id = &agent.model;
    let model = find_model(agent, models);
    let tool_supported = is_tool_supported(agent, models);
    let reasoning_supported = context.is_reasoning_supported();
    // Some providers need to be told that reasoning is off, otherwise the
    // default of the model applies. Others get no reasoning config in this
    // case. Only the effort is kept, because the Responses API ignores
    // `enabled`.
    let advertised = model.is_some_and(|model| model.supports_reasoning_off);
    let reasoning_off = (context.reasoning.is_some()
        && !reasoning_supported
        && needs_reasoning_off(&agent.provider, model_id, advertised))
    .then(|| ReasoningConfig::default().effort(Effort::None));
    let text_only = model.is_some_and(|model| model.is_text_only());
    let mut transformers = DefaultTransformation::default()
        // First, because it counts the stored messages
        .pipe(DropStaleReasoning.when(|_| checks_reasoning_prefix(model_id)))
        .pipe(SortTools::new(agent.tool_order()))
        .pipe(NormalizeToolCallArguments::new())
        .pipe(TransformToolCalls::new().when(|_| !tool_supported))
        .pipe(ImageHandling::new().text_only(text_only))
        // Drop ALL reasoning (including config) when reasoning is not supported by the model
        .pipe(DropReasoningDetails.when(|_| !reasoning_supported))
        // Strip all reasoning from messages when the model has changed (signatures are
        // model-specific and invalid across models). No-op when model is unchanged.
        .pipe(ReasoningNormalizer::new(model_id.clone()))
        // Normalize Anthropic reasoning knobs per model family before provider conversion.
        .pipe(
            ModelSpecificReasoning::new(model_id.as_str())
                .when(|_| model_id.as_str().to_lowercase().contains("claude")),
        )
        // Drop reasoning-only assistant turns; Anthropic and Bedrock both reject
        // messages whose final content block is `thinking`.
        .pipe(
            DropReasoningOnlyMessages.when(|_| model_id.as_str().to_lowercase().contains("claude")),
        );
    let mut context = transformers.transform(context);
    context.reasoning = context.reasoning.or(reasoning_off);
    context
}

fn find_model<'a>(agent: &Agent, models: &'a [Model]) -> Option<&'a Model> {
    models.iter().find(|model| model.id == agent.model)
}
