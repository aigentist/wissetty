# Agents with their own skills and agents

## Objective

Issue #533, the base of #532. An agent can be a directory `agents/<id>/` with `AGENT.md`, `skills/<name>/SKILL.md` and `agents/<name>.md`. The fields `skills` and `agents` select shared resources: no field means all, `[]` none, a list only these. The agent's own resources are always available to it and invisible to every other agent. Agents without the new fields keep their prompt and tools.

## Out of Scope

- Commands of an agent (#534), calling a private agent from outside, automatic rules for read-only agents.
- Private agents are single files; a directory below `agents/<id>/agents/` is not read.
- Known limits: changed files need a restart; a directory ignored by Git is not found, as for skills; a session can still be resumed by ID from another project; an unknown name in `skills` or `agents` has no effect.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Add the data to the domain.
  - `AgentDefinition` (`crates/forge_repo/src/agent_definition.rs`) and `Agent` (`crates/forge_domain/src/agent.rs:126`) get `skills: Option<Vec<String>>` and `agents: Option<Vec<AgentId>>`. `Agent` also gets `parent: Option<AgentId>` and `skills_dir: Option<PathBuf>`, set by the loader and never read from front matter.
  - Test: parsing a file without the fields, with `[]` and with a list.
- [ ] 2. Load directories in `crates/forge_repo/src/agent.rs:60`. Depends on 1.
  - Each source gives two batches to the loop in line 72: the single files (`init_agent_dir`, line 121), then the directories with `AGENT.md`. So a directory, valid or not, wins over a file with the same ID. An `AGENT.md` that cannot be read is invalid, not skipped.
  - The private agents stay attached to their definition until `resolve_agent_conflicts` (line 159) is done, and become a flat list only then. So a replacement replaces everything.
  - A private agent gets the internal ID `<parent>/<id>` before `apply_subagent_tool_config` (line 193), which has a rule for `wissetty`.
  - The `id` in `AGENT.md` must be the name of the directory, otherwise the file is invalid. An invalid one removes earlier definitions with the directory's name; `InvalidDefinition::name()` would return `AGENT`, so the loader passes the name itself.
  - An invalid private agent is reported and left out, and removes nothing else.
  - Tests with `load_project` (line 469): precedence between the sources and within one, replacement as a whole in both directions, invalid `AGENT.md` next to a valid file of the same name, invalid private agent.
- [ ] 3. Keep private agents out of the shared lists. Depends on 2.
  - `get_agents`, `get_agent_infos` and `get_agent_source` of `crates/forge_services/src/agent_registry.rs:131` return shared agents only. `get_agent` still finds a private one by its internal ID.
  - A new registry method returns the agents that a given agent can call: its own ones, then the shared ones that `agents` allows. An own agent hides a shared one of the same name.
  - A conversation that the user starts with a private agent ends with the existing `AgentNotFound` error.
  - Test: the lists, the lookup and the callable agents for no field, `[]`, a list and a hidden name.
- [ ] 4. Use the callable agents everywhere. Depends on 3.
  - `ToolRegistry::overview` (`crates/forge_app/src/tool_registry.rs:589`) takes the agent and uses them for the description of `task` and for the agent tools. The model sees the short name of a private agent. The `tools` that the description prints for an agent leave out the names of its private agents.
  - `call_inner` (line 333) resolves the name for the calling agent before it looks at a session, for `task` and for an agent called as a tool. A name outside the list gives a new error that names the available agents. Forks keep their own check.
  - Remove the cache `tool_agents` (`crates/forge_app/src/agent_executor.rs:246`): it is the same for all agents.
  - The filter by `research_subagent` still only hides `sage` and `agent` in the description of `task`, and not when `agents` names them. Calls are checked only against `agents`.
  - `on_show_tools` (`crates/forge_main/src/ui.rs:2715`) asks for the tools of the shown agent, otherwise `wissetty list tool <id>` is wrong.
  - Tests: two agents see different agents in both descriptions; both ways of calling refuse one outside the list, with and without `session_id`; the tool list without the fields is unchanged.
- [ ] 5. Limit the skills. Depends on 1 and 2.
  - `SkillRepository` (`crates/forge_domain/src/repo.rs:173`) gets a method that loads the skills of one directory with the existing `load_skills_from_dir`.
  - `SkillFetchService` (`crates/forge_app/src/services.rs:756`) takes the agent in `list_skills` and `fetch_skill`. Shared skills are filtered by `skills`, and own ones replace shared ones of the same name. Callers: `system_prompt.rs:113` and `tool_executor.rs:532`.
  - Tests: list and fetch for no field, `[]`, a list and an own skill; a skill outside the list gives the existing "not found" error; the prompts of two agents differ.
- [ ] 6. Bind a subagent session to its agent. Depends on 4.
  - `Metrics` (`crates/forge_domain/src/session_metrics.rs`) and its record (`crates/forge_repo/src/conversation/conversation_record.rs:936`) get an optional agent ID, like `worktree`. `AgentExecutor::execute` (`agent_executor.rs:275`) sets the internal ID for a new session and refuses to resume it with another agent. A session without the value resumes as before.
  - Tests: same agent, other agent, old record without the value, save and load.
- [ ] 7. Limit the nesting to 3 levels below the main agent. Depends on 4.
  - Replace `is_subagent: bool` in `ForgeApp` (`crates/forge_app/src/app.rs:66`), the orchestrator and `ToolCallContext` with a level; a subagent is a level above 0. `execute` and `fork` start the next level and return an error beyond 3. The tool list does not change with the level, so prompts stay the same.
  - Tests: level 3 runs, level 4 is refused, a fork counts.
- [ ] 8. Document it. Depends on 2 to 7.
  - `docs/customization.md` (directory, fields, precedence, `task` or the name is needed in `tools` to call an agent, and `skill` to load a skill), `docs/tools.md:173` and `docs/releases/v1.4.0.md`.
  - Move the decisions below to `docs/decisions/2027-01-02-agent-directories.md` and remove this plan in the last commit.

## Verification Criteria

- The seven acceptance criteria of #533 each have a test named in tasks 1 to 7, or the page in task 8.
- No existing snapshot of a prompt or tool description changes.
- `quality_check.py` without arguments passes.
- A trial with `scripts/dev.sh --data` and a temporary directory: `wissetty list agent` does not show a private agent, and `wissetty list tool review` shows it for its parent only.

## Decisions

- A private agent has an internal ID with its parent, and the model sees the short name. Two parents can use the same name, and lookups stay unambiguous.
- A private agent sees neither its parent's own skills nor its siblings. Its fields select from the shared resources.
- Only `task` and an agent called as a tool check the agent of a session. The user may continue any session with the active agent, as today. A private agent can never be active, so a check would stop the user from continuing its sessions.
- Skills are listed in the prompt and agents in the tool descriptions, where they are today. No second list is added.
- The level belongs to the run, not to the session, so resuming a session does not change it.

## Potential Risks and Mitigations

1. **An agent reaches another one through a path that is not filtered**
   Mitigation: one registry method answers for descriptions and calls; the tests cover both ways of calling.
2. **Existing sessions or agents change**
   Mitigation: all new values are optional, and the existing snapshots must stay as they are.
3. **Shared IDs that contain `/` look like private ones**
   Mitigation: private agents are recognised by `parent`, not by the text of the ID. A shared agent whose ID is exactly `<parent>/<child>` is a known limit.

## Alternative Approaches

1. A separate registry per agent: every lookup by ID for provider, hooks and compaction would need the parent too.
2. Storing the agent in the `Context` of a session: it describes a request to the model, while `Metrics` already keeps the worktree of a session.
