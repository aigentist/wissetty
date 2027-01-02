---
name: create-agent
description: Create or change a custom Wissetty agent, a Markdown file with a system prompt, a list of tools and optional model settings. Use when the user wants a new agent, wants to change an existing one or asks how agent files work.
---

# Create Agent

An agent is a Markdown file: the front matter holds its settings, the text below it is the system prompt.

## 1. Choose the place

- For this project: `<cwd>/.wissetty/agents/<id>.md`, where `<cwd>` is the directory in which Wissetty was started
- For all projects of the user: `{{global_agents_path}}/<id>.md`

Use the project directory unless the user wants the agent everywhere. Files in `<cwd>/.forge/agents` are still read, but do not create new ones there. If an ID exists more than once, the project wins over the user's directory, and both win over the built-in agents `wissetty`, `sage` and `muse`. Look at the existing agents first, so that you do not replace one by accident.

For a variant of an existing agent start from its definition: `wissetty agent show <id>` prints it. Add `--builtin` when the user means the built-in agent, because a file can replace it. Give the variant a new `id` unless the user wants to replace the agent, and keep everything the user does not want to change. If you cannot run commands, read the file of the agent; a built-in agent has none, so ask the user for the output.

## 2. Write the file

```markdown
---
id: reviewer
title: Review changes
description: Reviews code changes and reports problems without editing files
tools:
  - search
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

- Always give `id`, `title`, `description` and `tools`. Only `id` is required, but an agent without `tools` has none, and other agents read the description to decide when to delegate.
- Copy `user_prompt` exactly as shown unless the user wants another template. `{{event.value}}` is the user's message or the text of a custom command; a template without it does not pass this text on. An agent without `user_prompt` receives the text alone, without the date.
- Use lowercase letters, digits and hyphens in the ID, and the same name for the file.
- The system prompt and `user_prompt` are Handlebars templates, so write `{{` only for a variable.

Tools:

| Purpose | Names |
| --- | --- |
| Read | `search`, `read`, `fetch` |
| Change files | `write`, `patch`, `multi_patch`, `undo`, `remove` |
| Run commands | `shell` |
| Organise work | `skill`, `plan`, `todo_write`, `todo_read`, `task` |
| MCP servers | `mcp_*` for all MCP tools, or full names such as `mcp_github_tool_get_issue`, which `wissetty list tool <id>` shows |
| Other agents | the ID of the agent, for example `sage` |

`*` stands for any text in a name. `mcp_github_tool_*` also matches a server named `github_tool_enterprise`, so use full names if the limit matters. An agent can reach the tools of agents it calls: to limit it strictly, also leave out `task` and the IDs of other agents. A file that replaces `wissetty` gets `task` back unless the user sets `subagents = false` in the configuration.

Give the agent only the tools it needs. An agent that must not change anything gets neither the tools that change files nor `shell`.

Optional fields, only when the user needs them:

| Field | Value |
| --- | --- |
| `provider`, `model` | provider ID and model, if they differ from the default |
| `reasoning` | `enabled`, `effort` (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`), `max_tokens`, `exclude` |
| `temperature` | 0 to 2 |
| `top_p` | 0 to 1 |
| `top_k` | 1 to 1000 |
| `max_tokens` | 1 to 100000 |
| `max_requests_per_turn`, `max_tool_failure_per_turn` | limits, whole numbers |
| `custom_rules` | additional rules for the system prompt |
| `tool_supported` | `false` for a model without tool calls |
| `skills` | names of the shared skills it may use, `[]` for none; without the field it has all. Needs `skill` in `tools`. |
| `agents` | IDs of the agents it may call, `[]` for none; without the field it may call all. Needs `task` or the IDs in `tools`. |

Skills that only this agent needs go into its own directory: write `<id>/AGENT.md` instead of `<id>.md`, with the skills in `<id>/skills/<name>/SKILL.md`. The `id` must be the name of the directory.

An agent with `skill` in `tools` sees the names of its skills only if its system prompt contains:

```markdown
{{#if skills}}
{{> wissetty-partial-skill-instructions.md}}
{{/if}}
```

## 3. Write a good system prompt

- Say what the agent does, how it works and what its answer looks like.
- State its limits, for example "Do not edit files".
- Leave out general advice that every model follows anyway.

## 4. Check

Run `wissetty agent list` if you can run commands. The new agent must be in the list. If the file is invalid, a warning names it and the reason, and the agent is missing from the list. Correct the error at once: an invalid file also hides an agent with lower precedence, even a built-in one, whose ID equals the file name.

Tell the user where the file is and how to use the agent after starting Wissetty again: `wissetty --agent <id>`, `/agent` in the interactive mode or `:<id>` in ZSH, Bash or PowerShell.
