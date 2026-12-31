# Paste an image from the clipboard

Issue: #386

## Objective

A user takes a screenshot, presses a key and asks about it, without saving the screenshot to a file first. Alt+V puts `@[path]` of a private PNG file at the cursor. This works in the interactive mode, ZSH, Bash and PowerShell. It is an experiment and off by default.

## Out of Scope

- Reading the local clipboard over SSH through the terminal (OSC 5522), several images at once, files on the clipboard: excluded by the issue.
- Smaller copies of large images: #388.
- The one-line input for messages while the agent works: it is a different widget without own keys.
- Known limit: the key of the interactive mode is fixed, like its other keys. In the shells the user can bind another key.
- Known limit: Android has no clipboard access and shows the message for a failed access.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Add the experiment `paste_image`, off by default: the enum in `crates/forge_domain/src/experiment.rs`, the field and both matches in `crates/forge_config/src/config.rs`, `crates/forge_config/.wissetty.toml` and `wissetty.schema.json`. Proof: the existing tests of the experiments and a reader test for `WISSETTY_PASTE_IMAGE`.
- [ ] 2. Read the image in `crates/forge_main/src/clipboard.rs`. With `WAYLAND_DISPLAY` set, ask `wl-clipboard-rs` for `image/png` first; if that access fails, and on all other systems, use `arboard`. The result is an image, "no image" or "no access". Proof: a trial with Xvfb and xclip, unit tests for the messages.
- [ ] 3. Save the image in a new module `crates/forge_main/src/pasted_image.rs`: encode as PNG, create `pasted-images/` in the data directory for the user only, write a file with a unique name for the user only, then delete files there older than 7 days. Return the text `@[path]`. Proof: unit tests for the access rights, the clean-up and the returned text.
- [ ] 4. Bind Alt+V in the interactive mode, in the key handler of `crates/forge_main/src/editor.rs`. It inserts the text at the cursor. A failure is printed above the line with the external printer of rustyline, and the line stays. The state of the experiment is read for each prompt, as for `message_while_working` in `crates/forge_main/src/ui.rs`. Depends on 2 and 3. Proof: unit tests of the handler, on and off, and inside a paste.
- [ ] 5. Add the subcommand `paste-image` to `ShellCommandGroup` in `crates/forge_main/src/cli.rs`. It prints the text, or the message to stderr with exit code 1. While the experiment is off, it prints nothing and succeeds. Depends on 2 and 3. Proof: a test of the binary with the experiment off.
- [ ] 6. Bind Alt+V in ZSH, Bash, Bash with ble.sh and PowerShell, in `shell-plugin/*/lib/`, only when the key is free. The text goes to the cursor without a change of the rest of the line; a message appears below or above the prompt. Add the key to the three keyboard help files. Depends on 5. Proof: terminal tests with the stand-in for Wissetty: inserted text, message, key of the user kept.
- [ ] 7. Write `docs/experimental/paste-image.md` and its row in the README there, and update `docs/configuration.md`, `docs/usage.md`, `docs/cli.md`, `docs/zsh.md`, `docs/bash.md`, `docs/powershell.md`, `docs/security-and-privacy.md` and, if it exists, the notes of the next release. Proof: the docs tests of `forge_ci`.
- [ ] 8. Run all quality checks and try the key by hand under Xvfb in the interactive mode, ZSH and Bash. Then the user tests it, and only after that the pull request follows, with the decisions moved to `docs/decisions/` and this plan removed.

## Verification Criteria

- With an image on the clipboard, Alt+V shows `@[….png]` at the cursor in each input, and the sent message contains the image.
- The reference can be deleted before sending, and then nothing is attached.
- With text or nothing on the clipboard, a message says that there is no image. Without access, the message says so and names SSH when the session runs over SSH.
- While the experiment is off, Alt+V changes nothing on the line and no file is written.
- The directory has mode 0700 and the files 0600; a file older than 7 days is gone after the next paste.
- Pasting text gives the same result as before.

## Decisions

- Alt+V: Ctrl+V is quoted insert in ZSH and Bash and pastes text in many terminals. Alt+V is unbound in ZSH, Bash and rustyline, and no default binding was found in PSReadLine.
- The shells call one subcommand, so the reading, saving and messages exist once.
- The shell keys are bound also while the experiment is off, because `/experiments` switches it without a new shell. The subcommand decides.
- `wl-clipboard-rs` is used directly instead of the feature `wayland-data-control` of `arboard`, because that feature would also change how text is copied.
- 7 days as for the logs. A sent image is stored in the conversation, so continuing it does not need the file. Only a message that was not sent yet, or the input history, can point to a deleted file; Wissetty then reports the missing file.
- Over SSH the clipboard is still tried, because X11 forwarding can provide it.

## Potential Risks and Mitigations

1. **Wayland, macOS and Windows cannot be tried on the development machine**
   Mitigation: CI builds and tests all systems; the page of the experiment and the pull request name what was not tried.
2. **On macOS, Alt+V types a character unless the terminal sends Option as Meta**
   Mitigation: the docs say so, as for the other Alt keys.
3. **Reading the clipboard blocks the input while the other program answers**
   Mitigation: known limit; the read starts only with the key.

## Alternative Approaches

1. Ctrl+V as in Claude Code: takes away quoted insert in the shells.
2. Reacting to an empty paste of the terminal: not every terminal can be expected to send one, and it cannot be told from a real empty paste.
3. Deleting the file after sending: the input history and an edited message would point to nothing at once.
