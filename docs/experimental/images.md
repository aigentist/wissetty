# Images in the terminal

In Kitty and Ghostty you see the images of a conversation at their place in the text, instead of only a placeholder such as `[🖼 diagram]`. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn the images on or off

For one start:

```bash
WISSETTY_INLINE_IMAGES=true wissetty
```

In [ZSH](../zsh.md) and [Bash](../bash.md), for all `:` commands of the current shell:

```bash
export WISSETTY_INLINE_IMAGES=true
```

Permanently, choose **Images in the terminal** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
inline_images = true
```

## Supported terminals

| Terminal | Images |
| --- | --- |
| Kitty 0.30 or later | Yes |
| Ghostty | Yes, but not tried yet. [Tell us](README.md#tell-us-what-you-think) how it works for you |
| tmux in one of these terminals | Yes, with the [setting](#use-it-in-tmux) below |
| Every other terminal, Windows | No, the placeholder stays |

It also works over SSH. Wissetty asks the terminal at your first message what it supports. If the output goes to a file or another program, it asks nothing and shows no images.

### Use it in tmux

tmux must pass the images on to the terminal around it. Add this to `~/.tmux.conf`:

```text
set -g allow-passthrough on
```

For a tmux that is already running, also run `tmux set -g allow-passthrough on`. **Every program in a visible tmux pane, also one on a remote host, can then send any control sequence to your terminal.** Without the setting, or if the session is also open in a terminal that is not supported, the placeholder stays.

## How it works

Wissetty shows:

- images that you [attach](../usage.md#attach-files-and-images) with `@[path]`, below your message
- images that a tool returns, for example when the agent reads an image file or an [MCP server](../mcp.md) sends one
- local images in the answer of the agent, such as `![diagram](docs/diagram.png)`, below the line or table that names them

PNG, JPEG, WebP and GIF files are supported. A large image is made smaller to fit the terminal, at most 100 columns and 20 rows. A small one keeps its size.

An image on the internet is never downloaded. While the experiment is on, you see its address after the placeholder, so that you can open it yourself:

```text
[🖼 chart] (https://example.com/chart.png)
```

## Examples

Attach a screenshot:

```text
What is wrong in this screenshot? @[docs/error.png]
```

Let the agent show an image of the project:

```text
Show me docs/diagram.png as a Markdown image
```

## Limits

- A local image in an answer is never shown in the [restricted mode](../security-and-privacy.md#restricted-mode-and-permission-rules), because the agent chooses the file.
- A file larger than [`max_file_size_bytes`](../configuration.md#limits-for-files-search-and-commands), 100 MiB by default, or an image that needs more than 256 MiB of memory is not shown.
- An image that cannot be read is left out. The placeholder in the answer stays.
- A GIF cannot be [attached](../usage.md#attach-files-and-images) with `@[path]`. It is shown when a tool returns it or an answer names it, but only its first picture.
- If the agent works in [its own worktree](agent-worktree.md), a relative path in its answer still means the directory of the session. Ask for the absolute path to see an image of the worktree.
- Images in the reasoning of the model and in an old answer that you show again stay placeholders.
- If you make the window narrower, images that are already there break.
- In tmux an image stays empty if its window was not visible when the image was sent.
- If you open a tmux window in a second session in a terminal that is not supported, you see wrong characters there instead of the image.
- What you type in the moment in which Wissetty asks the terminal is lost. It waits for at most one second. On a very slow connection, a later answer can appear as typed characters.
- If you turn off `allow-passthrough` while the agent works, the images of this answer are empty.

## Background

[Issue #380](https://github.com/aigentist/wissetty/issues/380).
