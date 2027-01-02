# See and change the permission rules

Issue: [#464](https://github.com/aigentist/wissetty/issues/464)

## Objective

Users of restricted mode can list the rules of `permissions.yaml`, open the file in their editor and remove a single rule, without looking for the file or knowing its format. This works in the interactive mode, in the shell plugins and as a `wissetty` command.

| Interactive mode and shell plugins | Command | Result |
| --- | --- | --- |
| `permissions` | `list permission [--porcelain]` | Lists the rules |
| `permissions-edit` | `permission edit` | Opens the file, then lists the rules |
| `permissions-remove` | `permission remove` | Choose a rule in a list, confirm, and it is removed |

## Out of Scope

- Turning restricted mode on or off (#463), asking about it in the first setup (#226) and adding a rule by typing a pattern.
- Removing a rule by number or from a script. The issue asks for a picker or a number; a number can point to another rule after the file changed.
- Removing one part of an `all`, `any` or `not` group. The group is one entry and is removed as a whole.
- Warnings about invalid or too broad patterns.
- Known limit: rules that occur twice in the file are shown once, because the rules are a set.
- Known limit: removing a rule writes the file again without its comments, as "Accept and Remember" does today. The confirmation says so.
- Known limit: the lock on the file covers one process, as today. Two processes that write at the same moment can lose a change.
- Known limit: the file is written in place, with the same function as "Accept and Remember". Replacing it in one step is a change for every writer of this file and comes separately.

## Status

- Done: tasks 1 to 8, and the trial by hand in ZSH, Bash and the interactive mode
- Next: add the link of the pull request to both points in the release notes, and remove this plan before the merge
- Open questions: none

## Implementation Plan

- [x] 1. Add three methods to `PolicyService` (`crates/forge_app/src/services.rs:694`) and implement them in `crates/forge_services/src/policy.rs`, each inside the existing `with_policies_file`:
  - list the rules, or nothing when the file does not exist; it never creates the file
  - create the file with the default rules if it does not exist; it does not parse an existing file, so that a broken one can still be opened
  - remove one policy by its value from the rules as they are in the file now, and return whether it was there; nothing is written when it was not
  - Update the blanket implementation in `services.rs` and the test doubles in `crates/forge_app/src/test_services.rs` and `crates/forge_app/src/tool_registry.rs`.
  - Tests in `policy.rs`: a missing file, a broken file, removing one rule keeps the others, removing the last rule leaves a file that can be read, removing an unknown rule changes nothing, and the next check uses the changed rules with the same service.
- [x] 2. Expose the three methods in `crates/forge_api/src/api.rs` and `crates/forge_api/src/forge_api.rs`, next to `get_command_hooks`. Depends on 1.
- [x] 3. Add `ListCommand::Permission` and the command group `permission` with `edit` and `remove` to `crates/forge_main/src/cli.rs`, like `Hook`. Test the parsing.
- [x] 4. Add the commands `permissions`, `permissions-edit` and `permissions-remove` to `AppCommand` and to `name()` in `crates/forge_main/src/model.rs`. Test the parsing.
- [x] 5. Show the rules in `crates/forge_main/src/ui.rs`, like `on_show_hooks`. Depends on 2 to 4.
  - The list is grouped by permission, the strictest first, then the groups. Each line has the key of the YAML file (`read`, `write`, `command`, `url`, `mcp`), the pattern and `dir` if it is set.
  - A group is shown everywhere as JSON on one line, from the existing serialization. The confirmation shows every rule like that, because it is exact: quoted, escaped and with all operators and nested rules.
  - Porcelain has the columns permission, type, directory and pattern. Patterns are not cut. The directory and the pattern are JSON strings in quotes, so that scripts get the exact value. A group has the type `all`, `any` or `not`, its JSON as the pattern, and `-` as permission. A missing directory is `-` too.
  - Control characters are escaped, because a remembered command comes from the model.
  - Without a file, a message says that Wissetty creates it with the default rules the first time it checks a tool in restricted mode. With an empty list it says that there are no rules. For porcelain these messages go to stderr.
  - When restricted mode is off, a line says that the rules are not used, for porcelain on stderr too.
  - Test the formatting with snapshots.
- [x] 6. Add editing and removing to `ui.rs`. Depends on 5.
  - Edit creates the file if needed, calls `open_in_editor` and lists the rules, which also shows a mistake in the file.
  - Remove uses `ForgeWidget::select_rows` and `ForgeWidget::confirm` with "no" as default. Without a terminal it fails and names `permission edit`.
- [x] 7. Add the three commands to the dispatcher and the actions of the ZSH, Bash and PowerShell plugins in `shell-plugin/`, and accept the plugin snapshots after a look at the difference. Edit and remove use the same call as `hooks-edit` in each plugin.
- [x] 8. Update `docs/security-and-privacy.md` (a section about the commands, and the advice to delete the file), `docs/cli.md`, `docs/usage.md`, `docs/zsh.md`, the row of `WISSETTY_EDITOR` in `docs/configuration.md`, and `docs/releases/v1.4.0.md` with the three new command names.
- [ ] 9. Try it by hand with a temporary data directory in tmux, run all quality checks, record the decision about the picker in `docs/decisions/` and remove this plan before the merge.

## Verification Criteria

- `wissetty list permission` shows every rule of an existing file, and says when the file does not exist without creating it.
- `wissetty permission edit` opens an existing file, also one with broken YAML, and creates a missing one with the default rules.
- After `wissetty permission remove` the chosen rule is gone and the others are still there; answering "no" leaves the file byte for byte the same.
- A test shows that a removed and an added rule count at the next check of the same service.
- `quality_check.py` passes without failures.

## Decisions

- Rules are removed by value and not by position, so a change of the file while the question is open cannot remove another rule.
- Removing is a command of its own, so that the list stays safe to run and can be used in scripts.
- The list does not create the file. Looking at the rules must not change anything.

## Potential Risks and Mitigations

1. **A custom command or agent with one of the new names is hidden by the built-in one**
   Mitigation: the release notes name them, as for `hooks` in 1.1.0.
2. **Removing a `deny` rule widens what runs without a question**
   Mitigation: the confirmation shows the whole rule, and "no" is the default.
