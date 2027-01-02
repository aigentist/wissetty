use std::io::{IsTerminal, Read};
use std::panic;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::Parser;
use forge_api::{ForgeAPI, stop_detached_commands};
use forge_config::{ConfigReader, ForgeConfig};
use forge_domain::TitleFormat;
use forge_main::{
    AcpCommand, AcpCommandGroup, Cli, Sandbox, TitleDisplayExt, TopLevelCommand, UI,
    clean_up_terminal_after_panic, ensure_acp_is_on, migrate_config, run_acp, run_acp_setup,
};

/// Enables ENABLE_VIRTUAL_TERMINAL_PROCESSING on the stdout console handle.
///
/// The `enable_ansi_support` crate sets VT processing on the `CONOUT$` handle,
/// but console mode flags are **per-handle** on Windows. The `CONOUT$` flag may
/// not propagate to the individual `STD_OUTPUT_HANDLE` handle on all Windows
/// configurations (e.g. older builds, cmd.exe launched in certain ways, or
/// when handles have been duplicated).
///
/// Without VT processing on stdout, ANSI escape codes from forge's markdown
/// renderer (bold, colors, inline code styling) are displayed as raw text
/// like `←[33m` instead of being interpreted as formatting.
///
/// We intentionally do NOT set VT processing on stderr. The `console` crate
/// (used by `indicatif`) uses `GetConsoleMode` to detect VT support and
/// switches between Win32 Console APIs and ANSI escapes accordingly. The
/// Win32 Console API path (`FillConsoleOutputCharacterA` /
/// `SetConsoleCursorPosition`) modifies the screen buffer in-place, which
/// produces clean scrollback when clearing spinner lines. Enabling VT
/// processing on stderr would cause `console` to use ANSI escapes instead,
/// leaving spinner artifacts in the terminal scrollback buffer.
#[cfg(windows)]
fn enable_stdout_vt_processing() {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE,
        SetConsoleMode,
    };
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(handle, &mut mode) != 0 {
            let _ = SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}

fn main() -> ExitCode {
    // Before the runtime starts its threads, because this sets variables
    ConfigReader::load_dotenv();
    start()
}

#[tokio::main]
async fn start() -> ExitCode {
    let result = run().await;
    stop_detached_commands();
    match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{}", TitleFormat::error(format!("{err}")).display());
            if let Some(cause) = err.chain().nth(1) {
                eprintln!("{cause}");
            }
            std::process::exit(1);
        }
    }
}

