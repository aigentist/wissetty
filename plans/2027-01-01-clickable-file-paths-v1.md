# Clickable file paths in the tool output

## Objective

Issue #389: the user clicks the path in the line of a tool, such as `Read` or `Create`, and the file opens. The words stay the same; the path is underlined and becomes an OSC 8 hyperlink to its absolute `file://` address.

## Out of Scope

- Paths in the text of an answer, opening a file at a line, a setting for the editor (from the issue).
- `Search`: the issue does not list it, and its path is a directory inside a sentence.
- The experimental agent view: `wrap` in `crates/forge_main/src/agent_view.rs` removes every sequence except styles.
- Windows: no links there, because the issue asks for Kitty and Ghostty.

## Status

- Done: tasks 1-6. tmux 3.4 passes links on only with `terminal-features` `hyperlinks`; tried with `xterm-256color` and `xterm-kitty`. In Kitty 0.45 over SSH and tmux the links arrive; opening a file there and Ghostty are not confirmed yet.
- Next: after release 1.3.0, rebase, run the checks, remove this plan and open the pull request
- Open questions: none
- The pull request is opened only after release 1.3.0 is published.

## Implementation Plan

- [x] 1. Add an optional absolute `path` to `TitleFormat` in `crates/forge_domain/src/chat_response.rs`, which names the file that the subtitle shows. All constructors leave it empty.
- [x] 2. Set it in `crates/forge_app/src/fmt/fmt_input.rs` for Read, Write, Remove, Patch, MultiPatch and Undo, made absolute with `absolute_path` from `crates/forge_domain/src/policies/path.rs`, as the executor does, and in `crates/forge_app/src/fmt/fmt_output.rs` for PlanCreate. The plan title moves its path from the title to the subtitle, which prints the same text. The shown text stays as it is. Tests: the path of each title, also for a relative path; the existing PlanCreate test changes.
- [x] 3. Add `crates/forge_main/src/file_link.rs` with a function that wraps a text in a hyperlink to a path, and one that tells whether links are allowed: on Unix, when stdout is a terminal and colors are on. Add the feature `hostname` of `nix`. Tests: space, `#`, `%`, non-ASCII, escape and bell characters, a host with upper case, a relative path that gives no link. The check of the colors uses `colored::control`, because `TitleDisplay` always starts with colors on.
- [x] 4. Use it in `crates/forge_main/src/title_display.rs` around the subtitle, which is escaped with the existing `escape_control` when the title has a path, and in `crates/forge_main/src/tool_layout.rs`, where `show_title` passes the path to `header_line`, around the first row and each further row of the parameters, after the widths are computed. The clear layout already removes control characters with `clean`. Both get a setter for links, so that tests do not depend on the terminal. Tests: link on and off, a control character in the name, and a path that wraps in the clear layout. Depends on 1 and 3.
- [x] 5. Try it with the real binary in tmux and Kitty, which are installed here (Ghostty is not), with both layouts, and with stdout in a pipe and `NO_COLOR`. Add a test with the existing tmux fixture in `crates/forge_main/tests/terminal/` if tmux can show the links in `capture-pane -e`.
- [x] 6. Describe the links in `docs/usage.md`, including the tmux option `terminal-features` with `hyperlinks`, and the limit in `docs/experimental/agent-view.md`. Record the choice of the host in `docs/decisions/`.

## Verification Criteria

- The listed tools print a link whose address is `file://`, the host and the encoded absolute path; the visible text is unchanged.
- No address or shown path contains a raw control character.
- Output in a pipe, and with `NO_COLOR`, contains no OSC 8 sequence.
- Rows of the clear layout have the same width with and without links.
- `quality_check.py` passes.

## Decisions

- Links are underlined. The first trial by hand in Kitty showed that nobody sees them otherwise, because Kitty underlines only under the mouse.
- The link covers the whole subtitle, also `:10-20` and `(3 edits)`. Separating them needs another field and has no benefit for the user.
- The host is written exactly as `gethostname` returns it. Kitty compares it case-sensitively (`kitty/window.py`, `open_url`), so `Url::set_host`, which may change it, is not used. Characters that are not letters, digits, `-`, `.` or `_` are percent-encoded.
- On macOS outside an SSH session the host is `localhost`. Ghostty 1.4.0 refuses every other host there (`macos/Sources/Helpers/UntrustedURL.swift`), and Kitty accepts `localhost` as well. In an SSH session, detected as in `crates/forge_main/src/clipboard.rs`, the real name is used.

## Potential Risks and Mitigations

1. **tmux hides links, depending on its version and the terminal**
   Mitigation: task 5 finds the needed option, task 6 documents it.
2. **Ghostty cannot be tried on this machine**
   Mitigation: its source was read; the pull request says that it was not tried and asks for a trial by hand.
3. **A tmux session on macOS that was started locally and is attached over SSH still writes `localhost`**
   Mitigation: known limit.
4. **The opener of the desktop may ignore the host, for example GIO on Linux, to which Ghostty passes the address**
   Mitigation: known limit, documented in task 6. The address names the right host; which program opens it is up to the terminal.

## Alternative Approaches

1. Find the path in the finished text of the title. Rejected: the text is relative and may contain a range, so the file would be a guess.
