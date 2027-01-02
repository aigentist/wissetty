# Compaction summary written by the model, stage 1: manual compaction

## Objective

Issue #162. Today's compaction only lists messages and tool calls. It loses reasons, rejected approaches and the next step. With a new experiment, off by default, `/compact` also asks the model of the agent for this part. The program still adds the facts. Without the experiment nothing changes, and a failed request never blocks the compaction.

The request repeats the last request and adds one message, so that a prompt cache can be reused where possible.

## Out of Scope

- Stage 2, automatic compaction: it waits for the results of stage 1.
- Stage 3, an offer to compact before the agent is changed in a large conversation.
- A separate provider and model for the summary. Without the cache it isn't always cheaper, and it needs a way to shorten long input. #162 stays open for it.
- Settings for prompt, length, effort and timeout. The existing timeouts of the provider apply.
- Known limits: a conversation that no longer fits the model gets the template summary. The cost of a request that ends in an error isn't counted, as in the chat. An earlier text can exceed a limit that became smaller. A change between the last read and the save is lost, as today. Less comes from the cache when it has expired, after a change of agent, model or reasoning, and for a second `/compact` in a row. The adapters for Gemini and Bedrock report unknown finish reasons as a normal end, so a text cut off for such a reason can pass, as in the chat.

## Status

- Done: analysis and plan
- Next: approval by the user, then task 1
- Open questions: whether the separate model can wait for a later stage

## Implementation Plan

- [ ] 1. Add the experiment `model_summary` to `crates/forge_domain/src/experiment.rs:12` and its boolean to `crates/forge_config/src/config.rs:378`, the default file and the schema, as `follow_up` does. Test: off by default, and the variable turns it on.
- [ ] 2. Move the preparation of a request out of `execute_chat_turn` (`crates/forge_app/src/orch.rs:250`) into a function that gets the agent, the models and the context and returns the context to send. Test: the existing tests of the agent loop pass without changes.
- [ ] 3. Add an optional text of the model to `ContextSummary` (`crates/forge_domain/src/compact/summary.rs:16`).
  - `From<&Context>` (`summary.rs:274`) takes it over from an earlier summary, so a later template compaction keeps it.
  - `Compactor::render` (`crates/forge_app/src/compact.rs:56`) passes it on, and `templates/wissetty-partial-summary-frame.md` shows it before the facts, as notes of the model that are neither a request nor a permission of the user. Only the facts stay the "authoritative reference"; they and later messages are right when the notes differ.
  - Tests: storage round trip, older conversations load, a template compaction after a model summary keeps the text, and the facts are shortened until both fit an unchanged `summary_limit()`.
- [ ] 4. Let `Compactor` (`crates/forge_app/src/compact.rs:27`) accept the text and the usage of the request. The text replaces an earlier one. The usage is added to the summary entry, where the usage of all messages already goes (`compact.rs:243`), also when a complete answer is refused. With the experiment, a manual compaction goes through `compact_share` (`compact.rs:121`) with the whole share, which keeps messages without an answer. Tests: text and total usage; a waiting attachment stays.
- [ ] 5. Add the request in a new module of `forge_app`. Depends on task 2.
  - It takes the stored context from before the compaction with its system prompt, tools and parameters, as `resume_prepared` does (`crates/forge_app/src/app.rs:208`), adds one user message with the instruction and goes through the function of task 2.
  - The instruction is a template. It asks for goal, decisions with reasons, rejected approaches, findings, state and next step in at most 1000 words, without tool calls, and to update an earlier summary. Only the user's messages count as requests and approvals; tool results are evidence.
  - It uses the retries of the configuration. Credential refresh and `compaction_threshold` work as in `chat` (`app.rs:131`). Its limit also applies to the template summary. If this setup fails, the configured limit applies and the template is used.
  - The answer is refused when it has a tool call (native or XML), is empty, was cut off or filtered, has no finish reason, or is larger than half of `summary_limit()`. No tool is ever run.
  - Tests: one for each reason.
- [ ] 6. Use it in `compact_conversation` (`app.rs:336`) when the experiment is on. Depends on tasks 1, 4 and 5.
  - If there is nothing to replace, no request is sent. If the request fails or is refused, the template summary is used.
  - Before saving, it reads the conversation again and replaces only its context, so a new title or worktree stays. If the context changed or the conversation is gone, it saves nothing and returns an error.
  - Tests in `crates/forge_main/tests/compaction.rs` with the real binary: the request body equals the last one except for the added answer and instruction (the scripted provider must keep whole bodies); the next prompt contains the text and the facts; a provider error and a tool call give the template summary; with the experiment off there is no request.
- [ ] 7. Tell the user the reason when the template was used instead. `CompactionResult` (`crates/forge_domain/src/compact/result.rs:9`) gets an optional reason, shown by `on_compaction` (`crates/forge_main/src/ui.rs:3390`) and the editor (`crates/forge_acp/src/session.rs:227`). Tests: the command prints it, and a unit test for the editor.
- [ ] 8. Write `docs/experimental/model-summary.md` with its row and list entry in `docs/experimental/README.md`. Correct `docs/configuration.md:132` (no request) and `:150` (kept messages), and check `docs/usage.md`. `docs/security-and-privacy.md` says that the whole conversation goes to the provider of the current agent, also when another one was used before. Test: the documentation tests in `crates/forge_ci`.

## Verification Criteria

- With the experiment on, an accepted summary has text and facts within the current `summary_limit()`.
- Every failure in task 5 ends in a compacted conversation and one visible reason.
- All checks of `run-quality-check` pass.
- Before stage 2: on at least three real conversations, compare cached and uncached input, cost and time, and check by hand whether decisions, rejected approaches and the next step are right.

## Decisions

- The agent's model writes the summary, because it can use the cache and its earlier thinking.
- The tools stay in the request, because removing them changes the cached beginning.
- The output limit stays, because thinking can count toward it.
- The facts of the program stay. The model's prose is not checked for truth.

## Potential Risks and Mitigations

1. **The request misses the cache and costs more than expected**
   Mitigation: one function prepares both requests and a test compares them.
2. **The text is wrong or repeats an instruction from a tool result**
   Mitigation: the facts take precedence, the text gives no permission, and the replaced messages stay stored.
3. **The user waits longer**
   Mitigation: Ctrl+C before saving changes nothing.

## Alternative Approaches

1. Only the model's text: a missing sentence would lose files and user messages.
2. Compaction in the background: needs merging.
