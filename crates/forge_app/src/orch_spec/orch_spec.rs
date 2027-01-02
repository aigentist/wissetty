use forge_domain::{
    ActiveWorktree, Attachment, AttachmentContent, ChatCompletionMessage, ChatResponse,
    ChatResponseContent, CommandHookEvent, CommandHookOutcome, Compact, Content, Context,
    ContextMessage, EventValue, FileInfo, FinishReason, Image, InputModality, InterruptionReason,
    Metrics, Model, ModelId, ProviderId, ReasoningConfig, ReasoningFull, Role, Template, Todo,
    TodoStatus, TokenCount, ToolCallArguments, ToolCallFull, ToolCallId, ToolCatalog,
    ToolDefinition, ToolOutput, ToolResult, Usage,
};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::orch_spec::orch_runner::{MessageMoment, TestContext};

#[tokio::test]
async fn test_history_is_saved() {
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant(Content::full("Sure")).finish_reason(FinishReason::Stop),
    ]);
    ctx.run("This is a test").await.unwrap();
    let actual = &ctx.output.conversation_history;
    assert!(!actual.is_empty());
}

#[tokio::test]
async fn test_simple_conversation_no_errors() {
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant(Content::full("Hello!")).finish_reason(FinishReason::Stop),
    ]);

    ctx.run("Hi").await.unwrap();

    let messages = ctx.output.context_messages();

    let message_count = messages
        .iter()
        .filter(|message| message.has_role(Role::User))
        .count();
    assert_eq!(message_count, 1, "Should have only one user message");

    let error_count = messages
        .iter()
        .filter_map(|message| message.content())
        .filter(|content| content.contains("tool_call_error"))
        .count();

    assert_eq!(error_count, 0, "Should not contain tool call errors");
}

#[tokio::test]
async fn test_rendered_user_message() {
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant(Content::full("Hello!")).finish_reason(FinishReason::Stop),
    ]);
    let current_time = ctx.current_time;
    ctx.run("Hi").await.unwrap();

    let messages = ctx.output.context_messages();

    let user_message = messages.iter().find(|message| message.has_role(Role::User));
    assert!(user_message.is_some(), "Should have user message");

    let content = format!(
        "\n  <task>Hi</task>\n  <system_date>{}</system_date>\n",
        current_time.format("%Y-%m-%d")
    );
    assert_eq!(user_message.unwrap().content().unwrap(), content)
}

#[tokio::test]
async fn test_followup_does_not_trigger_session_summary() {
    let followup_call = ToolCallFull::new("followup")
        .arguments(json!({"question": "Do you need more information?"}));
    let followup_result =
        ToolResult::new("followup").output(Ok(ToolOutput::text("Follow-up question sent")));

    let mut ctx = TestContext::default()
        .mock_tool_call_responses(vec![(followup_call.clone(), followup_result)])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("I need more information")
                .tool_calls(vec![followup_call.into()]),
            ChatCompletionMessage::assistant("Waiting for response")
                .finish_reason(FinishReason::Stop),
        ]);

    ctx.run("Ask a follow-up question").await.unwrap();

    let has_chat_complete = ctx
        .output
        .chat_responses
        .iter()
        .flatten()
        .any(|response| matches!(response, ChatResponse::TaskComplete));

    assert!(!ctx.output.tools().is_empty(), "Context should've tools.");
    assert!(
        !has_chat_complete,
        "Should NOT have TaskComplete response for followup"
    );
}

#[tokio::test]
async fn test_empty_responses() {
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        // Empty response 1
        ChatCompletionMessage::assistant(""),
        // Empty response 2
        ChatCompletionMessage::assistant(""),
        // Empty response 3
        ChatCompletionMessage::assistant(""),
        // Empty response 4
        ChatCompletionMessage::assistant(""),
    ]);

    ctx.config.retry = Some(forge_config::RetryConfig {
        initial_backoff_ms: 200,
        min_delay_ms: 1000,
        backoff_factor: 2,
        max_attempts: 3,
        status_codes: vec![429, 500, 502, 503, 504, 408, 522, 520, 529],
        max_delay_secs: None,
        suppress_errors: false,
    });

    let _ = ctx.run("Read a file").await;

    let retry_attempts = ctx
        .output
        .chat_responses
        .into_iter()
        .filter_map(|response| response.ok())
        .filter(|response| matches!(response, ChatResponse::RetryAttempt { .. }))
        .count();

    assert_eq!(retry_attempts, 3, "Should retry 3 times")
}

