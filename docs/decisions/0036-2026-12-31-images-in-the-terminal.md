# 0036: Images are drawn only in terminals known by name, as an experiment

- **Date:** 2026-12-31
- **Status:** in force
- **Source:** [#380](https://github.com/aigentist/wissetty/issues/380)

## Decision

With `inline_images = true`, Wissetty draws attached images, images from tools and local images of an answer with the Unicode placeholders of the Kitty graphics protocol, in tmux and outside it. At the first message it asks the terminal for its name. Only Kitty 0.30 or later and Ghostty get pictures, outside tmux only after they also answer the graphics query. In tmux, every message checks `allow-passthrough` and the terminals of the session. The setting is off by default.

## Reasons

- The graphics query alone is not enough: terminals without placeholders can answer it with OK as well, and tmux takes it for a new title of the pane.
- Placeholders are text, so the picture scrolls with the conversation, also in tmux.
- Ctrl+C takes effect only after the query has ended. Otherwise the query would read the keys of the next prompt and change its terminal settings.
- Pictures are always encoded again: one format, less data and no metadata.
- In the restricted mode local images of an answer keep the placeholder, because the agent chooses these paths without a question.
- A remote image is never requested, because its address could carry data out. The user sees the address instead.

## Rejected

- **A graphics query through tmux:** a late answer could arrive as typed keys.
- **Sixel, animation and other terminals:** not needed for the request.
- **Checking all tmux sessions that show the same window:** a linked window that is also open in an unsupported terminal is rare. It shows wrong characters there, which the documentation says.
- **The limit of `read` for the size of a file:** it would skip normal screenshots. `max_file_size_bytes` applies.

## Consequences

- A new terminal must be added by name, after a trial.
- The next prompt must not get the rows of the pictures with the output of the tmux pane, so they are left out there.
- Before the setting is turned on by default, Ghostty must be tried, with a wide picture and in tmux.
