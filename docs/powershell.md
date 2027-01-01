# PowerShell integration

The PowerShell plugin adds a `:` prefix to your normal shell on Windows. A line that starts with `:` goes to Wissetty, everything else runs as usual. It offers the same commands as the [ZSH integration](zsh.md); this page describes the setup and what is different in PowerShell.

## Set up the plugin and theme

You need PowerShell 7.4 or newer, which you start with `pwsh`. Windows itself contains only Windows PowerShell 5.1, where the plugin does not work. To install the current version, run `winget install Microsoft.PowerShell`. Then run in PowerShell or `cmd.exe`:

```powershell
wissetty setup
```

Open a new PowerShell 7 window afterwards. The `:` prefix works there, not in `cmd.exe`.

The setup writes a block between `# >>> wissetty initialize >>>` and `# <<< wissetty initialize <<<` to your profile, the file that `$PROFILE` names in the PowerShell console. If the file exists, it is first saved next to it with the ending `.bak.<date>`. You can run the setup again at any time; it updates the block in place.

If the execution policy is `Restricted` or `AllSigned`, PowerShell does not load the profile. The setup and the doctor say so, but do not change the policy. To allow your own scripts, run:

```powershell
Set-ExecutionPolicy -Scope CurrentUser RemoteSigned
```

Keep the block at the end of the profile. If `Set-PSReadLineOption -EditMode`, oh-my-posh, Starship or your own `prompt` function comes later, it replaces the keys or the status of the plugin. What you set before the block is kept: your prompt, your keys and a `PSConsoleHostReadLine` function of your own.

The block loads two parts: `wissetty powershell plugin` with the `:` commands, keys and completion, and `wissetty powershell theme` with agent, model and token usage in the prompt. Without the line for the theme the prompt stays as it was.

### Layout of the prompt

The theme shows the status and your own prompt on separate lines, so the whole width of the last line is free for the command:

```text
WISSETTY 16.6k  Qwen4-35B MEDIUM
PS C:\project
❯
```

- The sign at the end of your prompt, such as `>`, becomes `❯`. A nested prompt shows several, like `>>`.
- A prompt that already has several lines, for example from Starship, keeps its layout and its sign. Only the status gets a line of its own.

To have the status and your unchanged prompt on one line, set the variable in your profile, before the block:

```powershell
$env:WISSETTY_PROMPT_LAYOUT = 'inline'
```

With `off` the theme leaves the prompt alone, and you [show the status where you want it](prompt.md), for example with Starship or oh-my-posh.

## Prompt with `:`

Type a colon, a space and your question, or a command:

```powershell
: run the last command again and explain the error
:sage how does caching work here?
:commit
```

PowerShell does not interpret the text, so quotes, `$`, backticks, `|`, `>` and `;` need no escaping. Pasted text of several lines is sent as one prompt. These topics are the same as in ZSH:

- [Prompts, agents and attached files](zsh.md#prompt-with-)
- [All `:` commands](zsh.md#commands-and-keybindings); `:help` lists them with their short aliases
- [Follow-up prompts](experimental/follow-up.md) with `:.`, an experiment
- [Commands for your MCP servers](experimental/mcp-commands.md), such as `:mcp`, `:mcp-login` and `:mcp-toggle`, an experiment
- [The worktree of the agent](experimental/agent-worktree.md), `:worktree`, an experiment
- [Switching conversations](zsh.md#switch-conversations)
- [Copying over SSH](zsh.md#copy-over-ssh)
- [Session overrides and saved defaults](zsh.md#session-overrides-and-saved-defaults)

## Keys

| Key | Action |
| --- | --- |
| Enter | Run the line |
| Tab after `:` | Choose a command |
| Tab after `@` | Choose a file |
| Alt+V | Attach the [image of the clipboard](experimental/paste-image.md) (experimental) |

They work in the Windows, Emacs and Vi mode of PSReadLine. On other lines Enter and Tab do what they did before, so Tab still completes a splatted variable such as `@options`. Tab also completes the commands and options of `wissetty`.

`wissetty powershell keyboard` prints the general line-editing keys as well.

## Differences from ZSH

- Alt+V is the only Alt key. Use `:edit` to write a prompt in your editor.
- `:edit` and the other commands that open an editor use `WISSETTY_EDITOR` or `EDITOR`, otherwise Notepad.
- `:commands` and attached files are not coloured while you type, and the path of a file that you drop on the window is not marked with `@`.
- Agent, model and token usage are shown [above the prompt](#layout-of-the-prompt).
- `:suggest` writes a PowerShell command. The results of `:suggest`, `:edit` and `:commit-preview` (or `:commit preview`) appear in the next prompt line after about a third of a second. Wait for them before you type.

## Terminal context

By default the plugin remembers the last five commands you ran in the terminal, with their exit codes, and sends them along with `:` prompts and `:suggest`. The output of the commands is not recorded, but the command text is, including anything secret you typed in it.

The agent therefore does not see the error message. It can run the command again to get it; if the command changes something, paste the message into the prompt instead.

Only commands that PSReadLine saves in its history file are recorded. PSReadLine leaves out commands that look like they contain a password or key, and those that your own `AddToHistoryHandler` rejects. With `HistorySaveStyle` set to `SaveNothing`, no commands are recorded.

To stop recording commands, set the variable in your profile, before the block:

```powershell
$env:WISSETTY_TERM = 'false'
```

The plugin uses the [same variables as the ZSH plugin](zsh.md#terminal-context), except `WISSETTY_TERM_OUTPUT` and `WISSETTY_TERM_OSC133`, which have no effect in PowerShell.

## Known limits

- **Other shells on Windows:** Windows PowerShell 5.1, `cmd.exe`, Git Bash and MSYS2 have no `:` commands. In WSL, install Wissetty for Linux and use [ZSH](zsh.md) or [Bash](bash.md).
- **PowerShell terminal of the VS Code extension:** it has a profile of its own, which the setup does not change. The normal terminal of VS Code works.
- **Long pastes:** if the terminal pauses while it inserts text of several lines, the first part can be sent alone. Ctrl+V in the Windows mode inserts everything at once, unless your terminal uses the key itself.
- **Signed profiles:** the setup changes the file, so sign it again. If a group policy sets the execution policy, only your administrator can change it.

## Diagnose or remove the integration

```powershell
wissetty powershell doctor
```

It checks the version of PowerShell, PSReadLine, the execution policy and the block in your profile, and says how to fix what it finds. See also [Troubleshooting](troubleshooting.md#shell-and-mcp-diagnostics).

To remove the integration, open the profile with `notepad $PROFILE`, delete the block from `# >>> wissetty initialize >>>` to `# <<< wissetty initialize <<<` and open a new window.
