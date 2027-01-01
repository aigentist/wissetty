//! Adds Wissetty to the configuration of editors.
//!
//! Everything that differs between editors is described by [`EditorSpec`].
//! Editing the file, the question and the backup are shared, so another editor
//! needs an [`Editor`] variant and a spec.

mod json;
mod spec;

use std::fs;
use std::io::{ErrorKind, IsTerminal};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use forge_domain::TitleFormat;
use forge_select::ForgeWidget;
use json::{Edit, add_agent};
pub use spec::Editor;
use spec::{BaseDirs, EditorSpec, JsonSpec, SetupMethod};

use crate::backup::create_backup;
use crate::title_display::TitleDisplayExt;

/// Adds Wissetty to the configuration of an editor, or shows what to enter
/// there. Asks before it changes a file.
///
/// # Arguments
///
/// * `editor` - The editor, or `None` to let the user choose
///
/// # Errors
///
/// Returns an error if a question cannot be asked because there is no terminal,
/// or if the file cannot be read, understood or written.
pub fn run_acp_setup(editor: Option<Editor>) -> Result<()> {
    let Some(editor) = editor.map_or_else(choose_editor, |editor| Ok(Some(editor)))? else {
        report(TitleFormat::info("Nothing was changed"));
        return Ok(());
    };
    let spec = editor.spec();
    let command = program_path()?;

    match &spec.method {
        SetupMethod::Json(json) => set_up_file(spec, json, &command),
        SetupMethod::Snippet(_) => {
            println!("{}\n", render_new(spec, &command)?);
            report(TitleFormat::info(spec.next_step));
            Ok(())
        }
    }
}

fn report(title: TitleFormat) {
    println!("{}", title.display());
}

fn has_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

fn choose_editor() -> Result<Option<Editor>> {
    if !has_terminal() {
        bail!("Name the editor, see `wissetty acp setup --help`");
    }
    let editors = <Editor as clap::ValueEnum>::value_variants().to_vec();
    ForgeWidget::select("Editor", editors).prompt()
}

/// Returns the full path that starts this program. An editor that was started
/// from the desktop may not know the `PATH` of the shell. The entry in `PATH`
/// is preferred, because it stays the same after an update.
fn program_path() -> Result<String> {
    let current = std::env::current_exe().context("Could not determine the path of Wissetty")?;
    let search_path = std::env::var_os("PATH").unwrap_or_default();
    let path = find_program(&current, std::env::split_paths(&search_path)).unwrap_or(current);
    path.into_os_string()
        .into_string()
        .map_err(|path| anyhow::anyhow!("The path {} is not valid text", path.display()))
}

fn find_program(current: &Path, dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let target = current.canonicalize().ok()?;
    dirs.filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(format!("wissetty{}", std::env::consts::EXE_SUFFIX)))
        .find(|path| path.canonicalize().is_ok_and(|path| path == target))
}

/// Returns what the setup adds for an editor that does not know Wissetty yet:
/// the text of a new file, or the text that the user enters.
fn render_new(spec: &EditorSpec, command: &str) -> Result<String> {
    Ok(match &spec.method {
        SetupMethod::Json(json) => add_agent("", json, command)?.content,
        // Lua reads a quoted JSON string in the same way
        SetupMethod::Snippet(text) => text.replace("{command}", &serde_json::to_string(command)?),
    })
}

/// Reads a file, or returns `None` if it does not exist
fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context(format!("Failed to read {}", path.display())),
    }
}

fn set_up_file(spec: &EditorSpec, json: &JsonSpec, command: &str) -> Result<()> {
    let path = (json.path)(&BaseDirs::from_system()?);
    let old = read_optional(&path)?;
    let edit = add_agent(old.as_deref().unwrap_or_default(), json, command)
        .with_context(|| format!("Failed to add Wissetty to {}", path.display()))?;

    if old.as_ref() == Some(&edit.content) {
        report(TitleFormat::info(format!(
            "{} already has Wissetty",
            path.display()
        )));
        report(TitleFormat::info(spec.next_step));
        return Ok(());
    }
    if !has_terminal() {
        bail!(
            "Changing {} needs your consent. Run the setup in a terminal",
            path.display()
        );
    }

    let description = describe(spec, json, &path, old.is_none(), &edit, command)?;
    let answer = ForgeWidget::confirm(format!("Change the configuration of {}?", spec.name))
        .with_description(description)
        .with_default(false)
        .prompt()?;
    if answer != Some(true) {
        report(TitleFormat::info("Nothing was changed"));
        return Ok(());
    }

    let backup = write_edit(&path, old.as_deref(), &edit.content)?;
    report(TitleFormat::info(format!(
        "Wissetty added to {}",
        path.display()
    )));
    if let Some(backup) = backup {
        report(TitleFormat::info(format!("Backup: {}", backup.display())));
    }
    report(TitleFormat::info(spec.next_step));
    Ok(())
}

