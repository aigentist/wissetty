# Command `:restricted` to switch restricted mode (#463)

## Objective

`/restricted` and `:restricted` in the interactive mode toggle restricted mode or set it with `on` and `off`. The choice is saved in the user configuration and applies from the next tool call, also when `WISSETTY_RESTRICTED` in the environment or a project `.env` says something else.

## Out of Scope

- First-setup question (#226), `wissetty config set restricted`, editing the rules in `permissions.yaml`.
- The shell plugins and a `wissetty restricted` subcommand. Like `/usage`, the command exists only in the interactive mode, as the issue asks.
- Another Wissetty process that already runs does not notice the change until it reads the configuration again.
- Saving works as for every other setting command: it drops the comments of the file, and it is not atomic, so a full disk can leave an incomplete file.

## Status

- Done: all tasks. The test of task 5 fails without the choice of task 1.
- Next: run all checks, remove the plan.
- Open questions: none.

## Implementation Plan

- [x] 1. `crates/forge_config/src/reader.rs`, `config.rs`: keep an optional choice of the running process for `restricted`, which `ForgeConfig::read` applies after all other sources. It must be process-wide: `/new` (`on_new` in `ui.rs`) builds a new API and infrastructure, and `/experiments` reads the configuration again. Turn `experiment_env_var` into a lookup by setting name, so that it also finds the variable for `restricted`. Unit tests for the lookup and for the priority over a variable.
- [x] 2. `crates/forge_domain/src/env.rs`, `crates/forge_infra/src/env.rs`: add `ConfigOperation::SetRestricted(bool)`. `update_environment` stores the choice of the process only after the file was written, so the session keeps its state when saving fails. Add the variant to the mock in `crates/forge_services/src/app_config.rs`. Unit test for the operation.
- [x] 3. `crates/forge_main/src/model.rs`: command `restricted` with an optional value `on` or `off`, in the list of reserved names and excluded in `is_shell_command`, so that the shell neither lists nor completes it. When clap rejects the value, `parse` returns that error before the fallback to custom commands. Parser tests, also `:restricted` and `:restricted foo` with a registered custom command `restricted`.
- [x] 4. `crates/forge_main/src/ui.rs`: the handler. Without a value it inverts the current state. It updates `self.config.restricted`, which the image and spinner code reads. Output:
  - on: the state and the path of `permissions.yaml`, which decides what is allowed; without rules of your own only reading is allowed without a question
  - off: a warning that the agent no longer asks before it changes files or runs commands
  - a variable says otherwise: the choice applies to this session, and the named variable wins again at the next start
- [x] 5. `crates/forge_main/tests/restricted_command.rs`: run the real program with the scripted provider in a project whose `.env` has `WISSETTY_RESTRICTED=true`. After `/restricted off` the user configuration contains `restricted = false` and a write runs without a question, also after `/new`; after `/restricted on` the next write is asked about.
- [x] 6. Documentation: `docs/cli.md`, `docs/security-and-privacy.md` (main description), `docs/configuration.md`, `docs/usage.md`, `docs/troubleshooting.md` (commands that the shell does not have), `docs/releases/v1.4.0.md`, and a record in `docs/decisions/` for the process-wide choice. Run all checks and remove the plan.

## Verification Criteria

- The test of task 5 passes, and it fails without the choice of task 1.
- `:restricted foo` prints an error and changes nothing.
- A custom command named `restricted` is never run by `:restricted` in the interactive mode.
- `quality_check.py` without arguments reports no failure.

## Decisions

- The choice of the process wins in both directions, so `on` also beats `WISSETTY_RESTRICTED=false`.

## Potential Risks and Mitigations

1. **Restricted mode is turned off by accident with the toggle**
   Mitigation: the state is always printed, and `off` as a warning.

## Alternative Approaches

1. Keep the choice in `ForgeEnvironmentInfra`: lost with `/new`, which builds a new one.
2. Remove the variable from the environment of the process: not safe while other threads read it.
