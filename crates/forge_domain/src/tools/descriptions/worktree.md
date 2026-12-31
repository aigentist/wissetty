Creates a separate git worktree with its own new branch and lets you work there, or removes that worktree. The conversation and the terminal of the user stay in the main directory.

When to use it:
- Only when the user asks for a worktree, or when the rules of the project ask for one. Otherwise work in the current directory.
- Make it the only tool call of your message. A message with more calls runs none of them.

`create`:
- Choose a short name for `branch` from the task, for example `feat/login-limit`, unless the user or the project rules name one. The branch must not exist yet. The directory is created next to the repository.
- Set `base` only when the user or the project rules name another starting point than the current commit.
- Afterwards relative paths, searches and shell commands without a directory use the worktree. File tools refuse to change the main directory, but you can still read it. Do not change it with shell commands either.
- Uncommitted changes of the main directory are not in the worktree. The result lists them. Tell the user the path, the branch and these changes.
- You can have one active worktree.

`remove`:
- Use it only when the user or the project rules ask for it. It removes only the active worktree of this conversation. The branch and its commits stay.
- It is refused while files are uncommitted or untracked, or copied files such as `.env` were changed. Never delete or commit files only to make it work. Tell the user what is left. The user can decide with `/worktree remove`.

Only the agent of the main conversation can use this tool.
