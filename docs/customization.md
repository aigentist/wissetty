# Customization

You can give Wissetty instructions for your project, define your own agents, save tasks you repeat as skills or commands, and run your own commands with hooks. All of these are text files, so you can keep them in your repository and share them with your team.

## Choose an agent

| Agent | Use it to | Changes files | Tools |
| --- | --- | --- | --- |
| `wissetty` (default) | Do the work | yes | Search, read, write, patch, undo, delete, shell, web pages, skills, task list, sub-agents, MCP |
| `sage` | Research and explain a codebase | no | Search, read, web pages |
| `muse` | Plan before you change anything | only plans in `plans/` | Search, read, web pages, `sage`, MCP |

Start with an agent, or switch during a session:

```bash
wissetty --agent sage        # when starting
wissetty agent list          # all agents, including your own
wissetty list tool sage      # tools of one agent
```

In the interactive mode use `/agent`, `/sage` or `/muse`; in ZSH, Bash or PowerShell use `:agent`, `:sage` or `:muse`.

The `wissetty` agent can hand parts of a task to other agents. Set `subagents = false` in the [configuration](configuration.md#agent-behaviour) to prevent this. These agents know only the text of their task, unless you turn on the experimental [forks](experimental/forks.md).

## Write `AGENTS.md` instructions

`AGENTS.md` holds instructions that every agent receives with each conversation. Use it for things the agent cannot guess from the code:

```markdown
# Project instructions

- Run `make test` before you say that a change is finished.
- Do not edit files in `generated/`.
- Write commit messages in the Conventional Commits style.
```

Wissetty reads these files, from general to specific, and uses all of them:

1. `AGENTS.md` in the data directory, for all your projects
2. `AGENTS.md` in the root of the Git repository
3. `AGENTS.md` in each directory between the root and the current directory
4. `AGENTS.md` in the current directory

For example, if you start Wissetty in `packages/app/`, it also reads `packages/AGENTS.md`. Files in directories below the current one are not read. Outside a Git repository only the first and the last file count.

Keep the files short: their text is part of every request.

## Define an agent

The easiest way is to ask for one: `Create an agent that reviews changes without editing files`. The agent then uses the built-in skill `create-agent`.

To write it yourself, create a Markdown file in `.wissetty/agents/` in your project, or in `agents/` in the data directory for all projects. The text after the front matter is the system prompt.

`.wissetty/agents/reviewer.md`:

```markdown
---
id: reviewer
title: Review changes
description: Reviews code changes and reports problems without editing files
tools:
  - fs_search
  - read
reasoning:
  enabled: true
user_prompt: |-
  <{{event.name}}>{{event.value}}</{{event.name}}>
  <system_date>{{current_date}}</system_date>
---
You review code changes. Report problems by severity, with file and line.
Do not suggest changes of style only.
```

Use it with `wissetty --agent reviewer`, `/agent` or `:reviewer`.

| Field | Meaning |
| --- | --- |
| `id` | Name of the agent, required. The ID of a built-in agent replaces that agent. |
| `title`, `description` | Shown in lists. Other agents read the description to decide when to delegate. |
| `tools` | Tools the agent may use. Without this field it has none. |
| `skills` | Names of the [shared skills](#create-a-skill) the agent may use. Without this field it has all, with `[]` none. |
| `agents` | IDs of the agents it may call. Without this field it may call all, with `[]` none. |
| `provider`, `model` | Provider ID and model, if they differ from the default |
| `user_prompt` | Template for your prompts, optional. Without it the agent receives your message, or the text of a [custom command](#create-and-run-a-custom-command) with its parameters filled in. A template passes this text on with `{{event.value}}`, as in the example. |
| `custom_rules` | Additional rules for the system prompt |
| `reasoning` | `enabled`, `effort`, `max_tokens`, `exclude` |
| `temperature`, `top_p`, `top_k`, `max_tokens` | Settings for the model: `temperature` from 0 to 2, `top_p` from 0 to 1, `top_k` from 1 to 1000, `max_tokens` from 1 to 100000. A value outside the range makes the agent file invalid. |
| `max_requests_per_turn`, `max_tool_failure_per_turn` | Limits |
| `compact` | [Compaction settings](configuration.md#compact-shorten-long-conversations) for this agent. Values that you leave out come from the configuration. |
| `tool_supported` | `false` for models without tool calls |

A model, reasoning or limit setting in the agent file has priority over the same key in the [configuration](configuration.md). The configuration fills in the settings that the file leaves out. For example, an agent with `reasoning.enabled: true` reasons even when the configuration has `reasoning.enabled = false`.

Tool names: `fs_search`, `read`, `write`, `patch`, `multi_patch`, `undo`, `remove`, `shell`, `fetch`, `followup`, `ask_user` ([experimental](experimental/questions.md)), `worktree` ([experimental](experimental/agent-worktree.md)), `skill`, `plan`, `todo_write`, `todo_read`, `task`, `mcp_*` for all MCP tools, and the ID of another agent to call that agent. `*` stands for any text in a name. The old names `search` (for `fs_search`) and capitalized `Read`, `Write`, `Task` are still accepted. What every tool does is described in [Tools](tools.md).

The prompts are [Handlebars](https://handlebarsjs.com/) templates. The built-in agents are good examples: `wissetty agent show sage` prints one.

### Limit the skills and agents

The fields `skills` and `agents` choose what an agent may use, and `tools` must still contain the tool for it: `skill` to load a skill, and `task` or the ID of the other agent to call an agent. For example, this agent loads only the skill `release-notes` and calls only `sage`:

```yaml
tools:
  - read
  - skill
  - task
skills:
  - release-notes
agents:
  - sage
```

- Wissetty checks the lists also when a skill is loaded or an agent is called, and when a [previous session](tools.md#task) continues. A name that does not exist has no effect.
- The lists apply only to this agent. An agent that it calls has its own.
- The field `agents` does not limit experimental [forks](experimental/forks.md), which are copies of the same agent.
- With `skill` in `tools` the agent can load skills, but your own system prompt does not list them by itself. Add these lines to the text of the agent:

  ```markdown
  {{#if skills}}
  {{> wissetty-partial-skill-instructions.md}}
  {{/if}}
  ```

### Give an agent its own skills

An agent can also be a directory with the name of its `id`. The definition is then in `AGENT.md`, with the same fields as above, and the skills that only this agent needs are beside it:

```text
.wissetty/agents/reviewer/
├── AGENT.md
└── skills/
    └── security-check/
        └── SKILL.md
```

- Only this agent sees the skills in its directory. If `tools` contains `skill`, they are always available to it, also with `skills: []`, and replace shared skills with the same name.
- The `id` in `AGENT.md` must be the name of the directory. Otherwise the file is invalid.
- Agents are not put into each other: a directory `agents/` inside it is not read. Create every agent in `.wissetty/agents/` and name it in the field `agents` of those that should call it.

Restart Wissetty after you change the files.

## Change a built-in agent

You can look at the built-in agents and make your own from them, for example one that uses fewer tools. Ask for it, for example `Make a copy of the wissetty agent that uses only the MCP tools of the github server`, or do it yourself:

```bash
mkdir -p .wissetty/agents
wissetty agent show wissetty --builtin > agent.tmp && mv -i agent.tmp .wissetty/agents/github-dev.md
```

`mv -i` asks before it replaces a file. Do not write directly to the final file: the shell empties it before Wissetty starts, and an empty `sage.md` hides the agent `sage`. Without `--builtin` the command prints the agent in use, which can be a file of yours. Save the file as UTF-8; `>` in Windows PowerShell 5 writes UTF-16, which Wissetty cannot read.

Then edit the file:

- **`id`**: a new one adds an agent, here `github-dev`. The same `id` replaces the built-in agent. Give the file the same name as the `id`.
- **`title`, `description`**: say what is different, because other agents decide by the description when to delegate.
- **`tools`**: remove what the agent should not use.

A copy does not receive later improvements of the built-in agent. After an update compare them: `wissetty agent show wissetty --builtin | diff - .wissetty/agents/github-dev.md`.

### Limit the MCP tools

The agents `wissetty` and `muse` have `mcp_*` in `tools`, so they get the tools of every MCP server. The descriptions of all these tools are part of every request. In your copy remove `mcp_*`, or replace it with the tools you need:

```yaml
tools:
  - read
  - shell
  - mcp_github_tool_get_issue
  - mcp_github_tool_list_issues
```

`wissetty list tool <id>` shows the full names and which tools the agent may use. It needs a configured default model.

- `mcp_github_tool_*` selects by name and is not a boundary between servers: it also matches the tools of a server named `github_tool_enterprise`. Full names are exact.
- Names have to be unique across all servers. Characters other than letters and digits become `_`, so the servers `sales-prod` and `sales_prod` get the same names, and only one of two tools with the same name is kept. Rename one of the servers.
- The list applies only to this agent. An agent it calls has its own tools, so also remove `task` and the IDs of other agents, or limit them with the field [`agents`](#limit-the-skills-and-agents). If your file replaces `wissetty` itself, set `subagents = false` in the [configuration](configuration.md#agent-behaviour) too, because `task` is otherwise added again.

## Create a skill

A skill is a guide for one kind of task. The agent sees the names and descriptions of all skills, unless its field [`skills`](#limit-the-skills-and-agents) limits them, and loads the full text only when a task needs it. A skill for a single agent can be [in its directory](#give-an-agent-its-own-skills).

The easiest way is to ask for one: `Create a skill that writes our release notes`. The agent then uses the built-in skill `create-skill`.

To write it yourself, create a directory with a `SKILL.md`, for example `.wissetty/skills/release-notes/SKILL.md`:

```markdown
---
name: release-notes
description: Write release notes from the commits since the last tag
---
1. Find the last tag with `git describe --tags --abbrev=0`.
2. Group the commits since that tag into features, fixes and other changes.
3. Write one sentence per change, for users and not for developers.
```

Other files in the directory, such as scripts or templates, are listed for the agent, and the text can refer to them.

Then ask for the task, or name the skill: `Use the release-notes skill`. `wissetty list skill` shows all shared skills, and `wissetty list skill --custom` only those that are not built in. Skills in the directory of an agent are not listed.

Skills that other tools install into `.agents/skills` in the project or `~/.agents/skills` work too, as long as they are real files: Wissetty does not follow linked directories and skips directories that Git ignores.

### Built-in skills

| Skill | Use it to |
| --- | --- |
| `create-skill` | Write a new skill |
| `create-agent` | Write a new [agent](#define-an-agent) |
| `create-command` | Write a new [command](#create-and-run-a-custom-command) |
| `create-plan` | Write a small plan to `plans/`, check its structure and, if you ask for it, have it reviewed |
| `customize-prompt` | Show the status [in your own shell prompt](prompt.md). It asks before it changes your shell files and makes a copy of each |
| `execute-plan` | Carry out or continue a plan from `plans/` |

A skill of your own with the same name replaces the built-in one.

`create-plan` comes with a script and an example. Wissetty writes them to `builtin_skills/` in the data directory when the agent loads the skill. If that fails, for example because every user can write to the data directory, the skill works without them and the [log](troubleshooting.md#collect-and-redact-logs) says why. You can delete `builtin_skills/`, best between two sessions: it is created again the next time the skill is loaded.

### More skills, agents and commands

[wissetty-extras](https://github.com/aigentist/wissetty-extras) has files that are useful in any project and that you can change as you like:

- skills, for example to resolve merge conflicts or to work through review comments,
- the agents `reviewer` and `test-writer`,
- the commands `check`, `review` and `fixme`.

Its README says how to install them.

## Create and run a custom command

A command is a prompt you can call by name. Ask for one, for example `Create a command that checks whether my changes are ready to commit`, or create a Markdown file in `.wissetty/commands/` yourself, for example `.wissetty/commands/check.md`:

```markdown
---
name: check
description: Check whether the code is ready to be committed
---
Run the formatter, the linter and the tests of this project.
Fix every problem they report, then tell me what you changed.
```

Always give both `name` and `description`.

```bash
wissetty cmd list --custom
wissetty cmd execute check
```

In the interactive mode type `/check`, and in ZSH, Bash or PowerShell `:check`.

Text after the name is added to the end of the saved prompt: `/check only the docs`. To put it somewhere else, write `{{parameters}}` in the prompt:

```markdown
Review {{#if parameters}}{{parameters}}{{else}}all changes{{/if}} and list the problems you find.
```

If any `{{…}}` in the prompt mentions `parameters`, nothing is added to the end, so print the text yourself. To show such a tag to the agent as an example, write a backslash before it: `\{{parameters}}`.

An agent or command file that is invalid, for example because of an error in the front matter, is left out, and a warning on stderr names the file and the reason. All other files still load. An agent or command of the same name with lower precedence is left out too, even a built-in one, so that you never get a different agent than you expect, for example one with more tools. Two limits:

- Wissetty cannot read the `id` or `name` in an invalid file and goes by the file name, or for an `AGENT.md` by the name of its directory. Give the file the same name as its `id` or `name`.
- With the shell plugin you do not see the warning; it only says that the command was not found. Run `wissetty cmd list --custom` or `wissetty agent list` to see it.

## Run your own commands with hooks

A hook is a command that Wissetty runs at a fixed point, for example before every shell command. Unlike an instruction in `AGENTS.md`, it does not depend on the model. It can block the action, change a shell command or give the agent more information.

| Event | Runs | A block |
| --- | --- | --- |
| `PreToolUse` | before a tool, also before the [permission rules](security-and-privacy.md#restricted-mode-and-permission-rules) are checked | The tool does not run, and the agent gets the reason |
| `PostToolUse` | after a tool that ran without an error | Undoes nothing; the agent gets the reason with the result |
| `UserPromptSubmit` | when you send a prompt or a custom command | The prompt is not sent or saved, and you see the reason |
| `Stop` | when the agent has finished its answer | The agent gets the reason and continues, at most 8 times per prompt |

The tool events also run for sub-agents. The other two run only for your own prompts. `Stop` does not run when a limit ends the turn.

Write hooks to `hooks.json` in the data directory for all projects, or to `.wissetty/hooks.json` in the project. If both files exist, both are used, yours first. This example blocks `git push` and lets the agent continue until the tests pass:

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "shell",
        "hooks": [
          { "type": "command", "command": ".wissetty/hooks/no-push.sh", "timeout": 10, "onFailure": "block" }
        ]
      }
    ],
    "Stop": [
      { "hooks": [{ "type": "command", "command": "make test >&2 || exit 2" }] }
    ]
  }
}
```

`.wissetty/hooks/no-push.sh`, which needs `jq` and has to be executable:

```sh
#!/bin/sh
if jq -r '.tool_input.command' | grep -q 'git push'; then
  echo "Do not push. Ask the user to do it." >&2
  exit 2
fi
```

| Field | Meaning |
| --- | --- |
| `matcher` | Tools for which the hooks run; only for the tool events. Empty or `*` means all. Names can be separated by `\|` or a comma. A text with other characters, such as `mcp_github_.*`, is a regular expression. Case does not matter. |
| `type` | Always `command` |
| `command` | Command line for the shell that the [`shell` tool](tools.md) uses, also on Windows. It runs in the current directory. |
| `timeout` | Time limit in seconds, 600 by default |
| `onFailure` | `warn` (default) or `block`: what happens when the hook fails |

[Tools](tools.md) lists the names of the tools. MCP tools are named `mcp_<server>_tool_<tool>`. `Bash` also stands for `shell`, `Edit` for `patch` and `multi_patch`, and `Write` for `write`.

### What a hook receives

The command gets a JSON object on standard input:

| Field | Events |
| --- | --- |
| `hook_event_name`, `session_id`, `cwd`, `agent_type` | all |
| `tool_name`, `tool_input`, `tool_use_id` | `PreToolUse`, `PostToolUse` |
| `tool_response`: the result as text | `PostToolUse` |
| `prompt`: your prompt, or the name and parameters of a command, with piped text | `UserPromptSubmit` |
| `last_assistant_message` | `Stop` |
| `stop_hook_active`: `true` if a hook has already made the agent continue | `Stop` |

While the agent works in [its own worktree](experimental/agent-worktree.md), `cwd` is the worktree for all events. The command of the hook still runs in the directory of the session.

### What a hook can answer

| Exit code | Meaning |
| --- | --- |
| `0` | Go on. The output can be one of the JSON objects below. For `UserPromptSubmit`, plain text is added to the prompt. |
| `2` | Block. The error output is the reason. |
| other | The hook failed, as with a timeout. You see a warning and the action goes on, unless `onFailure` is `block`. |

```json
{ "decision": "block", "reason": "Run the linter first" }
```

```json
{
  "hookSpecificOutput": {
    "permissionDecision": "deny",
    "permissionDecisionReason": "This directory is generated",
    "additionalContext": "The sources are in schema/"
  }
}
```

`additionalContext` is text for the agent. A `Stop` hook can use it only together with a block. The decision `allow` does not skip a permission rule. Reasons and context are cut to 10,000 characters.

A `PreToolUse` hook can also replace the command of the `shell` tool, for example to run it through a program that shortens the output:

```json
{ "hookSpecificOutput": { "updatedInput": { "command": "wrapper git status" } } }
```

- Only `command` can change. Other fields of the input can be left out or returned as they were. Any other change, or one for another tool or event, counts as a failed hook.
- Every hook gets the original command. If several change it, the last one counts, and a block still stops the tool.
- `PostToolUse` hooks get the command that ran.
- The permission rules are checked for [both commands](security-and-privacy.md#commands-changed-by-a-hook).

External tools that have been tried with Wissetty, through hooks or as an MCP server, are in the [list of integrations](https://github.com/aigentist/wissetty-extras/blob/main/integrations/README.md).

An event can have any number of hooks, as several entries in one `hooks` list or in several groups. They run one after another in the order of the file, those from the data directory before those of the project. The first block ends the event, and the hooks after it do not run.

### Hooks from Claude Code

The format is that of Claude Code, but not everything is supported:

- Hooks with other events, other types than `command`, or the fields `if`, `args`, `shell`, `async` or `asyncRewake` are skipped with a warning. Other unknown fields are ignored.
- The answers `ask`, `defer`, a changed tool output, `continue: false` and an `updatedInput` that changes more than a shell command count as a failed hook.
- MCP tools have other names, so change matchers such as `mcp__github__search`.

### List hooks

`/hooks`, `:hooks` in your shell and `wissetty list hook` list the hooks of each file. Those of one event are in the order in which they run. The list runs no hook and asks nothing. The status says whether a hook runs:

| Status | Meaning |
| --- | --- |
| `● active` | It runs |
| `○ inactive (not accepted yet)` | Wissetty asks you before it runs |
| `○ inactive (rejected)` | You rejected it |
| `○ inactive (disable_hooks)` | The setting `disable_hooks` turns all hooks off |

A command with several lines keeps them. `wissetty list hook --porcelain` prints one line for every hook, with `\n` for a line break, and shortens long commands.

Entries that Wissetty skips are shown as warnings with the reason. The list shows the files as they are now, also when a running session still uses the hooks it has read before.

### Edit hooks

`/hooks-edit`, `:hooks-edit` in your shell and `wissetty hook edit` ask whether you want to edit the hooks of the project or those for all projects, and open the file in your editor. A missing file is created. After you close the editor, the list shows the hooks and any mistakes.

### Trust and changes

Wissetty asks before it runs the hooks of a project. The question shows the number of hooks and their events. `Review one by one` is selected at first, and `Finish review` for each hook. Choose `Accept all`, `Reject all` or `Review one by one`, which shows every hook with its complete command, its number and how many are undecided. There you accept or reject the hook, skip to the next or go back to the previous one, also to change an answer. Skipped hooks come back after the last one, and the review ends when every hook has an answer. `Finish review` or Esc ends it earlier and keeps the answers so far; your prompt still runs, without the hooks that have no answer. Every hook has its own answer, so after a change you are asked only about the hooks that are new or changed. To be asked again about the others, remove the project from `.hook_trust.json` in the data directory, where the answers are saved. Without an answer, for example in a script without a terminal, a hook of the project does not run, and a warning says so. Your answer does not cover the scripts that the hooks run: they can change without a new question.

The files are read once, so restart Wissetty after a change. To turn all hooks off, set [`disable_hooks`](configuration.md#agent-behaviour).

## Discovery and precedence

If the same name exists more than once, the entry closest to the top of this list is used:

| Agents and commands | Skills |
| --- | --- |
| `.wissetty/agents`, `.wissetty/commands` in the project | `.wissetty/skills` in the project |
| `.forge/agents`, `.forge/commands` in the project | `.forge/skills` in the project |
| `agents`, `commands` in the data directory | `.agents/skills` in the project |
| built in | `~/.agents/skills` |
| | `skills` in the data directory |
| | built in |

"In the project" means the directory in which you start Wissetty. The data directory is usually `~/.wissetty`, see [Find your configuration](configuration.md#find-your-configuration).

In the same place, the [directory of an agent](#give-an-agent-its-own-skills) is used before a file with the same ID. The entry that is used replaces the others as a whole: the skills in the directory of a replaced agent are not available. An invalid `AGENT.md` does not bring back a replaced agent.

Agents, skills, commands and `AGENTS.md` from a repository influence what the agent does on your machine, and Wissetty does not ask before it uses them. Read them before you start Wissetty in a project you do not trust.
