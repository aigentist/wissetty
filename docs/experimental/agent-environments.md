# Agent environments

An agent can have its own skills, and you choose which shared skills it uses and which other agents it calls. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn agent environments on or off

Choose **Agent environments** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file above the first line that starts with `[`:

```toml
agent_environments = true
```

For one start, use the variable:

```bash
WISSETTY_AGENT_ENVIRONMENTS=true wissetty
```

While it is off, Wissetty ignores the directories and the fields on this page, and agents call each other as before. An agent that is a single file then works without its limits, and an agent that is a directory is missing.

## Limit the skills and agents

Two more fields in the front matter of an [agent](../customization.md#define-an-agent) choose what it may use:

| Field | Meaning |
| --- | --- |
| `skills` | Names of the [shared skills](../customization.md#create-a-skill) the agent may use. Without this field it has all, with `[]` none. |
| `agents` | IDs of the agents it may call. Without this field it may call all, with `[]` none. |

`tools` must still contain the tool for it: `skill` to load a skill, and `task` or the ID of the other agent to call an agent. For example, this agent loads only the skill `release-notes` and calls only `sage`:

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

- Wissetty checks the lists also when a skill is loaded or an agent is called, and when a [previous session](../tools.md#task) continues.
- The lists apply only to this agent. An agent that it calls has its own.
- The field `agents` does not limit experimental [forks](forks.md), which are copies of the same agent.
- An agent that names `sage` in `agents` gets it suggested for delegated work also with [`research_subagent = false`](../configuration.md#agent-behaviour).
- With `skill` in `tools` the agent can load skills, but your own system prompt does not list them by itself. Add these lines to the text of the agent:

  ```markdown
  {{#if skills}}
  {{> wissetty-partial-skill-instructions.md}}
  {{/if}}
  ```

## Give an agent its own skills

An agent can also be a directory with the name of its `id`. The definition is then in `AGENT.md`, with the same fields as in a single file, and the skills that only this agent needs are beside it:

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

Directories work in all [places for agents](../customization.md#discovery-and-precedence). In the same place, the directory is used before a file with the same ID. The entry that is used replaces the others as a whole: the skills in the directory of a replaced agent are not available. An [invalid](../customization.md#create-and-run-a-custom-command) `AGENT.md` is left out with a warning and does not bring back a replaced agent.

## Agents that call agents

These rules apply to all agents while the experiment is on:

- **Sessions:** an agent can continue a session only with the `agent_id` that it was started with. Sessions that were started without the experiment have no such limit, and you can continue any session yourself with any agent.
- **Levels:** an agent that was called can call others, at most 3 levels below the main agent. A fork counts as a level too. A call beyond that gives the calling agent an error.

## Limits

- Restart Wissetty after you change the files.
- A name in `skills` or `agents` that does not exist has no effect and gives no warning.
- `wissetty list skill` shows only the shared skills.
- The built-in skill `create-agent` does not know the fields and directories yet. Name this page when you ask the agent for them.
- It was not tried on macOS and Windows.

## Background

[Decision about agents that call other agents](../decisions/2027-01-02-agent-directories.md), [issue #532](https://github.com/aigentist/wissetty/issues/532), [issue #533](https://github.com/aigentist/wissetty/issues/533)
