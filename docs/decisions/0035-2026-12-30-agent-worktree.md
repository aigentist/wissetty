# 0035: The agent gets its own worktree through a tool, as an experiment

- **Date:** 2026-12-30
- **Status:** in force
- **Source:** [#351](https://github.com/aigentist/wissetty/issues/351)

## Decision

With `agent_worktree = true`, the agent `wissetty` has the tool `worktree`. On request it creates a git worktree with a new branch next to the repository and works there, while conversation, terminal and process stay in the main directory. File tools then refuse to change the main directory. The agent can remove only its own worktree and only without losses; everything else is up to the user with `/worktree`. The setting is off by default.

## Reasons

- The active worktree is part of the metrics of the conversation. Tools already change them, and they survive a compaction, a restart and resuming.
- The rules stay in force when the experiment is turned off, because the agent would otherwise continue in the main directory without notice. For the same reason a missing worktree blocks changes until the user leaves it.
- `worktree` must be the only call of a message. Subagents start before the other calls and would still work in the main directory.
- The tool has no time limit, because a stopped call could not undo a creation that is half done.
- Copies from `.worktreeinclude` are compared with their hash at the creation, because the file in the main directory can change too.
- A fork keeps the definition of the tool, otherwise it loses the prompt cache. The execution refuses it.
- Hooks get the worktree as `cwd` in their input, but run in the main directory, so that hooks with a relative path keep working.

## Rejected

- **Changing the directory of the process or moving the session:** other conversations share the process, and the terminal of the user would move too.
- **`--sandbox` for this:** it moves the whole session, exists only at the start and uses worktrees that exist.
- **Only a rule in the prompt:** a model can forget it, for example after a compaction.
- **Entering an existing worktree, copying uncommitted changes, setup scripts, a merging tool:** not needed for the request.

## Consequences

- Shell commands and MCP tools can still write anywhere. The feature is no security boundary.
- A new tool that changes files must be added to the check of the worktree, and one that finds its directory itself must get the worktree.
- A text prompt covers the screen, so a question must show itself what the user needs to decide.
- Before the setting is turned on by default, the tool must be tried with more real models.
