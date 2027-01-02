# Notify when a turn ends or waits for an answer

## Objective

Issue #381: who works in another window learns that Wissetty needs attention. One event causes one signal: a desktop notification in Kitty and Ghostty, the bell (BEL) in every other terminal.

| Event | Text | Condition |
| --- | --- | --- |
| Turn finished | `Wissetty: finished` | turn took at least 10 seconds |
| Turn failed | `Wissetty: failed` | turn took at least 10 seconds |
| Permission question or question of the agent | `Wissetty: waiting for your answer` | always |

## Out of Scope

- From the issue: notifications per command, a `Notification` hook event (#253), buttons, sounds.
- iTerm2, WezTerm and Windows Terminal: they get the bell until somebody has checked their sequences.
- The status protocol of #385. It reports states, this reports events; neither needs the other.
- Menus that the user opens, work that is no turn (`commit`, `suggest`, `compact`) and turns that the user stops with Ctrl+C.

## Status

- Done: tasks 1 to 7; Codex approved the plan in round 3
- Next: look at a notification in Kitty and Ghostty by hand, then remove this plan before the merge
- Open questions: none

## Implementation Plan

- [x] 1. Add the setting `notifications`, a boolean that is `true` by default: `crates/forge_config/src/config.rs` next to `inline_images` (line 350), the default in `crates/forge_config/.wissetty.toml`, and `wissetty.schema.json`. A test in `crates/forge_config/src/reader.rs` proves the default and `false`.
- [x] 2. Move `ask_tmux` from `crates/forge_main/src/inline_image.rs` (line 441, in the `mod query` for Unix) to a new module `crates/forge_select/src/tmux.rs`, with the format of the first line as its argument. Images behave as before; `crates/forge_main/tests/inline_images.rs` proves it. Both `forge_infra` and `forge_main` already depend on `forge_select`.
- [x] 3. Add `crates/forge_select/src/notification.rs` with the three events of the table and one async function that sends an event (depends on 2).
  - It does nothing when stdout is not a terminal.
  - With `TMUX_PANE`, it asks tmux at each event. If `allow-passthrough` is not `off`, the pane is visible (its window is the active one and no other pane is zoomed), and all clients of the session are Kitty or all are Ghostty by `client_termtype`, the sequence of that terminal is sent in the passthrough wrapper. Otherwise, also on an error or timeout, the bell rings, which tmux shows at the window.
  - `TMUX_PANE` is checked before `TERM`, because `TERM` can be `xterm-kitty` inside tmux too.
  - Without tmux, `TERM` decides: `xterm-kitty` gets OSC 99 with `o=unfocused`, `xterm-ghostty` gets OSC 9, all others the bell.
  - The bytes go to stdout in one write and a flush under one lock, because questions are drawn on stderr and would not flush them. A failed write is only logged.
  - Unit tests for the choice from `TERM` and from answers of tmux (`off`, hidden pane, no client, mixed clients) and for the exact bytes.
- [x] 4. Notify about questions (depends on 1 and 3).
  - `ForgeInquire::prompt` (`crates/forge_infra/src/inquire.rs:28`) sends the event after it got the lock and before the widget opens, so parallel questions notify one after another. `ForgeInfra::new` passes the setting to it. All permission, trust and agent questions in the terminal pass here; ACP clients do not.
  - After "Type your own answer…", `ask_user` (`crates/forge_services/src/tool_services/followup.rs:92`) opens a text field for the same question. It calls a new method of `UserInfra` for this, which is `prompt_question` by default. `ForgeRepo` and `ForgeInfra` forward it, and the terminal implementation sends no second event. Without options the text field is the first prompt and notifies as usual.
  - `should_continue` (`crates/forge_main/src/ui.rs:5740`) uses its own widget and sends the event itself.
- [x] 5. Notify about the end of a turn in `crates/forge_main/src/ui.rs` (depends on 1 and 3). `on_chat` (line 5043), which all turns pass, puts the start time into a field of the UI. The first of these takes it out, so a turn has at most one signal:
  - `TaskComplete` sends finished.
  - An error that `stream_chat` returns, also one before the stream, sends failed.
  - `Interrupt` sends nothing, because its question does. A turn that continues sets its own time; its error also passes the outer `on_chat`, which then finds no time. After "no" there is no signal, because the user has just answered.
  - A turn that ends because the user cancels a question has no `TaskComplete` and no error, so it sends nothing. Ctrl+C drops the future.
- [x] 6. Add `crates/forge_main/tests/notifications.rs`, which runs the real binary in a pseudo terminal with the scripted provider and a fake `tmux`, like `inline_images.rs` (depends on 4 and 5). The test waits for the signal before it answers a question. Cases: a question of the agent in Kitty, Ghostty, another terminal, tmux with and without passthrough; a permission question; an own answer after a selection; a finished and a failed turn of more than 10 seconds; a short turn; setting off; output to a pipe. Each checks the exact list of signals in the output.
- [x] 7. Document it: the key in `docs/configuration.md` with a short section on the events, terminals and `allow-passthrough on` for tmux; one sentence in `docs/security-and-privacy.md` that the text has no content of the conversation; a record in `docs/decisions/`. There is no file for the next release yet.

## Verification Criteria

- In the output of the pseudo terminal, each event of the table has exactly one signal, and never a notification and a bell together.
- A short turn, the setting `false` and a pipe give no signal.
- The notification texts are the three constants of the table.
- All checks of `quality_check.py` pass.
- By hand in Kitty, with and without tmux: a notification appears while another window has the focus. Ghostty is not installed here, so only its bytes are tested.

## Decisions

- Detect by `TERM` and tmux instead of the OSC 99 query that the issue proposes. A query reads the terminal at the end of a turn and would swallow text typed ahead, and it waits for terminals that do not answer. `TERM` also survives SSH.
- On by default: the issue asks for a setting that can turn it off.
- One setting. The 10 seconds are a constant until somebody needs another value.

## Potential Risks and Mitigations

1. **A user has another `TERM` in Kitty or Ghostty, such as `xterm-256color` over SSH**
   Mitigation: known limit, the bell rings. The docs name the condition.
2. **The user changes the tmux window between the check and the write, or started the terminal from inside tmux**
   Mitigation: known limit, the signal can get lost.
3. **Wissetty does not know the focus, so Ghostty and the bell can signal while the user looks at the terminal**
   Mitigation: known limit. The terminal decides what it shows while it has the focus.
4. **The notification in Ghostty is not seen by anybody before the merge**
   Mitigation: the report to the user names this open check.

## Alternative Approaches

1. `notify-send` or other programs: they do not work over SSH and need one way per system.
2. Send all sequences at once: some terminals would show two signals or print text.
