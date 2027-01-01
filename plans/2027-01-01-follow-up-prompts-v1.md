# Follow-up prompts with `:.`

## Objective

Issue #445. `:. text` in the shell runs a prompt like `: text`, but the program does not end after the answer. It opens an input line in which the user writes the next prompt or presses ESC to end. All agents of the conversation stay usable, and the provider can use its prompt cache again, so a follow-up is cheaper and faster. The feature is the experiment `follow_up`, which is off by default.

Resuming subagents (#447) and the stable start of a request (#448) are merged and are the base for this.

## Out of Scope

- `:agent.` and a setting that makes every `: ` prompt behave like this
- Commands in the input line. A hint is shown instead
- An open process for each subagent. A subagent is a stored conversation that the next prompt resumes

Known limits:

- The shell is busy until ESC.
- Follow-ups are in the history of Wissetty, not in that of the shell.
- Another model, other tools, rules or skills and a compaction invalidate the prompt cache, and so does its expiry at the provider.
- With `WISSETTY_TERM_OUTPUT=tmux` the excerpt of the terminal is removed before the second prompt, which invalidates the cache once.
- After Ctrl+C the last save may end a moment later. An interrupted or failed subagent gives no ID.

## Status

- Done: all tasks
- Next: open the pull request and remove this plan
- Open questions: none

## Implementation Plan

- [x] 1. Add the experiment `follow_up` to `crates/forge_domain/src/experiment.rs`, `crates/forge_config/src/config.rs`, `crates/forge_config/.wissetty.toml` and the schema. Check: a test in `crates/forge_config/src/reader.rs`.
- [x] 2. Add the follow-up line to `crates/forge_main/src/editor.rs` and `input.rs`.
  - ESC ends in an empty line and clears a line with text. Ctrl+C clears the text, Ctrl+D and Enter in an empty line do nothing.
  - `text` and `: text` are prompts. `:command`, `/command` and `!command` stay in the line and show a hint.
  - Check: unit tests for the keys and the meaning of a line.
- [x] 3. Add `--follow-up` to `crates/forge_main/src/cli.rs` and the loop to `run_inner` in `ui.rs`. Depends on 1 and 2.
  - An error or Ctrl+C ends the turn and opens the line. Keys typed during the turn are discarded before the line opens.
  - A follow-up has neither piped text nor terminal output.
  - Forks are off, because their result would change the start of the next request.
  - Without a terminal the flag changes nothing. With the experiment off a note tells how to turn it on.
- [x] 4. Add `:. text` to the plugins for ZSH, Bash with ble.sh and PowerShell in `shell-plugin/`: dispatch, highlighting, paste and `:edit`. Depends on 3. Check: the tests in `crates/forge_main/tests/`.
- [x] 5. Test in a real terminal in `crates/forge_main/tests/follow_up.rs`: same conversation, ESC, Ctrl+C, Ctrl+D, Enter during the turn, an error, no forks and the experiment off. Depends on 4.
- [x] 6. Document it in `docs/experimental/follow-up.md`, its `README.md`, `docs/cli.md`, `docs/configuration.md` and the pages of the shells. Depends on 3 and 4. Check: `crates/forge_ci/tests/docs.rs`.

## Verification Criteria

- The second prompt is in the same conversation, and its request starts with the messages of the first.
- Only ESC in an empty line, or closing the terminal, ends the program.
- `: text` and all other commands behave as before.
- All checks of `run-quality-check` pass.

## Decisions

- One process runs all prompts instead of a shell widget that starts a new one. It keeps the MCP servers running, and ESC behaves the same in all shells.
- The line uses the editor of the interactive mode, which already handles pastes and the history.

## Potential Risks and Mitigations

1. **ESC is also the first byte of arrow keys and pastes**
   Mitigation: the editor waits 100 ms for the rest of a sequence before it reads ESC alone.
