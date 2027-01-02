# Report Gemini and Bedrock answers that were cut off or blocked

## Objective

Issue #503: the Gemini and Bedrock adapters turn every finish reason they do not know into `Stop`, so an answer that was cut off, blocked or broken looks complete. After this change a blocked answer without tool calls ends with the existing refusal error, a cut-off answer counts as `Length`, a broken answer is an error, and a reason that Wissetty does not know is logged as a warning. A full context window must not lead to many equal requests.

## Out of Scope

- Other adapters.
- Continuing a Gemini answer with `continuation_token`. The agent loop already continues after `Length` with the partial answer in the context.
- Gemini prompts that are blocked before an answer starts (`promptFeedback`). They have no finish reason and already end as an empty answer after retries.
- Models that refuse a request which ends with an assistant message. This already applies to `MAX_TOKENS` today and ends with a visible error.
- Known limit: Bedrock models other than Claude whose first `Length` answer has only reasoning without a signature. The adapter does not send this reasoning back, so the next request has a message without content and fails with a visible error. `MAX_TOKENS` leads to the same today, and nothing repeats.

## Status

- Done: tasks 1 to 4. Codex reviewed the plan in three rounds, no blocking finding is left
- Next: task 5, starting with the pull request
- Open questions: none

## Implementation Plan

- [x] 1. Map the Gemini reasons in `parse_finish_reason` (`crates/forge_app/src/dto/google/response.rs:379`). It returns a result, and its caller in the conversion of `Candidate` passes an error on.
  - `STOP`: `Stop`.
  - `MAX_TOKENS`, `CONTINUATION`: `Length`.
  - `SAFETY`, `RECITATION`, `LANGUAGE`, `BLOCKLIST`, `PROHIBITED_CONTENT`, `SPII`, `ESCALATION`, `MODEL_ARMOR`: `ContentFilter`.
  - `MALFORMED_FUNCTION_CALL`, `MALFORMED_RESPONSE`, `UNEXPECTED_TOOL_CALL`: the existing `Error::Retryable` with the reason in its text, because a new attempt can succeed.
  - `OTHER`, `TOO_MANY_TOOL_CALLS`, `MISSING_THOUGHT_SIGNATURE`, `PUP_LIMITED_DISABLED`: an error with the reason in its text, without a retry.
  - Everything else: `Stop` and a warning in the log with the reason.
  - Tests in the same file: one per group, and the retryable error is still recognised behind the added error context.
- [x] 2. Map the Bedrock reasons in the conversion of `MessageStop` (`crates/forge_repo/src/provider/bedrock.rs:434`).
  - `EndTurn`, `StopSequence`: `Stop`. `ToolUse`: `ToolCalls`.
  - `MaxTokens`, `ModelContextWindowExceeded`: `Length`.
  - `ContentFiltered`, `GuardrailIntervened`: `ContentFilter`.
  - `MalformedModelOutput`, `MalformedToolUse`: `Error::Retryable`. The conversion cannot fail, so the stream in `chat` (`crates/forge_repo/src/provider/bedrock.rs:282`) checks for these two before it converts the event.
  - Everything else: `Stop` and a warning in the log with the reason.
  - Tests in the same file: one per group.
- [x] 3. Guard the agent loop (`crates/forge_app/src/orch.rs`, directly after the answer arrives) against a `Length` answer without text and tool calls. It ends the turn with an error when the answer has no reasoning either, or when the answer before it was also one without text and tool calls. The answer that causes the error is not added to the context. Add a variant to `Error` in `crates/forge_domain/src/error.rs` whose text names `max_tokens` and `/compact`. Tests in `crates/forge_app/src/orch_spec/orch_spec.rs`: an empty answer ends the turn after one request; two answers with only reasoning end it after two; one with only reasoning followed by a normal one completes; cut-off answers with text continue as before.
- [x] 4. Docs: a point about the errors in "Provider and model failures" of `docs/troubleshooting.md`, a note in `docs/releases/v1.4.0.md`, and remove the limit about #503 from `docs/experimental/model-summary.md:64`.
- [ ] 5. Run the checks of the changed crates. Open the pull request, add its link to the release note, move the decisions below to a record in `docs/decisions/`, remove this plan and run all quality checks.

## Verification Criteria

- Every row of the table in the issue has a test with the new result.
- Answers in a row that end with `Length` and have neither text nor tool calls lead to at most two requests.
- All checks of `run-quality-check` pass.
- Real answers of the providers with these reasons are not tested, and the pull request says so.

## Decisions

- An unknown reason stays `Stop` with a warning. Without a finish reason the loop would send the request again, and an error would break every answer as soon as a provider adds a harmless reason.
- `ModelContextWindowExceeded` with partial text stays `Length` and continues, as the issue asks. The partial text and the input already fill the window, so the next request is either compacted first, refused by the provider with a visible error that is not retried, or answered without text, which the guard ends. It cannot repeat as an equal request, because the text is part of the next one.
- An answer with nothing in it ends the turn at once. In the context it would become a message without content, which Bedrock rejects.
- An answer with only reasoning may continue once, because this works today with providers that get the reasoning back. For Claude such an answer is dropped from the next request, so without a limit the same request could repeat up to `max_requests_per_turn` (100) times.
- Rejected: a separate finish reason for a full window. It needs its own handling in every place that reads finish reasons and ends no case that the points above leave open.

## Potential Risks and Mitigations

1. **A retry shows text again that was already streamed**
   Mitigation: none needed, every retry after a stream error already does this.
2. **Reasons with a wrong meaning, because real answers were not seen**
   Mitigation: the groups follow the API reference of Gemini and the names in the AWS SDK.
