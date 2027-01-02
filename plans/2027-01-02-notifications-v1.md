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

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Add the setting `notifications`, a boolean that is `true` by default: `crates/forge_config/src/config.rs` next to `inline_images` (line 350), the default in `crates/forge_config/.wissetty.toml`, and `wissetty.schema.json`. A test in `crates/forge_config/src/reader.rs` proves the default and `false`.
- [ ] 2. Move `ask_tmux` from `crates/forge_main/src/inline_image.rs` (second `mod query`) to a new module `crates/forge_select/src/tmux.rs`, with the format of the first line as its argument. Images behave as before; `crates/forge_main/tests/inline_images.rs` proves it. Both `forge_infra` and `forge_main` already depend on `forge_select`.
- [ ] 3. Add `crates/forge_select/src/notification.rs` with the three events of the table and one async function that sends an event (depends on 2).
  - It does nothing when stdout is not a terminal.
  - With `TMUX_PANE`, it asks tmux at each event. tmux passes the sequence on when `allow-passthrough` is `all`, or `on` while the pane is visible. If it does, and all clients of the session are Kitty or all are Ghostty by `client_termtype`, the sequence of that terminal is sent in the passthrough wrapper. Otherwise, also on an error or timeout, the bell rings, which tmux shows at the window.
  - `TMUX_PANE` is checked before `TERM`, because `TERM` can be `xterm-kitty` inside tmux too.
  - Without tmux, `TERM` decides: `xterm-kitty` gets OSC 99 with `o=unfocused`, `xterm-ghostty` gets OSC 9, all others the bell.
  - The bytes go to stdout in one write under its lock. A failed write is only logged.
  - Unit tests for the choice from `TERM` and from answers of tmux (`off`, `on` visible and hidden, `all`, no client, mixed clients) and for the exact bytes.
- [ ] 4. Notify about questions (depends on 1 and 3).
  - `ForgeInquire::prompt` (`crates/forge_infra/src/inquire.rs:28`) sends the event after it got the lock and before the widget opens, so parallel questions notify one after another. `ForgeInfra::new` passes the setting to it. All permission, trust and agent questions in the terminal pass here; ACP clients do not.
  - `should_continue` (`crates/forge_main/src/ui.rs:5740`) uses its own widget and sends the event itself.
- [ ] 5. Notify about the end of a turn in `stream_chat` (`crates/forge_main/src/ui.rs:5339`), which measures the time from its start (depends on 1 and 3). `TaskComplete`, which comes once per turn, sends finished; the branch for an error of the stream sends failed. A turn that continues after `should_continue` is a new one and notifies itself; the outer one gets no `TaskComplete` and passes errors on outside that branch.
- [ ] 6. Add `crates/forge_main/tests/notifications.rs`, which runs the real binary in a pseudo terminal with the scripted provider and a fake `tmux`, like `inline_images.rs` (depends on 4 and 5). Cases: a question in Kitty, Ghostty, another terminal, tmux with and without passthrough; a finished and a failed turn of more than 10 seconds; a short turn; setting off; output to a pipe. Each checks the exact list of signals in the output.
- [ ] 7. Document it: the key in `docs/configuration.md` with a short section on the events, terminals and `allow-passthrough on` for tmux; one sentence in `docs/security-and-privacy.md` that the text has no content of the conversation; a record in `docs/decisions/`. There is no file for the next release yet.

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
4. **The bell disturbs users**
   Mitigation: `notifications = false`, and the minimum duration.

## Alternative Approaches

1. `notify-send` or other programs: they do not work over SSH and need one way per system.
2. Send all sequences at once: some terminals would show two signals or print text.
