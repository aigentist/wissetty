# Keep the results of subagents when another one fails

## Objective

When one call starts several subagents and some fail, the main agent gets the answer of every task that succeeded and, for every task that failed, an error with the task and the cause. It can then repeat only the failed tasks. This holds for `task`, for forks and for agents called as a tool. Issue #415.

## Out of Scope

- Repeating a failed task automatically.
- The conversation ID of a failed subagent. This is a separate topic.
- The conversion of results for the providers. Since #417, Anthropic and Bedrock send all texts. OpenAI sends every value, and Gemini and the Responses API serialize the whole output.
- Errors of the whole call, such as a refused fork or invalid arguments. They stay as they are. An error in the setup of a single task, such as an unknown session, is the error of this task.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. In `crates/forge_domain/src/tools/result.rs`, add a constructor of `ToolOutput` for a failed task
  - It takes the task and the error and returns one text with `is_error` set: an element `task_failed` with the children `task` and `cause`, both as escaped text (`Element::text`), as `task_completed` does with its output. An attribute would break on quotes and CDATA on `]]>`.
  - The cause contains the error and its sources, as `ToolResult::output` writes them today. Move that code to a private function that both use. The text of `tool_call_error` does not change.
  - Test: the text for an error with a source and a task that contains `]]>`.
- [ ] 2. In `crates/forge_app/src/tool_registry.rs`, use one helper for the three places that collect with `anyhow::Result<Vec<_>>` (lines 238, 261 and 338)
  - It gets each task with its result, turns an error into the output of task 1 and combines all outputs in the order of the tasks.
  - `is_error` of the combined output is set only when there is a failure and no success.
  - Tests in `crates/forge_app/src/agent_executor.rs` with the scripted answers there: `good` and `bad` through `task`, a fork and the agent as a tool, each with the exact texts and `is_error`; and a call in which both tasks fail, with both errors.
- [ ] 3. Describe the behaviour for the model in `crates/forge_domain/src/tools/descriptions/task.md` and for users in the section `task` of `docs/tools.md`
  - One sentence each: the results of the other tasks are kept, and only the failed ones need to be repeated.
  - Check: the snapshots of the tool descriptions change only by this sentence.
- [ ] 4. Run all checks, remove this plan and open the pull request with `Closes #415`
  - The decisions below go into the description of the pull request. They are too small for a decision record.

## Verification Criteria

- For `{"agent_id": "helper", "tasks": ["good", "bad"]}` the result contains the answer for `good` and an error that names `bad` and `no connection`, and `is_error` is false. The same holds for a fork and for `helper` called as a tool.
- When both tasks fail, `is_error` is true and the result contains both tasks with their causes.
- The existing tests of `agent_executor.rs` pass without a change.
- `quality_check.py` reports no failure.

## Decisions

- A partly failed call is not an error. Otherwise it would count towards `max_tool_failure_per_turn`, the model would read "Tool call failed" next to good answers, and the `PostToolUse` hooks would not run although work was done.
- When all tasks fail, the call is an error and counts as before. The general advice to correct the tool call is left out, because the call itself was correct. The note with the remaining attempts is still added by `crates/forge_app/src/orch.rs`.

## Potential Risks and Mitigations

1. **An agent repeats a task that always fails, together with one that succeeds**
   Mitigation: known limit. Such calls reset the counter of failures, but `max_requests_per_turn` still ends the turn.
2. **The summary after a compaction shows a partly failed call as successful**
   Mitigation: known limit. The summary has one state for each call.

## Alternative Approaches

1. Set `is_error` as soon as one task fails: rejected, see the first decision.
2. A separate `is_error` for each value of a result: rejected, because the stored conversations and all providers would have to change.
