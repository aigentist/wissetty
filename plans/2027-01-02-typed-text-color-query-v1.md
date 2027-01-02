# Keep typed text when the terminal is asked for its colors

## Objective

Issue [#506](https://github.com/aigentist/wissetty/issues/506): text that the user types during a turn of `wissetty -p` stays in the terminal for the next program, and the code in the answer has the colors for the background of the terminal.

Cause: the first Markdown output asks the terminal for its colors. `terminal-colorsaurus` reads everything up to the first escape character, so typed text is lost and the answer cannot be parsed. The fallback, dark, is then cached for the process. Two crates have their own copy of this query and cache.

## Out of Scope

- Light colors when text was typed before the program starts. The answer of the terminal comes after that text in the same input, and a program cannot reliably put text back (Linux 6.2 and later can refuse `TIOCSTI`). The text stays, the colors are dark as today.
- Text typed in the short time between the query and its answer is still lost.
- The query for inline images (experimental), which has its own code in `crates/forge_main/src/inline_image.rs`.
- Windows: the check for typed text needs a Unix terminal. Windows only gets the earlier query.

## Status

- Done: analysis
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Add a test with a pseudo terminal in `crates/forge_main/tests/terminal_colors.rs`, with the scripted provider. The terminal answers OSC 10 and 11 as a light one. Cases, each checking the color of the code and the text left in the terminal:
  - nothing typed: light, nothing left
  - `next` typed during the turn, without and with Enter: light, text left
  - `next` typed before the start: dark, text left
- [ ] 2. In `detect_theme_mode` (`crates/forge_markdown_stream/src/utils.rs:28`), return the cached mode if there is one. Otherwise, on Unix, check for typed text first. If some waits, return dark without caching it, so that a later call asks again. If none waits, ask and cache as today.
  - The check turns off the line mode with `terminal-trx`, because the system does not count a line without Enter before that, reads the count with `FIONREAD`, and restores the mode. `terminal-trx` is the crate that `terminal-colorsaurus` uses, so both take the same terminal. It is already in `Cargo.lock`.
  - If the check fails, continue with the query, as today.
- [ ] 3. Export `ThemeMode` and `detect_theme_mode` from `forge_markdown_stream`, use them in `crates/forge_display/src/code.rs:40` and remove the second query, its cache and the dependency on `terminal-colorsaurus` there. `forge_markdown_stream` has no dependency on another crate of the workspace, so there is no cycle.
- [ ] 4. In `on_chat` (`crates/forge_main/src/ui.rs:5080`), call `detect_theme_mode` after the query for the program status and before the turn. The cache is then filled before the user types during the turn, and before the key listener reads the terminal.
- [ ] 5. Correct the comment of `FAILING` in `crates/forge_main/tests/program_status.rs`, which describes the bug. Add a point to `docs/releases/v1.4.0.md`; its link follows after the pull request is open.
- [ ] 6. Run all checks with the script of `run-quality-check`. Remove this plan before the merge.

## Verification Criteria

- All cases of task 1 pass, and the cases with typed text fail without tasks 2 to 4.
- `terminal_colorsaurus` is used in one place only.
- The existing tests with a pseudo terminal pass without a change of what they expect.

## Decisions

- Typed text is more important than the colors, as in `docs/decisions/2027-01-02-program-status.md`.
- The check is inside `detect_theme_mode`, not only before the turn, because other output, such as the highlighted configuration, also asks for the colors without a turn.

## Potential Risks and Mitigations

1. **The query moves from the first output to the start of the turn and can delay it**
   Mitigation: the limit stays 100 ms, and the same query is then not sent later.

## Alternative Approaches

1. Only the check, without the earlier query: the text stays, but the colors are dark when the user types during the first turn, which the issue reports as a bug.
2. Only the earlier query: text typed before the start is still lost.
3. An own query with `Connection` in `crates/forge_main/src/terminal_query.rs`: it needs an own parser for colors, and the two library crates cannot use it.
