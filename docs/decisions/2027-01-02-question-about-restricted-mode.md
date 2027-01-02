# The first setup asks about restricted mode

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#226](https://github.com/aigentist/wissetty/issues/226), [#523](https://github.com/aigentist/wissetty/pull/523)

## Decision

- After the first choice of a model in a terminal, Wissetty asks once whether the agent should ask before it acts. No is the default, so [0012](0012-2026-12-27-restricted-mode-asks.md) stays in force.
- The question is part of the model choice. The model and the answer are saved in one write, and a cancelled question saves neither.
- Only the configuration file and the user's own environment count as an earlier choice, not a `.env` file.

## Reasons

- The risk was described only in the documentation, which many people do not read before the first prompt.
- Every interactive first setup goes through the model choice: the start of Wissetty, `wissetty provider login` and `wissetty acp login`.
- Every write of the configuration stores all settings, also `restricted = false`. After a separate write of the model, the missing answer would look like a choice.
- A `.env` file belongs to one project. If it replaced the answer, all other projects would stay without restricted mode and without the question.

## Rejected

- **Asking until there is an answer, also in existing setups:** they must not change.
- **Reading the rules of an existing `permissions.yaml`:** after Yes, a notice says that they still apply and can allow everything.
- **Asking in `wissetty config set model`:** scripts use it.
