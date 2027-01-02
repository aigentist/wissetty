# Agents with their own skills

## Objective

Issue #533, the base of #532. An agent can be a directory `agents/<id>/` with `AGENT.md` and `skills/<name>/SKILL.md`. The field `skills` selects shared skills and `agents` the agents it may call: no field means all, `[]` none, a list only these. Its own skills are always available to it and invisible to others. All agents are on one level: an agent calls others and does not contain them. Without the new fields nothing changes.

## Out of Scope

- Commands of an agent (#534), agents inside the directory of an agent, automatic rules for read-only agents.
- Known limits: changed files need a restart; a session can still be resumed by ID from another project; an unknown name in `skills` or `agents` has no effect.

## Status

- Done: all tasks. Agents inside an agent directory were implemented first and removed again, see Decisions
- Next: review by the user, then the pull request with its link in the release notes and the removal of this plan
- Open questions: none

## Implementation Plan

- [x] 1. Add the data to the domain.
  - `AgentDefinition` (`crates/forge_repo/src/agent_definition.rs`) and `Agent` (`crates/forge_domain/src/agent.rs:126`) get `skills: Option<Vec<String>>` and `agents: Option<Vec<AgentId>>`. `Agent` also gets `skills_dir: Option<PathBuf>`, set by the loader and never read from front matter.
  - Test: parsing a file without the fields, with `[]` and with a list.
- [x] 2. Load directories in `crates/forge_repo/src/agent.rs:60`. Depends on 1.
  - Each source gives two batches to the loop in line 72: the single files (`init_agent_dir`, line 121), then the directories with `AGENT.md`. So a directory, valid or not, wins over a file with the same ID. An `AGENT.md` that cannot be read is invalid, not skipped.
  - `DirectoryReaderInfra` (`crates/forge_app/src/infra.rs:424`) gets a method that lists subdirectories without the Git ignore rules, because single files are read that way too. It also finds the own skills in task 5.
  - The `id` in `AGENT.md` must be the name of the directory, otherwise the file is invalid. An invalid one removes earlier definitions with the directory's name; `InvalidDefinition::name()` would return `AGENT`, so the loader passes the name itself.
  - Tests with `load_project` (line 469): precedence between the sources and within one, replacement as a whole in both directions, invalid `AGENT.md` next to a valid file of the same name, directory ignored by Git.
- [x] 3. Select the callable agents. Depends on 2.
  - `Agent::callable_agents` in `crates/forge_domain/src/agent.rs` filters all agents by the field `agents`.
  - Test: no field, `[]` and a list with an unknown name.
- [x] 4. Use the callable agents everywhere. Depends on 3.
  - `ToolRegistry::overview` (`crates/forge_app/src/tool_registry.rs:589`) takes the agent and uses them for the description of `task` and for the agent tools.
  - `call_inner` (line 333) resolves the name for the calling agent before it looks at a session, for `task` and for an agent called as a tool. A name outside the list gives a new error that names the available agents. Forks keep their own check.
  - Remove the cache `tool_agents` (`crates/forge_app/src/agent_executor.rs:246`): it is the same for all agents.
  - The filter by `research_subagent` still only hides `sage` and `agent` in the description of `task`, and not when `agents` names them. Calls are checked only against `agents`.
  - `on_show_tools` (`crates/forge_main/src/ui.rs:2715`) asks for the tools of the shown agent, otherwise `wissetty list tool <id>` is wrong.
  - Tests: two agents see different agents in both descriptions; both ways of calling refuse one outside the list, with and without `session_id`; the tool list without the fields is unchanged.
- [x] 5. Limit the skills. Depends on 1 and 2.
  - `SkillRepository` (`crates/forge_domain/src/repo.rs:173`) gets a method that loads the skills of one directory, with the reading part of `load_skills_from_dir`. It also finds files that Git ignores, as for `AGENT.md`; the walker gets an option for this.
  - `SkillFetchService` (`crates/forge_app/src/services.rs:756`) takes the agent in `list_skills` and `fetch_skill`. Shared skills are filtered by `skills`, and own ones replace shared ones of the same name. Callers: `system_prompt.rs:113` and `tool_executor.rs:532`.
  - Tests: list and fetch for no field, `[]`, a list and an own skill; a skill outside the list gives the existing "not found" error; the prompts of two agents differ.
- [x] 6. Bind a subagent session to its agent. Depends on 4.
  - `Metrics` (`crates/forge_domain/src/session_metrics.rs`) and its record (`crates/forge_repo/src/conversation/conversation_record.rs:936`) get an optional agent ID, like `worktree`. `AgentExecutor::execute` (`agent_executor.rs:275`) sets the ID for a new session and refuses to resume it with another agent. A session without the value resumes as before.
  - Tests: same agent, other agent, old record without the value, save and load.
- [x] 7. Limit the nesting to 3 levels below the main agent. Depends on 4.
  - Replace `is_subagent: bool` in `ForgeApp` (`crates/forge_app/src/app.rs:66`), the orchestrator and `ToolCallContext` with a level; `execute` and `fork` start the next level and return an error beyond 3. The level belongs to the run, not to the session, and does not change the tool list.
  - Tests: level 3 runs, level 4 is refused, a fork counts.
- [x] 8. Document it. Depends on 2 to 7.
  - `docs/customization.md` (directory, fields, precedence, `task` or the name is needed in `tools` to call an agent, and `skill` to load a skill), `docs/tools.md:173` and `docs/releases/v1.4.0.md`.
  - The decisions are in `docs/decisions/2027-01-02-agent-directories.md`. Remove this plan in the last commit.

## Verification Criteria

- No existing snapshot of a prompt or tool description changes.
- `quality_check.py` without arguments passes.
- A trial with `scripts/dev.sh --data` and a temporary directory: `wissetty list tool review` shows only the agents that `review` may call, and its prompt lists only its skills.

## Decisions

- No agents inside the directory of an agent. The user rejected them: an agent calls others, and the field `agents` is enough to limit that.
- Only `task` and an agent called as a tool check the agent of a session. The user may continue any session with the active agent, as today.
- Skills are listed in the prompt and agents in the tool descriptions, where they are today.

## Potential Risks and Mitigations

1. **An agent reaches another one through a path that is not filtered**
   Mitigation: one method answers for descriptions and calls; the tests cover both ways of calling.
