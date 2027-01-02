# Ask during the first setup whether the agent should ask before it acts

## Objective

Issue #226: a new user does not notice that the agent changes files and runs commands without asking. After the first choice of a provider and a model, Wissetty asks one question. No is the default and keeps today's behaviour; Yes saves `restricted = true` in the user's configuration file. Existing setups see no difference.

## Out of Scope

- Restricted mode as the default, also only for `-p`: rejected in decision 0012 and in the issue.
- Reading the rules of an existing `permissions.yaml`: the notice says that they still apply, whatever they contain.
- Known limit: a command that writes the configuration before the first model choice, such as `wissetty config set model` in a script, stores `restricted = false`, as it does today. The question does not come later.

## Status

- Done: tasks 1 to 6, except the release notes, which follow with the link of the pull request
- Next: task 7
- Open questions: none

## Implementation Plan

- [x] 1. Add `SetRestricted(bool)` to `ConfigOperation` in `crates/forge_domain/src/env.rs` and apply it in `apply_config_op` in `crates/forge_infra/src/env.rs`. Extend the exhaustive test mock in `crates/forge_services/src/app_config.rs`. Test: a unit test next to the existing ones of `apply_config_op`.
- [x] 2. Add a function to `ConfigReader` in `crates/forge_config/src/reader.rs` that returns whether the user has set `restricted`, in the global file or in their own environment. A `.env` file does not count: it belongs to a project, and the answer applies to all projects. So the variable is looked up once in the closure of `LOAD_DOT_ENV`, before the files are loaded. Test: unit tests for no value, `false` in a file and a variable with each prefix.
- [x] 3. Ask in `on_model_selection` in `crates/forge_main/src/ui.rs`, between `select_model` and `update_config`. Every interactive first choice passes here: the start of Wissetty, `wissetty provider login` and `wissetty acp login`. Depends on tasks 1 and 2.
  - Ask only if no session model is configured, the function from task 2 returns false, and `terminal_input::is_terminal` is true.
  - Use `ForgeWidget::confirm` with the default No. The question is the one from the issue; the widget adds `y/N`. The description says that this protects against mistakes and is not a security boundary, that after Yes an action that needs a question is rejected where Wissetty cannot ask, and that `restricted` in the configuration file changes it later.
  - Save the model and the answer with one `update_config` call. A separate write would store `restricted = false` with the model first, and an interruption between the two would lose the question.
  - A cancelled question counts like a cancelled model choice: the model and the answer are not saved, and the next setup asks again. The login stays saved, as today.
  - After the write, read `self.config` again as `on_experiments` does, because the interface keeps its own copy. The tools read the new value themselves, since `update_environment` clears their cache.
- [x] 4. After Yes, print the path of `permissions.yaml` if the file exists, and say that its rules still apply and can allow everything. Without the file, print nothing more. Depends on task 3.
- [x] 5. Test with the real binary in `crates/forge_main/tests/acp_login.rs`, whose helpers already sign in for the first time. Depends on tasks 3 and 4.
  - Enter at the question saves the model and `restricted = false`.
  - `y` saves the model and `restricted = true`, and with an existing `permissions.yaml` the notice appears.
  - Ctrl+C saves neither the model nor the answer and ends with exit code 1.
  - With `restricted` already in the file, no question comes and the value stays.
  - A second complete sign-in after the first one asks nothing.
  - In the interactive mode, a first setup with `y` and then a command of the agent lead to a permission question in the same process.
- [x] 6. Update `docs/getting-started.md` (the question after the first model), `docs/security-and-privacy.md` (when it is asked and what Yes does not protect from), `docs/configuration.md` (the row `restricted`), `docs/providers.md` and `docs/experimental/acp.md` (a link at the sign-in) and `docs/releases/v1.4.0.md`.
- [ ] 7. Record in `docs/decisions/` why the question is part of the first model choice, with a link to 0012 for the default. Remove this plan, run all quality checks and open the pull request as a draft with `Closes #226`. Add its link to the release notes and the record in a second commit and run the checks again.

## Verification Criteria

- A first sign-in in a terminal shows the question once. The next start and the next sign-in do not.
- After Yes, the first command of the agent in the same process leads to a permission question.
- An existing setup and a start without a terminal behave as before.
- `quality_check.py` reports no failure.

## Potential Risks and Mitigations

1. **The question blocks a script or an editor**
   Mitigation: it comes only after an interactive model choice, and only when stdin, stdout and stderr are terminals.
2. **The user expects more protection than there is**
   Mitigation: the text names the limit, and an older `permissions.yaml` is pointed out.
3. **The project of the first setup turns the mode on in its `.env` file**
   Mitigation: the question still comes and its answer applies to the other projects. In this one the `.env` file wins, as today.

## Alternative Approaches

1. Ask after the configuration is written: the write stores every key, so it could no longer be seen whether the user had set `restricted`.
2. Ask at every start until there is an answer: existing setups would be asked too, which the issue excludes.
