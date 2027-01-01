use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use derive_setters::Setters;

use super::{Shell, ShellSpec, normalize_script};
use crate::backup::create_backup;

const START_MARKER: &str = "# >>> wissetty initialize >>>";
const END_MARKER: &str = "# <<< wissetty initialize <<<";
const LEGACY_START_MARKER: &str = "# >>> forge initialize >>>";
const LEGACY_END_MARKER: &str = "# <<< forge initialize <<<";

/// Represents the state of markers in a file
enum MarkerState {
    /// No markers found
    NotFound,
    /// Valid markers with correct positions
    Valid { start: usize, end: usize },
    /// Invalid markers (incorrect order or incomplete)
    Invalid {
        start: Option<usize>,
        end: Option<usize>,
    },
}

/// Parses the file content to find and validate marker positions
///
/// # Arguments
///
/// * `lines` - The lines of the file to parse
/// * `start_marker` - The start marker to look for
/// * `end_marker` - The end marker to look for
fn parse_markers(lines: &[String], start_marker: &str, end_marker: &str) -> MarkerState {
    let start_idx = lines.iter().position(|line| line.trim() == start_marker);
    let end_idx = lines.iter().position(|line| line.trim() == end_marker);

    match (start_idx, end_idx) {
        (Some(start), Some(end)) if start < end => MarkerState::Valid { start, end },
        (None, None) => MarkerState::NotFound,
        (start, end) => MarkerState::Invalid { start, end },
    }
}

/// Builds the error for setup markers that are incomplete or out of order
///
/// # Arguments
///
/// * `path` - The file that contains the markers
/// * `start` - Line index of the start marker, if found
/// * `end` - Line index of the end marker, if found
fn invalid_markers_error(path: &Path, start: Option<usize>, end: Option<usize>) -> anyhow::Error {
    let path = path.display();
    let location = match (start, end) {
        (Some(s), Some(e)) => Some(format!("{path}:{}-{}", s + 1, e + 1)),
        (Some(line), None) | (None, Some(line)) => Some(format!("{path}:{}", line + 1)),
        (None, None) => None,
    };

    let error = anyhow::anyhow!("Invalid setup markers found in {path}");
    match location {
        Some(location) => error.context(format!("Markers found at {location}")),
        None => error,
    }
}

/// Choices made during setup.
#[derive(Debug, Default, Clone, Setters)]
#[setters(strip_option, into)]
pub struct SetupOptions {
    /// Adds NERD_FONT=0 to the startup file.
    disable_nerd_font: bool,
    /// Adds a WISSETTY_EDITOR export to the startup file.
    editor: Option<String>,
}

/// Result of a setup run
#[derive(Debug, PartialEq, Eq)]
pub struct SetupResult {
    /// Status message describing what was done
    pub message: String,
    /// Path to backup file if one was created
    pub backup_path: Option<PathBuf>,
    /// Reason why the shell will not read the startup file
    pub warning: Option<String>,
}

impl Shell {
    /// Adds the plugin and the theme to the startup file of the shell.
    ///
    /// A block written by the original ForgeCode setup is replaced: both
    /// plugins define the same `:` commands, so whichever block runs last would
    /// take them over.
    ///
    /// # Arguments
    ///
    /// * `options` - Choices made during setup
    ///
    /// # Errors
    ///
    /// Returns error if:
    /// - The startup file cannot be located: the HOME environment variable is
    ///   not set, or PowerShell is missing or too old
    /// - The startup file cannot be read or written
    /// - Invalid setup markers are found (incomplete or incorrectly ordered)
    /// - A backup of the existing file cannot be created
    pub fn setup(self, options: &SetupOptions) -> Result<SetupResult> {
        let spec = self.spec();
        match self {
            #[cfg(not(windows))]
            Shell::Zsh | Shell::Bash => {
                let path = startup_path(spec, |name| std::env::var(name).ok())?;
                setup_file(spec, &path, options)
            }
            #[cfg(any(windows, feature = "powershell"))]
            Shell::PowerShell => super::powershell::setup(spec, options),
        }
    }
}