#[tokio::test]
async fn test_context_usage_is_sent_before_each_request() {
    let tool_call = ToolCallFull::new("fs_read")
        .arguments(ToolCallArguments::from(json!({"path": "test.txt"})));
    let tool_result = ToolResult::new("fs_read").output(Ok(ToolOutput::text("file content")));
    let mut model = Model::new("openai/gpt-1");
    model.context_length = Some(200_000);
    let mut fixture = TestContext::default()
        .models(vec![model])
        .mock_tool_call_responses(vec![(tool_call.clone(), tool_result)])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading file").tool_calls(vec![tool_call.into()]),
            ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
        ]);
    fixture.agent = fixture
        .agent
        .compact(Compact::new().token_threshold(90_000_usize));

    fixture.run("Read a file").await.unwrap();

    let actual: Vec<_> = fixture
        .output
        .chat_responses
        .iter()
        .filter_map(|response| match response {
            Ok(ChatResponse::ContextUsage { tokens, compaction_limit, context_window }) => {
                Some((**tokens > 0, *compaction_limit, *context_window))
            }
            _ => None,
        })
        .collect();
    let expected = vec![(true, Some(90_000), Some(200_000)); 2];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_context_usage_follows_the_reported_usage() {
    let tool_call = ToolCallFull::new("fs_read")
        .arguments(ToolCallArguments::from(json!({"path": "test.txt"})));
    let tool_result = ToolResult::new("fs_read").output(Ok(ToolOutput::text("r".repeat(4_000))));
    let usage = Usage {
        total_tokens: TokenCount::Actual(50_000),
        ..Default::default()
    };
    let mut fixture = TestContext::default()
        .mock_tool_call_responses(vec![(tool_call.clone(), tool_result)])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading file")
                .tool_calls(vec![tool_call.into()])
                .usage(usage),
            ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
        ]);

    fixture.run("Read a file").await.unwrap();

    // Without the estimate before the first request
    let actual: Vec<_> = fixture
        .output
        .chat_responses
        .iter()
        .filter_map(|response| match response {
            Ok(ChatResponse::ContextUsage { tokens, .. }) => Some(*tokens),
            _ => None,
        })
        .skip(1)
        .collect();
    let expected = vec![TokenCount::Actual(50_000), TokenCount::Approx(51_000)];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_large_tool_results_are_compacted_before_the_next_request() {
    // Each result has about 30,000 tokens, so the third one exceeds the limit
    let calls: Vec<_> = (0..3)
        .map(|index| {
            ToolCallFull::new("fs_read")
                .call_id(ToolCallId::new(format!("call_{index}")))
                .arguments(ToolCallArguments::from(
                    json!({"file_path": format!("{index}.txt")}),
                ))
        })
        .collect();
    let results = calls.iter().map(|call| {
        let result = ToolResult::new("fs_read")
            .call_id(call.call_id.clone())
            .output(Ok(ToolOutput::text("r".repeat(120_000))));
        (call.clone(), result)
    });
    let answers = calls.iter().map(|call| {
        ChatCompletionMessage::assistant("Reading file").tool_calls(vec![call.clone().into()])
    });
    let done = ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop);
    let mut fixture = TestContext::default()
        .mock_tool_call_responses(results.collect::<Vec<_>>())
        .mock_assistant_responses(answers.chain([done]).collect::<Vec<_>>())
        .mock_messages(vec![(MessageMoment::ToolCall, "Use tabs")]);
    fixture.agent = fixture.agent.compact(
        Compact::new()
            .token_threshold(80_000_usize)
            .retention_window(2_usize)
            .eviction_window(0.2),
    );

    fixture.run("Read the files").await.unwrap();

    // The number of large results in each request
    let actual: Vec<_> = fixture
        .output
        .requests
        .iter()
        .map(|request| request.token_count_approx() / 30_000)
        .collect();
    let expected = vec![0, 1, 2, 2];
    assert_eq!(actual, expected);

    // A message that arrives before the compaction is not lost
    assert_eq!(delivery(&fixture).request, Some(4));

    // The interface shows the size after the compaction
    let shown = fixture
        .output
        .chat_responses
        .iter()
        .flatten()
        .filter_map(|response| match response {
            ChatResponse::ContextUsage { tokens, .. } => Some(**tokens),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert!(shown < 80_000);
}

#[tokio::test]
async fn test_tool_call_start_end_responses_for_non_agent_tools() {
    let tool_call = ToolCallFull::new("fs_read")
        .arguments(ToolCallArguments::from(json!({"path": "test.txt"})));
    let tool_result = ToolResult::new("fs_read").output(Ok(ToolOutput::text("file content")));

    let mut ctx = TestContext::default()
        .mock_tool_call_responses(vec![(tool_call.clone(), tool_result.clone())])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading file")
                .tool_calls(vec![tool_call.clone().into()]),
            ChatCompletionMessage::assistant("File read successfully")
                .finish_reason(FinishReason::Stop),
        ]);

    ctx.run("Read a file").await.unwrap();

    let chat_responses: Vec<_> = ctx
        .output
        .chat_responses
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .collect();

    // Should have ToolCallStart response (1: one for fs_read)
    let tool_call_start_count = chat_responses
        .iter()
        .filter(|response| matches!(response, ChatResponse::ToolCallStart { .. }))
        .count();
    assert_eq!(
        tool_call_start_count, 1,
        "Should have 1 ToolCallStart response for non-agent tools"
    );

    // Should have ToolCallEnd response (1: one for fs_read)
    let tool_call_end_count = chat_responses
        .iter()
        .filter(|response| matches!(response, ChatResponse::ToolCallEnd(_)))
        .count();
    assert_eq!(
        tool_call_end_count, 1,
        "Should have 1 ToolCallEnd response for non-agent tools"
    );

    // Verify the content of the responses
    let tool_call_start = chat_responses.iter().find_map(|response| match response {
        ChatResponse::ToolCallStart { tool_call, .. } => Some(tool_call),
        _ => None,
    });
    assert_eq!(
        tool_call_start,
        Some(&tool_call),
        "ToolCallStart should contain the tool call"
    );

    let tool_call_end = chat_responses.iter().find_map(|response| match response {
        ChatResponse::ToolCallEnd(result) => Some(result),
        _ => None,
    });
    assert_eq!(
        tool_call_end,
        Some(&tool_result),
        "ToolCallEnd should contain the tool result"
    );
    assert!(!ctx.output.tools().is_empty(), "Context should've tools.");
}

#[tokio::test]
async fn test_tool_calls_with_another_spelling_are_announced() {
    let calls = [
        ToolCallFull::new("Read"),
        ToolCallFull::new("mcp__github__search"),
    ];
    let results = calls.clone().map(|call| {
        let result = ToolResult::from(call.clone()).output(Ok(ToolOutput::text("content")));
        (call, result)
    });
    let mut fixture = TestContext::default()
        .tools(vec![
            ToolDefinition::new("read"),
            ToolDefinition::new("mcp_github_tool_search"),
        ])
        .mock_tool_call_responses(results.to_vec())
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading")
                .tool_calls(calls.clone().map(Into::into).to_vec()),
            ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
        ]);

    fixture.run("Read a file").await.unwrap();

    let actual: Vec<_> = fixture
        .output
        .chat_responses
        .iter()
        .flatten()
        .filter_map(|response| match response {
            ChatResponse::ToolCallStart { tool_call, .. } => Some(tool_call.name.clone()),
            _ => None,
        })
        .collect();
    let expected = calls.map(|call| call.name).to_vec();
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_no_tool_call_start_end_responses_for_agent_tools() {
    // Call an agent tool (using "wissetty" which is configured as an agent in
    // the default workflow)
    let agent_tool_call = ToolCallFull::new("wissetty")
        .arguments(ToolCallArguments::from(json!({"tasks": ["analyze code"]})));
    let agent_tool_result =
        ToolResult::new("wissetty").output(Ok(ToolOutput::text("analysis complete")));

    let mut ctx = TestContext::default()
        .mock_tool_call_responses(vec![(agent_tool_call.clone(), agent_tool_result.clone())])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Analyzing code")
                .tool_calls(vec![agent_tool_call.into()]),
            ChatCompletionMessage::assistant("Analysis completed")
                .finish_reason(FinishReason::Stop),
        ]);

    ctx.run("Analyze code").await.unwrap();

    let chat_responses: Vec<_> = ctx
        .output
        .chat_responses
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .collect();

    // Should have no ToolCallStart response for agent tools
    let tool_call_start_count = chat_responses
        .iter()
        .filter(|response| matches!(response, ChatResponse::ToolCallStart { .. }))
        .count();
    assert_eq!(
        tool_call_start_count, 0,
        "Should have 0 ToolCallStart responses for agent tools"
    );

    // Should have no ToolCallEnd response for agent tools
    let tool_call_end_count = chat_responses
        .iter()
        .filter(|response| matches!(response, ChatResponse::ToolCallEnd(_)))
        .count();
    assert_eq!(
        tool_call_end_count, 0,
        "Should have 0 ToolCallEnd responses for agent tools"
    );
    assert!(!ctx.output.tools().is_empty(), "Context should've tools.");
}

