# Terminals are told about the end of a turn and about questions

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#381](https://github.com/aigentist/wissetty/issues/381), [#505](https://github.com/aigentist/wissetty/pull/505)

## Decision

The end of a turn of at least 10 seconds and every question give exactly one signal: a desktop notification in Kitty (OSC 99) and Ghostty (OSC 9), the bell in every other terminal. `TERM` chooses the signal. In tmux, tmux is asked at each event whether it passes sequences on, whether the pane is visible and which terminals show the session. The setting `notifications` is on by default.

## Reasons

- `TERM` also arrives over SSH and costs nothing.
- tmux drops a sequence from a hidden pane with `allow-passthrough on`, but marks the window after a bell.
- An own answer after a selection belongs to the same question, and the user has just pressed a key. So it gives no second signal.
- A turn that continues after the question about its limit ends only once, also when its error passes the turn before it.

## Rejected

- **Asking the terminal with the query of OSC 99:** the answer is read from the keyboard input, so text typed ahead would be lost, and terminals without an answer cost time.
- **Sending all sequences at once:** some terminals would show two signals or print text.
- **`notify-send` and other programs:** they do not work over SSH and need one way for each system.
- **A setting for the 10 seconds:** nobody needs another value yet.

## Consequences

- With another `TERM` in Kitty or Ghostty, the bell rings.
- Wissetty does not know the focus. Kitty gets the condition in the sequence; elsewhere the terminal decides what it shows.
- iTerm2, WezTerm and Windows Terminal get the bell until somebody has checked their sequences.
