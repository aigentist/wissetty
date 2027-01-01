# Images from the clipboard

You take a screenshot, press Alt+V and ask about it, without saving it to a file first. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn the key on or off

For one start:

```bash
WISSETTY_PASTE_IMAGE=true wissetty
```

In [ZSH](../zsh.md) and [Bash](../bash.md), for the current shell:

```bash
export WISSETTY_PASTE_IMAGE=true
```

In [PowerShell](../powershell.md), for the current window:

```powershell
$env:WISSETTY_PASTE_IMAGE = "true"
```

Permanently, choose **Images from the clipboard** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
paste_image = true
```

## How it works

Alt+V reads the image on the clipboard, saves it as a PNG file and puts its `@[path]` at the cursor. This works in the interactive mode and on the command line of ZSH, Bash and PowerShell:

```text
: What is wrong here? @[/home/me/.wissetty/pasted-images/20261231-142530-x7Kq2b.png]
```

You see the path before you send the message. Delete it, and the image is not sent. Otherwise it is a normal [attached image](../usage.md#attach-files-and-images), so the model must support images.

If there is no image on the clipboard, or the clipboard cannot be read, a message says so and your text stays as it is. Pasting text works as before.

Press Alt+V without Shift. In the vi mode of ZSH, which is also on when `EDITOR` or `VISUAL` contains `vi`, such as `nvim`, Alt+Shift+V is the same as Esc and `V` and selects the line. Likewise, Esc and then a quick `v` is the same as Alt+V there.

On macOS the terminal must send Option as Meta (Esc+), otherwise Option+V types a character.

## Use another key

If Alt+V already has a function in your shell, the plugin leaves it alone. While the experiment is off, the key of the plugin does nothing.

In ZSH, bind the widget after the Wissetty block in `.zshrc`, here to Ctrl+X Ctrl+V:

```zsh
bindkey '^X^V' forge-paste-image
```

In Bash, let another key press Alt+V, in `.bashrc`:

```bash
bind '"\C-x\C-v": "\ev"'
```

In the interactive mode and in PowerShell the key cannot be changed yet.

## Saved images

The images are in `pasted-images/` in the [data directory](../security-and-privacy.md#credentials-conversations-and-logs-on-disk). On Linux and macOS only you can read them; on Windows they get the permissions of the directory.

Wissetty deletes an image that is older than 7 days at its next start, also after you turned the experiment off, or when you press Alt+V again. Do not keep other files in this directory, because Wissetty deletes them in the same way. An image that you have sent is also stored in the conversation, so you can continue the conversation later without the file. Only a message that you have not sent yet, or that you take from the history, can name a file that is gone. Wissetty then says that the path does not exist.

## Limits

- Over SSH, Wissetty cannot reach the clipboard of your computer. The message says so. Copy the image to a file on the remote machine and attach it with `@[path]`.
- It attaches one image each time you press the key. Files that you copied in a file manager are not attached.
- Under X11 only an image in the PNG format is found. Under Wayland PNG and JPEG work.
- Under Wayland the desktop must give programs access to the clipboard. Otherwise Wissetty asks the clipboard of X11, if there is one.
- If the path of the data directory contains `#`, the image is not attached.
- While the clipboard is read, you cannot type.
- The key does not work in the input for [messages while the agent works](messages.md).
- Android gives no access to the clipboard.
- It was tried on Linux with X11. Nobody has tried it yet with Wayland, on macOS or on Windows.

## Background

[Issue #386](https://github.com/aigentist/wissetty/issues/386).
