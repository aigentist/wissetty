# Keep the status line away while a parallel command runs

## Objective

When subagents run shell commands at the same time, the status line must stay away until the last of these commands has ended, so that their output starts on a clean line ([#425](https://github.com/aigentist/wissetty/issues/425)).

Cause: in `crates/forge_main/src/ui.rs`, `handle_chat_response` stops the spinner for a `ToolCallStart` with `needs_terminal`, but every `ToolCallEnd` starts it again. Commands of subagents wait for each other in `ForgeCommandExecutorService` (`ready`). The next one starts when the previous one ends, also before the UI gets the `ToolCallEnd` of the previous one. By the code, the end of any other tool, a search and a retry of another subagent start the spinner too.

## Out of Scope

- Titles of other subagents that are printed in the middle of the output of a command.
- Questions about a permission, and the experiment with the agent view, where commands of subagents do not use the terminal.
- The model already gets the correct output.

## Status

- Done: tasks 1-4
- Next: task 5. All checks pass except `test_release_notes_link_to_pull_requests`, which needs the number of the pull request in the release notes
- Open questions: none

## Implementation Plan

- [x] 1. Add a test to `crates/forge_main/tests/message_while_working.rs`, beside `test_command_of_a_subagent_keeps_the_terminal`, and see it fail without the fix. Two subagents run a command that waits for a file, and both are announced before the first may end. While the second command still runs, the screen has no status line after the end of the first command, and none after its subagent has read a file. Then the second command ends: its output is a line of its own and the status line returns. The turn ends normally.
- [x] 2. In the `UI` of `crates/forge_main/src/ui.rs`, count the announced calls that use the terminal.
  - `ToolCallStart` with `needs_terminal` and without `has_title` adds one. The second announcement with `has_title` belongs to the same call.
  - `ToolCallEnd` of a tool for which `ToolCatalog::requires_stdout` is true takes one away, never below zero.
  - `stream_chat` sets it to zero when a turn starts.
- [x] 3. Start the spinner for `ToolCallEnd`, a search and a retry only when the count is zero (depends on 2). Test: task 1 covers the end of a command and of another tool.
- [x] 4. In `docs/releases/v1.4.0.md`, remove the known limit about #425 and add the fix under "In the terminal". In the limits of `docs/experimental/tool-layout.md`, remove the rests of the status line and keep the output below the header of another subagent.
- [ ] 5. Run all checks with the script of `run-quality-check`. Before the merge, remove this plan.

## Verification Criteria

- The new test fails without tasks 2 and 3 and passes with them, several times in a row.
- The existing terminal tests and all other checks pass.

## Decisions

- The UI counts events instead of asking `TerminalUser::is_active()`: a command enters there only after hooks, the permission check and the wait for the previous command, so a gap would remain in which the spinner starts.
- A number is enough. Call IDs can be missing or equal in two subagents, and only attached subagents run calls at the same time in the UI, because events of detached ones go to the agent panel. For attached ones `needs_terminal` and `requires_stdout` are the same.

## Potential Risks and Mitigations

1. **A hook fails, so a subagent ends without the `ToolCallEnd` of its command**
   Mitigation: none, a known limit. The status line is missing until the end of the turn. A time limit and a denied permission do send `ToolCallEnd`.
