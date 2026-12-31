# Clear layout for tool calls, agents and reasoning

## Objective

Implement issue #423 as the experiment `tool_layout`, off by default. In the terminal every tool call, MCP call and agent call gets the same one-line header (coloured sign, bold name, short parameters, time). Everything that belongs to it stands below behind `│`. Calls of a subagent are indented below it, failed and blocked calls are visible, and reasoning has a header and is shortened. Only the display changes: the model gets the same text, and nothing changes while the setting is off.

## Out of Scope

- Syntax highlighting of commands, MCP results as JSON or Markdown, clickable paths (#389)
- Rows and live view of the agent view (#236); its line about a started subagent on the main screen does get the new header
- Output of `:` commands and of commands that the user runs

## Status

- **Done:** research, plan
- **Next:** review of the plan, then task 1
- **Open questions:** none

## Implementation Plan

- [ ] 1. Add the experiment `ToolLayout` with the setting `tool_layout` in `crates/forge_domain/src/experiment.rs`, `crates/forge_config/src/config.rs:347`, `crates/forge_config/.wissetty.toml:34` and `wissetty.schema.json`. Test: extend the test of the experiments in `crates/forge_config/src/reader.rs:563`.
- [ ] 2. Give `TitleFormat` in `crates/forge_domain/src/chat_response.rs:230` an optional kind (read, change, remove, run, agent, MCP) and `Category` the value `Blocked`, which the old display shows like `Error`. Set the kind in `crates/forge_app/src/fmt/fmt_input.rs`, for MCP in `crates/forge_app/src/tool_registry.rs:354` and for agents in `crates/forge_app/src/agent_executor.rs:86` and `crates/forge_main/src/agent_threads.rs:190`. Tests: kinds in the tests of `fmt_input.rs`; the old display in `crates/forge_main/src/title_display.rs` ignores the kind.
- [ ] 3. Replace the plain thread id of a chat request, the orchestrator and the tool context by a thread with id, depth and whether its commands run detached. The agent view asks for a detached thread as today; the new layout without the agent view asks for an attached one. `detached_thread` in `crates/forge_domain/src/tools/call/context.rs:74` returns only detached ones. In `crates/forge_app/src/agent_executor.rs` an attached subagent forwards the same selection of events as without a thread, wrapped with its thread, and also reports its end for the status line. Tests: next to the thread tests at `crates/forge_app/src/agent_executor.rs:659`, for selection, depth of a nested subagent, and a command that is not detached.
- [ ] 4. Replace the flag `silent` of `CommandInfra::execute_command` and `ShellService::execute` by an enum: silent, plain, or behind `│` at a depth. `crates/forge_app/src/tool_executor.rs:382` chooses the last one while the setting is on. In `crates/forge_infra/src/executor.rs:219` a writer puts the plain, uncoloured prefix before the first character of a line, also after a carriage return, with one state for both output streams. The captured output stays unchanged. Tests: lines split over several writes, `\r`, `\r\n`, both streams, missing last newline, and equal captured output with and without prefix.
- [ ] 5. While the setting is on, report the end of a command with an exit code other than 0 as an error title from `crates/forge_app/src/tool_executor.rs:399`, and a call blocked by a hook in `crates/forge_app/src/command_hooks.rs:112` as the title of the call with the category `Blocked` and the reason as its output. Tests: messages with the setting on and off in both files; the result for the model is equal.
- [ ] 6. Add `crates/forge_main/src/tool_layout.rs`, which turns titles, output and results into text for a given width and remembers the last header and the running subagents. It draws the header, moves the rest of a long or multi-line parameter below it, limits an agent prompt to three lines and `… +N lines` unless `--verbose` is set, indents by depth, names the agent in each header while several subagents run at the same depth, and shows a failure as described in Decisions. Tests: one snapshot-like test for each case of the issue, one of them without colours.
- [ ] 7. Use it in `crates/forge_main/src/ui.rs`: request the thread in `on_chat`, route attached subagent events through `handle_chat_response` instead of the panel, also in `write_message` and `show_deferred`, and acknowledge every `ToolCallStart` inside them. Keep the old path untouched while the setting is off. Tests: `crates/forge_main/tests/tool_layout.rs` in the way of `crates/forge_main/tests/agent_view.rs`, with a shell call that fails, a subagent that runs a command, a command that reads an answer from the terminal, and the same scripted turn with the setting off.
- [ ] 8. Give `StreamingWriter` in `crates/forge_main/src/stream_renderer.rs:140` a layout for reasoning: header `✻ Thinking`, indent of two spaces with a renderer that is narrower by the same amount, the first three lines and `… +N lines`, everything with `--verbose`. Tests: short, long and verbose reasoning, reasoning followed by an answer, and unchanged output while off.
- [ ] 9. Document it: `docs/experimental/tool-layout.md`, a row and the example list in `docs/experimental/README.md`, `docs/configuration.md:90`, and a record in `docs/decisions/` with the decisions below. Remove this plan before the merge.
- [ ] 10. Try it with `scripts/dev.sh --data` and a temporary directory, then run all quality checks.

## Verification Criteria

- With the setting off, the output of a scripted turn is the same as before.
- With it on, each case of the issue looks as described, also with `NO_COLOR`.
- A command that asks for input still gets the answer, and a progress bar with `\r` stays on one line.
- The text that the model gets is equal with the setting on and off.
- `:experiments` lists the experiment.

## Decisions

- **The header is not changed afterwards.** It is printed before the call runs, because the output of a command follows live. A failure is therefore a red line `✗` directly below the output of the call, with the exit code or the first line of the error. If another header was printed in between, or the call failed before it had one, the failure gets its own header with `✗` and the name. This differs from the sketch in the issue, where `✗` replaces the sign.
- **An error title sent during a call counts as its failure,** so that the same error is not shown twice, for example after `Permission Denied`.
- **Subagents use the existing threads** instead of a new kind of event. They already carry start, end, name and nesting.
- **The prefix has no colour,** because resetting it would end a colour that the command has set for several lines.

## Potential Risks and Mitigations

1. **[A `ToolCallStart` inside a subagent event is not acknowledged and the turn hangs]**
   Mitigation: attached events take the same path as today after unwrapping; the end-to-end test runs a command in a subagent.
2. **[Commands of subagents lose the terminal]**
   Mitigation: only a detached thread runs them without it; task 3 tests this.
3. **[Known limits]**
   Mitigation: described on the page of the experiment. A line that the terminal wraps has no `│` on its next rows, a program that moves the cursor can overwrite it, and output of commands from parallel subagents can stand below the header of another one, as today.

## Alternative Approaches

1. Print the header only when the call has ended: `✗` could replace the sign, but a running command would have no header and its output could not be shown live.
2. Move the cursor back to change the sign: breaks when the output has scrolled, or is written to a file.
3. Run commands of subagents detached, as the agent view does: they could no longer ask for input.
