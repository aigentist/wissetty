use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail, ensure};
use forge_app::domain::{
    ActiveWorktree, CopiedFile, CreatedWorktree, ListedWorktree, NewWorktree, WorktreeLosses,
    WorktreeRemoval,
};
use forge_app::{GitInfra, WorktreeService, compute_hash};
use tokio::fs;

use crate::utils::follow_links;

/// File in the main directory that lists ignored files to copy, in the syntax
/// of `.gitignore`.
const INCLUDE_FILE: &str = ".worktreeinclude";

/// Creates and removes the worktrees in which agents work.
pub struct ForgeWorktree<F>(Arc<F>);

impl<F> ForgeWorktree<F> {
    /// Creates the service.
    ///
    /// # Arguments
    /// * `infra` - Runs git
    pub fn new(infra: Arc<F>) -> Self {
        Self(infra)
    }
}

/// Returns the directory of a new worktree, next to the main directory.
fn sibling(main_dir: &Path, branch: &str) -> anyhow::Result<PathBuf> {
    let (Some(parent), Some(name)) = (main_dir.parent(), main_dir.file_name()) else {
        bail!("There is no place next to {}", main_dir.display());
    };
    let suffix = branch.replace(
        |char: char| !char.is_alphanumeric() && !"._-".contains(char),
        "-",
    );
    Ok(parent.join(format!("{}-{suffix}", name.to_string_lossy())))
}

/// Returns a path in the form that git gets as an argument.
fn argument(path: &Path) -> anyhow::Result<&str> {
    path.to_str()
        .with_context(|| format!("The path {} is not valid Unicode", path.display()))
}

impl<F: GitInfra> ForgeWorktree<F> {
    /// Runs git and returns its output without the last line break.
    async fn git(&self, dir: &Path, args: &[&str]) -> anyhow::Result<String> {
        let output = self.0.run_git(args, dir).await?;
        ensure!(
            output.exit_code == Some(0),
            "`{}` failed: {}",
            output.command,
            output.stderr.trim()
        );
        let text = output.stdout;
        Ok(text.strip_suffix('\n').map(str::to_string).unwrap_or(text))
    }

    /// Returns the changed and untracked files of a checkout.
    async fn uncommitted(&self, dir: &Path) -> anyhow::Result<Vec<String>> {
        let status = self
            .git(
                dir,
                &[
                    "-c",
                    "core.quotePath=false",
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignore-submodules=none",
                ],
            )
            .await?;
        Ok(status.lines().map(str::to_string).collect())
    }

    /// Returns the untracked files that match the given ignore rules.
    async fn ignored(&self, dir: &Path, rules: &str) -> anyhow::Result<HashSet<PathBuf>> {
        let files = self
            .git(dir, &["ls-files", "-z", "--others", "--ignored", rules])
            .await?;
        Ok(files
            .split('\0')
            .filter(|file| !file.is_empty())
            .map(PathBuf::from)
            .collect())
    }

