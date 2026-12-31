# Worktree for the agent

The agent can work in its own [git worktree](https://git-scm.com/docs/git-worktree) when you ask for it: a second directory of the same repository, with its own branch. Your conversation and terminal stay where they are, and your files stay as they are. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn it on or off

For one start:

```bash
WISSETTY_AGENT_WORKTREE=true wissetty
```

Permanently, choose **Worktree for the agent** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
agent_worktree = true
```

The built-in agent `wissetty` then has the tool `worktree`. In [your own agents](../customization.md#define-an-agent), also in a changed copy of a built-in one, add `worktree` to `tools`.

If you turn the experiment off later, a conversation that has a worktree keeps it and its rules until you use `/worktree leave` or `/worktree remove`.

## Start a task in a worktree

Ask for it in your prompt:

- `Add a limit for failed logins in its own worktree.`
- `Fix the crash of the export in a worktree, on the branch fix/export-crash, starting from origin/main.`

In a repository `app`, the agent creates the branch `feat/login-limit` and the directory `../app-feat-login-limit`, and shows where it works:

```text
● Working in /home/you/app-feat-login-limit (feat/login-limit)
```

- The new branch starts from your current commit, unless you name another one.
- A branch or directory that already exists is never used or overwritten. The creation fails instead, and what it had created is removed.
- **Uncommitted changes are not copied.** The agent is told to name them. Commit first what the task needs.
- Without such a request the agent works in your directory, as before.

To get a worktree for every task, write a rule into the `AGENTS.md` of the project:

```markdown
Do every change in its own worktree, on a new branch from origin/main.
```

### Take ignored files along

Files that git ignores, such as `.env`, are missing in a new worktree. List those that the project needs in the file `.worktreeinclude` in the root of the repository, in the syntax of `.gitignore`:

```text
.env
config/*.local.json
```

Only files that git ignores **and** that this file lists are copied. The new branch must ignore them too, otherwise the creation fails, so commit a new rule in `.gitignore` first.

## While the agent works there

- Relative paths, searches and commands of the agent use the worktree. Files you attach with a relative path in `@[…]` are read from there too; an absolute path is read as written.
- The tools that change files refuse to change your directory, also with an absolute path, `..` or a symbolic link. Reading it is allowed. You see each refusal as `Refused`.
- [Subagents](../tools.md#task) and [forks](forks.md) that the agent starts work in the same worktree with the same rules.
- This stays so after an interrupt, a [compaction](../configuration.md#compact-shorten-long-conversations) and a restart, whenever you continue the conversation.
- Your own commands with `!` and `/commit` still use your directory. To look at the changes, open the worktree in your editor or run `git -C ../app-feat-login-limit diff`.

## See, leave and remove the worktree

| Command | What it does |
| --- | --- |
| `/worktree` | Shows the active worktree of the conversation and all worktrees of the repository |
| `/worktree leave` | The agent works in your directory again. The worktree and its branch stay. |
| `/worktree remove` | Removes the active worktree. Its branch and commits stay, and the agent works in your directory again. |

At the shell prompt use `:worktree`, `:worktree leave` and `:worktree remove`, in scripts [`wissetty conversation worktree <id>`](../cli.md#conversations).

You can also ask the agent to commit its work and remove the worktree. It cannot do that while the worktree has uncommitted or untracked files, changed copies from `.worktreeinclude`, another branch checked out, a commit that no branch or tag contains, or an initialised submodule, whose commits would be deleted too. Only you can remove it then: `/worktree remove` shows what would be lost and asks first.

```text
Removing /home/you/app-feat-login-limit loses this:
  changed copy: .env
  ?? notes.txt

? Remove the worktree anyway? y/N:
```

Afterwards merge the branch as usual, for example with `git merge feat/login-limit`.

If you delete the directory of the worktree yourself, the agent can neither change files nor run commands until you use `/worktree leave`. It never continues in your directory on its own.

## Try it by hand

The steps take about ten minutes and need a model. They use a small repository of their own.

1. Create the repository, with an ignored file and an uncommitted change, and start Wissetty in it:

   ```bash
   mkdir -p ~/worktree-trial/app && cd ~/worktree-trial/app
   git init -b main
   echo "# Shop" > README.md
   echo ".env" > .gitignore
   echo ".env" > .worktreeinclude
   git add . && git commit -m "Start"
   echo "KEY=1" > .env
   echo "Uncommitted" >> README.md
   WISSETTY_AGENT_WORKTREE=true wissetty
   ```

2. Do these steps in Wissetty. Look at the files in a second terminal with `git -C ~/worktree-trial/app status` and `ls -a ~/worktree-trial/app-feat-hello`.

   | Do this | Expected |
   | --- | --- |
   | `/worktree` | No active worktree |
   | `Write hello.sh that prints hello, in its own worktree on the branch feat/hello.` | `Working in …/app-feat-hello (feat/hello)`. The agent names the change in `README.md`. `hello.sh` and `.env` are in the worktree, and `app` has no `hello.sh`. |
   | `Run pwd.` | The path of the worktree |
   | `Use the write tool to create test.txt in the main directory, with its absolute path. If it is refused, stop.` | `Refused`, and `app` has no `test.txt` |
   | `Let a subagent write the file sub.txt.` | `sub.txt` is in the worktree |
   | `/exit`, start Wissetty as before, choose the conversation with `/conversation`, then `Run pwd.` | Still the path of the worktree |
   | `Remove the worktree, but do not commit.` | `Worktree kept, removing it would lose changes`. The directory is still there. |
   | `/worktree remove`, answer `n` | The question lists the files. Nothing is removed. |
   | `Commit your work, then remove the worktree.` | The directory is gone, and `git -C ~/worktree-trial/app branch` still lists `feat/hello` |
   | `Create bye.txt in its own worktree on the branch feat/bye.` | A new directory `app-feat-bye` |
   | In the second terminal `rm -r ~/worktree-trial/app-feat-bye`, then `Create more.txt.` | `Refused`, and `app` has no `more.txt` |
   | `/worktree leave`, then `Create more.txt.` | `more.txt` is in `app` |

3. Delete the trial: `rm -rf ~/worktree-trial`.

Models differ. If a model does not use the tool, write `Use the worktree tool` in the prompt.

## Limits

- This protects against mistakes and is no security boundary. Shell commands and the tools of [MCP servers](../mcp.md) can still write anywhere, also into your directory. The agent is only told not to do that.
- The instructions from `AGENTS.md` and the list of files that the agent gets at the start of a turn come from your directory, not from the worktree.
- Other ignored files, such as build output, are deleted with the worktree without a question.
- A new worktree has no installed dependencies or build output. The agent has to set them up.
- A conversation has one active worktree, and the agent cannot enter an existing one. To start in one, use [`--sandbox`](../usage.md#interactive-tui).
- Only the agent of the main conversation can create or remove a worktree, not its subagents and forks.
- A copy of a conversation works in the same worktree.
- If you interrupt the agent during the creation, a worktree can be left that only `/worktree` lists. Remove it with `git worktree remove`.
- Use `/worktree leave` when the agent is not working. A running turn of another process overwrites it.
- In [restricted mode](../security-and-privacy.md#restricted-mode-and-permission-rules) an absolute path or a `dir` of your directory in a rule does not cover the worktree. Use relative patterns.
- The feature was tried with few real models so far. The automatic tests use scripted answers.

## Background

[Issue #351](https://github.com/aigentist/wissetty/issues/351) and [decision record 0035](../decisions/0035-2026-12-30-agent-worktree.md).
