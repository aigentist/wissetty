# Resume subagents with every provider

## Objective

An agent can send a follow-up question to a subagent that already knows the topic, also to a nested one and after a compaction. Today the ID of the subagent reaches the model only with some providers (issue #443).

## Out of Scope

- Keeping the start of the request stable for the prompt cache: issue #444.
- The `:.` mode of the shell plugins: issue #445.
- Resuming forks. They stay finished.
- A subagent that was interrupted or failed does not give its ID.
- Two Wissetty processes that resume the same session at the same time are not detected.

## Status

- Done: all tasks, the decisions are in `docs/decisions/0041`
- Next: remove this plan and open the pull request
- Open questions: none

## Implementation Plan

- [x] 1. Add the ID to the text of the result in `crates/forge_app/src/agent_executor.rs` (`execute`), with functions in `crates/forge_domain/src/tools/result.rs` that write and read it. Forks do not get it. Tests: the result of a task and of a fork, and one test for each request format (Anthropic, Bedrock, OpenAI Chat, OpenAI Responses, Google).
- [x] 2. Report a `session_id` in a wrong format and a session that is still working as errors, in `crates/forge_app/src/tool_registry.rs`, `agent_executor.rs` and `error.rs`. Tests: a wrong ID, and two tasks with one session.
- [x] 3. Give `AgentInput` in `crates/forge_domain/src/tools/catalog.rs` an optional `session_id` with the same rules, for agents that are called directly as a tool. Test: a direct call continues a session.
- [x] 4. Recommend in `crates/forge_domain/src/tools/descriptions/task.md` to send follow-up questions to the subagent that knows the topic. Check: snapshots of the tool descriptions.
- [x] 5. Keep the pairs of agent and `session_id` in the summary of a compaction: `crates/forge_domain/src/compact/summary.rs`, the transformers `trim_context_summary.rs` and `limit_summary.rs`, and the template of the summary. Depends on task 1. Tests: a unit test for each of them and the snapshot of the summary.
- [x] 6. Test the whole way in `agent_executor.rs`: a second prompt resumes the child, which resumes the grandchild, also after a compaction.
- [x] 7. Describe the behaviour in `docs/tools.md`.

## Verification Criteria

- The request of each format contains the `session_id` of a finished subagent.
- A follow-up with this ID adds its messages to the conversation of the same subagent, and the number of stored conversations stays the same.
- A wrong `session_id` and a session that is still working give an error and start no agent.
- The summary after a compaction names every distinct session, and shortening removes them last.
- The quality check passes.

## Decisions

- The ID is a part of the text of the result, not of each provider format. So every provider gets the same, and stored results stay valid.
- Running sessions are kept in one set for the process, because every subagent gets its own registry. A guard removes the entry, also when the user cancels the turn.
- An empty `session_id` means that there is none, because some models fill optional fields with an empty text.

## Potential Risks and Mitigations

1. **Several tasks with one `session_id` worked until now, but overwrote the history of each other**
   Mitigation: the first one runs, and the others get an error that tells the model to wait for the result.
2. **Summaries stored by earlier versions have no session IDs**
   Mitigation: the new field is optional when a summary is read.

## Alternative Approaches

1. Add the ID in the conversion of each provider: five places instead of one, and a new provider could forget it.
2. Run several tasks of one session one after the other: hides a mistake of the model and makes the order unclear.
