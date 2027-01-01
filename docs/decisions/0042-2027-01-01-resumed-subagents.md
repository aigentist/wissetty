# 0042: The result of a subagent names its session in the text

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#443](https://github.com/aigentist/wissetty/issues/443)

## Decision

- The text of the result of a subagent ends with `<session_id>ID</session_id>`. The summary of a compaction keeps every session, and shortening the summary removes them last. A fork does not get the element, because it cannot be continued.
- A session of a subagent runs one task at a time. A second task gets an error that tells the model to wait for the result.
- An empty `session_id` means that there is none. An ID in a wrong format is an error.

## Reasons

- Some provider formats carry only the text of a result, so the model never saw the ID and started a new agent for every follow-up question. That agent has to read everything again, and the prompt cache of the first one is lost.
- Two tasks in one session overwrote the history of each other.
- Before, an ID in a wrong format silently started a new agent, and the model believed that the agent knew the earlier work. An empty text is different: some models fill every optional field.

## Rejected

- The ID added by the conversion for each provider: five places instead of one, and a new provider could forget it.
- Tasks of one session one after the other: this hides a mistake of the model and makes the order unclear.
- A lock across processes: two Wissetty processes that continue the same session are rare. This is a known limit.
