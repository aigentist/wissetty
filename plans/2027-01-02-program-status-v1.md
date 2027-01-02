# Report the status of a session to the terminal

## Objective

Issue #385: terminals with the Program Status Protocol (OSC 7501, revision 0.4) show for each session whether the agent works, waits for an answer or has ended its turn. Other terminals get only one query per process.

| Event | Report |
| --- | --- |
| Turn starts or continues | `working` |
| Permission question | `blocked`, `kind=permission` |
| Question of the agent | `blocked`, `kind=question` |
| Turn ends | `done` |
| Turn fails | `error` |
| User interrupts the turn | `idle` |
| Interactive mode is closed | `clear` |

## Out of Scope

- From the issue: a widget in Wissetty, tmux integration beyond passthrough, percent, OSC 9;4.
- Notifications (#381).
- `msg` and `title`: they would put commands and prompts into titles and logs.
- Work that is no turn, such as `commit`, and the start of the program: an invalid configuration or the trust question for MCP files before the first turn. In a session, a prompt that fails before its turn shows only its error.
- Windows: the terminals that the issue names do not run there. The documentation says so.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Move `Connection` and `has_attributes` from `crates/forge_main/src/inline_image.rs:311` and its `mod query` to a new module `crates/forge_main/src/terminal_query.rs`. It now reads byte by byte up to the end of the answer, so text that follows stays in the terminal. `crates/forge_main/tests/inline_images.rs` proves that images still work.
- [ ] 2. Add `crates/forge_select/src/program_status.rs` with one process-wide `ProgramStatus`, like `Screen` in `crates/forge_select/src/screen.rs`.
  - It knows whether reports are on (off at the start), the state of the turn and the kind of the open question. The report follows from these: a question counts only while a turn works. No report is repeated. Each carries `app=wissetty`.
  - A turn is a guard. Finishing it reports `done` or `error`; dropping it unfinished, which is what Ctrl+C does to the future, reports `idle`.
  - A question is a guard. Dropping it returns to the state of the turn.
  - A session is a guard. Dropping it reports `clear`, if anything was reported.
  - Reports go to stdout through its lock and are flushed.
  - Unit tests: all rows of the table, a question that outlives its turn, a question outside a turn, nothing while reports are off.
- [ ] 3. Ask the terminal in `on_chat` (`crates/forge_main/src/ui.rs:5043`) before the key listener starts, with the function from task 1 (depends on 1 and 2).
  - Send the query for OSC 7501 and the device attributes after it. Reports are on only if the reply to the query comes first.
  - Do not ask when stdout is not the terminal of this foreground job, or when `TERM` is unset, `dumb` or `linux`, which may print the query.
  - When typed text already waits, leave it there and ask at the next turn instead. Check this after canonical mode is off and before the query: until then the system hides a line without Enter.
  - Ask once per process. Unit tests for the replies.
- [ ] 4. Report turns, the session and questions (depends on 3).
  - `on_chat` holds the turn guard from the query to its result. All turns pass it. The question in `should_continue` (`crates/forge_main/src/ui.rs:5740`) gets a guard that ends before the turn continues. Ctrl+C there means no, as today: the turn has ended at its limit, so the report is `done`.
  - When a prompt, an event, a custom command or `conversation retry` fails in `run` before its turn, such as with an unreadable `--conversation`, `run` asks the terminal then and reports `error`. There `end_on_signals` includes SIGINT, which nothing else watches.
  - The interactive loop in `run_inner` (`crates/forge_main/src/ui.rs:913`) holds the session guard, and `answer_prompts` holds it from the first answer on in follow-up mode.
  - `ForgeInquire::prompt` (`crates/forge_infra/src/inquire.rs:28`) opens the question guard next to `open_question`, so a prompt of a cancelled caller keeps it. `select_one_with_details`, which only asks for trust in hooks and MCP files, and a new override of `confirm_permission` use the kind `permission`, all others `question`.
- [ ] 5. Leave no `working` or `blocked` behind when the program is ended (depends on 4).
  - `clean_up_terminal` (`crates/forge_main/src/lib.rs:60`) reports `clear` in a session, otherwise `idle` if a turn works. For a turn outside a session, the panic hook in `crates/forge_main/src/main.rs:95` reports `error` instead. Reports are off afterwards.
  - It waits at most 100 ms for the lock of `ProgramStatus` and writes to `/dev/tty` without blocking and without the lock of stdout, for a terminal stopped with Ctrl+S.
  - Call `end_on_signals` before the query, in `on_chat` with the same condition for SIGINT as today (`crates/forge_main/src/ui.rs:5081`). `Connection` saves its settings where `restore_terminal` finds them (`crates/forge_main/src/key_listener.rs:30`), because zsh does not turn echo on again.
- [ ] 6. Add `crates/forge_main/tests/program_status.rs`, which runs the binary in a pseudo terminal, like `inline_images.rs`. Cases: `-p` with success, failure, permission question and question of the agent; failure before the turn, also with Ctrl+C during its query; Ctrl+C; SIGTERM, also during the query; interactive mode with two turns and its end, and with SIGTERM at the prompt; follow-up mode closed with Escape; a line without Enter typed ahead and text pasted right after the device attributes stay in the terminal; no reply; output to a pipe (depends on 5).
- [ ] 7. Document it: a section in `docs/usage.md` with the states and terminals, one sentence in `docs/security-and-privacy.md` that no content is sent, a record in `docs/decisions/`.

## Verification Criteria

- The reports are exactly `working`, `blocked` with `kind=permission`, `working`, `done` for a `-p` turn with a permission question; the other cases match the table.
- The interactive and the follow-up mode end with `clear`, also after SIGTERM. After SIGTERM and Ctrl+C during the turn of `-p` the last report is `idle`. A signal during the query leaves no report and a terminal with echo. The exit status is the same as before.
- Without a reply, the output has the query and no report. A pipe gets neither.
- `quality_check.py` passes.
- By hand in Kitty 0.50, if it is installed: with `{tab.program_status}` in `tab_title_template` and `tab_bar_min_tabs 1`, the tab shows the state in the interactive mode, and for `:` also after the shell prompt is back.

## Decisions

- On by default, no setting: only terminals that answer get reports.
- No passthrough wrapper: tmux answers and forwards the status itself.

## Potential Risks and Mitigations

1. **A terminal that does not answer the device attributes delays the first turn of each process**
   Mitigation: the limit of one second from the images applies.
2. **An answer arrives after the limit, such as over a very slow connection or after Ctrl+S, and shows up as typed text**
   Mitigation: known limit, as with images.
3. **Text typed or pasted between the query and the last answer is lost**
   Mitigation: known limit, as with images. This lasts at most one second.
4. **A command of the agent sends its own status, or SIGKILL ends the program**
   Mitigation: known limit. The terminal drops `working` and `blocked` when the process or its shell command ends.
