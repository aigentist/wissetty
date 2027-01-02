---
name: clean-up-work
description: Remove what a finished piece of work in this repository left behind, such as its worktree, local branch, scratch files, check logs and trial data, after checking that it is merged and nothing gets lost. Use when the user asks to clean up, tidy up or "clean up after yourself", or agrees to it after a merge.
---

# Clean Up Work

Several agents use the same clone. Remove only what this session created. The request to clean up is the agreement to delete the session's own merged branch and the items in step 3, and nothing else.

Never use `git worktree remove --force`. If a guard or hook blocks a command, do not look for another way: give the user the exact command and ask.

## 1. Check that the work is finished

Run the commands from the main directory of the clone, not from the worktree.

```bash
gh pr view <number> --repo aigentist/wissetty --json state,headRefOid
git fetch origin
git merge-base --is-ancestor <branch> origin/main; echo $?
git -C <worktree> status --short --ignored
lsof -d cwd,txt 2>/dev/null | grep -F '<worktree>'
```

- The pull request is `MERGED`, and the ancestor check prints `0`. After a squash or rebase merge it prints `1`; then `git rev-parse <branch>` must be equal to `headRefOid`.
- The worktree has no changed or untracked files. Ignored build output such as `target/` is fine; ask about other ignored files.
- No process uses the worktree. End only those that this session started.

If one of these is not true, keep the worktree and the branch and say why.

## 2. Lose nothing

Check that the plan of the work is gone from `plans/` on `origin/main` and that its content was moved as "Plans" in `AGENTS.md` says. Offer an issue for unfinished work that is recorded nowhere else.

## 3. Remove what this session created

- **Worktree:** `git worktree remove <worktree>`
- **Local branch:** `git branch -d` compares with the upstream or the local `main`, which can be gone or behind. Compare with `origin/main` instead:

  ```bash
  git branch --set-upstream-to=origin/main <branch>
  git branch -d <branch>
  ```

  Use `-D` only after a squash or rebase merge that passed step 1.
- **Scratch files** outside the repository, such as drafts of issues and pull requests.
- **Check logs:** the `quality-check-*` directories in the temporary directory that a `log` path in this session named. Other sessions have such directories too.
- **tmux:** `tmux -L <name> kill-server` for each server that this session started, never the default server. Then remove its socket if it is still there.
- **Trial data:** the directories that this session passed to `scripts/dev.sh --data`. They can hold API keys in `.credentials.json`, so do not leave or copy them. Keep `~/.wissetty-dev`, which all worktrees share.

Look at each path before you delete it.

## 4. Ask about the rest

List everything that belongs to others or whose origin is uncertain, such as other worktrees, branches and temporary files, and ask. Do not delete it because it looks old or merged.

## 5. Report

Say briefly what was removed, what remains and why.
