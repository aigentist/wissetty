//! Checks what the log of the real binary contains at the level `debug`.
//!
//! The test needs tmux and bash; without them it is skipped.
#![cfg(unix)]

// This test needs only a part of the helpers
#[allow(dead_code)]
mod scripted_provider;
#[allow(dead_code)]
mod terminal;

use pretty_assertions::assert_eq;
use terminal::{Mode, Terminal};

const TYPED_KEY: &str = "typed-key-4711";
const HEADER_VALUE: &str = "header-value-4711";

fn log(terminal: &Terminal) -> String {
    std::fs::read_dir(terminal.dir.path().join("logs"))
        .unwrap()
        .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
        .collect()
}

#[test]
fn test_debug_log_has_no_typed_key_and_no_header_value() {
    let Some(fixture) = Terminal::new(Mode::Bash, "").unwrap() else {
        return;
    };
    let settings = fixture.dir.path().join(".wissetty.toml");
    let config = std::fs::read_to_string(&settings).unwrap();
    let headers = format!("custom_headers = {{ \"X-Key\" = \"{HEADER_VALUE}\" }}\n");
    std::fs::write(&settings, config + &headers).unwrap();

    fixture.line("export WISSETTY_LOG=forge=debug");
    fixture.line("wissetty provider login scripted; echo $? >login");
    fixture.wait_for_text("API key");
    fixture.write(TYPED_KEY);
    fixture.key("Enter");
    fixture.wait_for_file("login");
    fixture.line("wissetty config set model scripted scripted; echo $? >model");
    fixture.wait_for_file("model");

    let credentials =
        std::fs::read_to_string(fixture.dir.path().join(".credentials.json")).unwrap();
    let log = log(&fixture);
    let actual = (
        credentials.contains(TYPED_KEY),
        log.contains("Updating app config"),
        log.contains(TYPED_KEY),
        log.contains(HEADER_VALUE),
    );
    let expected = (true, true, false, false);
    assert_eq!(actual, expected);
}
