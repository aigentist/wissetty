# The MCP commands are built in

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#363](https://github.com/aigentist/wissetty/issues/363)

## Decision

Release 1.4.0 ends the experiment "MCP commands" in the way of [record 0027](0027-2026-12-30-end-of-an-experiment.md): the commands are always on, and there is no setting to turn them off. The shell plugins no longer ask `wissetty list commands` before they run a command named `mcp` or `mcp-…`. This replaces the paragraphs about the experiment in the records [0030](0030-2026-12-30-mcp-commands.md) and [0031](0031-2026-12-30-mcp-toggle.md). The rest of both stays in force.

## Reasons

- The commands change nothing until the user types one, so a new setting would have no use.
- The query of the list was needed only to find out whether the experiment is on.

## Rejected

- **A custom command with such a name keeps working:** the other built-in commands take precedence too, and the release notes name the change.
