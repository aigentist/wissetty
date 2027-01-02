# The terminal is asked before it gets the status

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#385](https://github.com/aigentist/wissetty/issues/385)

## Decision

Wissetty reports with the Program Status Protocol (OSC 7501) whether the agent works, waits for an answer or has ended its turn. Before the first turn of a process it asks the terminal, and it reports only if the terminal answers. It is on by default and has no setting. A report has only the state, the kind of the question and the name `wissetty`.

## Reasons

- Terminals that do not know the protocol get one query, and no reports.
- The name of the terminal is not needed, so a new terminal works without a change here. tmux answers itself and forwards the status.
- Prompts and commands in the status would appear in titles and logs.
- The states are kept in one place for the process, because a question can outlive the turn that asked it, and a signal or a panic must not leave `working` behind.
- Typed text that waits is more important than the status. Then the terminal is asked at the next turn.

## Rejected

- **Reports without a query:** some terminals would show them as text.
- **A list of terminals:** it gets old, and it is wrong inside tmux or SSH.
- **A setting:** nobody has to turn off what a terminal without support never gets.
- **The passthrough sequence of tmux:** it would skip the status that tmux keeps for each pane.

## Consequences

- A terminal that does not even answer the query for the device attributes delays the first turn of a process by one second.
- Windows is not supported, because the query needs a Unix terminal.