    /// Copies the ignored files that the user listed into the worktree.
    async fn copy_ignored(
        &self,
        main_dir: &Path,
        worktree: &Path,
    ) -> anyhow::Result<Vec<CopiedFile>> {
        if !fs::try_exists(main_dir.join(INCLUDE_FILE)).await? {
            return Ok(Vec::new());
        }
        let listed = self
            .ignored(main_dir, &format!("--exclude-from={INCLUDE_FILE}"))
            .await?;
        let ignored = self.ignored(main_dir, "--exclude-standard").await?;
        let mut files: Vec<_> = listed.intersection(&ignored).collect();
        files.sort();

        let mut copied = Vec::new();
        for file in files {
            let source = main_dir.join(file);
            let target = worktree.join(file);
            let is_file = fs::metadata(&source).await.is_ok_and(|meta| meta.is_file());
            if !is_file || fs::symlink_metadata(&target).await.is_ok() {
                continue;
            }
            ensure!(
                follow_links(&target, worktree).starts_with(worktree),
                "{} cannot be copied, because a link leads out of the worktree",
                file.display()
            );
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).await?;
            }
            fs::copy(&source, &target)
                .await
                .with_context(|| format!("Failed to copy {}", file.display()))?;
            copied.push(CopiedFile::new(
                file,
                compute_hash(fs::read(&target).await?),
            ));
        }

        // The rules of the new branch can differ, and then the agent would
        // commit a copied secret
        let ignored = self.ignored(worktree, "--exclude-standard").await?;
        if let Some(copy) = copied.iter().find(|copy| !ignored.contains(&copy.path)) {
            bail!(
                "{} is listed in {INCLUDE_FILE}, but git does not ignore it in the new worktree. Commit the rule in .gitignore first, or start from a commit that has it.",
                copy.path.display()
            );
        }
        Ok(copied)
    }

    /// Returns the submodules of a checkout, also those without files.
    async fn submodules(&self, dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
        let files = self.git(dir, &["ls-files", "-z", "--stage"]).await?;
        Ok(files
            .split('\0')
            .filter(|entry| entry.starts_with("160000 "))
            .filter_map(|entry| entry.split_once('\t'))
            .map(|(_, path)| PathBuf::from(path))
            .collect())
    }

    /// Checks the branch out into the empty directory and copies files.
    async fn fill(&self, worktree: ActiveWorktree, prefix: &str) -> anyhow::Result<ActiveWorktree> {
        let path = worktree.path.clone();
        self.git(
            &worktree.main_dir,
            &["worktree", "add", argument(&path)?, &worktree.branch],
        )
        .await?;
        let copied = self.copy_ignored(&worktree.main_dir, &path).await?;
        let cwd = path.join(prefix);
        let cwd = if cwd.is_dir() { cwd } else { path };
        Ok(worktree.copied(copied).cwd(cwd))
    }

    /// Returns why the worktree should not be removed without asking.
    async fn losses(
        &self,
        worktree: &ActiveWorktree,
        submodules: &[PathBuf],
    ) -> anyhow::Result<WorktreeLosses> {
        let path = &worktree.path;
        let mut losses = WorktreeLosses::default()
            .uncommitted(self.uncommitted(path).await?)
            .submodules(
                submodules
                    .iter()
                    .filter(|submodule| path.join(submodule).join(".git").exists())
                    .cloned()
                    .collect::<Vec<_>>(),
            );

        for copy in &worktree.copied {
            let file = path.join(&copy.path);
            if fs::symlink_metadata(&file).await.is_err() {
                continue;
            }
            let is_same = fs::read(&file)
                .await
                .is_ok_and(|content| compute_hash(content) == copy.hash);
            if !is_same {
                losses.changed_copies.push(copy.path.clone());
            }
        }

        let head = self
            .git(path, &["rev-parse", "--symbolic-full-name", "HEAD"])
            .await?;
        match head.strip_prefix("refs/heads/") {
            Some(branch) if branch == worktree.branch => {}
            Some(branch) => losses.other_branch = Some(branch.to_string()),
            None => {
                let commit = self.git(path, &["rev-parse", "HEAD"]).await?;
                let references = self
                    .git(path, &["for-each-ref", "--count=1", "--contains", &commit])
                    .await?;
                if references.is_empty() {
                    losses.commit = Some(commit);
                }
            }
        }
        Ok(losses)
    }
}

#[async_trait::async_trait]
impl<F: GitInfra> WorktreeService for ForgeWorktree<F> {
    async fn create_worktree(
        &self,
        request: NewWorktree,
        cwd: &Path,
    ) -> anyhow::Result<CreatedWorktree> {
        let main_dir = self
            .git(cwd, &["rev-parse", "--show-toplevel"])
            .await
            .context("A worktree needs a git repository with a working directory")?;
        let main_dir = PathBuf::from(main_dir);
        let prefix = self.git(cwd, &["rev-parse", "--show-prefix"]).await?;

        let branch = request.branch.as_str();
        let base = request.base.as_deref().unwrap_or("HEAD");
        ensure!(
            !branch.starts_with('-') && !base.starts_with('-'),
            "The name of a branch or commit cannot start with a dash"
        );
        self.git(
            &main_dir,
            &["check-ref-format", &format!("refs/heads/{branch}")],
        )
        .await
        .with_context(|| format!("{branch:?} is not a valid branch name"))?;
        let commit = self
            .git(
                &main_dir,
                &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
            )
            .await
            .with_context(|| format!("There is no commit {base:?}"))?;
        let uncommitted = self.uncommitted(&main_dir).await?;

        // These two steps fail if the branch or the directory exists, so what
        // is undone later was created here
        let path = sibling(&main_dir, branch)?;
        self.git(&main_dir, &["branch", "--no-track", branch, &commit])
            .await?;
        let worktree = ActiveWorktree::new(&path, branch, &main_dir);
        if let Err(error) = fs::create_dir(&path).await {
            self.git(&main_dir, &["branch", "-D", branch]).await?;
            return Err(error).with_context(|| format!("Failed to create {}", path.display()));
        }

        match self.fill(worktree.clone(), &prefix).await {
            Ok(worktree) => Ok(CreatedWorktree { worktree, uncommitted }),
            Err(error) => match self.discard_worktree(&worktree).await {
                Ok(()) => Err(error),
                Err(undo) => Err(error.context(format!(
                    "The worktree could not be created, and {} or the branch {branch} is left: {undo:#}",
                    path.display()
                ))),
            },
        }
    }

