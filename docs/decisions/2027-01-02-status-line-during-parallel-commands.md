# The status line waits for the last parallel command

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#425](https://github.com/aigentist/wissetty/issues/425)

## Decision

- The interface counts the calls that were announced and use the terminal. While one is left, neither the end of another tool nor a search or a retry of another subagent shows the status line.
- The count starts at zero with each turn.

## Reasons

- Subagents can announce several commands at the same time, and these run one after the other. The next one can already write when the interface learns that the previous one has ended.
- A number is enough. Only attached subagents overlap in the interface, and the IDs of their calls can be missing or equal.

## Rejected

- **Asking whether a command has the terminal now:** a command takes it only after the hooks, the permission check and the wait for the previous command, so the status line would return in between.
- **Setting the count to zero before each request of the main agent:** a time limit and a denied permission also report the end of the call, so it is not needed for them.

## Consequences

- When a hook fails and a subagent ends without reporting the end of its command, the status line is missing until the end of the turn.
