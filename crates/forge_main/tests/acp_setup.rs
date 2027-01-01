//! Runs the real binary to set up an editor without a terminal. Windows takes
//! the home directory from the system, so the test could reach the real files.
#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use pretty_assertions::assert_eq;

fn setup_fixture(home: &Path, editor: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wissetty"))
        .args(["acp", "setup", editor])
        .env("HOME", home)
        .env("WISSETTY_CONFIG", home)
        .current_dir(home)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn test_without_a_terminal_the_file_stays_unchanged() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join(".acpira");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("agents.json"), "{}").unwrap();

    let output = setup_fixture(home.path(), "acpira");

    let files = std::fs::read_dir(&folder).unwrap().count();
    let content = std::fs::read_to_string(folder.join("agents.json")).unwrap();
    let actual = (output.status.success(), files, content);
    let expected = (false, 1, "{}".to_string());
    assert_eq!(actual, expected);
}

#[test]
fn test_without_a_terminal_a_snippet_is_printed() {
    let home = tempfile::tempdir().unwrap();

    let output = setup_fixture(home.path(), "agentic-nvim");

    let stdout = String::from_utf8(output.stdout).unwrap();
    let actual = (
        output.status.success(),
        stdout.contains(r#"require("agentic").setup({"#),
    );
    let expected = (true, true);
    assert_eq!(actual, expected);
}
