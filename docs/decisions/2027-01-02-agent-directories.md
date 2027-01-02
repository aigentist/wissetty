# Agents call other agents and do not contain them

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#533](https://github.com/aigentist/wissetty/issues/533)

## Decision

All of this is the experiment [agent environments](../experimental/agent-environments.md), with the setting `agent_environments`. While it is off, agents load, call each other and continue sessions as before. Later parts of [#532](https://github.com/aigentist/wissetty/issues/532) use the same setting.

An agent can be a directory `agents/<id>/` with `AGENT.md` and its own `skills/`. All agents are on one level. The fields `skills` and `agents` select the shared skills that an agent uses and the agents that it calls: no field means all, `[]` none, a list only these. Its own skills are always available to it.

- One function decides which agents an agent can call. The descriptions of the tools, `task` and agents called as tools use it, also for an existing session.
- The `id` in `AGENT.md` is the name of the directory. An invalid `AGENT.md` also hides the definitions that it would replace.
- A subagent session belongs to the agent that started in it. Sessions from before this rule can be continued by any agent.
- Agents run at most 3 levels below the main agent. The level belongs to the run, not to the session, and a fork counts.

## Reasons

- The limits have to hold at the call and not only in the description, because a model can name an agent that it was not shown.
- A session keeps the system prompt and results of its agent. Another agent would continue it with other tools and rules.
- Going back to a definition with lower precedence could give an agent tools that the user has taken away. An invalid file can only be matched by the name of its directory, so a valid one has to use the same name.
- Agents without the new fields keep the same prompt and tools.
- The change touches how agents load, which tools they get and how they work together, so it has to be tried before it is on for everyone.

## Rejected

- **A setting for each part:** the parts only make sense together, and every combination would have to be tested.
- **Agents inside the directory of an agent, visible only to it:** they need a second kind of ID and rules for visibility in every list. The field `agents` is enough to limit calls.
- **Checking the agent when the user continues a session:** the user may continue any session with the active agent, as before.
- **Listing the skills in the description of the tool `skill`:** they stay in the prompt, where they are today.
- **Hiding `task` at the last level:** the tool list would depend on the level and change the prompt cache. An error is enough.

## Consequences

- A changed file needs a restart.
- A name in `skills` or `agents` that does not exist has no effect and gives no warning.
