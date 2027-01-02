# Synchronized output for the spinner and streamed answers

## Objective

Terminals with synchronized output (DEC private mode 2026) show each frame of the waiting animation, and each streamed line together with the animation below it, as one picture. Terminals that are not known to support it get exactly the bytes of today. Issue: [#383](https://github.com/aigentist/wissetty/issues/383).

Measured with a debug build and a slow scripted provider: each streamed line takes the animation off the screen for 0.2 ms at the median, 0.4 to 3.3 ms at the 95th percentile and up to 6 ms. A terminal that paints in this time shows a frame without the animation. One tick is already a single write, so tearing inside a tick is rare. The gain is small, and so must the change be.

## Out of Scope

- A full-screen interface, as the issue says.
- The view of subagents (`crates/forge_main/src/agent_view.rs:30`), which already writes the markers for every terminal. It stays as it is.
- Questions, the output of running commands and the line editor.
- A setting to turn it on or off.

## Status

- Done: all tasks. All quality checks passed. In a recorded pseudo terminal with `TERM=xterm-kitty`, all 60 frames with text of the answer also had the animation, and every frame had one end. In kitty 0.32 the answer and the animation were shown correctly; flicker was not seen there without frames either
- Next: pull request; remove this plan before the merge, its decisions are in `docs/decisions/2027-01-02-synchronized-output.md`
- Open questions: none

## Implementation Plan

- [x] 1. Detect support in `crates/forge_spinner/src/lib.rs` with a private function that gets a lookup for variables, so that tests need no real environment. `SpinnerManager::new` calls it once and keeps the result.
  - Supported: `TERM` is `xterm-kitty`, `xterm-ghostty`, `foot` or starts with `foot-`; `TERM_PROGRAM` is `ghostty` or `WezTerm`; `TERM_PROGRAM` is `iTerm.app` or `LC_TERMINAL` is `iTerm2`, each only when its variable with the suffix `_VERSION` says 3.5 or later.
  - Never supported when `TMUX` or `STY` is set and not empty, because the variables then describe the terminal outside.
  - Test: a table of environments with the expected answer.
- [x] 2. Let `Screen` in `crates/forge_select/src/screen.rs` write the frames, with a new field `is_frame_open` under its existing lock.
  - Drawing takes whether the terminal is supported. If so, the one write is begin (left out when a frame is already open), clear, rows, end, and no frame is open afterwards.
  - A new way to erase the spinner for output writes begin and clear if the spinner is drawn and the terminal is supported, and leaves the frame open. If a frame is already open, it writes nothing and the frame stays open, so that several writes share it. Without support it does the same as `clear_spinner`.
  - `clear_spinner` and an opening question erase the spinner if it is drawn, and then end an open frame. So every other way to take the spinner away closes the frame.
  - Tests: exact bytes of each sequence with support, also of two outputs in a row; the existing test keeps its bytes without support.
- [x] 3. Use this in `SpinnerManager`: `pause_for_output` and `ewrite_ln` erase for output. `pause`, `stop`, `set_message` and `Drop` keep using `clear_spinner`. After `resume` the next tick, which `resume` already wakes, ends the frame. Lines that follow before this tick join the same frame, and a `stop` before it ends the frame without the animation, which is then gone anyway.
  - Tests: with support, `write_ln` gives begin and clear, the line, then a tick that ends the frame; `pause` and `stop` after output leave no open frame; without support no marker appears.
- [x] 4. In `StreamingWriter` (`crates/forge_main/src/stream_renderer.rs`), call `pause` after each `write_styled` and `finish`, also after an error, when the spinner is still paused. A line with bold text or code is several writes; the frame spans them, and a line that is not finished does not keep it open. Text written when the writer is dropped needs nothing more: `print_block` resumes the spinner, and the `stop` at the end of every turn ends a frame that is left.
  - Test: a line with bold text has one begin before its text and no end before its line break; an unfinished text ends the frame.
- [x] 5. Add an end-to-end test next to `crates/forge_main/tests/inline_images.rs` with the same harness, which runs the binary in a pseudo terminal. With `TERM=xterm-kitty` a complete frame has text of the answer and the animation, every begin has its end, and the output ends outside a frame. With `TERM=xterm-256color`, and with kitty and `TMUX` set, there is no marker.
- [x] 6. Describe it in `docs/usage.md` under `Status line`: which terminals, and that tmux and screen are left out. Add a record in `docs/decisions/` with the decisions below.
- [x] 7. Try it in kitty and run all quality checks.

## Verification Criteria

- With a supported terminal, the erased animation, the finished lines and the animation drawn again are between one begin and one end while the spinner runs. Lines in quick succession can share a frame. No turn ends inside a frame.
- Without support, no byte differs: the existing tests of `Screen` and the spinner pass with unchanged expectations.
- `python3 .wissetty/skills/run-quality-check/scripts/quality_check.py` reports no failure.

## Decisions

- Detection by environment, not by asking the terminal. Every `:` prompt is a new process; a question costs a round trip each time, up to a time limit without an answer, and takes keys typed ahead from the shell.
- The next tick ends the frame, instead of a second place that draws the animation.
- `Screen` holds the state, because its lock already orders ticks, output and questions.

## Potential Risks and Mitigations

1. **A frame stays open and the screen seems frozen**
   Mitigation: every path that removes the spinner ends the frame (tasks 2 to 4), and terminals end an open frame themselves after a short time, also when the process is killed or a panic ends it.
2. **A supported terminal is not recognised**
   Mitigation: it behaves as today. Known limit: terminals that are not in the list, and WezTerm over SSH.
3. **Variables of another terminal are inherited**
   Mitigation: known limit, also for versions of the other terminals from before their support. Terminals ignore private modes that they do not know.
4. **Only kitty can be tried here**
   Mitigation: say so in the pull request. Ghostty, WezTerm, iTerm2 and foot rest on their documentation and source.

## Alternative Approaches

1. Ask the terminal with DECRQM: recognises every terminal, but see the first decision.
2. Write the markers for every terminal: simplest, but the issue asks for unchanged bytes without support.
3. Wrap only the ticks: smaller, but a tick is already one write, and the measured gap is between line and tick.
