//! Runs the real shell plugins and the real binary in a separate tmux server,
//! with a scripted provider on this machine, to check the line for the next
//! prompt that `:. ` opens after an answer.
//!
//! Every test needs tmux and the shell; without them it is skipped.
#![cfg(unix)]

mod scripted_provider;
#[allow(dead_code)] // Other tests use the rest
mod terminal;

use std::time::Duration;

use pretty_assertions::assert_eq;
use scripted_provider::Reply;
use serde_json::{Value, json};
use terminal::{Mode, Terminal};

/// Text in the empty line for the next prompt
const HINT: &str = "next prompt | ESC - end";

impl Terminal {
    /// Adds the answers of the provider to the next requests
    fn answer(&self, replies: impl IntoIterator<Item = Reply>) {
        self.provider.script.lock().unwrap().extend(replies);
    }

    /// Waits until the line for the next prompt is open and empty
    fn wait_for_line(&self) {
        self.wait_until("the line for the next prompt", || {
            self.screen()
                .trim_end()
                .lines()
                .last()
                .is_some_and(|line| line == format!(": {HINT}"))
        });
    }

    /// Checks that a key leaves the line open and empty
    fn check_ignored(&self, key: &str) {
        self.key(key);
        std::thread::sleep(Duration::from_millis(300));
        self.wait_for_line();
    }

    /// Waits for the next request and returns all its messages, also the system
    /// prompt
    fn wait_for_messages(&self) -> Vec<Value> {
        let mut requests = vec![];
        self.wait_until("a request", || {
            requests.extend(self.provider.take_requests());
            !requests.is_empty()
        });
        assert_eq!(requests.len(), 1, "{:?}", self.mode);
        requests.remove(0)
    }
}

fn terminal(mode: Mode, setting: bool) -> Option<Terminal> {
    let settings = format!("follow_up = {setting}\nfork_subagent = true");
    Terminal::new(mode, &settings).unwrap()
}

fn text(message: &Value) -> &str {
    message["content"].as_str().unwrap_or_default()
}

fn check_follow_up(mode: Mode) {
    let Some(fixture) = terminal(mode, true) else {
        return;
    };

    fixture.answer([Reply::Text("First answer"), Reply::Text("Second answer")]);
    fixture.line(":. start");
    let first = fixture.wait_for_messages();
    fixture.wait_for_text("First answer");
    fixture.wait_for_line();
    fixture.line("go on");
    let second = fixture.wait_for_messages();
    fixture.wait_for_text("Second answer");
    fixture.wait_for_line();

    // The provider can use its cache only for an identical start
    assert_eq!(second[..first.len()], first, "{mode:?}");
    let actual: Vec<_> = second[first.len()..]
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(actual, ["assistant", "user"], "{mode:?}");
    let actual = text(second.last().unwrap());
    assert!(actual.contains("go on"), "{mode:?}: {actual}");

    // Only ESC in the empty line ends the program
    for key in ["C-d", "C-c", "Enter", "Left"] {
        fixture.check_ignored(key);
    }
    for key in ["Escape", "C-c"] {
        fixture.write("wrong");
        fixture.wait_for_text(": wrong");
        fixture.check_ignored(key);
    }
    fixture.line(":new");
    fixture.wait_for_text("Commands do not run here");
    fixture.check_ignored("Escape");

    fixture.key("Escape");
    fixture.check_the_end();
    assert!(fixture.provider.take_requests().is_empty(), "{mode:?}");
}

#[test]
fn test_follow_up_in_bash() {
    check_follow_up(Mode::Bash);
}

#[test]
fn test_follow_up_in_zsh() {
    check_follow_up(Mode::Zsh);
}

#[test]
fn test_the_line_opens_after_an_interruption_and_an_error() {
    let Some(fixture) = terminal(Mode::Bash, true) else {
        return;
    };

    let mut script = fixture.provider.script.lock().unwrap();
    fixture.line(":. start");
    fixture.wait_for_messages();
    // Keys of this time belong to no prompt
    fixture.write("lost");
    fixture.key("Enter");
    fixture.key("C-c");
    fixture.wait_for_line();
    script.push(Reply::Text("Nobody reads this"));
    drop(script);

    fixture.answer([Reply::Refuse]);
    fixture.line("fail");
    fixture.wait_for_messages();
    fixture.wait_for_text("ERROR");
    fixture.wait_for_line();

    fixture.answer([Reply::Text("Recovered")]);
    fixture.line("again");
    let request = fixture.wait_for_messages();
    fixture.wait_for_text("Recovered");
    fixture.wait_for_line();
    let actual = request.iter().any(|message| text(message).contains("lost"));
    assert!(!actual, "{request:?}");

    fixture.key("Escape");
    fixture.check_the_end();
}

#[test]
fn test_forks_are_off() {
    let Some(fixture) = terminal(Mode::Bash, true) else {
        return;
    };

    let fork = json!({ "tasks": ["Look"], "agent_id": "wissetty", "context": "fork" });
    fixture.answer([
        Reply::Calls(vec![("task", fork)]),
        Reply::Text("Finished the work"),
    ]);
    fixture.line(":. start");
    fixture.wait_for_text("Finished the work");
    fixture.wait_for_line();
    let requests = fixture.provider.take_requests();
    assert_eq!(requests.len(), 2);
    let actual = requests[1].last().unwrap().to_string();
    assert!(actual.contains("Forks are turned off"), "{actual}");

    fixture.key("Escape");
    fixture.check_the_end();
}

#[test]
fn test_the_program_ends_without_the_setting() {
    let Some(fixture) = terminal(Mode::Bash, false) else {
        return;
    };

    fixture.answer([Reply::Text("First answer")]);
    fixture.line(":. start");
    fixture.wait_for_text("First answer");
    fixture.wait_for_text("Turn on \"Follow-up prompts\" with :experiments");

    fixture.check_the_end();
    assert!(!fixture.screen().contains(HINT));
}

#[test]
fn test_the_program_ends_without_a_terminal() {
    let Some(fixture) = terminal(Mode::Bash, true) else {
        return;
    };

    fixture.answer([Reply::Text("First answer")]);
    fixture.line("wissetty -p start --follow-up | cat");
    fixture.wait_for_text("First answer");

    fixture.check_the_end();
    assert!(!fixture.screen().contains(HINT));
}
