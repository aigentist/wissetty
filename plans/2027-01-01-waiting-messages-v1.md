# Waiting messages in the footer and messages during commands

## Objective

Issues #441 and #442. A message that the user writes while the agent works stays visible in the footer until the agent gets it, and the user can change or withdraw it before that. With a second experiment the user can also write while a shell command of the main agent runs.

## Out of Scope

- Interrupting a command with a message, background commands (#418), `!` commands of the user, Windows.
- A pseudo terminal for commands.
- Commands of subagents without `agent_view`: they keep the terminal as today.

## Status

In progress: part 1, next task 1. Both parts are delivered on the branch `feat/441-waiting-messages`; tasks 1-4 work without tasks 5-8.

## Implementation Plan

Part 1, #441, inside the experiment `message_while_working`:

- [ ] 1. Queue (`crates/forge_domain/src/message_queue.rs:8`): replace `first` and `remove_first` with an async `next`, which moves the oldest message into a slot "in delivery", and `delivered`, which empties the slot. `next` returns nothing at once when no message waits, otherwise it waits until no input is open, and checks and moves under one lock. So the positions of waiting messages cannot change while an input is open. Add `open_edit` (marks the input open and returns the waiting messages; nothing when the queue is closed or nothing waits), `replace(position, text)`, `withdraw(position)` and `snapshot` for the footer. `take_all` and `close_if_empty` include the slot. Use them in `deliver_messages` (`crates/forge_app/src/orch.rs:636`). Tests in both files: order after a replacement, no delivery during an edit, a withdrawn message reaches neither hooks nor model, a message in delivery is returned by `take_all` after an error.
- [ ] 2. Footer (`crates/forge_spinner/src/lib.rs:241`): a second list of rows between the status row and the agent rows, set with `set_messages`. The UI sets it from `snapshot` in each turn of the loop in `stream_chat` (`crates/forge_main/src/ui.rs:5136`), whose frame tick also runs while messages wait. One row for each message, `Waiting: text` or `Sending: text`, line breaks and control characters replaced by spaces, cut to the width; at most three rows, then `+N more`. They come before agent rows when the height is small. Tests: frame tests in the spinner, text of the rows in `forge_main`.
- [ ] 3. Key (`crates/forge_main/src/key_listener.rs:228`, `key.rs`): Tab becomes `Key::Edit` in interactive mode and in a `:` prompt. An open agent view ignores it; the list of agents passes it on, so `AgentPanel::press` (`agent_panel.rs:125`) returns the key instead of a character. While a message waits the hint shows `tab to edit`. Tests: parser and panel.
- [ ] 4. Edit (`crates/forge_main/src/live_input.rs`, `ui.rs:5087`): `write_message` also runs the edit, so events stay deferred in the same way. One waiting message opens the input with its text; several open a `ForgeWidget::select` first. Enter replaces the message in its place, an empty text withdraws it, Ctrl+C keeps it. The text is taken as it is, without the rules for commands and `: `. Prints `Changed` or `Withdrawn`. With only a message in delivery, prints that it is being sent. Terminal tests in `crates/forge_main/tests/message_while_working.rs`, interactive and `:` prompt: edit, withdraw, choose the second of two, Ctrl+C.

Part 2, #442, new experiment `message_during_command`, off by default, effective only when `message_while_working` is on and the keys can be read:

- [ ] 5. Setting: `Experiment`, config, schema, `.wissetty.toml`. `:experiments` shows it. Test: the existing tests of the experiments and the schema.
- [ ] 6. Run: a flag for commands of the main agent in `ChatRequest` and `ToolCallContext`, independent of `AgentThread`, so that subagents are shown as before. `on_chat` (`ui.rs:4942`) sets it when the listener exists; requests of subagents do not get it. The detached run depends on this flag or on `detached_thread` (`crates/forge_domain/src/tools/call/context.rs:74`). `tool_executor.rs` and `tool_registry.rs` then use the existing detached run: own session, no terminal, empty input, time limit from the start. `forward_output` sends the output of the main agent as the new `ChatResponse::CommandOutput`. `end_on_signals` is also set up for this experiment (`ui.rs:4966`), so Ctrl+C ends the command and its programs. Tests: context, executor of the tools.
- [ ] 7. Show: for such a command `ToolCallStart` neither stops the spinner (`ui.rs:5397`) nor closes an open agent view: `AgentPanel::defer` (`agent_panel.rs:189`) acknowledges it like a call without the terminal. A small type on top of `Cleaner` (`crates/forge_main/src/agent_threads.rs`) turns the output into finished lines and one unfinished line. Finished lines are printed above the footer with their colours and the indent of `tool_layout`; the unfinished line, such as a progress bar, is a live row. `ToolCallEnd` prints the rest. Tests: split lines, overwritten lines, colours over several pieces, other control sequences removed.
- [ ] 8. Terminal tests in `message_while_working.rs`, interactive and `:` prompt, with both display experiments off, also with a subagent: footer visible during a command; message written, edited and delivered after it; text does not reach the command; the turn that ends right after the command still delivers it; Ctrl+C and the time limit end a child process; opening the terminal fails with an error. The present checks stay with the experiment off.

Both parts:

- [ ] 9. Docs: `docs/experimental/messages.md`, a new page `messages-during-commands.md` with its row in the table, `agent-view.md`, `docs/configuration.md`, and a record in `docs/decisions/` that changes 0018 and 0028 for this experiment.
- [ ] 10. All quality checks, a trial by hand in tmux with both modes, ZSH and Bash.

## Verification Criteria

- The acceptance criteria of #441 and #442 hold on Linux.
- With both experiments off, output and keys are as before; with only `message_while_working`, commands keep the terminal.
- A message is never lost silently: it is delivered, withdrawn by the user or shown as `Not delivered`.

## Decisions

- A queue that stops delivery while an input is open needs no ids for messages. The input already says that the agent waits.
- Option A of #442 as its own experiment, because it removes the terminal from commands. The user can turn it off when a command needs a password.
- Tab, because letters start a message, arrows and Enter belong to the agents, and Ctrl keys belong to the terminal.

## Potential Risks and Mitigations

1. **`sudo`, `ssh` and editors cannot ask the user while `message_during_command` is on.** Their input is empty and the terminal cannot be opened, so they fail or reach the time limit; the page of the experiment says so.
2. **Programs print differently without a terminal.** The output is already a pipe today, so only programs that open the terminal directly change.
3. **A lot of output makes the footer flicker.** Lines that arrive together are printed in one call.

Known limits: the footer is hidden while text of the model is printed, as today; output of a command is held back while an input is open; macOS is checked only by CI; a very low terminal shows messages before agents. A message that a hook blocks is removed as today; its text stays in the line `Queued`.

## Alternative Approaches

1. Pseudo terminal for commands: keeps passwords possible, but needs a terminal emulator between command and footer.
2. Only a notice that messages are not possible during a command: small, but does not solve the request.
3. Take the message out of the queue during an edit: later messages could overtake it.
