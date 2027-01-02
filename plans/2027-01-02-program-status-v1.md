# Report the status of a session to the terminal

## Objective

Issue #385: terminals with the Program Status Protocol (OSC 7501, revision 0.4) show for each session whether the agent works, waits for an answer or has ended its turn. Users with several sessions see which one needs them. Other terminals get only one query per process and no reports.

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
- Notifications (#381). They can later use the same transitions.
- The optional `msg` and `title`: they would put commands and prompts into titles and logs of the terminal.
- Work that is no turn, such as `commit`, `suggest` and `compact`.
- Windows: the terminal is not asked there, as for images.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Move `Connection` and `has_attributes` from `crates/forge_main/src/inline_image.rs:311` and its `mod query` to a new module `crates/forge_main/src/terminal_query.rs`, without a change in behaviour. The existing tests in `crates/forge_main/tests/inline_images.rs` prove it.
- [ ] 2. Add `crates/forge_select/src/program_status.rs` with one process-wide `ProgramStatus`, like `Screen` in `crates/forge_select/src/screen.rs`, because both the questions in `forge_infra` and the turns in `forge_main` change it.
  - It knows whether reports are on (off at the start), the state of the turn and the kind of the open question. The report follows from these: a question counts only while a turn works. The same report is not sent twice. Each report carries `app=wissetty`.
  - A turn is a guard. Finishing it reports `done` or `error`; dropping it unfinished, which is what Ctrl+C does to the future, reports `idle`.
  - A question is a guard. Dropping it returns to the state of the turn.
  - A session is a guard. Dropping it reports `clear`, if anything was reported.
  - Reports go to stdout through its lock, so they never split other output.
  - Unit tests: all rows of the table, a question that outlives its turn, a question outside a turn, a turn inside a turn, nothing while reports are off.
- [ ] 3. Ask the terminal in `on_chat` (`crates/forge_main/src/ui.rs:5043`) before the key listener starts, with the function from task 1 (depends on 1 and 2).
  - Send the query for OSC 7501 and the device attributes after it. Reports are on only if the reply to the query comes first.
  - Do not ask when stdout is not the terminal of this foreground job, or when `TERM` is unset, `dumb` or `linux`, which may print the query.
  - When typed text already waits in the terminal, leave it there and ask at the next turn instead. Otherwise text typed ahead for the shell would be lost.
  - Ask once per process. Unit tests for the parsing of replies.
- [ ] 4. Report turns, the session and questions (depends on 3).
  - `on_chat` holds the turn guard from the query to its result. All turns pass it, also the nested one of `should_continue` (`crates/forge_main/src/ui.rs:5740`), whose question gets a guard too.
  - The interactive loop in `run_inner` (`crates/forge_main/src/ui.rs:913`) holds the session guard.
  - `ForgeInquire::prompt` (`crates/forge_infra/src/inquire.rs:28`) opens the question guard next to `open_question`, so a prompt of a cancelled caller keeps it. `confirm_permission` and `select_one_with_details`, which only asks for trust in hooks, use the kind `permission`, all others `question`. Clients of ACP do not pass here.
- [ ] 5. Leave no `working` or `blocked` behind when the program is ended (depends on 4).
  - `clean_up_terminal` (`crates/forge_main/src/lib.rs:60`) reports `idle` if a turn works, and the panic hook in `crates/forge_main/src/main.rs:95` reports `error` before it. Reports are off afterwards.
  - It waits at most 100 ms for the lock and writes without blocking, so a stopped terminal (Ctrl+S) cannot keep the program alive.
  - Call `end_on_signals` also when reports are on, with the same condition for SIGINT as today (`crates/forge_main/src/ui.rs:5081`).
- [ ] 6. Add `crates/forge_main/tests/program_status.rs`, which runs the real binary in a pseudo terminal with the scripted provider, like `inline_images.rs`. Cases: `-p` with success, failure, permission question and question of the agent; Ctrl+C; SIGTERM; interactive mode with two turns and its end; text typed ahead stays in the terminal; no reply; output to a pipe (depends on 5).
- [ ] 7. Document it: a section in `docs/usage.md` with the states and terminals, one sentence in `docs/security-and-privacy.md` that no content is sent, a record in `docs/decisions/`. There is no file for the next release yet.

## Verification Criteria

- The reports in the output of the pseudo terminal are exactly `working`, `blocked` with `kind=permission`, `working`, `done` for a `-p` turn with a permission question, and the matching lists for the other cases.
- The interactive mode ends with `clear`. After SIGTERM and Ctrl+C the last report is `idle`, and the exit status is the same as before.
- Without a reply, the output has the query and no report. Through a pipe it has neither.
- All checks of `quality_check.py` pass.
- By hand in Kitty 0.50, if it is installed: the state is shown for `:` and in the interactive mode.

## Decisions

- On by default and without a setting: the issue asks for none, and only terminals that answer get reports.
- No passthrough wrapper: tmux 3.9 answers the query itself and forwards the status of the active pane. Older versions do not answer, so nothing is sent.
- The turn is a guard instead of calls in each Ctrl+C branch, so no way out of a turn can be forgotten.

## Potential Risks and Mitigations

1. **A terminal that does not answer the device attributes delays the first turn of each process**
   Mitigation: the limit of one second from the images applies. Common terminals answer at once.
2. **An answer arrives after the limit, such as over a very slow connection, and shows up as typed text**
   Mitigation: known limit, as with images.
3. **Keys pressed in the few milliseconds of the query are lost**
   Mitigation: known limit; text typed before the query stays.
4. **A command of the agent sends its own status, or SIGKILL ends the program**
   Mitigation: known limit. The next report replaces the first; the terminal drops `working` and `blocked` at the next shell prompt.

## Alternative Approaches

1. Detect terminals by name or variables: wrong over SSH and in tmux, and the specification has a query for it.
2. Report from the stream of chat events only: questions are not part of it.
