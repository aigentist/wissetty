use std::path::Path;
use std::process::Stdio;

use anyhow::Context;
use bstr::ByteSlice;
use forge_domain::CommandOutput;
use tokio::process::Command;

/// Variables that point git to a certain repository, whatever directory it runs
/// in. They are set when this program was started by a git hook or alias.
const REPOSITORY_VARIABLES: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];

/// Runs git without a shell and without a terminal.
///
/// # Arguments
/// * `args` - The arguments of git
/// * `dir` - The directory in which git runs
///
/// # Errors
/// Returns an error if git cannot be started
pub async fn run_git(args: &[&str], dir: &Path) -> anyhow::Result<CommandOutput> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for variable in REPOSITORY_VARIABLES {
        command.env_remove(variable);
    }
    let output = command.output().await.context("Failed to run git")?;
    Ok(CommandOutput {
        command: format!("git {}", args.join(" ")),
        stdout: output.stdout.to_str_lossy().into_owned(),
        stderr: output.stderr.to_str_lossy().into_owned(),
        exit_code: output.status.code(),
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[tokio::test]
    async fn test_arguments_are_not_read_by_a_shell() {
        let fixture = ["rev-parse", "--sq-quote", "$HOME; a b"];

        let actual = run_git(&fixture, &std::env::temp_dir()).await.unwrap();

        let expected = CommandOutput {
            command: "git rev-parse --sq-quote $HOME; a b".to_string(),
            stdout: " '$HOME; a b'\n".to_string(),
            stderr: String::new(),
            exit_code: Some(0),
        };
        assert_eq!(actual, expected);
    }
}
