# ZSH integration

The ZSH plugin adds a `:` prefix to your normal shell. A line that starts with `:` goes to Wissetty, everything else runs as usual.

## Set up the plugin and theme

The plugin is for ZSH on Linux, macOS and WSL. For other shells, see [Bash integration](bash.md) and, on Windows, [PowerShell integration](powershell.md); there is no version for `cmd.exe`. You need ZSH 5.0 or newer. [Oh My Zsh](https://ohmyz.sh/) with the plugins [zsh-autosuggestions](https://github.com/zsh-users/zsh-autosuggestions) and [zsh-syntax-highlighting](https://github.com/zsh-users/zsh-syntax-highlighting) is recommended, but not required: without them, `:` commands work and are not coloured while you type. Then run:

```bash
wissetty zsh setup
exec zsh
```

The setup asks whether you see icons correctly and which editor to use, and writes a block between `# >>> wissetty initialize >>>` and `# <<< wissetty initialize <<<` to `.zshrc` in `$ZDOTDIR` or your home directory. The previous file is saved as `.zshrc.bak.<date>`. A block written by ForgeCode is replaced. You can run the setup again at any time; it updates the block in place.

The block loads two parts, which you can also load yourself:

```bash
eval "$(wissetty zsh plugin)"   # the : commands, completion and highlighting
eval "$(wissetty zsh theme)"    # agent, model and token usage in the right prompt
```

Load Wissetty after your other ZSH plugins, so below the line that loads Oh My Zsh or `zsh-autosuggestions`. In the other order the grey suggestion of `zsh-autosuggestions` stays on the screen after you press Enter. A plugin that gives Tab another function, such as `fzf-tab`, must also come first; Wissetty then starts it for everything that is not a `:` command or a file after `@`.

Optional: with [`bat`](https://github.com/sharkdp/bat) 0.20 or newer installed as `bat`, file previews have syntax highlighting. `wissetty zsh doctor` also looks for [`fd`](https://github.com/sharkdp/fd), but Wissetty lists files without it.

### Layout of the prompt

The theme shows the status on the right and gives the command a line of its own:

```text
user@host ~/project
❯                                 WISSETTY 16.6k  Qwen4-35B MEDIUM
```

- The sign at the end of your prompt, such as `%`, becomes `❯`. Root keeps `#`, and a locale without UTF-8 keeps `%`.
- A prompt that already has several lines, for example from Powerlevel10k or Starship, keeps its layout and its sign. Powerlevel10k also replaces the right prompt, so it needs [its own setting](prompt.md#powerlevel10k) to show the status.
- ZSH hides the status while a long command needs the space.

To keep your prompt unchanged, set the variable in `.zshrc`, before the block of Wissetty:

```zsh
WISSETTY_PROMPT_LAYOUT=inline
```

With `off` the theme leaves the prompt alone, and you [show the status where you want it](prompt.md), for example with Powerlevel10k, Starship or oh-my-posh.

## Prompt with `:`

Type a colon, a space and your question:

```zsh
: run the last command again and explain the error
: add input validation to @[src/api/users.rs]
```

The conversation continues with each `:` line until you start a new one with `:new`. Sessions are separate: every terminal has its own conversation, agent and model.

Put the name of an agent after the colon to switch to it. It stays active for the following prompts:

```zsh
:sage how does caching work here?
: and where is it invalidated?
:muse plan a migration to the new cache
:wissetty implement the plan
```

`:ask` is an alias of `:sage`, `:plan` of `:muse`, and `:forge` and `:act` of `:wissetty`. Your own agents and [custom commands](customization.md#create-and-run-a-custom-command) work the same way: `:reviewer check the last commit` or `:check only the docs`.

To attach a file, type `@` and part of its name and press Tab, or write `@[path]`. You can also drop a file on a line starting with `:`. [Attach files and images](usage.md#attach-files-and-images) describes the syntax and what happens to pasted paths.

### Paste long texts

A pasted text of more than 10 lines or more than 1000 characters appears on a line starting with `:` as a placeholder, such as `[Pasted text #1, 120 lines]`. The agent gets the complete text at its place. Pastes into other command lines stay as they are.

- Several pastes get different numbers. The numbers count up until you close the shell.
- To leave a pasted text out, delete its placeholder. If you change only a part of it, the agent gets the changed placeholder and no pasted text. A placeholder that you type yourself stays normal text.
- `:edit` and Alt+E open the complete text.
- The history contains the complete text, so a recalled prompt shows it instead of the placeholder and also works in a new shell.

Known limits:

- If you remove the `:` in front of a placeholder, the shell gets the placeholder and not the text.
- If you change the number of a placeholder to that of another paste with the same number of lines, the agent gets that other text, also when it is from an earlier prompt in the same shell.
- A `:` line that you paste as a whole into an empty command line stays visible.
- A text that is too long for one argument of a program, 128 KiB on Linux, stays visible and cannot be sent. Save it in a file and attach the file.

To write to the agent while it works, turn on the experiment [messages while the agent works](experimental/messages.md), and [messages during commands](experimental/messages-during-commands.md) to write also while a command runs.

## Commands and keybindings

| Key | Action |
| --- | --- |
| Tab after `:` | Choose a command |
| Tab after `@` | Choose a file |
| Tab elsewhere | What Tab did before the plugin was loaded, normally the completion of ZSH |
| Enter | Run the line |
| Alt+: or Alt+; | Put `:` before the typed text, to send it as a prompt |
| Alt+E | Open the typed text in your editor, like `:edit`. A command such as `:sage` before the text is kept. |
| Alt+V | Attach the [image of the clipboard](experimental/paste-image.md) (experimental) |
| Ctrl+R | Search the history; `:` lines are saved there too |

`wissetty zsh keyboard` prints the general line-editing keys for your platform. Commands are shown in bold yellow and attached files in bold green. The plugin also works with `zsh-vi-mode`.

On macOS the terminal must send Option as Meta (Esc+) for the Alt keys. In vi mode, Esc quickly followed by `e`, `v`, `:` or `;` counts as the Alt key. To give a key another function, add your own `bindkey` line after the Wissetty block in `.zshrc`.

Conversation:

| Command | Action |
| --- | --- |
| `: <text>` | Send a prompt |
| `:. <text>` | [Experimental](experimental/follow-up.md): send a prompt and write the next one below the answer |
| `:conversation-new [prompt]`, `:new`, `:n` | Start a new conversation and return to the `wissetty` agent |
| `:conversation [id]`, `:c` | Choose a conversation, or open the given one |
| `:c -` | Return to the previous conversation |
| `:conversation-tree`, `:ct` | Switch to a conversation started by a sub-agent of the current one |
| `:conversation-clone [id]`, `:clone` | Copy a conversation and switch to the copy |
| `:worktree [leave\|remove]` | Show, leave or remove the [worktree of the agent](experimental/agent-worktree.md) (experimental) |
| `:conversation-rename <name>`, `:rename`, `:rn` | Name the current conversation |
| `:conversation-rename <id> <name>` | Name the given conversation. Without text after the command, choose one and edit its name. |
| `:conversation-delete [id]`, `:delete` | Delete a conversation after a question. This cannot be undone. Run it in the directory the conversation belongs to. |
| `:retry`, `:r` | Repeat the last request |
| `:conversation-compact`, `:compact` | Shorten the conversation to free context |
| `:copy` | Copy the last answer with `pbcopy`, `xclip` or `xsel`, or [through the terminal](#copy-over-ssh) |
| `:conversation-dump [html]`, `:dump`, `:d` | Save the conversation as JSON or HTML in the current directory |
| `:info`, `:i` | Show the session |

Writing and Git:

| Command | Action |
| --- | --- |
| `:edit [text]`, `:ed` | Write the prompt in your editor. It is then placed on the command line; press Enter to send it. |
| `:suggest <description>`, `:s` | Turn a description into a shell command and place it on the command line. Check it, then press Enter. |
| `:commit [hint]` | Commit with a generated message |
| `:commit-preview [hint]`, `:commit preview [hint]` | Generate the message and place the `git commit` command on the command line |

Agents, models and settings:

| Command | Action |
| --- | --- |
| `:agent`, `:a` | Choose an agent |
| `:tools`, `:t` | List the tools of the current agent |
| `:skill` | List skills |
| `:hooks` | List [hooks](customization.md#list-hooks) and whether they run |
| `:hooks-edit` | Open a file with [hooks](customization.md#edit-hooks) in your editor |
| `:permissions` | List the [permission rules](security-and-privacy.md#see-and-change-the-rules) of restricted mode |
| `:permissions-edit` | Open the file with the [permission rules](security-and-privacy.md#see-and-change-the-rules) in your editor |
| `:permissions-remove` | Choose a [permission rule](security-and-privacy.md#see-and-change-the-rules) and remove it |
| `:mcp`, `:mcp-show`, `:mcp-login`, `:mcp-logout`, `:mcp-reload`, `:mcp-edit`, `:mcp-toggle` | [Experimental](experimental/mcp-commands.md): manage your MCP servers |
| `:model`, `:m` | Choose a model for this session |
| `:reasoning-effort`, `:re` | Choose the reasoning effort for this session |
| `:config-reload`, `:cr`, `:model-reset`, `:mr` | Drop the session choices |
| `:config-model`, `:cm` | Choose the default model |
| `:config-reasoning-effort`, `:cre` | Choose the default reasoning effort |
| `:config-commit-model`, `:ccm` | Choose the model for commit messages |
| `:config-suggest-model`, `:csm` | Choose the model for `:suggest` |
| `:experiments` | Turn [experimental features](experimental/README.md#turn-an-experiment-on-or-off) on or off |
| `:restricted [on\|off]` | Turn [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules) on or off |
| `:config`, `:env`, `:e` | Show the effective configuration |
| `:config-edit`, `:ce` | Open the configuration file in your editor |
| `:login`, `:provider`, `:provider-login` | Sign in to a provider |
| `:logout` | Sign out of a provider |
| `:help` | List all commands with their short aliases |

Commands that open a list use text after them as the search term: `:model sonnet` opens the list filtered by `sonnet`.

## Switch conversations

`:c` lists the conversations of the current directory with a preview. `:c -` toggles between the current and the previous conversation, like `cd -`. After `:new` it returns to the conversation you left. Without a previous conversation it opens the list.

## Copy over SSH

Over SSH, `:copy` and `/copy` also send the answer to your terminal, which puts it on the clipboard of the computer in front of you. They do the same without SSH if the clipboard of the machine does not work. The message is then `Sent to the terminal with OSC 52` instead of `Copied to clipboard`.

OSC 52 is an escape sequence that the terminal must support:

- The terminal does not confirm that it changed the clipboard. It can ignore the sequence, ask you first or limit the size of the text. If nothing arrives, look for OSC 52 or clipboard access in its settings.
- tmux ignores the sequence by default. To let it pass, run `tmux set -s set-clipboard on` or add `set -s set-clipboard on` to `~/.tmux.conf`. If you use tmux on both computers, both need it. **Every program in tmux, also one on a remote host, can then read the newest paste buffer of tmux and replace the clipboard of the terminals that show its window.**
- GNU screen is not supported.
- Wissetty recognizes SSH by the variables `SSH_CONNECTION` and `SSH_TTY`. A tmux pane keeps the variables it was opened with, so they may not match the terminal you use now. Open a new pane if `:copy` reports `Copied to clipboard` but the text is only on the other machine.
- PowerShell on Windows does not notice when another program locks the clipboard. `:copy` then reports `Copied to clipboard` although nothing was copied.

## Session overrides and saved defaults

`:model` and `:reasoning-effort` apply only to the current terminal and disappear when you close it. The commands that start with `:config-` write to the [configuration file](configuration.md) and apply everywhere. `:config-reload` removes the session choices, so the saved defaults apply again.

## Terminal context

By default the plugin remembers the last five commands you ran in the terminal, with their exit codes, and sends them along with `:` prompts and `:suggest`. The output of the commands is not recorded, but the command text is, including anything secret you typed in it.

The agent therefore does not see the error message. It can run the command again to get it; if the command changes something, paste the message into the prompt instead. In tmux you can also let the agent [see the screen](#terminal-output-in-tmux).

To stop recording commands, set the variable before the line that loads the plugin in `.zshrc`:

```bash
export WISSETTY_TERM=false
```

These variables change the plugin:

| Variable | Default | Meaning |
| --- | --- | --- |
| `WISSETTY_TERM` | `true` | Record recent commands |
| `WISSETTY_TERM_MAX_COMMANDS` | `5` | Number of commands to keep |
| `WISSETTY_TERM_OUTPUT` | `off` | `tmux` sends the [last lines of the tmux pane](#terminal-output-in-tmux) with `:` prompts |
| `WISSETTY_TERM_OSC133` | `auto` | Emit OSC 133 prompt markers for terminals that support them: `auto`, `on` or `off` |
| `WISSETTY_MAX_COMMIT_DIFF` | `100000` | Largest diff, in bytes, sent by `:commit` |
| `WISSETTY_EDITOR` | `$EDITOR`, then `nano` | Editor for `:edit`, Alt+E, `:config-edit`, `:hooks-edit`, `:permissions-edit` and `:mcp-edit` |
| `WISSETTY_BIN` | `wissetty` from `PATH` | Program that the plugin runs |
| `NERD_FONT` | on | Set to `0` to show no icons in the prompt |

`:edit` and Alt+E keep the text in `.wissetty/WISSETTY_EDITMSG.md` in the current directory while the editor is open.

### Terminal output in tmux

If you work in tmux, the agent can see the last lines of your terminal, for example the error message of the last command. This is off by default. To turn it on, set the variable before the line that loads the plugin:

```bash
export WISSETTY_TERM_OUTPUT=tmux
```

Each `:` prompt and each custom command then sends the end of the tmux pane in which you typed it: at most 100 lines and 16 KiB, without colours and other control characters. `:suggest` does not send it. Other panes are never read. Outside tmux, or if tmux does not answer within half a second, the prompt is sent without this text.

Think about these points before you turn it on:

- **Everything in these lines is sent to the provider and stored with the conversation**, including passwords, keys and private data that a command printed. They are not masked. Run `clear; tmux clear-history` before the prompt to keep earlier text out. Ctrl+L alone is not enough, because tmux keeps the lines in its history.
- The text can contain instructions meant to mislead the model, for example from a log or a downloaded file. Wissetty marks it as untrusted, which lowers the risk but does not remove it.
- It is an excerpt of the screen, not the exact output of one command. The start of a long output is missing, and older commands and answers can be included.

To turn it off, remove the variable and open a new shell. `WISSETTY_TERM=false` turns it off too. The next prompt without this text also removes the earlier excerpts from the conversation.

## Diagnose or remove the integration

```bash
wissetty zsh doctor
```

It checks ZSH, Oh My Zsh, the plugin and its load order, the theme, the optional tools, the editor, the font and leftovers of ForgeCode, and says how to fix what it finds. See also [Troubleshooting](troubleshooting.md#shell-and-mcp-diagnostics).

To remove the integration, delete the block from `# >>> wissetty initialize >>>` to `# <<< wissetty initialize <<<` from your `.zshrc` and open a new terminal.
