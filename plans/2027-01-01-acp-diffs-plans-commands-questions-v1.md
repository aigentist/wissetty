# Diffs, plans, commands and questions in ACP editors

## Objective

Issue #354: someone who uses Wissetty in the chat of an editor sees file edits as diffs, sees the task list of the agent, can start commands and can answer questions of the agent. File diffs come first.

## Out of Scope

- Unsaved editor buffers, and accepting or rejecting parts of a diff (the issue excludes both).
- Diffs in permission questions: the content after the edit is not known before the tool runs.
- Diffs of `remove`: version 1 of the protocol has no form for a deleted file. Files that a shell command changes are not known either.
- The task list of a subagent. The editor has one list for each chat.
- Commands that open a list or change the agent or the model. The choice of agent and model is issue #353.

## Status

- Done: analysis
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Report file edits and the task list as events. Add two variants to `ChatResponse` (`crates/forge_domain/src/chat_response.rs:122`): a changed file with absolute path, content before (none for a new file) and after, and the complete task list. `ToolExecutor::execute` (`crates/forge_app/src/tool_executor.rs:563`) sends them after success of `write`, `patch`, `multi_patch`, `plan`, `undo` (only if the file still exists) and `todo_write`, with `show`, so that a closed interface does not change the result of a tool that already ran.
  - `FsWriteOutput` (`crates/forge_app/src/services.rs:118`) gets the written content, because `crates/forge_services/src/tool_services/fs_write.rs:60` changes line endings.
  - The terminal ignores both events (`crates/forge_main/src/ui.rs`, `crates/forge_main/src/agent_threads.rs`), and `forwarded` in `crates/forge_app/src/agent_executor.rs:185` drops them for subagents that are not detached.
  - Tests: events of each tool in `tool_executor.rs`, no event after a failure, written content with CRLF in `fs_write.rs`.
- [ ] 2. Show edits as diffs (depends on 1). In `crates/forge_acp/src/updates.rs` an open call and an open subagent keep their diffs. The final update of a call has the diffs instead of the text output, that of a subagent has its diffs and then its answer. Tests: edit, new file and subagent in `updates.rs`.
- [ ] 3. Show the task list as plan (depends on 1). `updates.rs` converts the list of the main agent to a `Plan` update with medium priority; the list never holds cancelled tasks. Test in `updates.rs`.
- [ ] 4. Share the handling of custom commands. Move `custom_command` and `uses_parameters` from `crates/forge_main/src/model.rs:100` and `:385` to a constructor of `UserCommand` in `crates/forge_domain/src/event.rs`, with their tests. The terminal behaves as before.
- [ ] 5. Offer commands (depends on 4). After the response to a new session, `crates/forge_acp/src/server.rs` sends `available_commands_update` with `compact` and the custom commands. `Session::chat` (`crates/forge_acp/src/session.rs`) runs a prompt that starts with `/` and a known name; `compact` calls `compact_conversation` and answers with one line. An unknown name stays normal text, because a prompt can start with a path. `compact` wins over a custom command with this name. If the commands cannot be loaded, the session works without them and the error is logged. Tests: parsing in `session.rs`, list and run of a custom command and of `compact` in `crates/forge_main/tests/acp.rs`.
- [ ] 6. Send questions through the channel of the session. In `crates/forge_infra/src/interaction.rs` the channel carries an enum of permission question and question with text, rows and whether several are allowed; the answer is a list of texts. `Interaction::Client` also knows whether the client can answer. Only then `can_prompt` is true and `prompt_question`, `select_one` and `select_many` in `crates/forge_infra/src/forge_infra.rs:318` ask it. `select_one_with_details` stays without an answer, because only the trust questions use it. `crates/forge_services/src/tool_services/followup.rs` does not change. Tests in `forge_infra.rs`: answers, dropped question, client without support, trust question.
- [ ] 7. Ask in the editor (depends on 6). `server.rs` remembers from `initialize` whether the client supports forms and passes it to new sessions. `crates/forge_acp/src/turn.rs` handles both kinds in its one list of open questions, with the same withdrawal on cancel and when the tool has ended. `convert.rs` builds an `elicitation/create` form with one required field and reads the answer; decline, cancel, an error and an unknown value are no answer. Tests: form and answer in `convert.rs`, cancel during a question in `turn.rs`, and `ask_user` with and without support in `tests/acp.rs`.
- [ ] 8. Document it in `docs/experimental/acp.md` and `docs/experimental/questions.md`, record the decisions in `docs/decisions/`, and remove this plan before the merge.

## Verification Criteria

- With the real binary and a scripted model, a client receives a diff with the exact old and new content of a written and a patched file.
- `todo_write` produces a plan update each time, with the current status of every task.
- A new session announces `compact` and the custom commands of the project; `/name text` reaches the model as the prompt of the command.
- An answer in the form reaches the model. Without form support the result of `ask_user` says at once that nobody can answer. Cancel during a question ends the turn.
- The terminal shows the same as before: no snapshot changes.
- All checks of `quality_check.py` pass.

## Decisions

- Events carry contents, not a finished diff: the protocol wants both contents, and the editor draws the diff.
- An own answer opens a second form, as in the terminal. One form with two fields would need its own rules for contradictory input and a second path in `followup.rs`.
- The values in the form are the visible rows, because some clients may show the value and not its title.
- No pull request and no push before release 1.3.0 is published.

## Potential Risks and Mitigations

1. **Editors show diffs, plans, commands or forms differently or not at all**
   Mitigation: only stable parts of the protocol are used. The page says that the editors were not tried with them.
2. **Large files make large messages**
   Mitigation: known limit. The content is sent once for each edit and is not kept after the call.
3. **The trust questions for hooks and MCP servers reach the editor by accident**
   Mitigation: they use only `select_one_with_details`; a test keeps it without an answer.

## Alternative Approaches

1. Read the file in `forge_acp` before and after the tool: wrong when something else writes at the same time, and it needs the path rules a second time.
2. Write files through the client (`fs/write_text_file`): belongs to unsaved buffers, which the issue excludes.