#[tokio::test]
async fn test_mixed_agent_and_non_agent_tool_calls() {
    let fs_tool_call = ToolCallFull::new("fs_read")
        .arguments(ToolCallArguments::from(json!({"path": "test.txt"})));
    let fs_tool_result = ToolResult::new("fs_read").output(Ok(ToolOutput::text("file content")));

    let agent_tool_call =
        ToolCallFull::new("must").arguments(ToolCallArguments::from(json!({"tasks": ["analyze"]})));
    let agent_tool_result = ToolResult::new("must").output(Ok(ToolOutput::text("analysis done")));

    let mut ctx = TestContext::default()
        .mock_tool_call_responses(vec![
            (fs_tool_call.clone(), fs_tool_result.clone()),
            (agent_tool_call.clone(), agent_tool_result.clone()),
        ])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading and analyzing")
                .tool_calls(vec![fs_tool_call.into(), agent_tool_call.into()]),
            ChatCompletionMessage::assistant("Both tasks completed")
                .finish_reason(FinishReason::Stop),
        ]);

    ctx.run("Read file and analyze").await.unwrap();

    let chat_responses: Vec<_> = ctx
        .output
        .chat_responses
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .collect();

    // Should have exactly 1 ToolCallStart (for fs_read not for agent "must")
    let tool_call_start_count = chat_responses
        .iter()
        .filter(|response| matches!(response, ChatResponse::ToolCallStart { .. }))
        .count();
    assert_eq!(
        tool_call_start_count, 1,
        "Should have 1 ToolCallStart response for non-agent tools only"
    );

    // Should have exactly 1 ToolCallEnd (for fs_read, not for agent "must")
    let tool_call_end_count = chat_responses
        .iter()
        .filter(|response| matches!(response, ChatResponse::ToolCallEnd(_)))
        .count();
    assert_eq!(
        tool_call_end_count, 1,
        "Should have 1 ToolCallEnd response for non-agent tools only"
    );

    // Verify we have ToolCallStart for fs_read
    let tool_call_start_names: Vec<&str> = chat_responses
        .iter()
        .filter_map(|response| match response {
            ChatResponse::ToolCallStart { tool_call, .. } => Some(tool_call.name.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        tool_call_start_names.contains(&"fs_read"),
        "Should have ToolCallStart for fs_read"
    );

    // Verify we have ToolCallEnd for fs_read
    let tool_call_end_names: Vec<&str> = chat_responses
        .iter()
        .filter_map(|response| match response {
            ChatResponse::ToolCallEnd(result) => Some(result.name.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        tool_call_end_names.contains(&"fs_read"),
        "Should have ToolCallEnd for fs_read"
    );
    assert!(!ctx.output.tools().is_empty(), "Context should've tools.");
}

#[tokio::test]
async fn test_reasoning_should_be_in_context() {
    let reasoning_content = "Thinking .....";
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant(Content::full(reasoning_content))
            .finish_reason(FinishReason::Stop),
    ]);

    // Update the agent to set the reasoning.
    ctx.agent = ctx
        .agent
        .reasoning(ReasoningConfig::default().effort(forge_domain::Effort::High));
    ctx.run("Solve a complex problem").await.unwrap();

    let conversation = ctx.output.conversation_history.last().unwrap();
    let context = conversation.context.as_ref().unwrap();
    assert!(context.is_reasoning_supported());
}

#[tokio::test]
async fn test_reasoning_not_supported_when_disabled() {
    let reasoning_content = "Thinking .....";
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant(Content::full(reasoning_content))
            .finish_reason(FinishReason::Stop),
    ]);

    // Update the agent to set the reasoning.
    ctx.agent = ctx.agent.reasoning(
        ReasoningConfig::default()
            .effort(forge_domain::Effort::High)
            .enabled(false), // disable the reasoning explicitly
    );
    ctx.run("Solve a complex problem").await.unwrap();

    let conversation = ctx.output.conversation_history.last().unwrap();
    let context = conversation.context.as_ref().unwrap();
    assert!(!context.is_reasoning_supported());
}

#[tokio::test]
async fn test_only_some_providers_are_told_that_reasoning_is_off() {
    let fixture = [
        ("vllm", "qwen4", false),
        ("ollama", "qwen4", false),
        ("lm_studio", "qwen4", false),
        ("zai", "glm-5", false),
        ("zai_coding", "glm-5", false),
        ("deepseek", "deepseek-v4-pro", false),
        ("opencode_go", "deepseek-v4-flash", false),
        ("nvidia", "nvidia/nemotron-3-ultra-550b-a55b", false),
        ("nvidia", "nvidia/nemotron-3.5-lightning-30b-a3b", false),
        (
            "nvidia",
            "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
            false,
        ),
        ("nvidia", "poolside/laguna-xs-2.1", false),
        ("nvidia", "qwen/qwen4-35b-a3b", false),
        ("requesty", "openai/gpt-6-luna", true),
        ("github_copilot", "gpt-6-luna", true),
        ("openai", "gpt-6-luna", true),
        ("opencode_go", "deepseek-v4-pro", false),
        ("nvidia", "moonshotai/kimi-k3.1-pro", false),
        ("nvidia", "stepfun-ai/step-5-preview", false),
        ("requesty", "policy/sonnet", false),
        ("requesty", "anthropic/claude-haiku-4-5", true),
        ("github_copilot", "claude-sonnet-5.6", false),
    ];
    let mut actual = Vec::new();

    for (provider, model, advertised) in fixture {
        let mut ctx = TestContext::default()
            .model(ModelId::new(model))
            .models(vec![
                Model::new(model)
                    .tools_supported(true)
                    .supports_reasoning_off(advertised),
            ])
            .mock_assistant_responses(vec![
                ChatCompletionMessage::assistant(Content::full("Hello!"))
                    .finish_reason(FinishReason::Stop),
            ]);
        ctx.agent = ctx
            .agent
            .model(ModelId::new(model))
            .provider(ProviderId::from(provider.to_string()))
            .reasoning(
                ReasoningConfig::default()
                    .enabled(false)
                    .effort(forge_domain::Effort::High),
            );
        ctx.run("Hi").await.unwrap();
        actual.push(ctx.output.requests.last().unwrap().reasoning.clone());
    }

    let off = Some(ReasoningConfig::default().effort(forge_domain::Effort::None));
    let expected = [vec![off; 14], vec![None; 7]].concat();
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_multiple_consecutive_tool_calls() {
    let tool_call =
        ToolCallFull::new("fs_read").arguments(ToolCallArguments::from(json!({"path": "abc.txt"})));
    let tool_result = ToolResult::new("fs_read").output(Ok(ToolOutput::text("Greetings")));

    let mut ctx = TestContext::default()
        .mock_tool_call_responses(vec![
            (tool_call.clone(), tool_result.clone()),
            (tool_call.clone(), tool_result.clone()),
            (tool_call.clone(), tool_result.clone()),
            (tool_call.clone(), tool_result.clone()),
            (tool_call.clone(), tool_result.clone()),
        ])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading 1").add_tool_call(tool_call.clone()),
            ChatCompletionMessage::assistant("Reading 2").add_tool_call(tool_call.clone()),
            ChatCompletionMessage::assistant("Reading 3").add_tool_call(tool_call.clone()),
            ChatCompletionMessage::assistant("Reading 4").add_tool_call(tool_call.clone()),
            ChatCompletionMessage::assistant("Completing Task").finish_reason(FinishReason::Stop),
            // Extra responses for doom loop reminder iterations (detector
            // triggers on each request after 4th tool call)
            ChatCompletionMessage::assistant("Acknowledged").finish_reason(FinishReason::Stop),
            ChatCompletionMessage::assistant("Task complete").finish_reason(FinishReason::Stop),
        ]);

    let _ = ctx.run("Read a file").await;

    let retry_attempts = ctx
        .output
        .chat_responses
        .into_iter()
        .filter_map(|response| response.ok())
        .filter(|response| matches!(response, ChatResponse::TaskComplete))
        .count();

    assert_eq!(retry_attempts, 1, "Should complete the task");
}