/// Locates the startup file of a shell
///
/// # Arguments
///
/// * `spec` - The shell to configure
/// * `variable` - Looks up an environment variable
///
/// # Errors
///
/// Returns error if the HOME environment variable is not set
#[cfg(not(windows))]
fn startup_path(spec: &ShellSpec, variable: impl Fn(&str) -> Option<String>) -> Result<PathBuf> {
    let home = variable("HOME").context("HOME environment variable not set")?;
    let directory = spec.startup_dir_variable.and_then(variable).unwrap_or(home);
    Ok(PathBuf::from(directory).join(spec.startup_file))
}

/// Builds the marked block of the startup file
fn setup_block(spec: &ShellSpec, options: &SetupOptions) -> Vec<String> {
    let mut block = vec![START_MARKER.to_string()];
    block.extend(normalize_script(spec.setup_block).lines().map(String::from));

    // Add nerd font configuration if requested
    if options.disable_nerd_font {
        block.extend(
            [
                "",
                "# Disable Nerd Fonts (set during setup - icons not displaying correctly)",
                "# To re-enable: remove this line and install a Nerd Font from https://www.nerdfonts.com/",
                "export NERD_FONT=0",
            ]
            .map(String::from),
        );
    }

    // Add editor configuration if requested
    if let Some(editor) = &options.editor {
        block.extend(
            [
                "",
                "# Editor for editing prompts (set during setup)",
                "# To change: update WISSETTY_EDITOR or remove to use $EDITOR",
            ]
            .map(String::from),
        );
        block.push(format!("export WISSETTY_EDITOR=\"{editor}\""));
    }

    block.push(END_MARKER.to_string());
    block
}

/// Writes the marked block to a startup file, whose folder is created when it
/// does not exist
///
/// # Arguments
///
/// * `spec` - The shell to configure
/// * `path` - The startup file, which does not have to exist
/// * `options` - Choices made during setup
///
/// # Errors
///
/// Returns error if the file or its backup cannot be read or written, or if it
/// contains incomplete or incorrectly ordered markers
pub(super) fn setup_file(
    spec: &ShellSpec,
    path: &Path,
    options: &SetupOptions,
) -> Result<SetupResult> {
    // Read the existing file or start with an empty one
    let exists = path.exists();
    let content = if exists {
        fs::read_to_string(path).context(format!("Failed to read {}", path.display()))?
    } else {
        String::new()
    };

    let mut lines: Vec<String> = content.lines().map(String::from).collect();

    // Take over a block left by the original ForgeCode setup
    let replaced_legacy = match parse_markers(&lines, LEGACY_START_MARKER, LEGACY_END_MARKER) {
        MarkerState::Valid { start, end } => {
            if matches!(
                parse_markers(&lines, START_MARKER, END_MARKER),
                MarkerState::NotFound
            ) {
                // Rename the markers so the block is updated in place below
                for (index, marker) in [(start, START_MARKER), (end, END_MARKER)] {
                    if let Some(line) = lines.get_mut(index) {
                        *line = marker.to_string();
                    }
                }
            } else {
                lines.drain(start..=end);
            }
            true
        }
        MarkerState::Invalid { start, end } => {
            return Err(invalid_markers_error(path, start, end));
        }
        MarkerState::NotFound => false,
    };

    // Add or update the setup block based on marker state
    let block = setup_block(spec, options);
    let action = match parse_markers(&lines, START_MARKER, END_MARKER) {
        MarkerState::Valid { start, end } => {
            // Markers exist - replace content between them
            lines.splice(start..=end, block);
            "updated"
        }
        MarkerState::Invalid { start, end } => {
            return Err(invalid_markers_error(path, start, end));
        }
        MarkerState::NotFound => {
            // No markers - add them at the end, after a blank line if the file
            // has content and does not end with one
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.extend(block);
            "added"
        }
    };
    let new_content = lines.join("\n") + "\n";

    if exists && new_content == content {
        return Ok(SetupResult {
            message: "wissetty plugins are already up to date".to_string(),
            backup_path: None,
            warning: None,
        });
    }

    let backup_path = if exists {
        Some(create_backup(path)?)
    } else {
        None
    };

    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).context(format!("Failed to create {}", folder.display()))?;
    }
    fs::write(path, &new_content).context(format!("Failed to write to {}", path.display()))?;

    let message = if replaced_legacy {
        "wissetty plugins added in place of the ForgeCode block".to_string()
    } else {
        format!("wissetty plugins {action}")
    };

    Ok(SetupResult { message, backup_path, warning: None })
}

