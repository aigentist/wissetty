# Bash integration

The Bash plugin adds a `:` prefix to your normal shell. A line that starts with `:` goes to Wissetty, everything else runs as usual. It offers the same commands as the [ZSH integration](zsh.md); this page describes the setup and what is different in Bash. ForgeCode, which Wissetty continues, supports only ZSH.

## Set up the plugin and theme

You need Bash 4.4 or newer on Linux, macOS or WSL; on Windows use the [PowerShell integration](powershell.md). macOS ships Bash 3.2, where the plugin only prints a message, so install a newer Bash there and use it as your shell. No framework is needed. Run:

```bash
wissetty bash setup
exec bash
```

The setup asks whether you see icons correctly and which editor to use, and writes a block between `# >>> wissetty initialize >>>` and `# <<< wissetty initialize <<<` to `~/.bashrc`. The previous file is saved as `.bashrc.bak.<date>`. You can run the setup again at any time; it updates the block in place.

A login shell, the default in macOS terminals, reads `.bash_profile`, `.bash_login` or `.profile` instead of `.bashrc`. If the plugin is not loaded there, the setup and the doctor name the file and show the line to add. They do not change that file.

The block loads two parts, which you can also load yourself in `.bashrc`:

```bash
eval "$(wissetty bash plugin)"   # the : commands, keys and completion
eval "$(wissetty bash theme)"    # agent, model and token usage in the prompt
```

Load them after other tools that change the prompt or the keys, such as Starship, Atuin or fzf.

### Layout of the prompt

The theme shows the status and your own prompt on separate lines, so the whole width of the last line is free for the command:

```text
WISSETTY 16.6k  Qwen4-35B MEDIUM
user@host:~/project
❯
```

