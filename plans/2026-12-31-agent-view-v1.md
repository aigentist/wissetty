# Rows and a live view for subagents

## Objective

Issue #236. Today everything that a task or a fork does is printed between the lines of the main agent. With the experiment `agent_view`:

- the user sees that a task or a fork starts, and a row for each one with its name and statistics below the status row;
- the user selects a row with keys, opens a live view of that thread, and moves from there to any other thread and back to main;
- the main screen shows everything that main does, but no longer the details of subagents.

## Out of Scope

- Messages to a subagent, stopping a single one, and the view after the turn has ended.
- A queued command of a parallel subagent uses up its time limit while it waits. That is a separate bug, only without the setting.
- Hooks and MCP login messages print as today.

## Status

- Done: tasks 1 to 8
- Next: trial by the user, then task 9, which needs a Windows computer or the CI, because the code cannot be compiled on the development computer
- Open questions: none

## Implementation Plan

First pull request, branch `feat/236-agent-core`. Nothing sets a thread id yet except tests.

- [x] 1. Agree on the design. Reviewed in five rounds, no blocking finding left.
- [x] 2. Shared types, so that the other tasks can run in parallel: `ThreadId` and the event `Subagent` in `crates/forge_domain/src/chat_response.rs`, the thread in `ChatRequest` and `ToolCallContext`, the method `execute_command_detached` in `crates/forge_app/src/infra.rs`, the sender of `ShellService::execute`, all implementations and test doubles, and the type `Key`.
- [x] 3. Commands without a terminal in `crates/forge_infra/src/executor.rs`: own session, no input, output sent in pieces, the group ends when the call is dropped, a background process survives the normal end. A process-wide list of the groups with `stop_detached_commands`, and a signal task with a clean-up callback. Tests run real commands and real signals.
- [x] 4. Events in `crates/forge_app`: `AgentExecutor` creates a thread for each run if the caller has one and wraps all events, `ToolExecutor` forwards command output before the end of the call. Tests compare the events with and without a thread, also for nested subagents and forks.

Second pull request, branch `feat/236-agent-view`, based on the first.

- [x] 5. State and drawing: `agent_threads.rs` and `agent_view.rs` in `crates/forge_main/src`, rows below the status row in `crates/forge_spinner`. Unit and snapshot tests.
- [x] 6. Keys in `crates/forge_main/src/key_listener.rs`: arrows, enter, escape and page keys besides message characters. Pty tests.
- [x] 7. Connect everything in `crates/forge_main/src/ui.rs` and `main.rs`, with the setting and the experiment `agent_view`. Pty tests in `crates/forge_main/tests`: rows, view, a question while the view is open, Ctrl+C, closing the terminal. Depends on tasks 3 to 6.
- [x] 8. User documentation, page of the experiment and decision records. Depends on task 7.

Third pull request.

- [ ] 9. Windows and PowerShell keys through `crossterm`. Until then the setting has no effect there.

## Verification Criteria

- Without the setting the events and the output are the same as before; the existing tests pass unchanged.
- With the setting no tool call, title or command output of a subagent is on the main screen, only one line for each start.
- The open view shows prompt, reasoning, text, tool calls and command output while they arrive.
- A question about a permission closes the view and is visible on the normal screen.
- After Ctrl+C, SIGTERM and SIGHUP no command of a subagent is left, the terminal settings are restored and the exit status is that of today.
- `npm run dev &` in a subagent returns and keeps running.
- `python3 .wissetty/skills/run-quality-check/scripts/quality_check.py` reports no failure.

## Decisions

- Commands of subagents get no terminal, decided by the user. They then run in parallel and cannot print into the screen; password prompts in them fail. Commands of main keep the terminal, so decision 0018 is narrowed to main.
- A new id for each run instead of the conversation id, because parallel tasks can continue the same session.
- The id is also the switch: without it every code path is the one of today.
- One event that wraps the events of the subagent instead of more special events. The three old subagent events stay for the case without the setting.
- The view is drawn on the alternate screen inside the existing loop, without a TUI framework, because the main screen stays plain scrolling output.
- The signal task raises the same signal again after the clean-up, so the exit status does not change and nothing waits for the runtime.
- Of the output of one command the view keeps the first and the last 512 KiB. This limit does not shorten the output that the agent gets.
- The command that counts the files for the system prompt runs without the terminal. Otherwise each start of a subagent closes the open view.
- Rejected: giving typed text back to the terminal after navigation. A key cannot be read without taking it out, and TIOCSTI is turned off in current Linux kernels.

## Potential Risks and Mitigations

1. **A detached command survives Wissetty**
   Mitigation: spawn and registration happen under one lock, and every way to end the process calls the same clean-up. Known limit: SIGKILL.
2. **The screen or the terminal settings stay broken after an error**
   Mitigation: guards restore them on drop, and the panic hook and the signal task use the same clean-up.
   Known limit: after Ctrl+C with an open view the first part of a line that the main agent had begun before is lost. Without the setting Ctrl+C also loses a begun line.
3. **A question appears on the alternate screen**
   Mitigation: the view closes before the terminal right is released, checked at every tick.
4. **Forks lose their prompt cache**
   Mitigation: tool definitions and the request do not change.
5. **The third pull request takes longer**
   Mitigation: it can be shipped later; on Windows nothing changes until then.
