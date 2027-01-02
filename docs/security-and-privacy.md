# Security and privacy

## What Wissetty can access

The agent works with the rights of your user account. It can read and change every file you can, run any command you can, and open web pages. **By default it does this without asking.** There is no built-in sandbox.

The `fetch` tool, which `sage` and `muse` have too, also reaches `localhost`, your local network and the metadata service of a cloud machine (`169.254.169.254`). To rule this out, run Wissetty where these addresses cannot be reached.

An MCP server that you sign in to names the server that handles the login. This can be an address in your local network, and Wissetty then [sends OAuth requests there](mcp.md#authenticate-with-oauth). Sign in only to servers you trust.

Ways to limit the risk:

- Keep your work in Git and review the changes before you commit.
- Use `sage` for questions. It has no tools that change files or run commands.
- Use `--sandbox <name>` to keep changes in a separate Git worktree. This separates files and branches; it does not limit access.
- With the experimental [agent for editors](experimental/acp.md), your editor starts Wissetty, chooses its directory, can add MCP servers, can read your saved conversations of all directories and answers the permission questions. Some editors accept these questions without asking you.
- With the experimental [worktree for the agent](experimental/agent-worktree.md), the file tools cannot change your working copy while the agent works in a worktree. Shell commands and MCP tools still can.
- Turn on [restricted mode](#restricted-mode-and-permission-rules), so that Wissetty asks before it changes files or runs commands.
- For real isolation, run Wissetty in a container, a virtual machine or a separate user account.

Text from files, web pages, MCP servers and, if you [send it](zsh.md#terminal-output-in-tmux), your terminal can contain instructions meant to mislead the model. Be careful with projects you do not trust: their `AGENTS.md`, agents, skills and commands are used without a question, and a `.env` file can change settings, except [those that could run code, redirect traffic or write to your files](configuration.md#environment-variables-and-env). Only a project's [MCP servers](mcp.md#trust-a-project-server) and [hooks](customization.md#trust-and-changes) need your approval.

## Restricted mode and permission rules

Restricted mode is off by default. It protects against mistakes, but it is not a security boundary: for real isolation use a container or a virtual machine.

Wissetty asks once whether to turn it on, after you choose a model for the first time in a terminal. It does not ask if a model or `restricted` is already set in the configuration file or in your environment. A `.env` file with `WISSETTY_RESTRICTED` does not replace the answer, because it belongs to one project. If you cancel the question, the model is not saved either and the question comes again with the next choice. If a command such as `wissetty config set model` saves the first model, there is no question and restricted mode stays off.

You can turn it on or off at any time in the [configuration file](configuration.md):

```toml
restricted = true
```

Or switch it with a command, which saves the new state in the configuration file:

- `/restricted` in the [interactive mode](usage.md), `:restricted` in [your shell](zsh.md) or `wissetty restricted` changes the state to the other one and shows it.
- With `on` or `off`, for example `:restricted on`, the command sets it.

In the interactive mode the new state applies from the next tool call, in the shell from the next prompt. After `off` the agent no longer asks before it changes files or runs commands.

The variable `WISSETTY_RESTRICTED`, for example from a `.env` file of the project, can say something else. Within a session of the interactive mode your choice takes precedence, and the variable applies again at the next start. In the shell every prompt is a new start, so the variable always takes precedence there. In both cases a message names it. Other sessions that already run may keep their state until you restart them.

Wissetty then checks tools against `permissions.yaml` in the data directory. If the file does not exist, Wissetty creates it with one rule that allows reading, and asks about everything else: changing files, commands, web pages and MCP tools. Reading includes files with secrets, such as `.env`, unless you add a `deny` rule.

**An existing `permissions.yaml` is not changed.** Files created by ForgeCode or an earlier build of Wissetty can allow everything, and then restricted mode has no effect. [Look at the rules](#see-and-change-the-rules) and remove the `allow` rules you do not want. To start again with the new rules, delete the file, which also removes your own rules.

This example allows reading and a few commands, protects `.env` files, and asks about the rest:

```yaml
policies:
  - permission: allow
    rule:
      read: "**/*"
  - permission: allow
    rule:
      command: "git status"
  - permission: allow
    rule:
      command: "cargo test"
  - permission: deny
    rule:
      read: "**/.env*"
  - permission: deny
    rule:
      write: "**/.env*"
```

`permission` is `allow`, `deny` or `confirm`. A rule has one of these patterns:

| Pattern | Applies to |
| --- | --- |
| `read` | Reading and searching files |
| `write` | Creating, changing and deleting files |
| `command` | Shell commands. The pattern must match the whole command line. |
| `url` | Web pages. The pattern must match the whole address, for example `https://example.com/*`. |
| `mcp` | Tools of MCP servers, by name: `mcp_<server>_tool_<tool>`, in lower case with `_` in place of other characters. `mcp_github_tool_*` covers all tools of the server `github`, but also those of a server named `github_tool_enterprise`. |

[Tools](tools.md) lists which tool is checked against which pattern, and which ones the rules do not cover.

Add `dir` to a rule to apply it only when the current directory matches. For a command this is the directory it runs in. In patterns `*` stands for any text. An invalid pattern, for example one with an unclosed `[`, never matches, and Wissetty does not warn about it. Try a `deny` rule before you rely on it.

An `allow` rule with a wildcard, such as `git status*`, does not allow a command line that contains `;`, `&`, `|`, `<`, `>`, `` ` ``, `(` or a line break, because these can run another command or write to a file. If no other rule matches, Wissetty asks, also for harmless ones such as `git commit -m "a; b"`. Exact commands and the pattern `*` alone are not affected, and `deny` and `confirm` rules still match. Prefer exact commands anyway: many programs can run others through their arguments, so `git *` is not a safe rule.

How file paths are matched:

- A pattern can be relative to the current directory, such as `src/**`, or absolute. How the agent wrote the path makes no difference. `.` and `..` are resolved in the path as it is written, before symbolic links, also when a tool opens the file. Do not use `..` in a pattern, because it never matches.
- For a symbolic link, the link and the file it leads to are both checked, and the stricter result counts. A link that is replaced between the check and the operation is not noticed.

For a web page, the address that the agent asks for is checked. `fetch` follows redirects only within the same scheme, host and port. For any other target the agent gets the address and has to fetch it with a new call, which is checked again. A redirect within a site is not checked, so a rule for single pages of a site can be bypassed.

How a decision is made:

1. If a matching policy says `deny` or `confirm`, that applies, even if another one allows it. If several match, `deny` wins over `confirm`. The order in the file makes no difference.
2. Otherwise a matching `allow` applies.
3. If nothing matches, Wissetty asks.

When it asks, you can accept, reject, or accept and remember. Without a terminal it cannot ask, and the action is rejected. The agent is told that permission was denied. Agents that work in parallel ask one after another.

"Accept and Remember" adds an `allow` rule to the file. This answer is missing when such a rule would not prevent the same question the next time. The rule covers:

- **a command:** exactly this command line in exactly this directory. With other arguments, in another project or in a subdirectory Wissetty asks again. To allow the command everywhere, remove `dir` from the rule. If the agent names the directory through a symbolic link, Wissetty asks every time.
- **a web page:** all pages with the same scheme, host and port, in every directory
- **an MCP tool:** this one tool with any arguments, in every directory
- **a file in the current directory or below it:** all files there with the same extension. Reading and changing are remembered separately. Another project or worktree has its own rules. A file without an extension and a link that leads out of the directory are not remembered.
- **a file elsewhere:** only this file, if its name has an extension

Wissetty 1.3.0 and earlier remembered a file as `*.<extension>`, such as `write: "*.rs"`, which applies to every directory. These rules are not changed. Remove the ones you do not want.

ForgeCode remembered commands with a `*` at the end, such as `git status*`. If you took over its `permissions.yaml`, these rules still allow any arguments. Replace them with exact commands.

A `permissions.yaml` written before the `mcp` rule existed, or taken over from ForgeCode, has no rule for MCP tools, so restricted mode asks about them. To allow all of them as before, add:

```yaml
  - permission: allow
    rule:
      mcp: "*"
```

Policies can be combined into groups:

| Group | Result |
| --- | --- |
| `all` | Applies only if every policy in it matches. The strictest result counts: `deny`, then `confirm`, then `allow`. Otherwise the group is skipped. |
| `any` | The first policy in it that matches |
| `not` | Reverses a policy that matches: `allow` becomes `deny`, `deny` becomes `allow`, and `confirm` becomes `deny`. If the policy does not match, `not` does not apply either, and an `all` group around it is skipped. |

This group asks before a file in `migrations/` is changed while you are in a production checkout:

```yaml
policies:
  - all:
      - permission: allow
        rule:
          write: "**/*"
          dir: "**/production*"
      - permission: confirm
        rule:
          write: "**/migrations/**"
```

The rules do **not** cover:

- [hooks](customization.md#run-your-own-commands-with-hooks): their commands run without a question. A hook can block a tool, but not allow what a rule denies. It can also [change a shell command](#commands-changed-by-a-hook).
- undoing a change and plans written to `plans/`, except in the [data directory](#files-of-wissetty), skills, the task list, questions to you (`followup`, `ask_user`) and starting another agent (`task`). The tools that the other agent uses are checked.
- files you attach with `@[…]` and commands you run yourself with `!`

The rules check the tool, not its effect. An allowed command can read a file that a `read` rule denies, and a search in a directory can show lines from such a file. This includes hidden files such as `.env`; the search of a directory leaves them out only when an ignore rule, such as in `.gitignore`, excludes them. Treat restricted mode as a safeguard against mistakes, not as a security boundary.

### See and change the rules

| Interactive mode | Shell plugins | Command | What it does |
| --- | --- | --- | --- |
| `/permissions` | `:permissions` | `wissetty list permission` | Lists the rules, the strictest first. It never creates or changes the file. |
| `/permissions-edit` | `:permissions-edit` | `wissetty permission edit` | Opens `permissions.yaml` in your editor and then lists the rules, or shows the mistake in the file. If the file does not exist, Wissetty creates it with the default rule first. |
| `/permissions-remove` | `:permissions-remove` | `wissetty permission remove` | Lets you choose one rule, shows it in full and removes it after you confirm. The other rules stay. |

A change applies from the next tool call, also in a session that is already running. The commands work while restricted mode is off too, and the list then says that the rules are not used.

- Removing a rule writes the file again, so comments in it are lost. "Accept and Remember" does the same.
- A group of rules with `all`, `any` or `not` is listed as JSON and can only be removed as a whole.
- Rules that occur twice in the file are listed once.
- Be careful when you remove a `deny` or `confirm` rule: an `allow` rule can then apply without a question.

For scripts, `wissetty list permission --porcelain` prints the columns permission, type, directory and pattern. The directory and the pattern are JSON strings, and `-` stands for a missing value. Messages go to stderr.

### Files of Wissetty

In restricted mode the file tools of the agent cannot freely change the [data directory](#credentials-conversations-and-logs-on-disk), whatever your `allow` rules say:

- **Settings and credentials** are refused without a question: `permissions.yaml`, `.wissetty.toml`, `.forge.toml`, `.config.json`, `provider.json`, `hooks.json`, `.hook_trust.json`, `.mcp.json`, `.mcp_trust.json`, `.credentials.json` and `.mcp-credentials.json`. Change them yourself or with the commands of Wissetty.
- **Everything else there**, such as agents, skills and `AGENTS.md`, is asked about every time. A `deny` rule still refuses it.

This also applies to a symbolic link that leads to such a file, and to the target if the file itself is a link. It does not apply to shell commands: a command that you allow can change these files.

### Commands changed by a hook

A [hook](customization.md#what-a-hook-can-answer) can replace a shell command, for example `git push` with `wrapper git push`. The rules then work like this:

- They decide about the original command, so your existing rules keep their meaning.
- A rule that matches the changed command counts too, and the stricter decision wins.
- If no rule matches the changed command, the decision about the original one applies. A hook can therefore replace an allowed command with one that no rule names. Use only hooks you trust.
- A question names both commands. "Accept and Remember" saves the original one. This answer is missing if a rule asks about the changed command.

The agent can also write such a command itself. Then there is no original command, and a `deny` for `git push*` does not match `wrapper git push`, but one for `*git push*` does. An `allow` for every command of a wrapper, such as `wrapper *`, allows whatever the wrapper can run.

## Data sent to providers and tools

Wissetty has no telemetry and no server of its own. Your prompts go directly to the provider of the model you use, and its terms apply. A request can contain:

- your prompts, attached files and piped text
- everything the agent has read in the conversation: files, search results, command output, web pages, answers of subagents and results from MCP servers
- your operating system, shell, home directory and current directory, the names of the files in it, and statistics of the file types in the Git repository
- the reasons and texts that your [hooks](customization.md#what-a-hook-can-answer) return
- your `AGENTS.md` files, and the names and descriptions of your skills
- with the shell plugin, your last commands and their exit codes, unless you turn this off in [ZSH](zsh.md#terminal-context), [Bash](bash.md#terminal-context) or [PowerShell](powershell.md#terminal-context)
- the last lines of your tmux pane, with everything a command printed there, only if you [turn this on](zsh.md#terminal-output-in-tmux) for ZSH or Bash
- a random ID of the conversation, which some providers need or use for their cache. Each commit message, each command suggestion and each run of `wissetty data` gets its own ID

The [status in the terminal](usage.md#status-in-the-terminal) contains only the state and the name `wissetty`, never prompts, commands or answers.

Separate requests create the title of a conversation, commit messages (the diff, the branch name and recent commit subjects) and command suggestions. With the experiment [Summary by the model](experimental/model-summary.md), `/compact` sends one too, with the whole conversation.

Each request of a conversation goes to the provider of the current agent and contains the earlier messages, also those that were written while you used another provider.

Wissetty also connects to:

- the provider for its model list and login
- web pages that the agent opens. The request comes from your computer, and `robots.txt` is respected.
- the MCP servers you configured

With the experiment [Images in the terminal](experimental/images.md), Wissetty sends the images of the conversation to your terminal, also over SSH. An image on the internet is not downloaded. The tmux setting for this lets every program in a visible pane send any control sequence to the terminal.

[Notifications](configuration.md#notifications) go to your terminal, also over SSH. Their text only names the event and has no part of the conversation.

Over SSH, `/copy` and `:copy` send the last answer to your terminal. The tmux setting for this also gives other programs access to the clipboard, see [Copy over SSH](zsh.md#copy-over-ssh).

With a [local model server](providers.md#sign-in-and-out) your prompts stay on your machine or network.

## Credentials, conversations, and logs on disk

Everything is stored in the data directory, usually `~/.wissetty`. [Find your configuration](configuration.md#find-your-configuration) explains how it is chosen.

| File or directory | Content |
| --- | --- |
| `.credentials.json` | API keys and login tokens, not encrypted. On Linux and macOS readable only by you; on Windows the file gets the permissions of the directory |
| `.mcp-credentials.json` | Tokens for MCP servers, protected in the same way |
| `.wissetty.db` | Conversations, including file contents, command output and terminal text the agent saw, the messages that a compaction replaced by a summary, and the paths of the directories you worked in. Each [fork](experimental/forks.md) stores its own copy of the conversation |
| `.wissetty_history` | Prompts you typed in the interactive mode |
| `snapshots/` | Earlier versions of files the agent changed, and markers for files it created, used to undo changes |
| `pasted-images/` | Images you attached with the experiment [Images from the clipboard](experimental/paste-image.md), protected in the same way as `.credentials.json`. An image older than 7 days is deleted at the next start; if you sent it, it stays in the conversation |
| `logs/` | Logs, kept for 7 days |
| `cache/` | Remembered lists of models and MCP tools |
| `builtin_skills/` | Scripts and examples of the [built-in skills](customization.md#built-in-skills), written again each time the agent loads such a skill |
| `.wissetty.toml`, `permissions.yaml`, `.mcp.json`, `.mcp_trust.json`, `hooks.json`, `.hook_trust.json` | Settings |

The full text of a long [MCP result](mcp.md#what-the-agent-gets-from-a-tool) is saved outside this directory, in a `forge_mcp_…` file in the system's temporary directory. Wissetty does not delete it.

Protect the data directory and its backups like your SSH keys. Wissetty does not check access rules (ACLs) that were set by hand on the data directory. If such rules let other accounts write there, those accounts can also change your skills, scripts and settings.

Do not commit exported conversations (`…-dump.json`, `…-dump.html`) before you have checked them.

Delete a conversation with `wissetty conversation delete <id>`, or with `:conversation-delete` in the shell and `/conversation-delete` in the interactive mode, in the directory it belongs to. This also deletes the messages that compactions replaced. The path of that directory stays in the database. Sign out with `wissetty provider logout`. To delete everything, see [Uninstall](getting-started.md#uninstall-and-manage-local-data).

## Report a vulnerability

Do not open a public issue. Follow the [security policy](../SECURITY.md).