- The sign at the end of your prompt, such as `$`, becomes `❯`. Root, and a locale without UTF-8, keep the usual sign of Bash.
- A prompt that already has several lines, for example from Starship, keeps its layout and its sign. Only the status gets a line of its own.
- With [ble.sh](#use-blesh) your prompt does not change, because the status is on the right.

To have the status and your unchanged prompt on one line, set the variable in `.bashrc`, before the block of Wissetty:

```bash
WISSETTY_PROMPT_LAYOUT=inline
```

With `off` the theme leaves the prompt alone, and you [show the status where you want it](prompt.md), for example with Starship or oh-my-posh.

The theme does not show the Git branch itself, but it keeps everything that your own prompt shows. Git comes with a function for the branch. Set your prompt in `.bashrc`, before the block of Wissetty:

```bash
. /usr/lib/git-core/git-sh-prompt
PS1='\u@\h:\w$(__git_ps1 " (%s)")\$ '
```

The branch then follows the directory. This is the path of the file on Debian and Ubuntu; other systems keep `git-sh-prompt` or `git-prompt.sh` elsewhere.

## Prompt with `:`

Type a colon, a space and your question, or a command:

```bash
: run the last command again and explain the error
:sage how does caching work here?
:commit
```

Bash does not interpret the text, so quotes, `$`, `*` and `|` need no escaping. These topics are the same as in ZSH:

- [Prompts, agents and attached files](zsh.md#prompt-with-)
- [Placeholders for long pasted texts](zsh.md#paste-long-texts), with a [difference in the history](#differences-from-zsh)
- [Messages while the agent works](experimental/messages.md), an experiment, also [during commands](experimental/messages-during-commands.md)
- [Follow-up prompts](experimental/follow-up.md) with `:.`, an experiment
- [All `:` commands](zsh.md#commands-and-keybindings); `:help` lists them with their short aliases
- [Commands for your MCP servers](experimental/mcp-commands.md), such as `:mcp`, `:mcp-login` and `:mcp-toggle`, an experiment
- [The worktree of the agent](experimental/agent-worktree.md), `:worktree`, an experiment
- [Switching conversations](zsh.md#switch-conversations)
- [Copying over SSH](zsh.md#copy-over-ssh)
- [Session overrides and saved defaults](zsh.md#session-overrides-and-saved-defaults)

## Keys

| Key | Action |
| --- | --- |
| Tab after `:` | Choose a command |
| Tab after `@` | Choose a file |
| Enter, Ctrl+J, Ctrl+O | Run the line |
| Alt+: or Alt+; | Put `:` before the text you typed, to send it to Wissetty |
| Alt+E | Edit the text you typed in your editor. A `:command` in front of it is kept |
| Alt+V | Attach the [image of the clipboard](experimental/paste-image.md) (experimental) |
| Ctrl+X Ctrl+E, or `v` in the Vi command mode | Continue a `:` line in the editor, like `:edit` |
| Ctrl+R | Search the history; `:` lines are saved there too |

`wissetty bash keyboard` prints the general line-editing keys as well.

- If Tab runs `menu-complete` or a function of your own, it keeps doing so. Choose commands and files with Ctrl+X Tab.
- The Alt keys work in the Emacs mode and in both Vi modes. On macOS the Option key must work as Meta; `wissetty bash doctor` checks this.
- In the Vi mode, wait half a second after Escape before you press `:`, `;`, `e` or `v`. The terminal sends the same bytes for Alt and the key.
- If you bound one of the other keys to something else, the plugin leaves it alone, unlike in ZSH. A `:` line that you submit with such a key goes to Bash.

## Differences from ZSH

- `:` commands and attached files are not coloured while you type.
- Agent, model and token usage are shown [above the prompt](#layout-of-the-prompt). With [ble.sh](#use-blesh) they are on the right. They need the shell option `promptvars`, which is on by default.
- `:suggest`, `:edit` and `:commit-preview` (or `:commit preview`) place their result in the next prompt line. If your terminal does not support this, the line stays empty; press Enter once to insert the text.
- A prompt with several lines is one line in the history, with the sign `␤` and a no-break space for each line break, because Bash would load it as several entries in a new shell. When you send the recalled line or open it in the editor, the line breaks come back. If your own text contains exactly this pair of characters, it becomes a line break too. With ble.sh the line breaks stay visible.
- Placeholders for long pasted texts need the Readline setting `enable-bracketed-paste`.

## Terminal context

By default the plugin remembers the last five commands you ran in the terminal, with their exit codes, and sends them along with `:` prompts and `:suggest`. The output of the commands is not recorded, but the command text is, including anything secret you typed in it.

The agent therefore does not see the error message. It can run the command again to get it; if the command changes something, paste the message into the prompt instead. In tmux you can also let the agent [see the screen](zsh.md#terminal-output-in-tmux).

Unlike in ZSH, only commands that Bash saves in its history are recorded. Left out are commands that `HISTCONTROL` or `HISTIGNORE` excludes, for example with a leading space or repeated under `ignoredups`, and commands of several lines when `cmdhist` is off.

To stop recording commands, set the variable before the line that loads the plugin in `.bashrc`:

```bash
export WISSETTY_TERM=false
```

The plugin uses the [same variables as the ZSH plugin](zsh.md#terminal-context).

## Use ble.sh

[ble.sh](https://github.com/akinomyoga/ble.sh) is an optional line editor for Bash. When it is loaded, before or after the plugin, Wissetty uses it and shows the status on the right. The setup does not install it.

You need ble.sh 0.4.0-devel3 or newer. With version 0.3 the plugin prints a message and the `:` commands are off. They are also off after `ble-detach`; open a new terminal to use them again.

## Diagnose or remove the integration

```bash
wissetty bash doctor
```

It starts a new Bash with your `.bashrc`, checks the version, the plugin, the theme, the keys and ble.sh there, and says how to fix what it finds. See also [Troubleshooting](troubleshooting.md#shell-and-mcp-diagnostics).

To remove the integration, delete the block from `# >>> wissetty initialize >>>` to `# <<< wissetty initialize <<<` from your `.bashrc` and open a new terminal.
