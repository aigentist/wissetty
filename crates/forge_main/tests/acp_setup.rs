//! Signs in with `wissetty acp --setup` in a real terminal, as an editor starts
//! it, and checks the exit code and what was saved.
//!
//! Every test needs tmux and bash; without them it is skipped.
#![cfg(unix)]

// These tests need only a part of the helpers
#[allow(dead_code)]
mod scripted_provider;
#[allow(dead_code)]
mod terminal;

use pretty_assertions::assert_eq;
use serde_json::Value;
use terminal::{Mode, Terminal};

const SESSION: &str = "[session]
provider_id = \"scripted\"
model_id = \"scripted\"
";
const KEY_INPUT: &str = "API key";

impl Terminal {
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    fn start_setup(&self) {
        self.line("wissetty acp --setup; echo $? >code");
        self.wait_for_text("HOST");
    }

    fn choose_provider(&self) {
        self.start_setup();
        self.write("scripted");
        self.key("Enter");
        self.wait_for_text(KEY_INPUT);
    }

    fn exit_code(&self) -> String {
        self.wait_for_file("code").trim().to_string()
    }

    fn saved_key(&self) -> Value {
        let credentials: Value = serde_json::from_str(&self.read(".credentials.json")).unwrap();
        credentials[0]["auth_details"]["api_key"].clone()
    }
}

fn terminal() -> anyhow::Result<Option<Terminal>> {
    Terminal::new(Mode::Bash, "acp = true")
}

#[test]
fn test_first_sign_in_saves_key_and_model() {
    let Some(fixture) = terminal().unwrap() else {
        return;
    };
    let settings = fixture.dir.path().join(".wissetty.toml");
    let without_session = fixture.read(".wissetty.toml").replace(SESSION, "");
    std::fs::write(&settings, without_session).unwrap();
    std::fs::remove_file(fixture.dir.path().join(".credentials.json")).unwrap();

    fixture.choose_provider();
    fixture.write("new-key");
    fixture.key("Enter");
    fixture.wait_for_text("CONTEXT");
    fixture.key("Enter");

    let code = fixture.exit_code();
    let saved = fixture.read(".wissetty.toml");
    let actual = (code.as_str(), fixture.saved_key(), saved.contains(SESSION));
    let expected = ("0", Value::from("new-key"), true);
    assert_eq!(actual, expected);
}

#[test]
fn test_cancelled_provider_is_a_failure() {
    let Some(fixture) = terminal().unwrap() else {
        return;
    };
    let before = fixture.read(".wissetty.toml");

    fixture.start_setup();
    fixture.key("Escape");

    let actual = (fixture.exit_code(), fixture.read(".wissetty.toml"));
    let expected = ("1".to_string(), before);
    assert_eq!(actual, expected);
}

#[test]
fn test_cancelled_model_is_a_failure_also_with_an_older_model() {
    let Some(fixture) = terminal().unwrap() else {
        return;
    };
    let before = fixture.read(".wissetty.toml");

    fixture.choose_provider();
    fixture.key("Enter");
    fixture.wait_for_text("CONTEXT");
    fixture.key("Escape");

    let actual = (fixture.exit_code(), fixture.read(".wissetty.toml"));
    let expected = ("1".to_string(), before);
    assert_eq!(actual, expected);
}
