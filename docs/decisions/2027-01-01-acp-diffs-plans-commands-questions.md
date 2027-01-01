# Editors get diffs, the task list, commands and questions through ACP

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#354](https://github.com/aigentist/wissetty/issues/354), [#480](https://github.com/aigentist/wissetty/pull/480)

## Decision

This adds to [0038](0038-2026-12-31-acp-agent.md), in which only permission questions reach the editor. Only stable parts of the protocol are used.

- **Diffs:** the tools that change a file send an event with its path and its content before and after. The editor draws the diff. A removed file is a diff with an empty new text.
- **Task list:** each change of the list of the main agent is sent as a complete plan. The list of a subagent is not shown.
- **Commands:** a new session announces `compact` and the custom commands. A prompt that starts with an unknown name is a normal text.
- **Questions:** a question of the agent goes through the same channel as a permission question and becomes a form (`elicitation/create`) with one field. Only a client that announces forms gets it. For others `can_prompt` is false, so the agent is told at once that nobody can answer.
- Questions about the trust in a project never reach the editor.

## Reasons

- The protocol wants both contents of a file, and only the tool knows them at the right moment.
- The editor has one plan for each chat, so a second list would replace the first.
- A prompt can start with a path such as `/etc/hosts`.
- The values in a form are the positions of the rows, because two rows can have the same text.

## Rejected

- **Reading the file in `forge_acp` before and after the tool:** wrong when something else writes at the same time, and it needs the path rules a second time.
- **Writing files through the client:** belongs to unsaved buffers, which are another topic.
- **One form with the options and a text field:** it needs rules for contradictory input. An own answer opens a second form instead, as in the terminal.
- **`followup` as a tool that goes on without an answer:** it always ends the turn. Without forms its question is shown as text, and the next message is the answer.

## Consequences

- A large file makes a large message, because both contents are sent.
- A new command for the editor must work without a list and without a terminal.
- How each editor shows these parts was not tried. This must happen before the setting is turned on by default.
