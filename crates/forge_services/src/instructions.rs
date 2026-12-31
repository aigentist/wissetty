use std::path::{Path, PathBuf};
use std::sync::Arc;

use forge_app::{CommandInfra, CustomInstructionsService, EnvironmentInfra, FileReaderInfra};

/// Reads the instructions of `AGENTS.md` files, from general to specific:
/// 1. The global file in the data directory
/// 2. The files from the root of the Git repository down to the current
///    directory. Outside a repository only the current directory counts.
///
/// All files are used, each one once. Missing files are skipped.
#[derive(Clone)]
pub struct ForgeCustomInstructionsService<F> {
    infra: Arc<F>,
    cache: tokio::sync::OnceCell<Vec<String>>,
}

impl<F: EnvironmentInfra + FileReaderInfra + CommandInfra> ForgeCustomInstructionsService<F> {
    pub fn new(infra: Arc<F>) -> Self {
        Self { infra, cache: Default::default() }
    }

    async fn discover_agents_files(&self) -> Vec<PathBuf> {
        let environment = self.infra.get_environment();
        let git_root = self.get_git_root().await;

        instruction_paths(
            environment.global_agentsmd_path(),
            git_root.as_deref(),
            &environment.cwd,
        )
    }

    async fn get_git_root(&self) -> Option<PathBuf> {
        let output = self
            .infra
            .execute_command(
                "git rev-parse --show-toplevel".to_owned(),
                self.infra.get_environment().cwd,
                true, // silent mode - don't print git output
                None, // no environment variables needed for git command
                None,
            )
            .await
            .ok()?;

        if output.success() {
            Some(PathBuf::from(output.stdout.trim()))
        } else {
            None
        }
    }

    async fn init(&self) -> Vec<String> {
        let paths = self.discover_agents_files().await;

        let mut custom_instructions = Vec::new();

        for path in paths {
            if let Ok(content) = self.infra.read_utf8(&path).await {
                custom_instructions.push(content);
            }
        }

        custom_instructions
    }
}

/// Lists the `AGENTS.md` files to read, from general to specific. Symbolic
/// links are resolved, so that a file with several paths is listed once.
fn instruction_paths(global: PathBuf, git_root: Option<&Path>, cwd: &Path) -> Vec<PathBuf> {
    let cwd = resolve(cwd);
    let mut directories = vec![cwd.as_path()];
    let git_root = git_root.map(resolve);
    if let Some(root) = &git_root {
        if cwd.starts_with(root) {
            directories = cwd
                .ancestors()
                .take_while(|directory| directory.starts_with(root))
                .collect();
        } else {
            directories.push(root);
        }
    }

    let files = directories
        .into_iter()
        .rev()
        .map(|directory| directory.join("AGENTS.md"));
    let mut paths = Vec::new();
    for path in std::iter::once(global).chain(files) {
        let path = resolve(&path);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// Resolves symbolic links. A path that does not exist stays as it is.
fn resolve(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[async_trait::async_trait]
impl<F: EnvironmentInfra + FileReaderInfra + CommandInfra> CustomInstructionsService
    for ForgeCustomInstructionsService<F>
{
    async fn get_custom_instructions(&self) -> Vec<String> {
        self.cache.get_or_init(|| self.init()).await.clone()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::*;

    /// Creates a directory with the given `AGENTS.md` files and returns it with
    /// its real path.
    fn fixture(directories: &[&str]) -> (TempDir, PathBuf) {
        let temp = TempDir::new().unwrap();
        let base = temp.path().canonicalize().unwrap();
        for directory in directories {
            std::fs::create_dir_all(base.join(directory)).unwrap();
            std::fs::write(base.join(directory).join("AGENTS.md"), directory).unwrap();
        }
        (temp, base)
    }

    #[test]
    fn test_instruction_paths_from_git_root_to_current_directory() {
        let (_temp, base) = fixture(&["data", "repo", "repo/packages", "repo/packages/app"]);
        let global = base.join("data/AGENTS.md");
        let root = base.join("repo");

        let actual = instruction_paths(global.clone(), Some(&root), &root.join("packages/app"));

        let expected = vec![
            global,
            base.join("repo/AGENTS.md"),
            base.join("repo/packages/AGENTS.md"),
            base.join("repo/packages/app/AGENTS.md"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_instruction_paths_without_parents_outside_a_repository() {
        let (_temp, base) = fixture(&["data", "parent", "parent/child"]);
        let global = base.join("data/AGENTS.md");

        let actual = instruction_paths(global.clone(), None, &base.join("parent/child"));

        let expected = vec![global, base.join("parent/child/AGENTS.md")];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_instruction_paths_keep_git_root_outside_current_directory() {
        let (_temp, base) = fixture(&["data", "repo", "other"]);
        let global = base.join("data/AGENTS.md");

        let actual = instruction_paths(
            global.clone(),
            Some(&base.join("repo")),
            &base.join("other"),
        );

        let expected = vec![
            global,
            base.join("repo/AGENTS.md"),
            base.join("other/AGENTS.md"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_instruction_paths_list_global_file_in_git_root_once() {
        let (_temp, base) = fixture(&["repo", "repo/app"]);
        let root = base.join("repo");

        let actual = instruction_paths(root.join("AGENTS.md"), Some(&root), &root.join("app"));

        let expected = vec![root.join("AGENTS.md"), root.join("app/AGENTS.md")];
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[test]
    fn test_instruction_paths_resolve_symbolic_links() {
        use std::os::unix::fs::symlink;

        let (_temp, base) = fixture(&["repo", "repo/packages", "repo/packages/app"]);
        let root = base.join("repo");
        // The global file is a link to the file of the repository, and the
        // current directory is reached through a link outside the repository
        std::fs::create_dir(base.join("data")).unwrap();
        symlink(root.join("AGENTS.md"), base.join("data/AGENTS.md")).unwrap();
        symlink(root.join("packages/app"), base.join("link")).unwrap();

        let actual =
            instruction_paths(base.join("data/AGENTS.md"), Some(&root), &base.join("link"));

        let expected = vec![
            root.join("AGENTS.md"),
            root.join("packages/AGENTS.md"),
            root.join("packages/app/AGENTS.md"),
        ];
        assert_eq!(actual, expected);
    }
}
