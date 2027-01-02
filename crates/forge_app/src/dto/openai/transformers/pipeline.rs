use forge_domain::{DefaultTransformation, ModelId, Provider, ProviderId, Transformer};
use url::Url;

use super::default_reasoning_content::DefaultReasoningContent;
use super::drop_tool_call::DropToolCalls;
use super::ensure_system_first::MergeSystemMessages;
use super::github_copilot_reasoning::GitHubCopilotReasoning;
use super::make_cerebras_compat::MakeCerebrasCompat;
use super::make_openai_compat::MakeOpenAiCompat;
use super::make_xai_compat::MakeXaiCompat;
use super::minimax::SetMinimaxParams;
use super::normalize_tool_schema::{
    EnforceStrictResponseFormatSchema, EnforceStrictToolSchema, NormalizeToolSchema,
};
use super::nvidia_reasoning::SetNvidiaThinkingOff;
use super::reasoning_content::ReasoningContent;
use super::reasoning_field::ReasoningField;
use super::requesty_reasoning::RequestyReasoning;
use super::set_cache::SetCache;
use super::set_reasoning_effort::{SetReasoningEffort, is_reasoning_off};
use super::strip_thought_signature::StripThoughtSignature;
use super::tool_choice::SetToolChoice;
use super::trim_tool_call_ids::TrimToolCallIds;
use super::when_model::when_model;
use super::zai_reasoning::SetZaiThinking;
use crate::dto::openai::{Request, ToolChoice};

/// Pipeline for transforming requests based on the provider type
pub struct ProviderPipeline<'a> {
    provider: &'a Provider<Url>,
    merge_system_messages: bool,
}

impl<'a> ProviderPipeline<'a> {
    /// Creates a new provider pipeline for the given provider.
    ///
    /// Set `merge_system_messages` to `true` to force all system messages into
    /// a single leading message (controlled by
    /// `ForgeConfig::merge_system_messages`).
    pub fn new(provider: &'a Provider<Url>, merge_system_messages: bool) -> Self {
        Self { provider, merge_system_messages }
    }
}

impl Transformer for ProviderPipeline<'_> {
    type Value = Request;

    fn transform(&mut self, request: Self::Value) -> Self::Value {
        // Only Anthropic and Gemini requires cache configuration to be set.
        // ref: https://openrouter.ai/docs/features/prompt-caching
        let provider = self.provider;
        let merge_system_messages = self.merge_system_messages;

        // Z.ai transformer must run before MakeOpenAiCompat which removes
        // reasoning field
        let zai_thinking = SetZaiThinking.when(move |_| is_zai_provider(provider));

        let or_transformers = DefaultTransformation::<Request>::new()
            .pipe(SetMinimaxParams.when(when_model("minimax")))
            .pipe(DropToolCalls.when(when_model("mistral")))
            .pipe(SetToolChoice::new(ToolChoice::Auto).when(when_model("gemini")))
            .pipe(SetCache.when(when_model("gemini|anthropic|minimax")))
            .when(move |_| supports_open_router_params(provider));

        // Strip thought signatures for all models except gemini-3 and gemini-4
        let strip_thought_signature =
            StripThoughtSignature.when(move |req: &Request| !keeps_thought_signature(req));

        let open_ai_compat = MakeOpenAiCompat.when(move |_| !supports_open_router_params(provider));

        // Must run before SetReasoningEffort, which would send an effort
        // instead
        let nvidia_thinking_off = SetNvidiaThinkingOff.when(move |request: &Request| {
            provider.id == ProviderId::NVIDIA
                && request.model.as_ref().is_some_and(is_nvidia_switch_model)
        });

        let set_reasoning_effort = SetReasoningEffort.when(move |request: &Request| {
            provider.id == ProviderId::REQUESTY
                || provider.id == ProviderId::GITHUB_COPILOT
                || is_deepseek_compatible(provider, request)
                || provider.id == ProviderId::NVIDIA
                || turns_local_reasoning_off(provider, request)
        });

        let github_copilot_reasoning =
            GitHubCopilotReasoning.when(move |_| provider.id == ProviderId::GITHUB_COPILOT);

        let requesty_reasoning =
            RequestyReasoning.when(move |_| provider.id == ProviderId::REQUESTY);

        let reasoning_content = ReasoningContent.when(move |request: &Request| {
            provider.id == ProviderId::FIREWORKS_AI
                || provider.id == ProviderId::FIREWORKS_AI_FIREPASS
                || is_deepseek_compatible(provider, request)
                || when_model("kimi")(request)
                || is_xiaomi_mimo_provider(provider)
                || is_zai_provider(provider)
                || provider.id == ProviderId::BIG_MODEL
                || provider.id == ProviderId::CEREBRAS
                || matches!(&**provider.id, "vllm" | "llama_cpp" | "jan_ai" | "ollama")
        });

        let reasoning_field = ReasoningField
            .when(move |_| provider.id == ProviderId::CEREBRAS || provider.id.as_ref() == "ollama");

        let default_reasoning_content = DefaultReasoningContent.when(move |request: &Request| {
            is_deepseek_compatible(provider, request) || is_xiaomi_mimo_provider(provider)
        });

        let cerebras_compat = MakeCerebrasCompat.when(move |_| provider.id == ProviderId::CEREBRAS);

        let xai_compat = MakeXaiCompat.when(move |_| provider.id == ProviderId::XAI);

        let ensure_system_first = MergeSystemMessages.when(move |_| {
            provider.id == ProviderId::NVIDIA
                || provider.id.as_ref() == "vllm"
                || merge_system_messages
        });

        let trim_tool_call_ids = TrimToolCallIds.when(move |_| provider.id == ProviderId::OPENAI);

        let strict_schema = EnforceStrictToolSchema
            .pipe(EnforceStrictResponseFormatSchema)
            .when(move |_| {
                provider.id == ProviderId::FIREWORKS_AI
                    || provider.id == ProviderId::FIREWORKS_AI_FIREPASS
                    || provider.id == ProviderId::OPENCODE_ZEN
                    || provider.id == ProviderId::OPENCODE_GO
                    || provider.id == ProviderId::XAI
                    || provider.id == ProviderId::KIMI_CODING
                    || provider.id == ProviderId::MOONSHOT
            });

        let mut combined = zai_thinking
            .pipe(or_transformers)
            .pipe(strip_thought_signature)
            .pipe(nvidia_thinking_off)
            .pipe(set_reasoning_effort)
            .pipe(open_ai_compat)
            .pipe(github_copilot_reasoning)
            .pipe(requesty_reasoning)
            .pipe(reasoning_content)
            .pipe(default_reasoning_content)
            .pipe(reasoning_field)
            .pipe(cerebras_compat)
            .pipe(xai_compat)
            .pipe(ensure_system_first)
            .pipe(trim_tool_call_ids)
            .pipe(strict_schema)
            .pipe(NormalizeToolSchema);
        combined.transform(request)
    }
}

