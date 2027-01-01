//! Runs the real binary with a scripted provider on this machine, to check the
//! links to files in the lines of the tools.
//!
//! Every test needs tmux and Bash; without them it is skipped.
#![cfg(unix)]

mod scripted_provider;
#[allow(dead_code)] // Other tests use the rest
mod terminal;

use bstr::ByteSlice;
use pretty_assertions::assert_eq;
use scripted_provider::Reply;
use serde_json::json;
use terminal::{Mode, Terminal};

const LINK: &str = "\u{1b}]8;;";

/// Lets the agent create a file and returns the addresses of all links that the
/// program writes to the terminal
fn links(mode: Mode, settings: &str, command: &str) -> Option<Vec<String>> {
    let fixture = Terminal::new(mode, settings).unwrap()?;
    let work = fixture.dir.path().canonicalize().unwrap().join("work");
    *fixture.provider.script.lock().unwrap() = vec![
        Reply::Calls(vec![(
            "write",
            json!({ "file_path": work.join("ż a#1.txt"), "content": "text\n" }),
        )]),
        Reply::Text("All done"),
    ];
    let raw = work.join("raw");
    fixture.tmux(&[
        "pipe-pane",
        "-t",
        "%0",
        &format!("cat >'{}'", raw.display()),
    ]);

    fixture.line(command);
    fixture.wait_for_text("All done");
    fixture.wait_for_text("Create");
    fixture.check_the_end();

    let output = std::fs::read(raw).unwrap();
    let directory = work.display().to_string();
    let links = output
        .to_str_lossy()
        .split(LINK)
        .skip(1)
        .filter_map(|text| text.split('\u{1b}').next())
        .filter(|url| !url.is_empty())
        .map(|url| url.replace(&directory, "<work>"))
        .collect();
    Some(links)
}

fn address() -> String {
    let host = match cfg!(target_os = "macos") {
        true => "localhost".to_string(),
        false => nix::unistd::gethostname().unwrap().into_string().unwrap(),
    };
    format!("file://{host}<work>/%C5%BC%20a%231.txt")
}

#[test]
fn test_path_is_a_link_in_both_layouts() {
    for (mode, settings, text) in [
        (Mode::Bash, "", "wissetty -p start"),
        (Mode::Interactive, "", "start"),
        (Mode::Interactive, "tool_layout = true", "start"),
    ] {
        let Some(actual) = links(mode, settings, text) else {
            return;
        };

        let expected = vec![address()];
        assert_eq!(actual, expected, "{mode:?} {settings}");
    }
}

#[test]
fn test_no_link_without_a_terminal_or_colors() {
    for command in [
        "wissetty -p start 2>&1 | cat",
        "CLICOLOR_FORCE=1 wissetty -p start 2>&1 | cat",
        "NO_COLOR=1 wissetty -p start",
    ] {
        let Some(actual) = links(Mode::Bash, "", command) else {
            return;
        };

        let expected: Vec<String> = vec![];
        assert_eq!(actual, expected, "{command}");
    }
}