async fn run() -> Result<ExitCode> {
    // Enable ANSI escape code support on Windows console.
    // `enable_ansi_support` sets VT processing on the `CONOUT$` screen buffer
    // handle. We additionally set it on `STD_OUTPUT_HANDLE` directly, since
    // console mode flags are per-handle and `CONOUT$` may not propagate to
    // individual handles on all Windows configurations.
    #[cfg(windows)]
    {
        let _ = enable_ansi_support::enable_ansi_support();
        enable_stdout_vt_processing();
    }

    // Install default rustls crypto provider (ring) before any TLS connections
    // This is required for rustls 0.23+ when multiple crypto providers are
    // available
    // Deprecated because ring has no post-quantum key exchange. Changing the
    // provider affects every TLS connection, so ring stays for now.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    // Set up panic hook for better error display
    panic::set_hook(Box::new(|panic_info| {
        clean_up_terminal_after_panic();
        stop_detached_commands();
        let message = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Unexpected error occurred".to_string()
        };

        eprintln!("{}", TitleFormat::error(message.to_string()).display());
        // The logger only accepts targets starting with `forge_`
        tracing::error!(target: "forge_main", panic = %message, location = ?panic_info.location());
        // Exiting skips destructors, so let the log writer thread catch up
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::process::exit(1);
    }));

    // Initialize and run the UI
    let mut cli = Cli::parse();

    // Before anything creates logs or a database, which would end up in the
    // directory that is about to be copied
    if cli.is_config_migrate() {
        return migrate_config().map(|()| ExitCode::SUCCESS);
    }

    // Works also while the configuration of Wissetty has an error
    if let Some(TopLevelCommand::Acp(AcpCommandGroup {
        command: Some(AcpCommand::Setup { editor }),
    })) = &cli.subcommands
    {
        return run_acp_setup(*editor).map(|()| ExitCode::SUCCESS);
    }

    // Reading waits until the other side closes the pipe, which may never
    // happen in a script, so only do it for commands that take piped input
    if cli.accepts_piped_input() && !std::io::stdin().is_terminal() {
        let mut stdin_content = String::new();
        std::io::stdin().read_to_string(&mut stdin_content)?;
        let trimmed_content = stdin_content.trim();
        if !trimmed_content.is_empty() {
            cli.set_piped_input(trimmed_content.to_string());
        }
    }

    // Read and validate configuration at startup so any errors are surfaced
    // immediately rather than silently falling back to defaults at runtime.
    let config = ForgeConfig::read().context("Failed to read the Wissetty configuration")?;

    if let Some(TopLevelCommand::Acp(group)) = &cli.subcommands {
        ensure_acp_is_on(&config)?;
        // Before the terminal interface, because stdout belongs to the protocol
        if group.command.is_none() {
            return run_acp().await.map(|()| ExitCode::SUCCESS);
        }
    }

    // Only in interactive mode: the shell plugin starts a new process for
    // every prompt, and `wissetty zsh doctor` reports the names there
    if cli.is_interactive() && std::io::stderr().is_terminal() {
        let names = ConfigReader::deprecated_env_vars();
        if !names.is_empty() {
            let message = format!(
                "Rename these environment variables from FORGE_* to WISSETTY_*: {}",
                names.join(", ")
            );
            eprintln!("{}", TitleFormat::warning(message).display());
        }

        let names = ConfigReader::ignored_dotenv_vars();
        if !names.is_empty() {
            let message = format!(
                "Ignored these variables, a .env file may not set them: {}",
                names.join(", ")
            );
            eprintln!("{}", TitleFormat::warning(message).display());
        }
    }

    // Handle worktree creation if specified
    let cwd = resolve_cwd(cli.sandbox.as_ref(), cli.directory.as_ref())?;
    let mut ui = UI::init(cli, config, move |config| {
        ForgeAPI::init(cwd.clone(), config)
    })?;
    // Scripts have to notice a failure
    Ok(if ui.run().await {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Resolves the working directory where the session runs.
///
/// With a sandbox, creates the worktree and nests the directory inside it
/// when both are given. Without a sandbox, the directory must exist and be
/// a directory. Without both, the current directory is used.
///
/// # Arguments
///
/// * `sandbox` - Name of an isolated git worktree to create.
/// * `directory` - Directory to work in.
///
/// # Errors
///
/// Returns an error when the sandbox cannot be created, the directory does
/// not exist, or the path is not a directory.
fn resolve_cwd(sandbox: Option<&String>, directory: Option<&PathBuf>) -> Result<PathBuf> {
    match (sandbox, directory) {
        (Some(sandbox), Some(directory)) => {
            let mut path = Sandbox::new(sandbox).create()?;
            path.push(directory);
            Ok(path)
        }
        (Some(sandbox), None) => Sandbox::new(sandbox).create(),
        (None, Some(directory)) => {
            let path = directory
                .canonicalize()
                .with_context(|| format!("Invalid path: {}", directory.display()))?;
            anyhow::ensure!(
                path.is_dir(),
                "Invalid path: {} is not a directory",
                directory.display()
            );
            Ok(path)
        }
        (None, None) => Ok(std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_stdin_detection_logic() {
        // This test verifies that the logic for detecting stdin is correct
        // We can't easily test the actual stdin reading in a unit test,
        // but we can verify the logic flow

        // Test that when prompt is provided, it remains independent of piped
        // input
        let cli_with_prompt = Cli::parse_from(["wissetty", "--prompt", "existing prompt"]);
        let original_prompt = cli_with_prompt.prompt.clone();

        // The prompt should remain as provided
        assert_eq!(original_prompt, Some("existing prompt".to_string()));

        // Test that when no prompt is provided, piped_input field exists
        let cli_no_prompt = Cli::parse_from(["wissetty"]);
        assert_eq!(cli_no_prompt.prompt, None);
        assert_eq!(cli_no_prompt.piped_input, None);
    }

    #[test]
    fn test_cli_parsing_with_short_flag() {
        // Test that the short flag -p also works correctly
        let cli_with_short_prompt = Cli::parse_from(["wissetty", "-p", "short flag prompt"]);
        assert_eq!(
            cli_with_short_prompt.prompt,
            Some("short flag prompt".to_string())
        );
    }

    #[test]
    fn test_cli_parsing_other_flags_work_with_piping() {
        // Test that other CLI flags still work when expecting stdin input
        let cli_with_flags = Cli::parse_from(["wissetty", "--verbose"]);
        assert_eq!(cli_with_flags.prompt, None);
        assert_eq!(cli_with_flags.verbose, true);
    }

    #[test]
    fn test_commit_command_diff_field_initially_none() {
        // Test that the diff field in CommitCommandGroup starts as None
        let cli = Cli::parse_from(["wissetty", "commit", "--preview"]);
        if let Some(TopLevelCommand::Commit(commit_group)) = cli.subcommands {
            assert_eq!(commit_group.preview, true);
            assert_eq!(commit_group.diff, None);
        } else {
            panic!("Expected Commit command");
        }
    }

    #[test]
    fn test_resolve_cwd_with_existing_directory() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let actual = resolve_cwd(None, Some(&fixture.path().to_path_buf()))?;
        let expected = fixture.path().canonicalize()?;
        assert_eq!(actual, expected);
        Ok(())
    }

    #[test]
    fn test_resolve_cwd_with_missing_directory() {
        let fixture = PathBuf::from("/nonexistent-wissetty-cwd-test");
        let actual = resolve_cwd(None, Some(&fixture)).unwrap_err().to_string();
        let expected = format!("Invalid path: {}", fixture.display());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_resolve_cwd_with_file_instead_of_directory() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let file = fixture.path().join("note.txt");
        std::fs::write(&file, "test")?;
        let actual = resolve_cwd(None, Some(&file)).unwrap_err().to_string();
        let expected = format!("Invalid path: {} is not a directory", file.display());
        assert_eq!(actual, expected);
        Ok(())
    }

    #[test]
    fn test_resolve_cwd_without_sandbox_and_directory() {
        let actual = resolve_cwd(None, None).unwrap();
        let expected = std::env::current_dir().unwrap();
        assert_eq!(actual, expected);
    }
}
