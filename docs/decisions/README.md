# Decisions

Decisions that explain why the project is the way it is, in the order in which they were made. Each record is one short page: the decision, the reasons and what was rejected. How Wissetty works is described in the [documentation](../README.md), not here.

| No. | Date | Decision | Status | Source |
| --- | --- | --- | --- | --- |
| 0001 | 2026-12-25 | [Old ForgeCode names keep working](0001-2026-12-25-forgecode-names.md) | in force | [#18](https://github.com/aigentist/wissetty/pull/18) |
| 0002 | 2026-12-26 | [The agent does not ask by default](0002-2026-12-26-permissions-off-by-default.md) | replaced by [0012](0012-2026-12-27-restricted-mode-asks.md) | [#78](https://github.com/aigentist/wissetty/pull/78) |
| 0003 | 2026-12-26 | [Plans live on branches](0003-2026-12-26-plans-on-branches.md) | in force | [#77](https://github.com/aigentist/wissetty/pull/77), [#78](https://github.com/aigentist/wissetty/pull/78) |
| 0004 | 2026-12-26 | [The database stores workspace paths](0004-2026-12-26-workspace-paths.md) | in force | [#96](https://github.com/aigentist/wissetty/pull/96), [#97](https://github.com/aigentist/wissetty/pull/97) |
| 0005 | 2026-12-26 | [The new MCP protocol is set explicitly](0005-2026-12-26-mcp-protocol-version.md) | in force | [#102](https://github.com/aigentist/wissetty/pull/102), [#103](https://github.com/aigentist/wissetty/pull/103) |
| 0006 | 2026-12-26 | [Each shell has its own plugin scripts](0006-2026-12-26-shell-integrations.md) | in force | [#70](https://github.com/aigentist/wissetty/issues/70) |
| 0007 | 2026-12-26 | [Slow MCP servers do not hold up a message](0007-2026-12-26-slow-mcp-servers.md) | in force | [#85](https://github.com/aigentist/wissetty/issues/85) |
| 0008 | 2026-12-27 | [An automatic compaction keeps the recent half and must be worth it](0008-2026-12-27-compaction-windows.md) | replaced by [0015](0015-2026-12-28-compaction-reaches-the-limit.md) | [#122](https://github.com/aigentist/wissetty/issues/122), [#123](https://github.com/aigentist/wissetty/issues/123) |
| 0009 | 2026-12-27 | [Every shell has its own directory in shell-plugin](0009-2026-12-27-shell-plugin-directories.md) | in force | [#131](https://github.com/aigentist/wissetty/issues/131) |
| 0010 | 2026-12-27 | [A conversation has one summary of limited size](0010-2026-12-27-one-compaction-summary.md) | in force | [#138](https://github.com/aigentist/wissetty/issues/138) |
| 0011 | 2026-12-27 | [PowerShell integration only in the Windows program](0011-2026-12-27-powershell-on-windows.md) | in force | [#87](https://github.com/aigentist/wissetty/issues/87) |
| 0012 | 2026-12-27 | [The agent asks only in restricted mode](0012-2026-12-27-restricted-mode-asks.md) | in force | [#189](https://github.com/aigentist/wissetty/issues/189) |
| 0013 | 2026-12-28 | [The status line shows the share of the compaction limit](0013-2026-12-28-status-line.md) | replaced by [0014](0014-2026-12-28-reported-context-size.md) | [#215](https://github.com/aigentist/wissetty/issues/215) |
| 0014 | 2026-12-28 | [The status line and the compaction use the reported context size](0014-2026-12-28-reported-context-size.md) | in force | [#215](https://github.com/aigentist/wissetty/issues/215) |
| 0015 | 2026-12-28 | [The compaction runs before each request and aims below the token limit](0015-2026-12-28-compaction-reaches-the-limit.md) | in force | [#233](https://github.com/aigentist/wissetty/issues/233) |
| 0016 | 2026-12-28 | [The status line shows the speed while an answer is streamed](0016-2026-12-28-generation-speed.md) | replaced by [0017](0017-2026-12-28-last-known-speed.md) | [#241](https://github.com/aigentist/wissetty/issues/241) |
| 0017 | 2026-12-28 | [The status line keeps the last known speed](0017-2026-12-28-last-known-speed.md) | in force | [#246](https://github.com/aigentist/wissetty/issues/246) |
| 0018 | 2026-12-28 | [Commands of the agent keep the terminal](0018-2026-12-28-commands-keep-the-terminal.md) | in force | [#216](https://github.com/aigentist/wissetty/issues/216) |
| 0019 | 2026-12-28 | [Only models that accept it are told that thinking is off](0019-2026-12-28-thinking-off.md) | in force | [#182](https://github.com/aigentist/wissetty/issues/182), [#281](https://github.com/aigentist/wissetty/pull/281) |
| 0020 | 2026-12-29 | [The program reads the tmux pane, only on request](0020-2026-12-29-terminal-output-in-tmux.md) | in force | [#144](https://github.com/aigentist/wissetty/issues/144), [#283](https://github.com/aigentist/wissetty/pull/283) |
| 0021 | 2026-12-29 | [Hooks are commands in the format of Claude Code](0021-2026-12-29-command-hooks.md) | in force | [#253](https://github.com/aigentist/wissetty/issues/253) |
| 0022 | 2026-12-29 | [Trials of a development build use a copy and their own data](0022-2026-12-29-development-trials.md) | in force | [#304](https://github.com/aigentist/wissetty/issues/304) |
| 0023 | 2026-12-29 | [A hook can change a shell command](0023-2026-12-29-hooks-change-commands.md) | in force | [#254](https://github.com/aigentist/wissetty/issues/254) |
| 0024 | 2026-12-29 | [Users place the status with a public function](0024-2026-12-29-status-in-own-prompt.md) | in force | [#313](https://github.com/aigentist/wissetty/issues/313) |
| 0025 | 2026-12-30 | [Forked subagents are an experiment behind a setting](0025-2026-12-30-forked-subagents.md) | in force | [#293](https://github.com/aigentist/wissetty/issues/293) |
| 0026 | 2026-12-30 | [Questions during the work are an experiment with their own tool](0026-2026-12-30-questions-during-the-work.md) | in force | [#285](https://github.com/aigentist/wissetty/issues/285) |
| 0027 | 2026-12-30 | [Experiments are switched in a list and end without their setting](0027-2026-12-30-end-of-an-experiment.md) | in force | [#355](https://github.com/aigentist/wissetty/issues/355) |
| 0028 | 2026-12-30 | [Messages while the agent works open an input on a key](0028-2026-12-30-messages-while-working.md) | in force | [#299](https://github.com/aigentist/wissetty/issues/299) |
| 0029 | 2026-12-30 | [The MCP login allows private addresses](0029-2026-12-30-mcp-login-private-addresses.md) | in force | [#368](https://github.com/aigentist/wissetty/issues/368) |
| 0030 | 2026-12-30 | [The MCP commands pick a server without a trust question](0030-2026-12-30-mcp-commands.md) | in force | [#363](https://github.com/aigentist/wissetty/issues/363) |
| 0031 | 2026-12-30 | [Switching an MCP server edits only its setting in the user file](0031-2026-12-30-mcp-toggle.md) | in force | [#364](https://github.com/aigentist/wissetty/issues/364) |
| 0032 | 2026-12-30 | [Copying over SSH uses both the clipboard and the terminal](0032-2026-12-30-copy-over-ssh.md) | in force | [#382](https://github.com/aigentist/wissetty/issues/382) |
| 0033 | 2026-12-30 | [A long paste is collected and shown as a placeholder](0033-2026-12-30-paste-placeholder.md) | in force | [#390](https://github.com/aigentist/wissetty/issues/390) |
| 0034 | 2026-12-31 | [ZSH and Bash show a long paste as a placeholder](0034-2026-12-31-shell-paste-placeholder.md) | in force | [#400](https://github.com/aigentist/wissetty/issues/400) |
| 0035 | 2026-12-30 | [The agent gets its own worktree through a tool, as an experiment](0035-2026-12-30-agent-worktree.md) | in force | [#351](https://github.com/aigentist/wissetty/issues/351) |
| 0036 | 2026-12-31 | [Images are drawn only in terminals known by name, as an experiment](0036-2026-12-31-images-in-the-terminal.md) | in force | [#380](https://github.com/aigentist/wissetty/issues/380) |
| 0037 | 2026-12-31 | [Subagents have rows and a view, and their commands no terminal](0037-2026-12-31-agent-view.md) | in force | [#236](https://github.com/aigentist/wissetty/issues/236) |
| 0038 | 2026-12-31 | [Editors use Wissetty through ACP, with one API instance for each session](0038-2026-12-31-acp-agent.md) | in force | [#352](https://github.com/aigentist/wissetty/issues/352) |
| 0039 | 2026-12-31 | [Calls have one layout, and a failure stands below the output](0039-2026-12-31-tool-layout.md) | in force | [#423](https://github.com/aigentist/wissetty/issues/423) |
| 0040 | 2027-01-01 | [The search filters files like ripgrep, relative to the searched path](0040-2027-01-01-search-filters.md) | replaced by [0050](0050-2027-01-01-search-hidden-files.md) | [#428](https://github.com/aigentist/wissetty/issues/428) |
| 0041 | 2027-01-01 | [The search cuts long lines around the match](0041-2027-01-01-search-long-lines.md) | in force | [#431](https://github.com/aigentist/wissetty/issues/431) |
| 0042 | 2027-01-01 | [The result of a subagent names its session in the text](0042-2027-01-01-resumed-subagents.md) | in force | [#443](https://github.com/aigentist/wissetty/issues/443) |
| 0043 | 2027-01-01 | [A conversation keeps the list of files from its start](0043-2027-01-01-stable-file-list.md) | in force | [#444](https://github.com/aigentist/wissetty/issues/444) |
| 0044 | 2026-12-31 | [Alt+V attaches the image of the clipboard, as an experiment](0044-2026-12-31-paste-image.md) | in force | [#386](https://github.com/aigentist/wissetty/issues/386) |
| 0045 | 2027-01-01 | [The search reads files in parallel and stops within a file](0045-2027-01-01-search-while-reading.md) | in force | [#432](https://github.com/aigentist/wissetty/issues/432), [#431](https://github.com/aigentist/wissetty/issues/431) |
| 0046 | 2027-01-01 | [With an experiment, commands give up the terminal for messages](0046-2027-01-01-messages-during-commands.md) | in force | [#442](https://github.com/aigentist/wissetty/issues/442) |
| 0047 | 2027-01-01 | [The delivery of messages stops while the user changes one](0047-2027-01-01-waiting-messages.md) | in force | [#441](https://github.com/aigentist/wissetty/issues/441) |
| 0048 | 2027-01-01 | [Follow-up prompts run in the same process until ESC](0048-2027-01-01-follow-up-prompts.md) | in force | [#445](https://github.com/aigentist/wissetty/issues/445) |
| 0049 | 2027-01-01 | [Editors are set up from a table, and own values stay](0049-2027-01-01-acp-setup.md) | in force | [#449](https://github.com/aigentist/wissetty/issues/449) |
| 0050 | 2027-01-01 | [The search includes hidden files, but not ignored ones](0050-2027-01-01-search-hidden-files.md) | in force | [#433](https://github.com/aigentist/wissetty/issues/433) |

## Add a record

1. Create `NNNN-YYYY-MM-DD-topic.md` with the next free number and the date on which the decision was made, not the date of the file. If another branch took the number first, use the next one.
2. Start it like this:

   ```markdown
   # NNNN: Title

   - **Date:** YYYY-MM-DD
   - **Status:** in force
   - **Source:** link to the pull request or issue in which it was decided
   ```

   Then come the sections `Decision`, `Reasons`, `Rejected` and, if there are any, `Consequences`. You know the number of the pull request once it is open, so add the link in a later commit.
3. Add a row to the table above.

## Change a decision

Do not rewrite the old record. Add a new one, and set the status of the old one to `replaced by NNNN`, with a link, in the record and in the table. Corrections that do not change the decision, such as a broken link, are made in place.