/// Describes the change for the question. It shows no values from the file,
/// because those can be credentials.
fn describe(
    spec: &EditorSpec,
    json: &JsonSpec,
    path: &Path,
    is_new: bool,
    edit: &Edit,
    command: &str,
) -> Result<String> {
    let mut text = format!("File: {}\n\n", path.display());
    if edit.existed {
        text.push_str(&format!(
            "The entry \"{}\" exists. Your own values stay, only missing ones are added, and \
             WISSETTY_ACP is set to \"true\".",
            json.key
        ));
    } else {
        text.push_str("This is added:\n\n");
        text.push_str(render_new(spec, command)?.trim_end());
    }
    if let Some(note) = json.new_file_note.filter(|_| is_new) {
        text.push_str(&format!("\n\n{note}"));
    }
    Ok(text)
}

/// Writes the new text after a backup of the old one, and returns the path of
/// the backup.
///
/// # Errors
///
/// Returns an error if the file is no longer as it was read, because the editor
/// may have saved it during the question.
fn write_edit(path: &Path, old: Option<&str>, new: &str) -> Result<Option<PathBuf>> {
    if read_optional(path)?.as_deref() != old {
        bail!(
            "{} was changed during the question. Nothing was written, run the setup again",
            path.display()
        );
    }
    let backup = old.map(|_| create_backup(path)).transpose()?;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).context(format!("Failed to create {}", folder.display()))?;
    }
    fs::write(path, new).context(format!("Failed to write to {}", path.display()))?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use clap::ValueEnum;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_new_configuration_of_every_editor() {
        let dirs = BaseDirs { home: "HOME".into(), config: "CONFIG".into() };

        let actual = Editor::value_variants()
            .iter()
            .map(|editor| {
                let spec = editor.spec();
                let place = match &spec.method {
                    SetupMethod::Json(json) => (json.path)(&dirs)
                        .to_string_lossy()
                        .replace('\\', "/")
                        .replace("/Zed/", "/zed/"),
                    SetupMethod::Snippet(_) => "shown".to_string(),
                };
                let text = render_new(spec, "/usr/bin/wissetty").unwrap();
                format!("## {editor}: {place}\n{text}\n> {}\n", spec.next_step)
            })
            .collect::<Vec<_>>()
            .join("\n");

        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_quotes_a_windows_path() {
        let actual = render_new(Editor::AgenticNvim.spec(), r"C:\bin\wissetty.exe")
            .unwrap()
            .contains(r#"command = "C:\\bin\\wissetty.exe","#);
        assert!(actual);
    }

    #[test]
    fn test_question_hides_values_of_the_file() {
        let spec = Editor::Acpira.spec();
        let SetupMethod::Json(json) = &spec.method else {
            unreachable!("Acpira has a file")
        };
        let fixture = r#"{ "other": { "env": { "KEY": "secret" } }, "wissetty": { "env": { "KEY": "secret" } } }"#;
        let edit = add_agent(fixture, json, "wissetty").unwrap();

        let actual = describe(
            spec,
            json,
            Path::new("agents.json"),
            false,
            &edit,
            "wissetty",
        )
        .unwrap()
        .contains("secret");

        assert!(!actual);
    }

    #[test]
    fn test_write_keeps_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "old").unwrap();

        let backup = write_edit(&path, Some("old"), "new").unwrap().unwrap();

        let actual = (
            fs::read_to_string(&path).unwrap(),
            fs::read_to_string(backup).unwrap(),
        );
        let expected = ("new".to_string(), "old".to_string());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_write_creates_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("editor").join("settings.json");

        let backup = write_edit(&path, None, "new").unwrap();

        let actual = (fs::read_to_string(&path).unwrap(), backup);
        let expected = ("new".to_string(), None);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_write_stops_after_a_change_by_the_editor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "changed").unwrap();

        let failed = write_edit(&path, Some("old"), "new").is_err();

        let actual = (failed, fs::read_to_string(&path).unwrap());
        let expected = (true, "changed".to_string());
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[test]
    fn test_finds_the_link_to_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("wissetty-1.0");
        let bin = dir.path().join("bin");
        fs::write(&program, "").unwrap();
        fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink(&program, bin.join("wissetty")).unwrap();

        let actual = find_program(
            &program,
            [dir.path().to_path_buf(), bin.clone()].into_iter(),
        );

        let expected = Some(bin.join("wissetty"));
        assert_eq!(actual, expected);
    }
}
