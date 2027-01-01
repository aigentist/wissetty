# Replaced messages are archived, and an editor overrides the model per session

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#353](https://github.com/aigentist/wissetty/issues/353)

## Decision

- A compaction moves the messages that it replaces to the table `conversation_history`, in one transaction with the conversation. They are kept until the conversation is deleted. The model never gets them again.
- The agent, the model and the reasoning level that the user chooses in an editor are an override in the application instance of that session. They are never written to the configuration.
- The list of models for an editor uses saved lists, waits at most 10 seconds and refreshes no login.

## Reasons

- An editor must show the complete history of a loaded conversation, but a compaction used to delete it.
- Every save and every list reads and writes the whole context of a conversation. An archive inside it would make both slower with every compaction.
- A turn that is cancelled between two separate saves would lose messages or store them twice.
- Each session of an editor has its own application instance, so an override there cannot reach another chat or the terminal.
- Two parallel or stopped refreshes of a login could lose the new token.

## Rejected

- **Show only the summary.** The issue asks for the complete history.
- **Send the list of models later.** Zed applies the default model of the user directly after the start, when the list would still be missing.
- **Restore the agent and the model of a loaded conversation.** The terminal does not do it either.
- **Refuse a conversation of another directory.** The terminal allows it too.

## Consequences

- The database grows with each compaction by the replaced messages, each stored once.
- Conversations that were compacted earlier, and copies of compacted ones, have no archive. The editor shows a note instead.
- Code that compacts a conversation must save it through `ConversationService`, together with the replaced messages.
- A subagent follows the chosen model only where it would use the configured default.
