# 0046: Follow-up prompts run in the same process until ESC

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#445](https://github.com/aigentist/wissetty/issues/445)

## Decision

With `follow_up = true`, `:. text` in the shell runs `wissetty -p text --follow-up`. After each answer, error or Ctrl+C the program opens a line for the next prompt. Only ESC in the empty line ends it. Commands do not run in this line, and forks are off. The setting is an experiment and off by default.

## Reasons

- One process for all prompts keeps the MCP servers running, and the keys behave the same in every shell.
- Only one key ends the program, because ending it by mistake is annoying after a long task. So Ctrl+C and Ctrl+D do not end it, and keys typed during the work are discarded: an Enter must not send a prompt that nobody has read again.
- A subagent is a stored conversation that the next prompt resumes ([0042](0042-2027-01-01-resumed-subagents.md)), also a nested one. Nothing has to stay open for it.
- The result of a fork would change the start of the next request, and the provider could not use its prompt cache.

## Rejected

- **A widget in each shell plugin that starts a new process:** three implementations, and the MCP servers start again for every prompt.
- **A process for each subagent that waits for more work:** it uses memory and gives nothing that the stored conversation does not have.
- **The commands of the interactive mode in this line:** then it would be a second interactive mode. ESC leads to the shell, where all commands work.

## Consequences

- The editor waits 100 ms after ESC, because arrow keys and pastes start with the same byte.
- Before the setting is turned on by default, it must be tried with real models, and the cached tokens must be measured.