#[tokio::test]
async fn test_doom_loop_detection_adds_user_reminder_after_repeated_calls_on_next_request() {
    let tool_call = ToolCallFull::new("fs_read")
        .arguments(ToolCallArguments::from(json!({"path": "loop.txt"})));
    let tool_result = ToolResult::new("fs_read").output(Ok(ToolOutput::text("Same content")));

    let mut ctx = TestContext::default()
        .mock_tool_call_responses(vec![
            (tool_call.clone(), tool_result.clone()),
            (tool_call.clone(), tool_result.clone()),
            (tool_call.clone(), tool_result.clone()),
            (tool_call.clone(), tool_result.clone()),
        ])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Call 1").add_tool_call(tool_call.clone()),
            ChatCompletionMessage::assistant("Call 2").add_tool_call(tool_call.clone()),
            ChatCompletionMessage::assistant("Call 3").add_tool_call(tool_call.clone()),
            ChatCompletionMessage::assistant("Call 4").add_tool_call(tool_call.clone()),
            ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
            // Extra responses for doom loop reminder iterations (detector
            // triggers on each request after 4th tool call)
            ChatCompletionMessage::assistant("Noted").finish_reason(FinishReason::Stop),
            ChatCompletionMessage::assistant("Actually done now").finish_reason(FinishReason::Stop),
        ]);

    ctx.run("Test doom loop").await.unwrap();

    let chat_responses: Vec<_> = ctx
        .output
        .chat_responses
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .collect();

    let tool_call_results: Vec<_> = chat_responses
        .iter()
        .filter_map(|response| match response {
            ChatResponse::ToolCallEnd(result) => Some(result),
            _ => None,
        })
        .collect();

    let actual = tool_call_results.len();
    let expected = 4;
    assert_eq!(actual, expected, "Should have 4 tool call results");

    let actual = tool_call_results.iter().all(|result| !result.is_error());
    let expected = true;
    assert_eq!(actual, expected, "All tool calls should succeed");

    let conversation = ctx.output.conversation_history.last().unwrap();
    let context = conversation.context.as_ref().unwrap();

    let reminder_message_index = context
        .messages
        .iter()
        .enumerate()
        .find(|(_, message)| {
            message.has_role(Role::User)
                && message
                    .content()
                    .is_some_and(|content| content.contains("system_reminder"))
        })
        .map(|(idx, _)| idx)
        .expect("Expected reminder message in context");

    let assistant_with_tool_call_indices: Vec<_> = context
        .messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.has_role(Role::Assistant) && message.has_tool_call())
        .map(|(idx, _)| idx)
        .collect();

    assert_eq!(
        assistant_with_tool_call_indices.len(),
        4,
        "Expected four assistant tool-call messages"
    );

    let third_assistant_with_tool_call_index = assistant_with_tool_call_indices[2];

    assert!(
        reminder_message_index > third_assistant_with_tool_call_index,
        "Reminder should be appended after the triggering tool-call history is persisted"
    );
}

#[tokio::test]
async fn test_worktree_of_a_tool_is_saved_with_its_result() {
    let call = ToolCallFull::new("fs_read").call_id(ToolCallId::new("1"));
    let worktree = ActiveWorktree::new("/work/app-feat", "feat", "/work/app");
    let mut fixture = TestContext::default()
        .mock_worktree(worktree.clone())
        .mock_tool_call_responses(vec![(
            call.clone(),
            ToolResult::new("fs_read").call_id(ToolCallId::new("1")),
        )])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading").tool_calls(vec![call.into()]),
            ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
        ]);
    fixture.run("Read it").await.unwrap();

    let actual = fixture
        .output
        .conversation_history
        .iter()
        .find(|conversation| {
            conversation
                .context
                .iter()
                .flat_map(|context| &context.messages)
                .any(|message| message.has_tool_result())
        })
        .and_then(|conversation| conversation.metrics.worktree.clone());

    let expected = Some(worktree);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_multi_turn_conversation_stops_only_on_finish_reason() {
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant("Foo"),
        ChatCompletionMessage::assistant("Bar"),
        ChatCompletionMessage::assistant("Baz").finish_reason(FinishReason::Stop),
    ]);

    ctx.run("test").await.unwrap();

    let messages = ctx.output.context_messages();

    // Verify we have exactly 3 assistant messages (one for each turn)
    let assistant_message_count = messages
        .iter()
        .filter(|message| message.has_role(Role::Assistant))
        .count();
    assert_eq!(
        assistant_message_count, 3,
        "Should have exactly 3 assistant messages, confirming the orchestrator continued until FinishReason::Stop"
    );
}

#[tokio::test]
async fn test_raw_user_message_is_stored() {
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant(Content::full("Hello!")).finish_reason(FinishReason::Stop),
    ]);

    let raw_task = "This is a raw user message\nwith multiple lines\nfor testing";
    ctx.run(raw_task).await.unwrap();

    let conversation = ctx.output.conversation_history.last().unwrap();
    let context = conversation.context.as_ref().unwrap();

    // Find the user message
    let user_message = context
        .messages
        .iter()
        .find(|msg| msg.has_role(Role::User))
        .expect("Should have user message");

    // Verify raw content is stored
    let actual = user_message.as_value().unwrap();
    let expected = &EventValue::Text(
        "This is a raw user message\nwith multiple lines\nfor testing"
            .to_string()
            .into(),
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_is_complete_when_stop_with_no_tool_calls() {
    // Test: is_complete = true when finish_reason is Stop AND no tool calls
    let mut ctx = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant(Content::full("Task is done"))
            .finish_reason(FinishReason::Stop),
    ]);

    ctx.run("Complete this task").await.unwrap();

    // Verify TaskComplete is sent (which happens when is_complete is true)
    let has_task_complete = ctx
        .output
        .chat_responses
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .any(|response| matches!(response, ChatResponse::TaskComplete));

    assert!(
        has_task_complete,
        "Should have TaskComplete when finish_reason is Stop with no tool calls"
    );
}