    async fn discard_worktree(&self, worktree: &ActiveWorktree) -> anyhow::Result<()> {
        let main_dir = &worktree.main_dir;
        match fs::remove_dir_all(&worktree.path).await {
            // Git deletes the directory itself when the checkout fails
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            result => result?,
        }
        // Git may not know the worktree if its creation failed
        let forget = [
            "worktree",
            "remove",
            "--force",
            "--force",
            argument(&worktree.path)?,
        ];
        let _ = self.0.run_git(&forget, main_dir).await;
        self.git(main_dir, &["branch", "-D", &worktree.branch])
            .await?;
        Ok(())
    }

    async fn remove_worktree(
        &self,
        worktree: &ActiveWorktree,
        confirmed: &WorktreeLosses,
    ) -> anyhow::Result<WorktreeRemoval> {
        self.check_worktree(worktree, None)?;
        let root = self
            .git(&worktree.path, &["rev-parse", "--show-toplevel"])
            .await?;
        ensure!(
            fs::canonicalize(root).await? == fs::canonicalize(&worktree.path).await?,
            "{} is not a worktree any more",
            worktree.path.display()
        );

        let submodules = self.submodules(&worktree.path).await?;
        let losses = self.losses(worktree, &submodules).await?;
        if !losses.is_empty() && losses != *confirmed {
            return Ok(WorktreeRemoval::Refused(losses));
        }
        let mut args = vec!["worktree", "remove"];
        // Git refuses every worktree with submodules, also without any loss
        if !losses.is_empty() || !submodules.is_empty() {
            args.push("--force");
        }
        args.push(argument(&worktree.path)?);
        self.git(&worktree.main_dir, &args).await?;
        Ok(WorktreeRemoval::Removed)
    }

    async fn list_worktrees(&self, cwd: &Path) -> anyhow::Result<Vec<ListedWorktree>> {
        let list = self.git(cwd, &["worktree", "list", "--porcelain"]).await?;
        let mut worktrees: Vec<ListedWorktree> = Vec::new();
        for line in list.lines() {
            if let Some(path) = line.strip_prefix("worktree ") {
                worktrees.push(ListedWorktree::new(path));
            } else if let Some(branch) = line.strip_prefix("branch refs/heads/")
                && let Some(worktree) = worktrees.last_mut()
            {
                worktree.branch = Some(branch.to_string());
            }
        }
        Ok(worktrees)
    }

