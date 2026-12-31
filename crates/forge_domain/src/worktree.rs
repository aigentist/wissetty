use std::path::PathBuf;

use derive_setters::Setters;
use serde::{Deserialize, Serialize};

/// The git worktree in which the agent of a conversation works, while the
/// session stays in the main directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Setters, Serialize, Deserialize)]
#[setters(into, strip_option)]
pub struct ActiveWorktree {
    /// Root of the worktree
    pub path: PathBuf,
    /// Directory in the worktree that corresponds to the directory of the
    /// session
    pub cwd: PathBuf,
    /// Branch that was created with the worktree
    pub branch: String,
    /// Root of the checkout in which the session runs
    pub main_dir: PathBuf,
    /// Ignored files copied from the main directory
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copied: Vec<CopiedFile>,
}

/// An ignored file that was copied into a new worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedFile {
    /// Path relative to the root of the worktree
    pub path: PathBuf,
    /// Hash of the content at the time of the copy
    pub hash: String,
}

impl CopiedFile {
    /// Creates the record of a copy.
    ///
    /// # Arguments
    /// * `path` - Path relative to the root of the worktree
    /// * `hash` - Hash of the copied content
    pub fn new(path: impl Into<PathBuf>, hash: impl Into<String>) -> Self {
        Self { path: path.into(), hash: hash.into() }
    }
}

impl ActiveWorktree {
    /// Creates a worktree whose working directory is its root.
    ///
    /// # Arguments
    /// * `path` - Root of the worktree
    /// * `branch` - Branch of the worktree
    /// * `main_dir` - Root of the checkout in which the session runs
    pub fn new(
        path: impl Into<PathBuf>,
        branch: impl Into<String>,
        main_dir: impl Into<PathBuf>,
    ) -> Self {
        let path = path.into();
        Self {
            cwd: path.clone(),
            path,
            branch: branch.into(),
            main_dir: main_dir.into(),
            copied: Vec::new(),
        }
    }

    /// Returns the rules for an agent that works in this worktree, for its
    /// system prompt.
    pub fn rules(&self) -> String {
        format!(
            "You work in your own git worktree {} on the branch `{}`. Relative paths, searches and commands without a directory use it. The session runs in the main directory {}. You can read files there, but do not change anything in it, also not with a shell command.",
            self.path.display(),
            self.branch,
            self.main_dir.display()
        )
    }
}

/// What a new worktree is made from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Setters)]
#[setters(into, strip_option)]
pub struct NewWorktree {
    /// Name of the branch to create
    pub branch: String,
    /// Commit, branch or tag to start from; the current commit if not set
    pub base: Option<String>,
}

impl NewWorktree {
    /// Creates a request for a worktree that starts from the current commit.
    ///
    /// # Arguments
    /// * `branch` - Name of the branch to create
    pub fn new(branch: impl Into<String>) -> Self {
        Self { branch: branch.into(), base: None }
    }
}

/// A worktree that was just created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktree {
    /// The new worktree
    pub worktree: ActiveWorktree,
    /// Uncommitted changes of the main directory, which are not in the
    /// worktree, as `git status` shows them
    pub uncommitted: Vec<String>,
}

/// Why a worktree is not removed without a confirmation: what would be lost, or
/// that it may be another worktree. Its branch always stays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Setters)]
#[setters(into, strip_option)]
pub struct WorktreeLosses {
    /// Changed and untracked files, as `git status` shows them
    pub uncommitted: Vec<String>,
    /// Copied files that were changed after the copy
    pub changed_copies: Vec<PathBuf>,
    /// Commit that no branch contains
    pub commit: Option<String>,
    /// Branch of the worktree if it is not the one it was created with
    pub other_branch: Option<String>,
    /// Submodules with a repository of their own in the worktree, which is
    /// deleted with all its commits
    pub submodules: Vec<PathBuf>,
}

impl WorktreeLosses {
    /// Returns whether nothing is lost.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Returns one line for each thing that is lost. Changed files come last,
    /// because there can be many and a caller may shorten the list.
    pub fn lines(&self) -> Vec<String> {
        let copies = self
            .changed_copies
            .iter()
            .map(|path| format!("changed copy: {}", path.display()));
        let commit = self
            .commit
            .iter()
            .map(|commit| format!("commit without a branch: {commit}"));
        let other_branch = self
            .other_branch
            .iter()
            .map(|branch| format!("the worktree is now on another branch: {branch}"));
        let submodules = self.submodules.iter().map(|path| {
            format!(
                "submodule with the commits that were not pushed: {}",
                path.display()
            )
        });
        submodules
            .chain(commit)
            .chain(other_branch)
            .chain(copies)
            .chain(self.uncommitted.iter().cloned())
            .collect()
    }
}

/// The result of an attempt to remove a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeRemoval {
    /// The worktree is removed, its branch is kept.
    Removed,
    /// Nothing was removed, because these losses were not confirmed.
    Refused(WorktreeLosses),
}

/// A worktree of the repository, as git lists it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Setters)]
#[setters(into, strip_option)]
pub struct ListedWorktree {
    /// Root of the worktree
    pub path: PathBuf,
    /// Its branch, or none for a detached `HEAD`
    pub branch: Option<String>,
}

impl ListedWorktree {
    /// Creates an entry without a branch.
    ///
    /// # Arguments
    /// * `path` - Root of the worktree
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), branch: None }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_losses_are_listed_one_per_line() {
        let fixture = WorktreeLosses::default()
            .uncommitted(vec!["?? new.txt".to_string()])
            .changed_copies(vec![PathBuf::from(".env")])
            .commit("abc123")
            .other_branch("fix/b")
            .submodules(vec![PathBuf::from("lib")]);

        let actual = (fixture.is_empty(), fixture.lines());

        let expected = (
            false,
            vec![
                "submodule with the commits that were not pushed: lib".to_string(),
                "commit without a branch: abc123".to_string(),
                "the worktree is now on another branch: fix/b".to_string(),
                "changed copy: .env".to_string(),
                "?? new.txt".to_string(),
            ],
        );
        assert_eq!(actual, expected);
    }
}