#[cfg(all(test, not(windows)))]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    const LEGACY_BLOCK: &str =
        "# >>> forge initialize >>>\neval \"$(forge zsh plugin)\"\n# <<< forge initialize <<<\n";

    /// Outcome of one setup run on a file with the given content.
    #[derive(Debug, PartialEq)]
    struct Outcome {
        message: String,
        content: String,
        backup: Option<String>,
    }

    /// Runs the ZSH setup on a startup file with the given content, or on a
    /// missing one.
    fn setup_fixture(content: Option<&str>, options: SetupOptions) -> Result<Outcome> {
        shell_setup_fixture(Shell::Zsh, content, options)
    }

    /// Runs the setup of a shell on a startup file with the given content, or
    /// on a missing one.
    fn shell_setup_fixture(
        shell: Shell,
        content: Option<&str>,
        options: SetupOptions,
    ) -> Result<Outcome> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(shell.spec().startup_file);
        if let Some(content) = content {
            fs::write(&path, content)?;
        }

        let result = setup_file(shell.spec(), &path, &options);
        let content = fs::read_to_string(&path)?;
        let result = result.with_context(|| format!("file after failure:\n{content}"))?;
        let backup = result.backup_path.map(fs::read_to_string).transpose()?;
        Ok(Outcome { message: result.message, content, backup })
    }

    /// The block that setup writes, with the given lines before its end.
    fn block_fixture(options: &str) -> String {
        format!(
            "{START_MARKER}\n{}\n{options}{END_MARKER}\n",
            normalize_script(Shell::Zsh.spec().setup_block).trim_end_matches('\n')
        )
    }

    const NERD_FONT_LINES: &str = "\n# Disable Nerd Fonts (set during setup - icons not displaying correctly)\n# To re-enable: remove this line and install a Nerd Font from https://www.nerdfonts.com/\nexport NERD_FONT=0\n";
    const EDITOR_LINES: &str = "\n# Editor for editing prompts (set during setup)\n# To change: update WISSETTY_EDITOR or remove to use $EDITOR\nexport WISSETTY_EDITOR=\"code --wait\"\n";

    #[test]
    fn test_setup_creates_missing_file_without_backup() {
        let actual = setup_fixture(None, SetupOptions::default()).unwrap();
        let expected = Outcome {
            message: "wissetty plugins added".to_string(),
            content: block_fixture(""),
            backup: None,
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_setup_writes_options() {
        let fixture = [
            SetupOptions::default().disable_nerd_font(true),
            SetupOptions::default().editor("code --wait"),
            SetupOptions::default()
                .disable_nerd_font(true)
                .editor("code --wait"),
        ];
        let actual = fixture.map(|options| setup_fixture(None, options).unwrap().content);
        let expected = [
            block_fixture(NERD_FONT_LINES),
            block_fixture(EDITOR_LINES),
            block_fixture(&format!("{NERD_FONT_LINES}{EDITOR_LINES}")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_setup_updates_existing_block() {
        let fixture = format!("export A=1\n{}export B=2\n", block_fixture(NERD_FONT_LINES));
        let options = SetupOptions::default().editor("code --wait");
        let actual = setup_fixture(Some(&fixture), options).unwrap();
        let expected = Outcome {
            message: "wissetty plugins updated".to_string(),
            content: format!("export A=1\n{}export B=2\n", block_fixture(EDITOR_LINES)),
            backup: Some(fixture),
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_unchanged_setup_writes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join(".zshrc");
        let options = SetupOptions::default();
        setup_file(Shell::Zsh.spec(), &fixture, &options).unwrap();
        let modified = fs::metadata(&fixture).unwrap().modified().unwrap();

        let actual = setup_file(Shell::Zsh.spec(), &fixture, &options).unwrap();
        let expected = SetupResult {
            message: "wissetty plugins are already up to date".to_string(),
            backup_path: None,
            warning: None,
        };

        assert_eq!(actual, expected);
        assert_eq!(
            fs::metadata(&fixture).unwrap().modified().unwrap(),
            modified
        );
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn test_backup_never_overwrites_an_older_one() {
        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join(".zshrc");
        let contents = ["one", "two", "three"];

        let backups = contents.map(|content| {
            fs::write(&fixture, content).unwrap();
            create_backup(&fixture).unwrap()
        });

        let actual = backups.map(|path| fs::read_to_string(path).unwrap());
        let expected = contents.map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_startup_path_follows_zdotdir() {
        let fixture = [
            vec![("HOME", "/home/user")],
            vec![("HOME", "/home/user"), ("ZDOTDIR", "/etc/zdot")],
        ];
        let actual = fixture.map(|variables| {
            let lookup = |name: &str| {
                variables
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            };
            startup_path(Shell::Zsh.spec(), lookup).unwrap()
        });
        let expected = ["/home/user/.zshrc", "/etc/zdot/.zshrc"].map(PathBuf::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_setup_replaces_forgecode_block_in_place() {
        let fixture = format!("export A=1\n{LEGACY_BLOCK}export B=2\n");
        let actual = setup_fixture(Some(&fixture), SetupOptions::default()).unwrap();
        let expected = Outcome {
            message: "wissetty plugins added in place of the ForgeCode block".to_string(),
            content: format!("export A=1\n{}export B=2\n", block_fixture("")),
            backup: Some(fixture),
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_setup_removes_forgecode_block_next_to_own_block() {
        let fixture = format!(
            "export A=1\n{LEGACY_BLOCK}export B=2\n{}export C=3\n",
            block_fixture("")
        );
        let actual = setup_fixture(Some(&fixture), SetupOptions::default()).unwrap();
        let expected = Outcome {
            message: "wissetty plugins added in place of the ForgeCode block".to_string(),
            content: format!("export A=1\nexport B=2\n{}export C=3\n", block_fixture("")),
            backup: Some(fixture),
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_setup_rejects_incomplete_forgecode_block_without_changes() {
        let fixture = "export A=1\n# >>> forge initialize >>>\nexport B=2\n";
        let error = setup_fixture(Some(fixture), SetupOptions::default()).unwrap_err();
        let actual = format!("{error:#}");

        assert!(actual.contains("Invalid setup markers found"));
        assert!(actual.contains(&format!("file after failure:\n{fixture}")));
    }

    /// The files that setup writes for an empty `.zshrc`, one with content, one
    /// with a ForgeCode block, and on a second run.
    #[test]
    fn test_zsh_setup_snapshot() {
        let setup = |content: &str| {
            setup_fixture(Some(content), SetupOptions::default())
                .unwrap()
                .content
        };
        let existing = setup("export A=1\n");

        insta::assert_snapshot!("zsh_setup_new", setup(""));
        insta::assert_snapshot!("zsh_setup_existing", existing);
        insta::assert_snapshot!(
            "zsh_setup_legacy",
            setup(&format!("export A=1\n{LEGACY_BLOCK}export B=2\n"))
        );
        assert_eq!(setup(&existing), existing);
    }

    /// The files that setup writes for a missing `.bashrc`, one with content,
    /// and on a second run.
    #[test]
    fn test_bash_setup_snapshot() {
        let setup = |content: Option<&str>| {
            shell_setup_fixture(Shell::Bash, content, SetupOptions::default()).unwrap()
        };
        let existing = setup(Some("export A=1\n"));

        insta::assert_snapshot!("bash_setup_new", setup(None).content);
        insta::assert_snapshot!("bash_setup_existing", existing.content);

        let actual = (existing.backup, setup(Some(&existing.content)));
        let expected = (
            Some("export A=1\n".to_string()),
            Outcome {
                message: "wissetty plugins are already up to date".to_string(),
                content: existing.content,
                backup: None,
            },
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_bash_startup_path_ignores_zdotdir() {
        let fixture = |name: &str| {
            Some(
                if name == "HOME" {
                    "/home/user"
                } else {
                    "/zdot"
                }
                .into(),
            )
        };
        let actual = startup_path(Shell::Bash.spec(), fixture).unwrap();
        let expected = PathBuf::from("/home/user/.bashrc");
        assert_eq!(actual, expected);
    }
}