    fn check_worktree(&self, worktree: &ActiveWorktree, path: Option<&Path>) -> anyhow::Result<()> {
        ensure!(
            worktree.path.is_dir(),
            "The worktree {} does not exist any more, so nothing was done. The main directory {} is not used instead. Only the user can return to it, with the command `/worktree leave`.",
            worktree.path.display(),
            worktree.main_dir.display()
        );
        if let Some(path) = path {
            ensure!(
                !follow_links(path, &worktree.main_dir).starts_with(&worktree.main_dir),
                "{} is in the main directory {}, which cannot be changed while you work in the worktree {}. Change the file in the worktree instead.",
                path.display(),
                worktree.main_dir.display(),
                worktree.path.display()
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use forge_app::domain::CommandOutput;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::utils::TempDir;

    struct RealGit;

    #[async_trait::async_trait]
    impl GitInfra for RealGit {
        async fn run_git(&self, args: &[&str], dir: &Path) -> anyhow::Result<CommandOutput> {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()?;
            Ok(CommandOutput {
                command: format!("git {}", args.join(" ")),
                stdout: String::from_utf8(output.stdout)?,
                stderr: String::from_utf8(output.stderr)?,
                exit_code: output.status.code(),
            })
        }
    }

    /// A repository `app` with one commit in a directory of its own.
    struct Repository {
        dir: TempDir,
        service: ForgeWorktree<RealGit>,
    }

    impl Repository {
        fn new() -> Self {
            let fixture = Self {
                dir: TempDir::new().unwrap(),
                service: ForgeWorktree::new(Arc::new(RealGit)),
            };
            fixture.write("app/.gitignore", ".env\nbuild/\nsecret\n");
            fixture.write("app/src/a.txt", "one\n");
            fixture.git("app", &["init", "-q", "-b", "main"]);
            for (key, value) in [
                ("user.name", "Test"),
                ("user.email", "test@example.com"),
                ("commit.gpgsign", "false"),
            ] {
                fixture.git("app", &["config", key, value]);
            }
            fixture.commit("app", "first");
            fixture
        }

        fn path(&self, path: &str) -> PathBuf {
            self.dir.path().join(path)
        }

        fn write(&self, path: &str, content: &str) {
            let path = self.path(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }

        fn git(&self, dir: &str, args: &[&str]) -> String {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(self.path(dir))
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        }

        fn commit(&self, dir: &str, message: &str) {
            self.git(dir, &["add", "-A"]);
            self.git(dir, &["commit", "-q", "-m", message]);
        }

        async fn create(&self, request: NewWorktree) -> anyhow::Result<CreatedWorktree> {
            self.service
                .create_worktree(request, &self.path("app"))
                .await
        }

        async fn worktree(&self) -> ActiveWorktree {
            let created = self.create(NewWorktree::new("feat/x")).await.unwrap();
            created.worktree
        }

        async fn remove(&self, worktree: &ActiveWorktree) -> WorktreeRemoval {
            let confirmed = WorktreeLosses::default();
            self.service
                .remove_worktree(worktree, &confirmed)
                .await
                .unwrap()
        }

        fn branches(&self) -> String {
            self.git("app", &["branch", "--format=%(refname:short)"])
        }

        fn directories(&self) -> Vec<String> {
            let mut names: Vec<_> = std::fs::read_dir(self.dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    #[tokio::test]
    async fn test_create_uses_the_current_commit_and_reports_changes() {
        let fixture = Repository::new();
        fixture.write("app/src/a.txt", "changed\n");
        fixture.write("app/new file.txt", "");
        fixture.write("app/.env", "KEY=1");

        let actual = fixture.create(NewWorktree::new("feat/x")).await.unwrap();

        let path = fixture.path("app-feat-x");
        let expected = CreatedWorktree {
            worktree: ActiveWorktree::new(&path, "feat/x", fixture.path("app")),
            uncommitted: vec![
                " M src/a.txt".to_string(),
                "?? \"new file.txt\"".to_string(),
            ],
        };
        assert_eq!(actual, expected);
        let actual = (
            fixture.git("app-feat-x", &["branch", "--show-current"]),
            std::fs::read_to_string(path.join("src/a.txt")).unwrap(),
            path.join(".env").exists(),
        );
        let expected = ("feat/x".to_string(), "one\n".to_string(), false);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_create_starts_from_another_commit() {
        let fixture = Repository::new();
        let first = fixture.git("app", &["rev-parse", "HEAD"]);
        fixture.write("app/src/a.txt", "two\n");
        fixture.commit("app", "second");

        fixture
            .create(NewWorktree::new("fix").base("HEAD~1"))
            .await
            .unwrap();

        let actual = fixture.git("app-fix", &["rev-parse", "HEAD"]);
        assert_eq!(actual, first);
    }

    #[tokio::test]
    async fn test_create_keeps_the_subdirectory_of_the_session() {
        let fixture = Repository::new();
        fixture.write("app/untracked/a.txt", "");

        let mut actual = Vec::new();
        for (branch, cwd) in [("a", "app/src"), ("b", "app/untracked")] {
            let created = fixture
                .service
                .create_worktree(NewWorktree::new(branch), &fixture.path(cwd))
                .await
                .unwrap();
            actual.push(created.worktree.cwd);
        }

        let expected = vec![fixture.path("app-a/src"), fixture.path("app-b")];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_create_copies_only_ignored_files_that_are_listed() {
        let fixture = Repository::new();
        fixture.write("app/.worktreeinclude", ".env\nuntracked.txt\n*.txt\n");
        fixture.write("app/.env", "KEY=1");
        fixture.write("app/src/.env", "KEY=2");
        fixture.write("app/secret", "x");
        fixture.write("app/untracked.txt", "x");
        fixture.write("app/build/out.o", "x");

        let actual = fixture.worktree().await;

        let path = fixture.path("app-feat-x");
        let expected = ActiveWorktree::new(&path, "feat/x", fixture.path("app")).copied(vec![
            CopiedFile::new(".env", compute_hash("KEY=1")),
            CopiedFile::new("src/.env", compute_hash("KEY=2")),
        ]);
        assert_eq!(actual, expected);
        let actual = [".env", "src/.env", "secret", "untracked.txt", "build"]
            .map(|file| path.join(file).exists());
        let expected = [true, true, false, false, false];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_create_does_not_overwrite_a_file_of_the_branch() {
        let fixture = Repository::new();
        fixture.write("app/.env", "tracked");
        fixture.git("app", &["add", "-f", ".env"]);
        fixture.commit("app", "with env");
        fixture.git("app", &["rm", "-q", "--cached", ".env"]);
        fixture.commit("app", "without env");
        fixture.write("app/.env", "local");
        fixture.write("app/.worktreeinclude", ".env");

        let actual = fixture
            .create(NewWorktree::new("old").base("HEAD~1"))
            .await
            .unwrap()
            .worktree
            .copied;

        assert_eq!(actual, vec![]);
        let actual = std::fs::read_to_string(fixture.path("app-old/.env")).unwrap();
        assert_eq!(actual, "tracked");
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn test_failed_copy_undoes_the_creation() {
        let fixture = Repository::new();
        std::fs::create_dir(fixture.path("outside")).unwrap();
        std::os::unix::fs::symlink(fixture.path("outside"), fixture.path("app/conf")).unwrap();
        fixture.commit("app", "link");
        std::fs::remove_file(fixture.path("app/conf")).unwrap();
        fixture.write("app/conf/.env", "KEY=1");
        fixture.write("app/.worktreeinclude", ".env");

        let actual = fixture
            .create(NewWorktree::new("feat"))
            .await
            .unwrap_err()
            .to_string();

        let expected = "conf/.env cannot be copied, because a link leads out of the worktree";
        assert_eq!(actual, expected);
        let actual = (
            fixture.branches(),
            fixture.directories(),
            fixture.path("outside/.env").exists(),
            fixture.git("app", &["worktree", "list"]).lines().count(),
        );
        let expected = (
            "main".to_string(),
            vec!["app".to_string(), "outside".to_string()],
            false,
            1,
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_copy_that_the_worktree_does_not_ignore_undoes_the_creation() {
        let fixture = Repository::new();
        fixture.write("app/.worktreeinclude", "token\n");
        fixture.commit("app", "include");
        fixture.write("app/.gitignore", "token\n");
        fixture.write("app/token", "KEY=1");

        let actual = fixture
            .create(NewWorktree::new("feat/x"))
            .await
            .unwrap_err()
            .to_string();

        let expected = "token is listed in .worktreeinclude, but git does not ignore it in the new worktree. Commit the rule in .gitignore first, or start from a commit that has it.";
        assert_eq!(actual, expected);
        let actual = (fixture.branches(), fixture.directories());
        let expected = ("main".to_string(), vec!["app".to_string()]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_failed_checkout_undoes_the_creation() {
        let fixture = Repository::new();
        fixture.write("app/.gitattributes", "*.bin filter=broken\n");
        fixture.write("app/a.bin", "data");
        fixture.commit("app", "filter");
        fixture.git("app", &["config", "filter.broken.smudge", "false"]);
        fixture.git("app", &["config", "filter.broken.required", "true"]);

        let actual = fixture.create(NewWorktree::new("feat/x")).await.is_err();

        assert!(actual);
        let actual = (fixture.branches(), fixture.directories());
        let expected = ("main".to_string(), vec!["app".to_string()]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_remove_asks_only_for_a_submodule_with_a_repository() {
        let fixture = Repository::new();
        fixture.write("lib/b.txt", "b\n");
        fixture.git("lib", &["init", "-q", "-b", "main"]);
        fixture.git("lib", &["config", "user.name", "Test"]);
        fixture.git("lib", &["config", "user.email", "test@example.com"]);
        fixture.git("lib", &["config", "commit.gpgsign", "false"]);
        fixture.commit("lib", "lib");
        let allow = ["-c", "protocol.file.allow=always", "submodule"];
        fixture.git(
            "app",
            &[&allow[..], &["add", "-q", "../lib", "lib"]].concat(),
        );
        fixture.commit("app", "submodule");

        let worktree = fixture.worktree().await;
        let without_files = fixture.remove(&worktree).await;
        let created = fixture.create(NewWorktree::new("feat/y")).await.unwrap();
        fixture.git(
            "app-feat-y",
            &[&allow[..], &["update", "-q", "--init"]].concat(),
        );
        let actual = (without_files, fixture.remove(&created.worktree).await);

        let losses = WorktreeLosses::default().submodules(vec![PathBuf::from("lib")]);
        let expected = (
            WorktreeRemoval::Removed,
            WorktreeRemoval::Refused(losses.clone()),
        );
        assert_eq!(actual, expected);
        let actual = fixture
            .service
            .remove_worktree(&created.worktree, &losses)
            .await
            .unwrap();
        assert_eq!(actual, WorktreeRemoval::Removed);
    }

    #[tokio::test]
    async fn test_existing_branch_or_directory_is_kept() {
        let fixture = Repository::new();
        fixture.git("app", &["branch", "taken"]);
        fixture.write("app-dir/file", "mine");

        let mut actual = Vec::new();
        for request in [
            NewWorktree::new("taken"),
            NewWorktree::new("dir"),
            NewWorktree::new("-f"),
            NewWorktree::new("a..b"),
            NewWorktree::new("@{-1}"),
            NewWorktree::new("new").base("nothing"),
            NewWorktree::new("new").base("--all"),
        ] {
            actual.push(fixture.create(request).await.is_err());
        }

        assert_eq!(actual, vec![true; 7]);
        let actual = (
            fixture.branches(),
            fixture.directories(),
            std::fs::read_to_string(fixture.path("app-dir/file")).unwrap(),
        );
        let expected = (
            "main\ntaken".to_string(),
            vec!["app".to_string(), "app-dir".to_string()],
            "mine".to_string(),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_create_needs_a_repository() {
        let fixture = TempDir::new().unwrap();
        let service = ForgeWorktree::new(Arc::new(RealGit));

        let actual = service
            .create_worktree(NewWorktree::new("feat"), &fixture.path())
            .await
            .unwrap_err()
            .to_string();

        let expected = "A worktree needs a git repository with a working directory";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_remove_keeps_the_branch_with_its_commits() {
        let fixture = Repository::new();
        fixture.write("app/.worktreeinclude", ".env");
        fixture.write("app/.env", "KEY=1");
        let worktree = fixture.worktree().await;
        fixture.write("app-feat-x/new.txt", "");
        fixture.commit("app-feat-x", "work");
        fixture.write("app-feat-x/build/out.o", "");
        fixture.write("app/.env", "changed in the main directory");

        let actual = fixture.remove(&worktree).await;

        assert_eq!(actual, WorktreeRemoval::Removed);
        let actual = (
            fixture.directories(),
            fixture.git("app", &["log", "-1", "--format=%s", "feat/x"]),
        );
        let expected = (vec!["app".to_string()], "work".to_string());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_remove_is_refused_with_each_kind_of_loss() {
        let fixture = Repository::new();
        fixture.write("app/.worktreeinclude", ".env");
        fixture.write("app/.env", "KEY=1");
        let worktree = fixture.worktree().await;
        fixture.write("app-feat-x/src/a.txt", "changed");
        fixture.write("app-feat-x/dir/new.txt", "");
        // The same change in both directories is still a change of the copy
        fixture.write("app-feat-x/.env", "KEY=2");
        fixture.write("app/.env", "KEY=2");

        let actual = fixture.remove(&worktree).await;

        let losses = WorktreeLosses::default()
            .uncommitted(vec![
                " M src/a.txt".to_string(),
                "?? dir/new.txt".to_string(),
            ])
            .changed_copies(vec![PathBuf::from(".env")]);
        assert_eq!(actual, WorktreeRemoval::Refused(losses.clone()));

        fixture.write("app-feat-x/later.txt", "");
        let actual = fixture.service.remove_worktree(&worktree, &losses).await;
        let mut expected = losses;
        expected.uncommitted.push("?? later.txt".to_string());
        assert_eq!(
            actual.unwrap(),
            WorktreeRemoval::Refused(expected.clone()),
            "a change after the confirmation needs another one"
        );

        let actual = fixture.service.remove_worktree(&worktree, &expected).await;
        assert_eq!(actual.unwrap(), WorktreeRemoval::Removed);
        assert_eq!(fixture.branches(), "feat/x\nmain");
    }

    #[tokio::test]
    async fn test_remove_is_refused_for_a_commit_without_a_branch() {
        let fixture = Repository::new();
        let worktree = fixture.worktree().await;
        fixture.git("app-feat-x", &["checkout", "-q", "--detach"]);
        fixture.write("app-feat-x/new.txt", "");
        fixture.commit("app-feat-x", "lost");
        let commit = fixture.git("app-feat-x", &["rev-parse", "HEAD"]);

        let actual = fixture.remove(&worktree).await;

        let expected = WorktreeRemoval::Refused(WorktreeLosses::default().commit(commit));
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_remove_is_refused_for_another_worktree_at_the_same_path() {
        let fixture = Repository::new();
        let worktree = fixture.worktree().await;
        let path = worktree.path.to_str().unwrap();
        fixture.git("app", &["worktree", "remove", path]);
        fixture.git("app", &["worktree", "add", "-q", "-b", "other", path]);

        let actual = fixture.remove(&worktree).await;

        let expected = WorktreeRemoval::Refused(WorktreeLosses::default().other_branch("other"));
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_remove_does_not_touch_a_directory_that_is_no_worktree() {
        let fixture = Repository::new();
        let worktree = fixture.worktree().await;
        let path = worktree.path.to_str().unwrap();
        fixture.git("app", &["worktree", "remove", path]);
        fixture.write("app-feat-x/mine", "");

        let actual = fixture
            .service
            .remove_worktree(&worktree, &WorktreeLosses::default())
            .await;

        assert!(actual.is_err());
        assert!(fixture.path("app-feat-x/mine").exists());
    }

    #[tokio::test]
    async fn test_list_worktrees() {
        let fixture = Repository::new();
        fixture.worktree().await;
        fixture.git("app", &["worktree", "add", "-q", "--detach", "../other"]);

        let actual = fixture
            .service
            .list_worktrees(&fixture.path("app"))
            .await
            .unwrap();

        let expected = vec![
            ListedWorktree::new(fixture.path("app")).branch("main"),
            ListedWorktree::new(fixture.path("app-feat-x")).branch("feat/x"),
            ListedWorktree::new(fixture.path("other")),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn test_check_refuses_every_way_into_the_main_directory() {
        use std::os::unix::fs::symlink;

        let fixture = Repository::new();
        let worktree = fixture.worktree().await;
        let path = worktree.path.clone();
        symlink(fixture.path("app/src/a.txt"), path.join("file")).unwrap();
        symlink(fixture.path("app/src"), path.join("dir")).unwrap();
        symlink(fixture.path("app/new.txt"), path.join("dangling")).unwrap();
        symlink(fixture.path("app"), fixture.path("alias")).unwrap();

        let actual = [
            fixture.path("app/src/a.txt"),
            fixture.path("app/not/there.txt"),
            path.join("../app/src/a.txt"),
            path.join("file"),
            path.join("dir/new.txt"),
            path.join("dir/../new.txt"),
            path.join("dangling"),
            fixture.path("alias/src/a.txt"),
            path.join("src/a.txt"),
            path.join("src/new/b.txt"),
            fixture.path("elsewhere.txt"),
        ]
        .map(|file| {
            fixture
                .service
                .check_worktree(&worktree, Some(&file))
                .is_ok()
        });

        let expected = [
            false, false, false, false, false, false, false, false, true, true, true,
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_check_refuses_everything_without_the_worktree() {
        let fixture = Repository::new();
        let worktree = fixture.worktree().await;
        std::fs::remove_dir_all(&worktree.path).unwrap();

        let actual = [None, Some(fixture.path("elsewhere.txt"))].map(|path| {
            fixture
                .service
                .check_worktree(&worktree, path.as_deref())
                .is_ok()
        });

        assert_eq!(actual, [false, false]);
    }
}