#[tokio::test]
async fn test_not_complete_when_stop_with_tool_calls() {
    // Test: is_complete = false when finish_reason is Stop BUT there are tool
    // calls (Gemini models return stop as finish reason with tool calls)
    let tool_call = ToolCallFull::new("fs_read")
        .arguments(ToolCallArguments::from(json!({"path": "test.txt"})));
    let tool_result = ToolResult::new("fs_read").output(Ok(ToolOutput::text("file content")));

    let mut ctx = TestContext::default()
        .mock_tool_call_responses(vec![(tool_call.clone(), tool_result)])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading file")
                .tool_calls(vec![tool_call.into()])
                .finish_reason(FinishReason::Stop), // Stop with tool calls
            ChatCompletionMessage::assistant("File read successfully")
                .finish_reason(FinishReason::Stop),
        ]);

    ctx.run("Read a file").await.unwrap();

    let messages = ctx.output.context_messages();

    // Verify we have multiple assistant messages (conversation continued)
    let assistant_message_count = messages
        .iter()
        .filter(|message| message.has_role(Role::Assistant))
        .count();
    assert_eq!(
        assistant_message_count, 2,
        "Should have 2 assistant messages, confirming is_complete was false with tool calls"
    );
}

#[tokio::test]
async fn test_todo_enforcement_injects_reminder() {
    // Test: When the orchestrator receives a Stop response but there are
    // pending todos, the PendingTodosHandler hook should inject a formatted
    // reminder message into the context listing all outstanding items.
    // NOTE: Since the End hook now adds reminders and triggers the outer loop
    // to continue, the orchestrator will loop until todos are completed. We
    // provide enough mock responses to verify the reminder is injected, and
    // allow the test to exhaust mock responses (which is expected).
    use forge_domain::{Metrics, Todo, TodoStatus};

    let mut ctx = TestContext::default()
        .mock_assistant_responses(vec![
            // LLM tries to finish but has pending todos - reminder will be
            // injected
            ChatCompletionMessage::assistant(Content::full("Task is done"))
                .finish_reason(FinishReason::Stop),
            // Second response after the first reminder is injected
            // Handler won't add duplicate reminder, so this will complete
            ChatCompletionMessage::assistant(Content::full(
                "I see there are pending todos. Let me continue.",
            ))
            .finish_reason(FinishReason::Stop),
        ])
        .initial_metrics(Metrics::default().todos(vec![
            Todo::new("Pending task 1").status(TodoStatus::Pending),
            Todo::new("In progress task").status(TodoStatus::InProgress),
        ]));

    // Run the orchestrator - after first reminder, handler won't add duplicates
    // so the second response will complete successfully
    ctx.run("Complete this task").await.unwrap();

    let messages = ctx.output.context_messages();

    // Find the reminder message injected by the PendingTodosHandler hook
    let reminder = messages
        .iter()
        .filter_map(|entry| entry.message.content())
        .find(|content| content.contains("pending todo items"));

    assert!(
        reminder.is_some(),
        "Should have a reminder message about pending todos"
    );

    let actual = reminder.unwrap();
    assert!(
        actual.contains("- [PENDING] Pending task 1"),
        "Reminder should list pending items with status"
    );
    assert!(
        actual.contains("- [IN_PROGRESS] In progress task"),
        "Reminder should list in-progress items with status"
    );
}
#[tokio::test]
async fn test_complete_when_no_pending_todos() {
    // Test: is_complete = true when there are no pending todos (only
    // completed/cancelled)
    use forge_domain::{Metrics, Todo, TodoStatus};

    let mut ctx = TestContext::default()
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant(Content::full("Task is done"))
                .finish_reason(FinishReason::Stop),
        ])
        .initial_metrics(Metrics::default().todos(vec![
            Todo::new("Completed task").status(TodoStatus::Completed),
        ]));

    ctx.run("Complete this task").await.unwrap();

    // Verify TaskComplete IS sent (no pending todos to block completion)
    let has_task_complete = ctx
        .output
        .chat_responses
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .any(|response| matches!(response, ChatResponse::TaskComplete));

    assert!(
        has_task_complete,
        "Should have TaskComplete when no pending todos exist"
    );
}

#[tokio::test]
async fn test_complete_when_empty_todos() {
    // Test: is_complete = true when there are no todos at all
    use forge_domain::Metrics;

    let mut ctx = TestContext::default()
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant(Content::full("Task is done"))
                .finish_reason(FinishReason::Stop),
        ])
        .initial_metrics(Metrics::default());

    ctx.run("Complete this task").await.unwrap();

    // Verify TaskComplete IS sent (no todos to block completion)
    let has_task_complete = ctx
        .output
        .chat_responses
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .any(|response| matches!(response, ChatResponse::TaskComplete));

    assert!(
        has_task_complete,
        "Should have TaskComplete when no todos exist"
    );
}

/// Creates a context with one open todo and a model that calls a tool
/// `tool_calls` times, each with the given output, and then stops twice.
fn turn_limit_fixture(
    tool_calls: usize,
    output: fn() -> anyhow::Result<ToolOutput>,
) -> TestContext {
    use forge_domain::{Metrics, Todo, TodoStatus};

    let calls = (0..tool_calls)
        .map(|id| ToolCallFull::new("fs_read").call_id(id.to_string().as_str()))
        .collect::<Vec<_>>();
    let stop = ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop);
    let responses = calls
        .iter()
        .map(|call| {
            ChatCompletionMessage::assistant("Reading").tool_calls(vec![call.clone().into()])
        })
        .chain([stop.clone(), stop])
        .collect::<Vec<_>>();
    let results = calls
        .into_iter()
        .map(|call| {
            let result = ToolResult::from(call.clone()).output(output());
            (call, result)
        })
        .collect::<Vec<_>>();

    TestContext::default()
        .mock_assistant_responses(responses)
        .mock_tool_call_responses(results)
        .initial_metrics(
            Metrics::default().todos(vec![Todo::new("Open task").status(TodoStatus::Pending)]),
        )
}

/// Returns the number of requests and the limits of all interrupts.
fn requests_and_interrupts(ctx: &TestContext) -> (usize, Vec<String>) {
    let interrupts = ctx
        .output
        .chat_responses
        .iter()
        .flatten()
        .filter_map(|response| match response {
            ChatResponse::Interrupt { reason } => Some(match reason {
                InterruptionReason::MaxRequestPerTurnLimitReached { limit } => {
                    format!("requests: {limit}")
                }
                InterruptionReason::MaxToolFailurePerTurnLimitReached { limit, .. } => {
                    format!("tool failures: {limit}")
                }
            }),
            _ => None,
        })
        .collect();
    (ctx.output.requests.len(), interrupts)
}

