# Experimental features

The features listed here are in Wissetty, but not finished. You can turn them on yourself, try them and tell us how they work for you.

- Every experiment is off by default. While it is off, it changes nothing for you.
- Settings, behaviour and stored data of an experiment can change in every release, and an experiment can be removed.
- Read the limits of an experiment before you use it on something important.

## List of experiments

Each experiment has its own page with its setting, examples and limits.

| Experiment | What it does | Setting |
| --- | --- | --- |
| [Forks](forks.md) | Subagents that know the conversation so far | `fork_subagent` |
| [Questions during the work](questions.md) | The agent asks you a question and continues with your answer | `ask_user` |
| [Messages while the agent works](messages.md) | You write to the agent without stopping it | `message_while_working` |
| [Messages during commands](messages-during-commands.md) | You also write while a command runs, which then has no terminal | `message_during_command` |
| [Worktree for the agent](agent-worktree.md) | The agent works in its own git worktree when you ask for it | `agent_worktree` |
| [Images in the terminal](images.md) | Images of the conversation are shown in Kitty and Ghostty | `inline_images` |
| [Agent view](agent-view.md) | You see each subagent in a row and can watch it work | `agent_view` |
| [Agent for editors](acp.md) | You use Wissetty in the chat of an editor that supports ACP | `acp` |
| [Tool layout](tool-layout.md) | Clear headers for tools and agents, with their output below | `tool_layout` |
| [Images from the clipboard](paste-image.md) | Alt+V attaches the image of the clipboard to your message | `paste_image` |
| [Follow-up prompts](follow-up.md) | After a prompt with `:.` you write the next one until you press ESC | `follow_up` |
| [Summary by the model](model-summary.md) | `/compact` also asks the model for decisions, findings and the next step | `model_summary` |
| [Agent environments](agent-environments.md) | Agents have their own skills and call only the agents you choose | `agent_environments` |

## Turn an experiment on or off

Run `/experiments` in the interactive mode, `:experiments` at your shell prompt or `wissetty experiments`:

```text
Experiments ❯
▌ [on]        Forks                           Subagents that know the conversation so far
▌ [off]       Questions during the work       The agent asks you a question and continues with your answer
▌ [off]       Messages while the agent works  You write to the agent without stopping it
▌ [off]       Messages during commands        You also write while a command runs, which then has no terminal
▌ [off]       Worktree for the agent          The agent works in its own git worktree when you ask for it
▌ [off]       Images in the terminal          Images of the conversation are shown in Kitty and Ghostty
▌ [off]       Agent view                      You see each subagent in a row and can watch it work
▌ [off]       Agent for editors               You use Wissetty in the chat of an editor that supports ACP
▌ [off]       Tool layout                     Clear headers for tools and agents, with their output below
▌ [off]       Images from the clipboard       Alt+V attaches the image of the clipboard to your message
▌ [off]       Follow-up prompts               After a prompt with ":." you write the next one until you press ESC
▌ [off]       Summary by the model            /compact also asks the model for decisions, findings and the next step
▌ [off]       Agent environments              Agents have their own skills and call only the agents you choose
▌ [built in]  MCP commands                    Always on since 1.4.0
```

`Enter` switches the selected experiment and saves the change in your [configuration file](../configuration.md#find-your-configuration) at once. The list stays open until you press `Esc`. In the interactive mode the change applies from your next message. Other sessions that are already running keep their state until you restart them.

If the terminal is too narrow for the list, a panel next to it shows the full text of the selected experiment.

### Use the setting or a variable

Every experiment also has a setting and a variable. Replace `<setting>` and `<SETTING>` with the name in the table above.

In the configuration file, add the setting above the first line that starts with `[`, and restart Wissetty:

```toml
<setting> = true
```

To try an experiment for one start, set the variable to `true`:

```bash
WISSETTY_<SETTING>=true wissetty
```

In PowerShell the variable stays set until you close the window or run `Remove-Item Env:WISSETTY_<SETTING>`:

```powershell
$env:WISSETTY_<SETTING> = "true"; wissetty
```

A variable wins over the configuration file. The list then shows its name, for example `(set by WISSETTY_ASK_USER)`, and `Enter` does not change this experiment. Remove the variable to switch it in the list.

## When an experiment ends

A release can end an experiment in two ways:

- **Built in:** it becomes a permanent part of Wissetty and is on for everyone, also if you had turned it off. If it can still be turned off, it has a new setting with another name.
- **Removed:** it no longer exists.

The list shows it as `[built in]` or `[removed]` with the version and a note, in the release that ends it and until the next minor release. You cannot switch it any more. The release notes name it too. The old setting and variable have no effect and cause no error; you can delete them.

## Tell us what you think

Write on [Discord](https://discord.gg/2HmEMf9YKv) or open an [issue](https://github.com/aigentist/wissetty/issues). Name the experiment, the provider and the model. Remove private data from logs and conversations first.