/// Checks if provider is a z.ai provider (zai or zai_coding)
fn is_zai_provider(provider: &Provider<Url>) -> bool {
    provider.id == ProviderId::ZAI || provider.id == ProviderId::ZAI_CODING
}

/// Checks if provider is DeepSeek, which requires reasoning to be replayed as
/// a flat reasoning_content field.
fn is_deepseek_provider(provider: &Provider<Url>) -> bool {
    provider.id.as_ref() == "deepseek"
}

/// Checks if a request should use DeepSeek-style reasoning replay.
///
/// This matches:
/// - Direct DeepSeek provider (any model)
/// - OpenCode Go provider with a DeepSeek model (e.g. `deepseek-v4-flash`)
fn is_deepseek_compatible(provider: &Provider<Url>, request: &Request) -> bool {
    if is_deepseek_provider(provider) {
        return true;
    }
    if provider.id == ProviderId::OPENCODE_GO {
        return request
            .model
            .as_ref()
            .is_some_and(|m| m.as_str().contains("deepseek"));
    }
    false
}

/// Checks if the provider has to be told when reasoning is off, because
/// otherwise the default of the model applies.
///
/// Only models that are known to accept the setting are told. Requesty lists
/// the effort `none` for some Claude models, but turns it into a thinking
/// budget, so Claude is left out there.
///
/// # Arguments
///
/// * `provider_id` - The provider that gets the request
/// * `model_id` - The model that gets the request
/// * `advertised` - Whether the model list of the provider says that the model
///   accepts the effort `none`
pub(crate) fn needs_reasoning_off(
    provider_id: &ProviderId,
    model_id: &ModelId,
    advertised: bool,
) -> bool {
    let id = provider_id;
    is_local_server(id)
        || *id == ProviderId::ZAI
        || *id == ProviderId::ZAI_CODING
        || id.as_ref() == "deepseek"
        || (*id == ProviderId::OPENCODE_GO && model_id.as_str() == "deepseek-v4-flash")
        || (*id == ProviderId::NVIDIA && is_nvidia_switch_model(model_id))
        || (*id == ProviderId::GITHUB_COPILOT && advertised)
        || (*id == ProviderId::REQUESTY && advertised && !model_id.as_str().contains("claude"))
}

/// Checks if NVIDIA documents for its hosted endpoint that `enable_thinking`
/// in `chat_template_kwargs` turns thinking off for the model.
fn is_nvidia_switch_model(model_id: &ModelId) -> bool {
    matches!(
        model_id.as_str(),
        "nvidia/nemotron-3-ultra-550b-a55b"
            | "nvidia/nemotron-3.5-super-vl-120b-a12b"
            | "nvidia/nemotron-3.5-bolt-e4b"
            | "nvidia/nemotron-3.5-lightning-30b-a3b"
            | "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning"
            | "poolside/laguna-xs-2.1"
            | "qwen/qwen4-35b-a3b"
    )
}

/// Checks if the provider is a local server.
fn is_local_server(provider_id: &ProviderId) -> bool {
    matches!(
        &***provider_id,
        "vllm" | "ollama" | "llama_cpp" | "jan_ai" | "lm_studio"
    )
}

/// Checks if the request turns reasoning off for a model on a local server.
///
/// Only `none` is sent to these servers, because the other levels a model
/// accepts depend on the model. gpt-oss on vLLM is left out: vLLM rejects
/// `none` for it.
fn turns_local_reasoning_off(provider: &Provider<Url>, request: &Request) -> bool {
    is_local_server(&provider.id)
        && !(provider.id.as_ref() == "vllm" && when_model("gpt-oss")(request))
        && is_reasoning_off(request)
}

/// Checks if provider is Xiaomi MiMo, which requires reasoning to be replayed
/// as a flat reasoning_content field in follow-up requests.
fn is_xiaomi_mimo_provider(provider: &Provider<Url>) -> bool {
    provider.id == ProviderId::XIAOMI_MIMO
}

/// Checks if the request model is a gemini-3 or gemini-4 model (which require
/// thought signatures to be sent back). Gemini Helium belongs to the gemini-4
/// line, although its id carries no version.
fn keeps_thought_signature(req: &Request) -> bool {
    req.model
        .as_ref()
        .map(|m| {
            ["gemini-3", "gemini-4", "gemini-helium"]
                .iter()
                .any(|line| m.as_str().contains(line))
        })
        .unwrap_or(false)
}