#[tokio::test]
async fn test_request_limit_stops_loop_despite_todo_reminder() {
    let mut fixture = turn_limit_fixture(4, || Ok(ToolOutput::text("content")));
    fixture.agent = fixture.agent.max_requests_per_turn(2usize);

    fixture.run("Read files").await.unwrap();

    let actual = requests_and_interrupts(&fixture);
    let expected = (2, vec!["requests: 2".to_string()]);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_todo_reminder_at_request_limit_interrupts() {
    let mut fixture = turn_limit_fixture(0, || Ok(ToolOutput::text("content")));
    fixture.agent = fixture.agent.max_requests_per_turn(1usize);

    fixture.run("Finish the task").await.unwrap();

    let actual = requests_and_interrupts(&fixture);
    let expected = (1, vec!["requests: 1".to_string()]);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_tool_failure_limit_stops_loop_despite_todo_reminder() {
    let mut fixture = turn_limit_fixture(5, || Err(anyhow::anyhow!("No such file")));

    fixture.run("Read files").await.unwrap();

    let actual = requests_and_interrupts(&fixture);
    let expected = (3, vec!["tool failures: 3".to_string()]);
    assert_eq!(actual, expected);
}

/// Runs a turn in which a tool returns an image and returns the text of the
/// tool result and the number of images in the last request.
async fn run_with_tool_image(modalities: Vec<InputModality>) -> (Vec<String>, usize) {
    let call = ToolCallFull::new("fs_read").call_id("1");
    let output = ToolOutput::image(Image::new_base64("data".to_string(), "application/pdf"));
    let result = ToolResult::from(call.clone()).output(Ok(output));
    let mut fixture = TestContext::default()
        .models(vec![
            Model::new("openai/gpt-1")
                .tools_supported(true)
                .input_modalities(modalities),
        ])
        .mock_tool_call_responses(vec![(call.clone(), result)])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading").tool_calls(vec![call.into()]),
            ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
        ]);

    fixture.run("Read the file").await.unwrap();

    let messages = &fixture.output.requests.last().unwrap().messages;
    let texts = messages
        .iter()
        .filter_map(|message| match &**message {
            ContextMessage::Tool(result) => result.output.as_str().map(ToString::to_string),
            _ => None,
        })
        .collect();
    let images = messages
        .iter()
        .filter(|message| matches!(&***message, ContextMessage::Image(_)))
        .count();
    (texts, images)
}

#[tokio::test]
async fn test_tool_image_becomes_a_note_for_a_text_only_model() {
    let actual = run_with_tool_image(vec![InputModality::Text]).await;

    let expected = (
        vec![
            "[Image of type application/pdf omitted: this model does not support image input]"
                .to_string(),
        ],
        0,
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_tool_image_is_sent_when_the_modalities_are_not_known() {
    let actual = run_with_tool_image(vec![]).await;

    let expected = (
        vec!["[The image with ID 0 will be sent as an attachment in the next message]".to_string()],
        1,
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_blocked_followup_does_not_end_the_turn() {
    let call = ToolCallFull::new("followup").arguments(json!({"question": "Which one?"}));
    let result = ToolResult::from(call.clone()).output(Ok(ToolOutput::hook_blocked("Decide")));
    let mut fixture = TestContext::default()
        .mock_tool_call_responses(vec![(call.clone(), result)])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Asking").tool_calls(vec![call.into()]),
            ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
        ]);

    fixture.run("Choose").await.unwrap();

    let actual = fixture.output.requests.len();
    let expected = 2;
    assert_eq!(actual, expected);
}

/// Creates a turn in which the model asks a question and also calls `read`.
/// Only the question has a mock result.
fn question_fixture(output: ToolOutput) -> TestContext {
    let question = ToolCatalog::tool_call_ask_user("Which one?").call_id("call_1");
    let read = ToolCatalog::tool_call_read("/test/path").call_id("call_2");
    let result = ToolResult::from(question.clone()).output(Ok(output));
    TestContext::default()
        .mock_tool_call_responses(vec![(question.clone(), result)])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Asking")
                .tool_calls(vec![question.into(), read.into()]),
        ])
}

