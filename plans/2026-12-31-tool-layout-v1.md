# Clear layout for tool calls, agents and reasoning

## Objective

Implement issue #423 as the experiment `tool_layout`, off by default. Every tool, MCP and agent call gets the same one-line header with its details below behind `│`, subagent calls are indented, failures are visible and reasoning has its own header. Only the display changes: the model gets the same text, and nothing changes while the setting is off.

## Out of Scope

- Syntax highlighting of commands, MCP results as JSON or Markdown, clickable paths (#389)
- Rows of the agent view (#236)
- Output of `:` commands and of commands that the user runs

## Status

- **Done:** plan, reviewed in nine rounds; tasks 1 to 10, tried with scripted answers of a model; after the first trial by the user also the live view of the agent view, which first kept its old look; after the second trial reasoning is shown whole; after the third trial an empty line stands above each header; the task of an agent started by a subagent stands below its header in the agent view too; `Search` shows its first hits and that it runs; messages of the user during a turn have their own look; subagents have numbers and the agent view no longer hides their level on the main screen; headers have no time, also in the agent view, and the end of the turn and of each subagent shows its duration, start and end; commands from 5 seconds show how long they took; the input of a call is cyan
- **Next:** sixth trial by the user with a real model, then the pull request and the removal of this plan
- **Open questions:** none

## Implementation Plan

- [x] 1. Add the experiment `ToolLayout` with the setting `tool_layout` in `crates/forge_domain/src/experiment.rs`, `crates/forge_config/src/config.rs:347`, `crates/forge_config/.wissetty.toml:34` and `wissetty.schema.json`. Test: extend `crates/forge_config/src/reader.rs:563`.
- [x] 2. Give `TitleFormat` in `crates/forge_domain/src/chat_response.rs:230` an optional header for the new layout: kind (read, change, remove, run, agent, MCP), name and parameters. Give `Category` the value `Blocked`. The old display ignores the header and shows `Blocked` like `Error`. Set the header in `crates/forge_app/src/fmt/fmt_input.rs` (`Search` has its pattern, filter and path as parameters), for `Create` of a plan in `fmt_output.rs:35` and for MCP, with the tool as name, in `tool_registry.rs:354`. MCP arguments are still shown only in restricted mode. Tests: headers in `fmt_input.rs`; the old display in `crates/forge_main/src/title_display.rs`.
- [x] 3. Replace the plain thread id of a chat request, the orchestrator and the tool context by a thread with id, depth and whether the commands of its subagents run detached. The main agent is never detached. `on_chat` asks for detached subagents only when the agent view really starts, otherwise the new layout asks for attached ones. `detached_thread` in `crates/forge_domain/src/tools/call/context.rs:74` follows this. In `crates/forge_app/src/agent_executor.rs` an attached subagent forwards the events that are forwarded without a thread and also `ToolOutput`, wrapped with its thread, and reports its end. Tests: next to the thread tests at `crates/forge_app/src/agent_executor.rs:659`, for selection, nested depth, and commands that are not detached.
- [x] 4. Replace the flag `silent` of `CommandInfra::execute_command` and `ShellService::execute` by an enum: silent, plain, or behind `│` at a depth. `crates/forge_app/src/tool_executor.rs:382` chooses the last one while the setting is on. In `crates/forge_infra/src/executor.rs:219` a writer puts the plain, uncoloured prefix before the first character of a line, also after a carriage return. On a terminal, text after a carriage return is cut to the width, so that a progress bar stays on one row. Both output streams share its state when both are terminals, otherwise each has its own. An unfinished last line is closed. The captured output stays unchanged. Tests: split lines, `\r`, a bar of full width, `\r\n`, both streams, only stderr without a last newline, equal captured output.
- [x] 5. While the setting is on, send more events for the display. `tool_executor.rs:399`: an error title for an exit code other than 0, or for a command that a signal ended. `crates/forge_app/src/command_hooks.rs:112`: a blocked call as its title with `Blocked` and the reason as output. `tool_registry.rs`: an error title with the tool or agent and the first line of the error for each failed call, task and fork (also a result with `is_error`, before several tasks are combined), `orch.rs:74` sends the same for calls that it refuses together with `worktree`; an attached shell call is announced again after its title, as a question is, so that it waits until the title is shown. This second announcement is marked, and `is_tool_event` in `agent_executor.rs:172` ignores it, so that the collected answer stays the same. Tests: events with the setting on and off; the result for the model is equal.
- [x] 6. Add `crates/forge_main/src/tool_layout.rs`, which turns titles and output into text for a given width and remembers the last header, its thread and the running subagents. It draws the header, moves the rest of a long or multi-line parameter below it, limits an agent prompt to three lines and `… +N lines` unless `--verbose` is set, indents by depth, names the agent in each header while more than one subagent runs, repeats the name of the agent above output when the last header belongs to another thread, and shows a failure as described in Decisions. Prompts, titles and output go through the cleaner of `agent_threads.rs:161`, which keeps colours. Tests: one for each case of the issue, one without colours, one with control sequences.
- [x] 7. Use it in `crates/forge_main/src/ui.rs`: route the events of attached subagents through `handle_chat_response` instead of the panel, and defer them in `write_message` and `show_deferred` like those of the main agent. Acknowledge a `ToolCallStart` inside them when it is shown, not when it is deferred. Draw the header of an agent from `Started` with its original task, also with the agent view. Keep the old path untouched while the setting is off. Tests: `crates/forge_main/tests/tool_layout.rs` for routing and acknowledgement, with the real binary.
- [x] 8. Give `StreamingWriter` in `crates/forge_main/src/stream_renderer.rs:171` a layout for reasoning: header `✻ Thinking`, indent of two spaces, narrower renderer, all lines. Tests: short and long reasoning, paragraphs, and unchanged output while off.
- [x] 9. Document it: `docs/experimental/tool-layout.md`, a row and the example list in `docs/experimental/README.md`, `docs/configuration.md:90`, and a record in `docs/decisions/`.
- [x] 10. Try it with `scripts/dev.sh --data` and a temporary directory: a failing command, one that reads an answer, a progress bar of full width, parallel subagents that run commands, all with and without the agent view, `NO_COLOR` and the setting. Then run all quality checks.

## Verification Criteria

- The acceptance criteria of issue #423.

## Decisions

- **Reasoning is shown whole.** It was first shortened to three lines, but the user needs it to find mistakes of the model. This differs from the issue.
- **The header is not changed afterwards.** It is printed before the call runs, because the output of a command follows live. A failure is therefore a red line `✗` directly below the output of the call, with the exit code or the first line of the error. If another header was printed in between, or the call failed before it had one, the failure gets its own header with `✗` and the name. This differs from the sketch in the issue.
- **An error title sent during a call counts as its failure,** so that no error is shown twice. The registry sends it, because `ToolCallEnd` is missing for agents and for other spellings of MCP names.
- **Subagents use the existing threads,** which already carry start, end, name and nesting. Their commands stay attached without the agent view, because they could not ask for input otherwise.
- **`Search` shows a summary and six hits** without syntax highlighting, because the highlighter asks the terminal for its colours and the key listener could catch the answer. The status line says `Searching` from the start of the call, not from its title, because a question about permission can follow the title and must not be covered.
- **A message of the user is inverse, not coloured,** because each colour already means a kind of call, and a background colour does not fit every theme.
- **Subagents have numbers like `#2.1`.** Parallel subagents start mixed, and printed lines cannot be moved below their parent, so an indent alone would show a wrong parent. The main screen and the panel count on their own from the same events.
- **Headers have no time.** Codex, Claude Code, OpenCode and Pi show none for each call either. The end of the turn shows it once. This line is not stored, so `conversation info`, which is also the preview of `:conversations`, shows the stored times. The agent view follows the same rule, and each subagent ends there with its own line.
- **Only commands from 5 seconds show their time,** below the output, because the header is not changed afterwards and a time for each short command would be noise. It counts from the signal that also starts the time limit (#412), so the wait for other commands is left out.
- **Input is cyan for every kind of call, and everything below a header has `│`.** Input without `│` was tried and rejected by the user, because it looked inconsistent next to the hits of `Search`. The colour of the kind was rejected too: blue is hard to read on many dark themes, and white for MCP looks like output.
- **The prefix has no colour,** because resetting it would end a colour of the command.

## Potential Risks and Mitigations

1. **Known limits**
   Mitigation: described on the page of the experiment. A line that the terminal wraps has no `│` on its next rows, a program that moves the cursor can overwrite it, the first frame of a progress bar as wide as the terminal can leave one extra row, and output of commands from parallel subagents can stand below the header of another one, as today.
