# File links name the host

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#389](https://github.com/aigentist/wissetty/issues/389), [#486](https://github.com/aigentist/wissetty/pull/486)

## Decision

The path in the line of a tool is an OSC 8 hyperlink to `file://host/path`. The host is the name that `gethostname` returns, without any change. On macOS outside an SSH session it is `localhost`. The link covers the whole shown text, also a line range such as `:10-20`. Windows gets no links. Links are underlined, because Kitty otherwise shows them only under the mouse.

## Reasons

- With the host, a terminal can see that a file is on another computer, for example over SSH, and does not open a local file with the same path.
- Kitty compares the host with its own name and distinguishes upper and lower case, so the name must not be normalized.
- Ghostty 1.4.0 on macOS refuses every host except an empty one and `localhost`. Kitty accepts `localhost` too.

## Rejected

- **No host, or always `localhost`.** Over SSH, the terminal would take the path for a local file.
- **Finding the path in the finished line.** The shown path is relative and can have a range, so the file would be a guess. The title carries the absolute path instead.

## Consequences

- A tmux session that was started locally on macOS and is attached over SSH still writes `localhost`.
- A terminal or desktop that ignores the host can open a local file with the same path.