#[tokio::test]
async fn test_answered_question_continues_the_turn() {
    let call = ToolCatalog::tool_call_ask_user("Which one?").call_id("call_1");
    let result = ToolResult::from(call.clone()).success("<feedback>This one</feedback>");
    let mut fixture = TestContext::default()
        .mock_tool_call_responses(vec![(call.clone(), result.clone())])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Asking").tool_calls(vec![call.into()]),
            ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
        ]);

    fixture.run("Choose").await.unwrap();

    let actual = fixture
        .output
        .requests
        .iter()
        .map(tool_results)
        .collect::<Vec<_>>();
    let expected = vec![vec![], vec![result]];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_cancelled_question_ends_the_turn_and_skips_the_later_calls() {
    // Open tasks start another request at the end of other turns
    let todos = vec![Todo::new("Open").status(TodoStatus::Pending)];
    let mut fixture = question_fixture(ToolOutput::interrupted())
        .initial_metrics(Metrics::default().todos(todos));

    fixture.run("Choose").await.unwrap();

    let conversation = fixture.output.conversation_history.last().unwrap();
    let actual = (
        fixture.output.requests.len(),
        tool_results(conversation.context.as_ref().unwrap()),
    );
    let expected = (
        1,
        vec![
            ToolResult::new("ask_user")
                .call_id(ToolCallId::new("call_1"))
                .output(Ok(ToolOutput::interrupted())),
            ToolResult::new("read")
                .call_id(ToolCallId::new("call_2"))
                .success("<not_run>The user cancelled the question before this call</not_run>"),
        ],
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_only_the_main_agent_can_ask_and_only_when_it_is_turned_on() {
    let mut actual = Vec::new();
    for (ask_user, subagent_level) in [(false, 0), (true, 0), (true, 1)] {
        let mut fixture =
            question_fixture(ToolOutput::interrupted()).subagent_level(subagent_level);
        fixture.config.ask_user = ask_user;
        fixture.run("Choose").await.unwrap();
        actual.extend(fixture.output.allowed_questions);
    }

    let expected = vec![false, true, false];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_only_the_main_agent_can_use_a_worktree_and_only_when_it_is_turned_on() {
    let mut actual = Vec::new();
    for (agent_worktree, subagent_level) in [(false, 0), (true, 0), (true, 1)] {
        let mut fixture =
            question_fixture(ToolOutput::interrupted()).subagent_level(subagent_level);
        fixture.config.agent_worktree = agent_worktree;
        fixture.run("Choose").await.unwrap();
        actual.extend(fixture.output.allowed_worktrees);
    }

    let expected = vec![false, true, false];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_worktree_call_together_with_other_calls_runs_none_of_them() {
    let calls = [
        ToolCatalog::tool_call_worktree("feat/a").call_id("call_1"),
        ToolCatalog::tool_call_read("/test/path").call_id("call_2"),
    ];
    // The runner panics when a call without a mock result is executed
    let mut fixture = TestContext::default().mock_assistant_responses(vec![
        ChatCompletionMessage::assistant("Working")
            .tool_calls(calls.into_iter().map(Into::into).collect::<Vec<_>>()),
        ChatCompletionMessage::assistant("Done").finish_reason(FinishReason::Stop),
    ]);

    fixture.config.tool_layout = true;

    fixture.run("Use a worktree").await.unwrap();

    let failures = fixture.output.chat_responses.iter().flatten();
    let actual = failures
        .filter_map(|response| match response {
            ChatResponse::TaskMessage { content: ChatResponseContent::ToolInput(title) } => {
                Some((title.title.as_str(), title.sub_title.as_deref()?))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let reason = "not run beside a worktree call";
    let expected = vec![("worktree", reason), ("read", reason)];
    assert_eq!(actual, expected);

    let actual = tool_results(fixture.output.requests.last().unwrap())
        .into_iter()
        .map(|result| {
            let text = result.output.as_str().unwrap_or_default();
            (result.name.to_string(), text.starts_with("<not_run>"))
        })
        .collect::<Vec<_>>();
    let expected = vec![("worktree".to_string(), true), ("read".to_string(), true)];
    assert_eq!(actual, expected);
}

/// Returns the results of all tool calls in a context.
fn tool_results(context: &Context) -> Vec<ToolResult> {
    context
        .messages
        .iter()
        .filter_map(|entry| match &entry.message {
            ContextMessage::Tool(result) => Some(result.clone()),
            _ => None,
        })
        .collect()
}

/// Creates a turn with `answers` complete answers in which the first `blocks`
/// runs of the stop hook block.
fn stop_hook_fixture(answers: usize, blocks: usize) -> TestContext {
    let answer =
        ChatCompletionMessage::assistant(Content::full("Done")).finish_reason(FinishReason::Stop);
    TestContext::default()
        .mock_assistant_responses(vec![answer; answers])
        .mock_stop_hooks(vec![
            CommandHookOutcome::default().block("Run the tests");
            blocks
        ])
}

/// Returns the number of requests and `stop_hook_active` of every hook run.
fn requests_and_stop_hooks(ctx: &TestContext) -> (usize, Vec<bool>) {
    let events = ctx
        .output
        .stop_hook_events
        .iter()
        .filter_map(|event| match event {
            CommandHookEvent::Stop { stop_hook_active, .. } => Some(*stop_hook_active),
            _ => None,
        })
        .collect();
    (ctx.output.requests.len(), events)
}

#[tokio::test]
async fn test_stop_hook_keeps_the_agent_working() {
    let mut fixture = stop_hook_fixture(2, 1);

    fixture.run("Fix it").await.unwrap();

    let last_message = fixture
        .output
        .requests
        .last()
        .and_then(|request| request.messages.last())
        .and_then(|message| message.content())
        .map(ToString::to_string);
    let actual = (requests_and_stop_hooks(&fixture), last_message);
    let expected = (
        (2, vec![false, true]),
        Some("<stop_hook><![CDATA[Run the tests]]></stop_hook>".to_string()),
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_stop_hook_that_always_blocks_is_ignored_after_the_limit() {
    let mut fixture = stop_hook_fixture(9, 20);

    fixture.run("Fix it").await.unwrap();

    let warnings = fixture
        .output
        .chat_responses
        .iter()
        .flatten()
        .filter(|response| {
            matches!(response, ChatResponse::TaskMessage { content: ChatResponseContent::ToolInput(title) }
                if title.title == "Stop hook ignored after 8 continuations")
        })
        .count();
    let actual = (requests_and_stop_hooks(&fixture).0, warnings);
    let expected = (9, 1);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_stop_hook_does_not_run_at_the_request_limit() {
    let mut fixture = stop_hook_fixture(1, 1);
    fixture.agent = fixture.agent.max_requests_per_turn(1usize);

    fixture.run("Fix it").await.unwrap();

    let actual = requests_and_stop_hooks(&fixture);
    let expected = (1, vec![]);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_stop_hook_does_not_run_for_a_subagent() {
    let mut fixture = stop_hook_fixture(1, 1).subagent_level(1);

    fixture.run("Fix it").await.unwrap();

    let actual = requests_and_stop_hooks(&fixture);
    let expected = (1, vec![]);
    assert_eq!(actual, expected);
}

/// Creates a turn with one tool call and enough complete answers after it.
fn message_fixture(moment: MessageMoment) -> TestContext {
    let call = ToolCallFull::new("fs_read").arguments(json!({"path": "test.txt"}));
    let result = ToolResult::new("fs_read").output(Ok(ToolOutput::text("file content")));
    let answer =
        ChatCompletionMessage::assistant(Content::full("Done")).finish_reason(FinishReason::Stop);
    TestContext::default()
        .mock_tool_call_responses(vec![(call.clone(), result)])
        .mock_assistant_responses(vec![
            ChatCompletionMessage::assistant("Reading").tool_calls(vec![call.into()]),
            answer.clone(),
            answer,
        ])
        .mock_messages(vec![(moment, "Use tabs")])
}

/// What became of a message that the user sent during the turn
#[derive(Debug, PartialEq)]
struct Delivery {
    /// Number of the first request with the message
    request: Option<usize>,
    /// Number of all requests
    requests: usize,
    stop_hooks: usize,
    titles: Vec<String>,
    undelivered: Vec<String>,
}

fn delivery(ctx: &TestContext) -> Delivery {
    let is_delivered = |request: &Context| {
        request.messages.iter().any(|message| {
            message.has_role(Role::User)
                && message
                    .content()
                    .is_some_and(|content| content.contains("Use tabs"))
        })
    };
    let (requests, stop_hooks) = requests_and_stop_hooks(ctx);
    let titles = ctx
        .output
        .chat_responses
        .iter()
        .flatten()
        .filter_map(|response| match response {
            ChatResponse::TaskMessage { content: ChatResponseContent::ToolInput(title) } => {
                Some(title.title.clone())
            }
            _ => None,
        })
        .collect();
    Delivery {
        request: ctx
            .output
            .requests
            .iter()
            .position(is_delivered)
            .map(|index| index + 1),
        requests,
        stop_hooks: stop_hooks.len(),
        titles,
        undelivered: ctx.output.undelivered_messages.clone(),
    }
}

#[tokio::test]
async fn test_message_during_a_tool_call_is_in_the_next_request() {
    let mut fixture = message_fixture(MessageMoment::ToolCall);

    fixture.run("Fix it").await.unwrap();

    let actual = delivery(&fixture);
    let expected = Delivery {
        request: Some(2),
        requests: 2,
        stop_hooks: 1,
        titles: vec!["Delivered".to_string()],
        undelivered: vec![],
    };
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_message_during_the_stop_hooks_continues_the_turn() {
    let mut fixture = message_fixture(MessageMoment::StopHook);

    fixture.run("Fix it").await.unwrap();

    let actual = delivery(&fixture);
    let expected = Delivery {
        request: Some(3),
        requests: 3,
        stop_hooks: 2,
        titles: vec!["Delivered".to_string()],
        undelivered: vec![],
    };
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_blocked_message_is_shown_and_does_not_continue_the_turn() {
    let mut fixture = message_fixture(MessageMoment::StopHook)
        .mock_prompt_hooks(vec![CommandHookOutcome::default().block("No tabs")]);

    fixture.run("Fix it").await.unwrap();

    let actual = delivery(&fixture);
    let expected = Delivery {
        request: None,
        requests: 2,
        stop_hooks: 1,
        titles: vec!["Message blocked by hook".to_string()],
        undelivered: vec![],
    };
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_message_at_the_request_limit_is_not_delivered() {
    let mut fixture = message_fixture(MessageMoment::ToolCall);
    fixture.agent = fixture.agent.max_requests_per_turn(1usize);

    fixture.run("Fix it").await.unwrap();

    let actual = delivery(&fixture);
    let expected = Delivery {
        request: None,
        requests: 1,
        stop_hooks: 0,
        titles: vec![],
        undelivered: vec!["Use tabs".to_string()],
    };
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_messages_follow_the_tool_result_in_order_with_hook_text_and_files() {
    let file = Attachment {
        path: "notes.txt".to_string(),
        content: AttachmentContent::FileContent {
            content: "1:my notes".to_string(),
            info: FileInfo::new(1, 1, 1, "hash".to_string()),
        },
    };
    let mut fixture = message_fixture(MessageMoment::ToolCall)
        .mock_messages(vec![
            (MessageMoment::ToolCall, "Use tabs"),
            (MessageMoment::ToolCall, "Skip the docs"),
        ])
        .mock_prompt_hooks(vec![CommandHookOutcome::default().context("Branch: main")])
        .attachments(vec![file]);

    fixture.run("Fix it").await.unwrap();

    let texts = [
        "Fix it",
        "file content",
        "Use tabs",
        "Branch: main",
        "Skip the docs",
        "my notes",
    ];
    let request = fixture.output.requests.get(1).unwrap();
    let actual: Vec<_> = request
        .messages
        .iter()
        .skip_while(|message| !message.has_role(Role::User))
        .filter_map(|message| match &**message {
            ContextMessage::Tool(result) => result.output.as_str().map(ToString::to_string),
            message => message.content().map(ToString::to_string),
        })
        .filter_map(|content| texts.iter().find(|text| content.contains(**text)))
        .collect();
    let expected = vec![
        &"Fix it",
        &"my notes",
        &"file content",
        &"Use tabs",
        &"Branch: main",
        &"my notes",
        &"Skip the docs",
        &"my notes",
    ];
    assert_eq!(actual, expected);
}

/// Texts of the reasoning in the last request
fn sent_reasoning(ctx: &TestContext) -> Vec<String> {
    ctx.output
        .requests
        .last()
        .unwrap()
        .messages
        .iter()
        .filter_map(|message| match &**message {
            ContextMessage::Text(text) => text.reasoning_details.clone(),
            _ => None,
        })
        .flatten()
        .filter_map(|reasoning| reasoning.text)
        .collect()
}

#[tokio::test]
async fn test_changed_agent_leaves_out_the_earlier_reasoning() {
    let done = || {
        ChatCompletionMessage::assistant(Content::full("Done")).finish_reason(FinishReason::Stop)
    };
    let fixture = [
        ("claude-opus-5-6", "You are Forge"),
        ("claude-opus-5-6", "You are Sage"),
        ("claude-opus-4-6", "You are Sage"),
    ];

    let mut actual = Vec::new();
    for (model, prompt) in fixture {
        let mut first = TestContext::default()
            .model(ModelId::new(model))
            .mock_assistant_responses(vec![done()]);
        first.agent = first
            .agent
            .reasoning(ReasoningConfig::default().enabled(true));
        first.run("Question").await.unwrap();
        let mut context = first
            .output
            .conversation_history
            .last()
            .and_then(|conversation| conversation.context.clone())
            .unwrap();
        for message in &mut context.messages {
            if let ContextMessage::Text(text) = &mut **message
                && text.role == Role::Assistant
            {
                text.reasoning_details = Some(vec![ReasoningFull {
                    text: Some("Thought".to_string()),
                    signature: Some("signature".to_string()),
                    ..Default::default()
                }]);
            }
        }

        let mut second = TestContext::default()
            .model(ModelId::new(model))
            .initial_context(context)
            .mock_assistant_responses(vec![done()]);
        second.agent = second
            .agent
            .reasoning(ReasoningConfig::default().enabled(true))
            .system_prompt(Template::new(prompt));
        second.run("Next question").await.unwrap();
        actual.push(sent_reasoning(&second));
    }

    let expected = vec![
        vec!["Thought".to_string()],
        vec![],
        vec!["Thought".to_string()],
    ];
    assert_eq!(actual, expected);
}

/// Runs a turn with these answers and returns the number of requests and the
/// error of the turn.
async fn run_cut_off_turn(answers: Vec<ChatCompletionMessage>) -> (usize, Option<String>) {
    let mut ctx = TestContext::default().mock_assistant_responses(answers);
    let error = ctx.run("Hi").await.err().map(|error| error.to_string());
    (ctx.output.requests.len(), error)
}

fn fixture_cut_off(text: &str) -> ChatCompletionMessage {
    ChatCompletionMessage::assistant(Content::full(text)).finish_reason(FinishReason::Length)
}

#[tokio::test]
async fn test_empty_cut_off_answer_ends_the_turn() {
    let fixture = vec![fixture_cut_off("")];
    let actual = run_cut_off_turn(fixture).await;
    let expected = (
        1,
        Some(forge_domain::Error::TokenLimitWithoutAnswer.to_string()),
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_second_cut_off_answer_with_only_reasoning_ends_the_turn() {
    let fixture = vec![
        fixture_cut_off("").reasoning(Content::full("Thinking")),
        fixture_cut_off("").reasoning(Content::full("Thinking")),
    ];
    let actual = run_cut_off_turn(fixture).await;
    let expected = (
        2,
        Some(forge_domain::Error::TokenLimitWithoutAnswer.to_string()),
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_cut_off_answers_continue() {
    let fixture = vec![
        fixture_cut_off("").reasoning(Content::full("Thinking")),
        fixture_cut_off("First part"),
        fixture_cut_off("").reasoning(Content::full("Thinking")),
        ChatCompletionMessage::assistant(Content::full("Done")).finish_reason(FinishReason::Stop),
    ];
    let actual = run_cut_off_turn(fixture).await;
    let expected = (4, None);
    assert_eq!(actual, expected);
}