/// function checks if provider supports open-router parameters.
fn supports_open_router_params(provider: &Provider<Url>) -> bool {
    provider.id == ProviderId::OPEN_ROUTER
        || provider.id == ProviderId::ZAI
        || provider.id == ProviderId::ZAI_CODING
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::str::FromStr;

    use forge_domain::{Effort, ReasoningConfig};
    use url::Url;

    use super::*;
    use crate::domain::{ModelSource, ProviderResponse};

    // Test helper functions
    fn make_credential(provider_id: ProviderId, key: &str) -> Option<forge_domain::AuthCredential> {
        Some(forge_domain::AuthCredential {
            id: provider_id,
            auth_details: forge_domain::AuthDetails::ApiKey(forge_domain::ApiKey::from(
                key.to_string(),
            )),
            url_params: HashMap::new(),
        })
    }

    fn zai(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::ZAI,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://api.z.ai/api/paas/v4/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::ZAI, key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://api.z.ai/api/paas/v4/models").unwrap(),
            )),
        }
    }

    fn zai_coding(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::ZAI_CODING,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://api.z.ai/api/coding/paas/v4/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::ZAI_CODING, key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://api.z.ai/api/paas/v4/models").unwrap(),
            )),
        }
    }

    fn openai(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::OPENAI,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://api.openai.com/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::OPENAI, key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://api.openai.com/v1/models").unwrap(),
            )),
        }
    }

    fn vllm(key: &str) -> Provider<Url> {
        let id = ProviderId::from_str("vllm").unwrap();
        Provider {
            id: id.clone(),
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("http://localhost:8000/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(id, key),
            custom_headers: None,
            models: Some(ModelSource::Hardcoded(vec![])),
        }
    }

    fn xai(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::XAI,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://api.x.ai/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::XAI, key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://api.x.ai/v1/models").unwrap(),
            )),
        }
    }

    fn requesty(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::REQUESTY,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://api.requesty.ai/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::REQUESTY, key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://api.requesty.ai/v1/models").unwrap(),
            )),
        }
    }

    fn open_router(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::OPEN_ROUTER,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://openrouter.ai/api/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::OPEN_ROUTER, key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://openrouter.ai/api/v1/models").unwrap(),
            )),
        }
    }

    fn anthropic(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::ANTHROPIC,
            provider_type: Default::default(),
            response: Some(ProviderResponse::Anthropic),
            url: Url::parse("https://api.anthropic.com/v1/messages").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::ANTHROPIC, key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://api.anthropic.com/v1/models").unwrap(),
            )),
        }
    }

    fn opencode_zen(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::OPENCODE_ZEN,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://opencode.ai/zen/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::OPENCODE_ZEN, key),
            custom_headers: None,
            models: Some(ModelSource::Hardcoded(vec![])),
        }
    }

    fn fireworks_ai(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::FIREWORKS_AI,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://api.fireworks.ai/inference/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::FIREWORKS_AI, key),
            custom_headers: None,
            models: Some(ModelSource::Hardcoded(vec![])),
        }
    }

    fn deepseek(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::from_str("deepseek").unwrap(),
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://api.deepseek.com/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::from_str("deepseek").unwrap(), key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://api.deepseek.com/models").unwrap(),
            )),
        }
    }

    fn xiaomi_mimo(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::XIAOMI_MIMO,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenAI),
            url: Url::parse("https://token-plan-sgp.xiaomimimo.com/v1/chat/completions").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::XIAOMI_MIMO, key),
            custom_headers: None,
            models: Some(ModelSource::Url(
                Url::parse("https://token-plan-sgp.xiaomimimo.com/v1/models").unwrap(),
            )),
        }
    }

    fn opencode_go(key: &str) -> Provider<Url> {
        Provider {
            id: ProviderId::OPENCODE_GO,
            provider_type: Default::default(),
            response: Some(ProviderResponse::OpenCode),
            url: Url::parse("https://opencode.ai/zen/go").unwrap(),
            auth_methods: vec![forge_domain::AuthMethod::ApiKey],
            url_params: vec![],
            credential: make_credential(ProviderId::OPENCODE_GO, key),
            custom_headers: None,
            models: Some(ModelSource::Hardcoded(vec![])),
        }
    }

    #[test]
    fn test_supports_open_router_params() {
        assert!(supports_open_router_params(&open_router("open-router")));

        assert!(!supports_open_router_params(&requesty("requesty")));
        assert!(!supports_open_router_params(&openai("openai")));
        assert!(!supports_open_router_params(&xai("xai")));
        assert!(!supports_open_router_params(&anthropic("claude")));
    }

    #[test]
    fn test_vllm_provider_merges_system_messages() {
        use crate::dto::openai::{Message, MessageContent, Role};

        let provider = vllm("vllm-key");
        let fixture = Request::default().messages(vec![
            Message {
                role: Role::User,
                content: Some(MessageContent::Text("hello".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: None,
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: None,
            },
            Message {
                role: Role::System,
                content: Some(MessageContent::Text("be concise".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: None,
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: None,
            },
        ]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let messages = actual.messages.unwrap();
        let expected_first_role = Role::System;
        assert_eq!(messages[0].role, expected_first_role);

        let system_messages = messages
            .iter()
            .find(|m| m.role == Role::System)
            .iter()
            .count();
        assert_eq!(system_messages, 1);
    }

    #[test]
    fn test_merge_system_messages_flag_merges_for_any_provider() {
        use crate::dto::openai::{Message, MessageContent, Role};

        // Use a plain OpenAI provider — it would NOT merge system messages by
        // default. The global `merge_system_messages = true` flag must
        // trigger the merge.
        let provider = openai("openai-key");
        let fixture = Request::default().messages(vec![
            Message {
                role: Role::User,
                content: Some(MessageContent::Text("hello".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: None,
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: None,
            },
            Message {
                role: Role::System,
                content: Some(MessageContent::Text("be concise".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: None,
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: None,
            },
        ]);

        let mut pipeline = ProviderPipeline::new(&provider, true);
        let actual = pipeline.transform(fixture);

        let messages = actual.messages.unwrap();
        assert_eq!(messages[0].role, Role::System);
        assert_eq!(
            messages.iter().filter(|m| m.role == Role::System).count(),
            1
        );
    }

    #[test]
    fn test_is_zai_provider() {
        assert!(is_zai_provider(&zai("zai")));
        assert!(is_zai_provider(&zai_coding("zai-coding")));

        assert!(!is_zai_provider(&openai("openai")));
        assert!(!is_zai_provider(&anthropic("claude")));
        assert!(!is_zai_provider(&open_router("open-router")));
    }

    #[test]
    fn test_zai_providers_get_only_thinking_when_reasoning_is_off() {
        let fixture = forge_domain::Context::default()
            .add_message(forge_domain::ContextMessage::user("Hi", None))
            .reasoning(forge_domain::ReasoningConfig::default().effort(Effort::None));

        let actual = [zai("zai"), zai_coding("zai-coding")].map(|provider| {
            let request = Request::from(fixture.clone()).model(ModelId::new("glm-5"));
            let request = ProviderPipeline::new(&provider, false).transform(request);
            let request = serde_json::to_value(request).unwrap();
            ["thinking", "reasoning", "reasoning_effort"].map(|field| request.get(field).cloned())
        });

        let thinking = Some(serde_json::json!({"type": "disabled"}));
        let expected = [[thinking.clone(), None, None], [thinking, None, None]];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_zai_provider_applies_thinking_transformation() {
        let provider = zai("zai");
        let fixture = Request::default().reasoning(forge_domain::ReasoningConfig {
            enabled: Some(true),
            effort: None,
            max_tokens: None,
            exclude: None,
        });

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        assert!(actual.thinking.is_some());
        assert_eq!(
            actual.thinking.unwrap().r#type,
            crate::dto::openai::ThinkingType::Enabled
        );
        assert_eq!(actual.reasoning, None);
    }

    #[test]
    fn test_zai_coding_provider_applies_thinking_transformation() {
        let provider = zai_coding("zai-coding");
        let fixture = Request::default().reasoning(forge_domain::ReasoningConfig {
            enabled: Some(true),
            effort: None,
            max_tokens: None,
            exclude: None,
        });

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        assert!(actual.thinking.is_some());
        assert_eq!(
            actual.thinking.unwrap().r#type,
            crate::dto::openai::ThinkingType::Enabled
        );
        assert_eq!(actual.reasoning, None);
    }

    #[test]
    fn test_non_zai_provider_doesnt_apply_thinking_transformation() {
        let provider = openai("openai");
        let fixture = Request::default().reasoning(forge_domain::ReasoningConfig {
            enabled: Some(true),
            effort: None,
            max_tokens: None,
            exclude: None,
        });

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        assert_eq!(actual.thinking, None);
        // OpenAI compat transformer removes reasoning field
        assert_eq!(actual.reasoning, None);
    }

    #[test]
    fn test_openai_provider_trims_tool_call_ids() {
        let provider = openai("openai");
        let long_id = "call_12345678901234567890123456789012345678901234567890";

        let fixture = Request::default().messages(vec![crate::dto::openai::Message {
            role: crate::dto::openai::Role::Tool,
            content: None,
            name: None,
            tool_call_id: Some(forge_domain::ToolCallId::new(long_id)),
            tool_calls: None,
            reasoning_details: None,
            reasoning: None,
            reasoning_text: None,
            reasoning_opaque: None,
            reasoning_content: None,
            reasoning_signature: None,
            extra_content: None,
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let expected_id = "call_12345678901234567890123456789012345";
        assert_eq!(expected_id.len(), 40);

        let messages = actual.messages.unwrap();
        assert_eq!(
            messages[0].tool_call_id.as_ref().unwrap().as_str(),
            expected_id
        );
    }

    #[test]
    fn test_non_openai_provider_does_not_trim_tool_call_ids() {
        let provider = anthropic("claude");
        let long_id = "call_12345678901234567890123456789012345678901234567890";

        let fixture = Request::default().messages(vec![crate::dto::openai::Message {
            role: crate::dto::openai::Role::Tool,
            content: None,
            name: None,
            tool_call_id: Some(forge_domain::ToolCallId::new(long_id)),
            tool_calls: None,
            reasoning_details: None,
            reasoning: None,
            reasoning_text: None,
            reasoning_opaque: None,
            reasoning_content: None,
            reasoning_signature: None,
            extra_content: None,
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        // Anthropic provider should not trim tool call IDs
        let messages = actual.messages.unwrap();
        assert_eq!(messages[0].tool_call_id.as_ref().unwrap().as_str(), long_id);
    }

    #[test]
    fn test_thought_signature_is_kept_for_gemini_3_and_4() {
        let fixture = [
            "google/gemini-3-pro-preview",
            "google/gemini-4-carbon",
            "google/gemini-helium",
            "google/gemini-2.5-pro",
        ];

        let actual =
            fixture.map(|id| keeps_thought_signature(&Request::default().model(ModelId::new(id))));

        let expected = [true, true, true, false];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_gemini3_model_preserves_thought_signature() {
        use crate::dto::openai::{ExtraContent, GoogleMetadata, Message, MessageContent, Role};

        let provider = open_router("open-router");
        let fixture = Request::default()
            .model(ModelId::new("google/gemini-3-pro-preview"))
            .messages(vec![Message {
                role: Role::Assistant,
                content: Some(MessageContent::Text("Hello".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: None,
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: Some(ExtraContent {
                    google: Some(GoogleMetadata { thought_signature: Some("sig123".to_string()) }),
                }),
            }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        // Thought signature should be preserved for gemini-3 models
        let messages = actual.messages.unwrap();
        assert!(messages[0].extra_content.is_some());
        assert_eq!(
            messages[0]
                .extra_content
                .as_ref()
                .unwrap()
                .google
                .as_ref()
                .unwrap()
                .thought_signature,
            Some("sig123".to_string())
        );
    }

    #[test]
    fn test_non_gemini3_model_strips_thought_signature() {
        use crate::dto::openai::{ExtraContent, GoogleMetadata, Message, MessageContent, Role};

        let provider = open_router("open-router");
        let fixture = Request::default()
            .model(ModelId::new("anthropic/claude-sonnet-4"))
            .messages(vec![Message {
                role: Role::Assistant,
                content: Some(MessageContent::Text("Hello".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: None,
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: Some(ExtraContent {
                    google: Some(GoogleMetadata { thought_signature: Some("sig123".to_string()) }),
                }),
            }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        // Thought signature should be stripped for non-gemini-3 models
        let messages = actual.messages.unwrap();
        assert!(messages[0].extra_content.is_none());
    }

    #[test]
    fn test_minimax_model_applies_cache_via_open_router() {
        use crate::dto::openai::{Message, MessageContent, Role};

        let provider = open_router("open-router");
        let fixture = Request::default()
            .model(ModelId::new("minimax/minimax-m2"))
            .messages(vec![
                Message {
                    role: Role::User,
                    content: Some(MessageContent::Text("Hello".to_string())),
                    name: None,
                    tool_call_id: None,
                    tool_calls: None,
                    reasoning_details: None,
                    reasoning: None,
                    reasoning_text: None,
                    reasoning_opaque: None,
                    reasoning_content: None,
                    reasoning_signature: None,
                    extra_content: None,
                },
                Message {
                    role: Role::Assistant,
                    content: Some(MessageContent::Text("Hi there".to_string())),
                    name: None,
                    tool_call_id: None,
                    tool_calls: None,
                    reasoning_details: None,
                    reasoning: None,
                    reasoning_text: None,
                    reasoning_opaque: None,
                    reasoning_content: None,
                    reasoning_signature: None,
                    extra_content: None,
                },
            ]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        // Cache should be applied: first and last messages cached
        let messages = actual.messages.unwrap();
        assert!(
            messages
                .first()
                .unwrap()
                .content
                .as_ref()
                .unwrap()
                .is_cached()
        );
        assert!(
            messages
                .last()
                .unwrap()
                .content
                .as_ref()
                .unwrap()
                .is_cached()
        );
    }

    #[test]
    fn test_non_minimax_model_does_not_apply_cache_via_open_router() {
        use crate::dto::openai::{Message, MessageContent, Role};

        let provider = open_router("open-router");
        let fixture = Request::default()
            .model(ModelId::new("openai/gpt-4o"))
            .messages(vec![
                Message {
                    role: Role::User,
                    content: Some(MessageContent::Text("Hello".to_string())),
                    name: None,
                    tool_call_id: None,
                    tool_calls: None,
                    reasoning_details: None,
                    reasoning: None,
                    reasoning_text: None,
                    reasoning_opaque: None,
                    reasoning_content: None,
                    reasoning_signature: None,
                    extra_content: None,
                },
                Message {
                    role: Role::Assistant,
                    content: Some(MessageContent::Text("Hi there".to_string())),
                    name: None,
                    tool_call_id: None,
                    tool_calls: None,
                    reasoning_details: None,
                    reasoning: None,
                    reasoning_text: None,
                    reasoning_opaque: None,
                    reasoning_content: None,
                    reasoning_signature: None,
                    extra_content: None,
                },
            ]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        // Cache should NOT be applied for non-minimax/gemini/anthropic models
        let messages = actual.messages.unwrap();
        assert!(
            !messages
                .first()
                .unwrap()
                .content
                .as_ref()
                .unwrap()
                .is_cached()
        );
        assert!(
            !messages
                .last()
                .unwrap()
                .content
                .as_ref()
                .unwrap()
                .is_cached()
        );
    }

    #[test]
    fn test_gemini2_model_strips_thought_signature() {
        use crate::dto::openai::{ExtraContent, GoogleMetadata, Message, MessageContent, Role};

        let provider = open_router("open-router");
        let fixture = Request::default()
            .model(ModelId::new("google/gemini-2.5-pro"))
            .messages(vec![Message {
                role: Role::Assistant,
                content: Some(MessageContent::Text("Hello".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: None,
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: Some(ExtraContent {
                    google: Some(GoogleMetadata { thought_signature: Some("sig123".to_string()) }),
                }),
            }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        // Thought signature should be stripped for gemini-2 models (not
        // gemini-3)
        let messages = actual.messages.unwrap();
        assert!(messages[0].extra_content.is_none());
    }

    #[test]
    fn test_opencode_zen_provider_enforces_strict_tool_schema() {
        let provider = opencode_zen("opencode-zen");
        let fixture = Request::default().tools(vec![crate::dto::openai::Tool {
            r#type: crate::dto::openai::FunctionType,
            function: crate::dto::openai::FunctionDescription {
                name: "fs_search".to_string(),
                description: Some("Search files".to_string()),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "output_mode": {
                            "description": "Output mode",
                            "nullable": true,
                            "type": "string",
                            "enum": ["content", "files_with_matches", "count", null]
                        }
                    }
                }),
            },
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let expected = serde_json::json!({
            "type": "object",
            "properties": {
                "output_mode": {
                    "description": "Output mode",
                    "anyOf": [
                        {"type": "string", "enum": ["content", "files_with_matches", "count"]},
                        {"type": "null"}
                    ]
                }
            },
            "additionalProperties": false,
            "required": ["output_mode"]
        });

        assert_eq!(actual.tools.unwrap()[0].function.parameters, expected);
    }

    #[test]
    fn test_fireworks_provider_enforces_strict_tool_and_response_format_schemas() {
        let provider = fireworks_ai("fireworks-ai");
        let fixture = Request::default()
            .tools(vec![crate::dto::openai::Tool {
                r#type: crate::dto::openai::FunctionType,
                function: crate::dto::openai::FunctionDescription {
                    name: "fs_search".to_string(),
                    description: Some("Search files".to_string()),
                    parameters: serde_json::json!({
                        "type": "object",
                        "properties": {
                            "output_mode": {
                                "description": "Output mode",
                                "nullable": true,
                                "type": "string",
                                "enum": ["content", "files_with_matches", "count", null]
                            }
                        }
                    }),
                },
            }])
            .response_format(crate::dto::openai::ResponseFormat::JsonSchema {
                name: "test_response".to_string(),
                schema: Box::new(
                    schemars::Schema::try_from(serde_json::json!({
                        "type": "object",
                        "properties": {
                            "result": {
                                "description": "Result",
                                "nullable": true,
                                "type": "string",
                                "enum": ["done", null]
                            }
                        }
                    }))
                    .unwrap(),
                ),
            });

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let expected_tool_schema = serde_json::json!({
            "type": "object",
            "properties": {
                "output_mode": {
                    "description": "Output mode",
                    "anyOf": [
                        {"type": "string", "enum": ["content", "files_with_matches", "count"]},
                        {"type": "null"}
                    ]
                }
            },
            "additionalProperties": false,
            "required": ["output_mode"]
        });
        assert_eq!(
            actual.tools.as_ref().unwrap()[0].function.parameters,
            expected_tool_schema
        );

        let actual_response_schema = match actual.response_format {
            Some(crate::dto::openai::ResponseFormat::JsonSchema { schema, .. }) => {
                serde_json::to_value(schema).unwrap()
            }
            Some(crate::dto::openai::ResponseFormat::Text) => {
                panic!("Expected json_schema response format")
            }
            None => panic!("Expected response format to be preserved"),
        };
        let expected_response_schema = serde_json::json!({
            "type": "object",
            "properties": {
                "result": {
                    "description": "Result",
                    "anyOf": [
                        {"type": "string", "enum": ["done"]},
                        {"type": "null"}
                    ]
                }
            },
            "additionalProperties": false,
            "required": ["result"]
        });

        assert_eq!(actual_response_schema, expected_response_schema);
    }

    #[test]
    fn test_fireworks_provider_converts_reasoning_details_to_reasoning_content() {
        let provider = fireworks_ai("fireworks-ai");
        let fixture = Request::default().messages(vec![crate::dto::openai::Message {
            role: crate::dto::openai::Role::Assistant,
            content: Some(crate::dto::openai::MessageContent::Text("test".to_string())),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_details: Some(vec![crate::dto::openai::ReasoningDetail {
                r#type: "reasoning.text".to_string(),
                text: Some("thinking...".to_string()),
                summary: None,
                signature: None,
                data: None,
                id: None,
                format: None,
                index: None,
            }]),
            reasoning: None,
            reasoning_text: None,
            reasoning_opaque: None,
            reasoning_content: None,
            reasoning_signature: None,
            extra_content: None,
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let message = actual.messages.unwrap().into_iter().next().unwrap();
        assert_eq!(message.reasoning_content, Some("thinking...".to_string()));
        assert!(message.reasoning_details.is_none());
    }

    #[test]
    fn test_deepseek_provider_converts_reasoning_details_to_reasoning_content() {
        let provider = deepseek("deepseek");
        let fixture = Request::default().messages(vec![crate::dto::openai::Message {
            role: crate::dto::openai::Role::Assistant,
            content: Some(crate::dto::openai::MessageContent::Text("test".to_string())),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_details: Some(vec![crate::dto::openai::ReasoningDetail {
                r#type: "reasoning.text".to_string(),
                text: Some("thinking...".to_string()),
                summary: None,
                signature: None,
                data: None,
                id: None,
                format: None,
                index: None,
            }]),
            reasoning: None,
            reasoning_text: None,
            reasoning_opaque: None,
            reasoning_content: None,
            reasoning_signature: None,
            extra_content: None,
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let message = actual.messages.unwrap().into_iter().next().unwrap();
        assert_eq!(message.reasoning_content, Some("thinking...".to_string()));
        assert!(message.reasoning_details.is_none());
    }

    #[test]
    fn test_deepseek_provider_falls_back_to_empty_reasoning_content_when_none() {
        let provider = deepseek("deepseek");
        let fixture = Request::default().messages(vec![crate::dto::openai::Message {
            role: crate::dto::openai::Role::Assistant,
            content: Some(crate::dto::openai::MessageContent::Text("test".to_string())),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_details: None,
            reasoning: None,
            reasoning_text: None,
            reasoning_opaque: None,
            reasoning_content: None,
            reasoning_signature: None,
            extra_content: None,
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let message = actual.messages.unwrap().into_iter().next().unwrap();
        assert_eq!(message.reasoning_content, Some(String::new()));
    }

    #[test]
    fn test_deepseek_provider_applies_reasoning_effort() {
        let provider = deepseek("deepseek");
        let fixture = Request::default().reasoning(forge_domain::ReasoningConfig {
            enabled: Some(true),
            effort: Some(forge_domain::Effort::High),
            max_tokens: None,
            exclude: None,
        });

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        assert_eq!(actual.reasoning_effort, Some("high".to_string()));
        assert_eq!(actual.reasoning, None);
    }

    #[test]
    fn test_deepseek_provider_sets_reasoning_effort_none_when_disabled() {
        let provider = deepseek("deepseek");
        let fixture = Request::default().reasoning(forge_domain::ReasoningConfig {
            enabled: Some(false),
            effort: Some(forge_domain::Effort::High),
            max_tokens: None,
            exclude: None,
        });

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        assert_eq!(actual.reasoning_effort, Some("none".to_string()));
        assert_eq!(actual.reasoning, None);
    }

    #[test]
    fn test_nvidia_turns_thinking_off_with_the_chat_template() {
        let provider = Provider { id: ProviderId::NVIDIA, ..vllm("key") };
        let fixture = |model: &str, effort: Effort| {
            let request = Request::default()
                .model(ModelId::new(model))
                .reasoning(ReasoningConfig::default().effort(effort));
            let request = ProviderPipeline::new(&provider, false).transform(request);
            let request = serde_json::to_value(request).unwrap();
            ["chat_template_kwargs", "reasoning_effort", "reasoning"]
                .map(|field| request.get(field).cloned())
        };

        let actual = [
            fixture("nvidia/nemotron-3-ultra-550b-a55b", Effort::None),
            fixture("nvidia/nemotron-3.5-lightning-30b-a3b", Effort::None),
            fixture(
                "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
                Effort::None,
            ),
            fixture("poolside/laguna-xs-2.1", Effort::None),
            fixture("qwen/qwen4-35b-a3b", Effort::None),
            fixture("nvidia/nemotron-3-ultra-550b-a55b", Effort::High),
        ];

        let off = [
            Some(serde_json::json!({"enable_thinking": false})),
            None,
            None,
        ];
        let expected = [
            off.clone(),
            off.clone(),
            off.clone(),
            off.clone(),
            off,
            [None, Some(serde_json::json!("high")), None],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_local_servers_get_only_the_effort_none() {
        let fixture = |id: &str, model: &str, reasoning: ReasoningConfig| {
            let id = ProviderId::from_str(id).unwrap();
            let provider = Provider { id, ..vllm("key") };
            let request = Request::default()
                .model(ModelId::new(model))
                .reasoning(reasoning);
            ProviderPipeline::new(&provider, false)
                .transform(request)
                .reasoning_effort
        };
        let off = ReasoningConfig::default().enabled(false);
        let none = ReasoningConfig::default()
            .enabled(true)
            .effort(Effort::None);
        let medium = ReasoningConfig::default()
            .enabled(true)
            .effort(Effort::Medium);

        let actual = [
            fixture("vllm", "Qwen4-35B-A3B", off.clone()),
            fixture("vllm", "Qwen4-35B-A3B", none),
            fixture("vllm", "Qwen4-35B-A3B", medium.clone()),
            fixture("vllm", "openai/gpt-oss-120b", off.clone()),
            fixture("ollama", "qwen4", off.clone()),
            fixture("ollama", "qwen4", medium),
            fixture("ollama", "gpt-oss:20b", off.clone()),
            fixture("llama_cpp", "qwen4", off.clone()),
            fixture("jan_ai", "qwen4", off),
        ];

        let expected = [
            Some("none".to_string()),
            Some("none".to_string()),
            None,
            None,
            Some("none".to_string()),
            None,
            Some("none".to_string()),
            Some("none".to_string()),
            Some("none".to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_opencode_go_deepseek_model_converts_reasoning_details_to_reasoning_content() {
        let provider = opencode_go("opencode-go");
        let fixture = Request::default()
            .model(forge_domain::ModelId::new("deepseek-v4-flash"))
            .messages(vec![crate::dto::openai::Message {
                role: crate::dto::openai::Role::Assistant,
                content: Some(crate::dto::openai::MessageContent::Text("test".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: Some(vec![crate::dto::openai::ReasoningDetail {
                    r#type: "reasoning.text".to_string(),
                    text: Some("thinking...".to_string()),
                    summary: None,
                    signature: None,
                    data: None,
                    id: None,
                    format: None,
                    index: None,
                }]),
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: None,
            }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let message = actual.messages.unwrap().into_iter().next().unwrap();
        assert_eq!(message.reasoning_content, Some("thinking...".to_string()));
        assert!(message.reasoning_details.is_none());
    }

    #[test]
    fn test_opencode_go_deepseek_model_falls_back_to_empty_reasoning_content_when_none() {
        let provider = opencode_go("opencode-go");
        let fixture = Request::default()
            .model(forge_domain::ModelId::new("deepseek-v4-pro"))
            .messages(vec![crate::dto::openai::Message {
                role: crate::dto::openai::Role::Assistant,
                content: Some(crate::dto::openai::MessageContent::Text("test".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: None,
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: None,
            }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let message = actual.messages.unwrap().into_iter().next().unwrap();
        assert_eq!(message.reasoning_content, Some(String::new()));
    }

    #[test]
    fn test_opencode_go_deepseek_model_applies_reasoning_effort() {
        let provider = opencode_go("opencode-go");
        let fixture = Request::default()
            .model(forge_domain::ModelId::new("deepseek-v4-flash"))
            .reasoning(forge_domain::ReasoningConfig {
                enabled: Some(true),
                effort: Some(forge_domain::Effort::High),
                max_tokens: None,
                exclude: None,
            });

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        assert_eq!(actual.reasoning_effort, Some("high".to_string()));
        assert_eq!(actual.reasoning, None);
    }

    #[test]
    fn test_opencode_go_non_deepseek_model_does_not_apply_deepseek_transforms() {
        let provider = opencode_go("opencode-go");
        let fixture = Request::default()
            .model(forge_domain::ModelId::new("glm-5"))
            .messages(vec![crate::dto::openai::Message {
                role: crate::dto::openai::Role::Assistant,
                content: Some(crate::dto::openai::MessageContent::Text("test".to_string())),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                reasoning_details: Some(vec![crate::dto::openai::ReasoningDetail {
                    r#type: "reasoning.text".to_string(),
                    text: Some("thinking...".to_string()),
                    summary: None,
                    signature: None,
                    data: None,
                    id: None,
                    format: None,
                    index: None,
                }]),
                reasoning: None,
                reasoning_text: None,
                reasoning_opaque: None,
                reasoning_content: None,
                reasoning_signature: None,
                extra_content: None,
            }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let message = actual.messages.unwrap().into_iter().next().unwrap();
        // Non-deepseek models should NOT have reasoning_content set by
        // DeepSeek transforms; reasoning_details should remain as-is.
        assert_eq!(message.reasoning_content, None);
        assert!(message.reasoning_details.is_some());
    }

    #[test]
    fn test_xiaomi_mimo_provider_converts_reasoning_details_to_reasoning_content() {
        let provider = xiaomi_mimo("xiaomi-mimo");
        let fixture = Request::default().messages(vec![crate::dto::openai::Message {
            role: crate::dto::openai::Role::Assistant,
            content: Some(crate::dto::openai::MessageContent::Text("test".to_string())),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_details: Some(vec![crate::dto::openai::ReasoningDetail {
                r#type: "reasoning.text".to_string(),
                text: Some("thinking...".to_string()),
                summary: None,
                signature: None,
                data: None,
                id: None,
                format: None,
                index: None,
            }]),
            reasoning: None,
            reasoning_text: None,
            reasoning_opaque: None,
            reasoning_content: None,
            reasoning_signature: None,
            extra_content: None,
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let message = actual.messages.unwrap().into_iter().next().unwrap();
        assert_eq!(message.reasoning_content, Some("thinking...".to_string()));
        assert!(message.reasoning_details.is_none());
    }

    #[test]
    fn test_xiaomi_mimo_provider_falls_back_to_empty_reasoning_content_when_none() {
        let provider = xiaomi_mimo("xiaomi-mimo");
        let fixture = Request::default().messages(vec![crate::dto::openai::Message {
            role: crate::dto::openai::Role::Assistant,
            content: Some(crate::dto::openai::MessageContent::Text("test".to_string())),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_details: None,
            reasoning: None,
            reasoning_text: None,
            reasoning_opaque: None,
            reasoning_content: None,
            reasoning_signature: None,
            extra_content: None,
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let message = actual.messages.unwrap().into_iter().next().unwrap();
        assert_eq!(message.reasoning_content, Some(String::new()));
    }

    #[test]
    fn test_requesty_provider_sends_the_reasoning_signature() {
        let provider = requesty("key");
        let detail = forge_domain::ReasoningFull::default()
            .type_of("reasoning.text".to_string())
            .text("thinking".to_string())
            .signature("S1".to_string());
        let message =
            forge_domain::ContextMessage::assistant("answer", None, Some(vec![detail]), None);
        let fixture = Request::default()
            .model(forge_domain::ModelId::new("anthropic/claude-opus-5-6"))
            .messages(vec![crate::dto::openai::Message::from(message)]);

        let actual = ProviderPipeline::new(&provider, false).transform(fixture);

        let expected = serde_json::json!([{
            "role": "assistant",
            "content": "answer",
            "reasoning_content": "thinking",
            "reasoning_signature": "S1"
        }]);
        assert_eq!(serde_json::to_value(actual.messages).unwrap(), expected);
    }

    #[test]
    fn test_openai_provider_does_not_enforce_strict_tool_schema() {
        let provider = openai("openai");
        let fixture = Request::default().tools(vec![crate::dto::openai::Tool {
            r#type: crate::dto::openai::FunctionType,
            function: crate::dto::openai::FunctionDescription {
                name: "fs_search".to_string(),
                description: Some("Search files".to_string()),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "output_mode": {
                            "description": "Output mode",
                            "nullable": true,
                            "type": "string",
                            "enum": ["content", "files_with_matches", "count", null]
                        }
                    }
                }),
            },
        }]);

        let mut pipeline = ProviderPipeline::new(&provider, false);
        let actual = pipeline.transform(fixture);

        let expected = serde_json::json!({
            "type": "object",
            "properties": {
                "output_mode": {
                    "description": "Output mode",
                    "nullable": true,
                    "type": "string",
                    "enum": ["content", "files_with_matches", "count", null]
                }
            }
        });

        assert_eq!(actual.tools.unwrap()[0].function.parameters, expected);
    }

    #[test]
    fn test_earlier_reasoning_is_sent_in_the_field_of_the_provider() {
        let fixture = |id: ProviderId| {
            let provider = Provider { id, ..zai("key") };
            let detail = forge_domain::ReasoningFull::default()
                .type_of("reasoning.text".to_string())
                .text("thinking".to_string());
            let message =
                forge_domain::ContextMessage::assistant("answer", None, Some(vec![detail]), None);
            let request = Request::default()
                .model(forge_domain::ModelId::new("glm-5.4"))
                .messages(vec![crate::dto::openai::Message::from(message)]);
            let request = ProviderPipeline::new(&provider, false).transform(request);
            serde_json::to_value(request.messages).unwrap()
        };

        let actual = [
            ProviderId::ZAI,
            ProviderId::ZAI_CODING,
            ProviderId::BIG_MODEL,
            ProviderId::from_str("vllm").unwrap(),
            ProviderId::from_str("llama_cpp").unwrap(),
            ProviderId::from_str("jan_ai").unwrap(),
            ProviderId::CEREBRAS,
            ProviderId::from_str("ollama").unwrap(),
        ]
        .map(fixture);

        let content = serde_json::json!([
            { "role": "assistant", "content": "answer", "reasoning_content": "thinking" }
        ]);
        let reasoning = serde_json::json!([
            { "role": "assistant", "content": "answer", "reasoning": "thinking" }
        ]);
        let expected = [
            content.clone(),
            content.clone(),
            content.clone(),
            content.clone(),
            content.clone(),
            content,
            reasoning.clone(),
            reasoning,
        ];
        assert_eq!(actual, expected);
    }
}
