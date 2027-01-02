//! Runs the interactive mode and the shell plugins with the real binary in a
//! separate tmux server, with a scripted provider on this machine, to check
//! that `/restricted` and `:restricted` switch restricted mode.
//!
//! The test needs tmux; without it, it is skipped.
#![cfg(unix)]

mod scripted_provider;
mod terminal;

use pretty_assertions::assert_eq;
use scripted_provider::Reply;
use serde_json::json;
use terminal::{CHEVRON, Mode, Terminal};

const QUESTION: &str = "How would you like to proceed?";

impl Terminal {
    fn wait_for_prompt(&self) {
        self.wait_until("the prompt of the interactive mode", || {
            self.screen()
                .trim_end()
                .lines()
                .last()
                .is_some_and(|line| line.starts_with(CHEVRON))
        });
    }

    /// Lets the agent run a command that creates this file
    fn create(&self, name: &str) {
        let command = format!("echo done >{name}");
        // Holds the answer back until the request has arrived
        let mut script = self.provider.script.lock().unwrap();
        self.provider.take_requests();
        self.prompt(&format!("create {name}"));
        self.wait_for_request();
        script.push(Reply::Calls(vec![(
            "shell",
            json!({ "command": command, "description": "Works" }),
        )]));
        script.push(Reply::Text("Finished the work"));
    }

    fn saved_setting(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(".wissetty.toml"))
            .unwrap()
            .lines()
            .find(|line| line.starts_with("restricted ="))
            .map(str::to_string)
    }
}

#[test]
fn test_restricted_command_overrides_the_env_file_of_the_project() {
    let Some(mut fixture) = Terminal::new(Mode::Bash, "").unwrap() else {
        return;
    };
    let work = fixture.dir.path().join("work");
    std::fs::write(work.join(".env"), "WISSETTY_RESTRICTED=true\n").unwrap();
    fixture.line("wissetty");
    fixture.mode = Mode::Interactive;
    fixture.wait_for_prompt();

    // The variable turned it on, so this turns it off
    fixture.line("/restricted");
    fixture.wait_for_text("Restricted mode is off");
    fixture.wait_for_text("At the next start, WISSETTY_RESTRICTED turns it on again");
    let off = fixture.saved_setting();
    fixture.wait_for_prompt();
    fixture.create("first");
    fixture.wait_for_file("first");
    fixture.wait_for_text("Finished the work");
    fixture.wait_for_prompt();

    fixture.line("/new");
    fixture.wait_for_prompt();
    fixture.create("second");
    fixture.wait_for_file("second");
    fixture.wait_for_prompt();

    fixture.line("/restricted on");
    fixture.wait_for_text("Restricted mode is on");
    let on = fixture.saved_setting();
    fixture.wait_for_prompt();
    fixture.create("third");
    fixture.wait_for_text(QUESTION);

    let is_asked_first = !work.join("third").exists();
    fixture.key("Enter");
    fixture.wait_for_file("third");
    fixture.wait_for_text("Finished the work");
    fixture.check_the_end();

    let actual = (off, on, is_asked_first);
    let expected = (
        Some("restricted = false".to_string()),
        Some("restricted = true".to_string()),
        true,
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_restricted_command_in_the_shells() {
    for mode in [Mode::Bash, Mode::Zsh] {
        let Some(fixture) = Terminal::new(mode, "").unwrap() else {
            continue;
        };
        let work = fixture.dir.path().join("work");

        fixture.line(":restricted on");
        fixture.wait_for_text("Restricted mode is on");
        let on = fixture.saved_setting();
        fixture.create("first");
        fixture.wait_for_text(QUESTION);
        let is_asked_first = !work.join("first").exists();
        fixture.key("Enter");
        fixture.wait_for_file("first");
        fixture.wait_for_text("Finished the work");

        // Each command is a new process, so the variable wins here
        std::fs::write(work.join(".env"), "WISSETTY_RESTRICTED=true\n").unwrap();
        fixture.line(":restricted off");
        fixture.wait_for_text("Restricted mode stays on here, because WISSETTY_RESTRICTED");
        let off = fixture.saved_setting();
        fixture.check_the_end();

        let actual = (on, is_asked_first, off);
        let expected = (
            Some("restricted = true".to_string()),
            true,
            Some("restricted = false".to_string()),
        );
        assert_eq!(actual, expected, "{mode:?}");
    }
}
