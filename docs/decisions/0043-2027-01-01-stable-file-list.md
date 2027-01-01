# 0043: A conversation keeps the list of files from its start

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#444](https://github.com/aigentist/wissetty/issues/444)

## Decision

The file list and the statistics of the file extensions in the system prompt are read once and stored with the conversation. Later prompts and resumed subagents use the stored data. They are read again only when the conversation works in another directory. The system prompt says that the list may be out of date.

## Reasons

- The prompt cache of a provider needs an identical start of the request. A single new file changed the system prompt, and the whole conversation was paid for and processed again.
- The agent can list and search the current files with its tools at any time.

## Rejected

- Storing the finished system prompt: changed rules, skills and agents would no longer reach the model.
- The list as a message of each prompt: this keeps the cache, but repeats the list again and again.
