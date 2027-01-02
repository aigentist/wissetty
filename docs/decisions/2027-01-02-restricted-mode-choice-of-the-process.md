# The choice of the user about restricted mode belongs to the process

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#463](https://github.com/aigentist/wissetty/issues/463)

## Decision

`/restricted` saves the new state in the configuration file and keeps it for the whole process. `ForgeConfig::read` applies it after all other sources, so it takes precedence over `WISSETTY_RESTRICTED` in both directions until the process ends. `:restricted` in the shell plugins and `wissetty restricted` only save it. There every prompt is a new process, so the variable keeps its precedence and the command says so.

## Reasons

- A project `.env` file can turn restricted mode on, and the user must be able to turn it off in the session. The saved value alone has no effect then.
- `/new` builds the services again and reads the configuration again, so a value inside a service would be lost.

## Rejected

- **Removing the variable from the environment:** not safe while other threads read it, and commands that the agent runs would see a different environment.
- **The command only in the interactive mode:** users look for it in the shell too, and without the variable the saved state is enough there.

## Consequences

- At the next start the variable applies again. The command names it.
- A `command` rule that allows `wissetty` also allows the agent to switch restricted mode, as it already allows `wissetty config`.
- Another process that already runs can keep its state.
