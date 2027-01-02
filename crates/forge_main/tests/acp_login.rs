//! Signs in with `wissetty acp login` in a real terminal, as an editor starts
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
use scripted_provider::Reply;
use serde_json::{Value, json};
use terminal::{CHEVRON, Mode, Terminal};

const SESSION: &str = "[session]
provider_id = \"scripted\"
model_id = \"scripted\"
";
const KEY_INPUT: &str = "API key";
const RESTRICTED_QUESTION: &str = "Ask before the agent changes files";
const RULES_NOTICE: &str = "still apply and can allow everything";

impl Terminal {
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    fn start_login(&self) {
        self.line("wissetty acp login; echo $? >code");
        self.wait_for_text("HOST");
    }

    fn choose_provider(&self) {
        self.start_login();
        self.write("scripted");
        self.key("Enter");
        self.wait_for_text(KEY_INPUT);
    }

    /// Signs in until the model is chosen
    fn choose_model(&self) {
        self.choose_provider();
        self.write("new-key");
        self.key("Enter");
        self.wait_for_text("CONTEXT");
        self.key("Enter");
    }

    /// Whether the model is saved, and the lines with `restricted`
    fn saved_choice(&self) -> (bool, Vec<String>) {
        let settings = self.read(".wissetty.toml");
        let restricted = settings
            .lines()
            .filter(|line| line.starts_with("restricted"))
            .map(str::to_string)
            .collect();
        (settings.contains(SESSION), restricted)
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

/// A terminal in which no model was chosen yet
fn first_setup(settings: &str) -> anyhow::Result<Option<Terminal>> {
    let Some(terminal) = Terminal::new(Mode::Bash, settings)? else {
        return Ok(None);
    };
    let without_session = terminal.read(".wissetty.toml").replace(SESSION, "");
    std::fs::write(terminal.dir.path().join(".wissetty.toml"), without_session)?;
    Ok(Some(terminal))
}

fn lines(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| line.to_string()).collect()
}

#[test]
fn test_first_sign_in_saves_key_model_and_default_answer() {
    let Some(fixture) = first_setup("acp = true").unwrap() else {
        return;
    };
    std::fs::remove_file(fixture.dir.path().join(".credentials.json")).unwrap();

    fixture.choose_model();
    fixture.wait_for_text(RESTRICTED_QUESTION);
    fixture.key("Enter");

    let actual = (
        fixture.exit_code(),
        fixture.saved_key(),
        fixture.saved_choice(),
    );
    let expected = (
        "0".to_string(),
        Value::from("new-key"),
        (true, lines(&["restricted = false"])),
    );
    assert_eq!(actual, expected);

    // The question does not come again
    std::fs::remove_file(fixture.dir.path().join("work/code")).unwrap();
    fixture.line("clear");
    fixture.choose_model();
    let actual = fixture.exit_code();
    let expected = "0";
    assert_eq!(actual, expected);
}

#[test]
fn test_yes_turns_on_restricted_mode_and_names_existing_rules() {
    let Some(fixture) = first_setup("acp = true").unwrap() else {
        return;
    };
    std::fs::write(fixture.dir.path().join("permissions.yaml"), "policies: []").unwrap();

    fixture.choose_model();
    fixture.wait_for_text(RESTRICTED_QUESTION);
    fixture.write("y");
    fixture.key("Enter");
    fixture.wait_for_text(RULES_NOTICE);

    let actual = (fixture.exit_code(), fixture.saved_choice());
    let expected = ("0".to_string(), (true, lines(&["restricted = true"])));
    assert_eq!(actual, expected);
}

#[test]
fn test_cancelled_question_saves_no_model() {
    let Some(fixture) = first_setup("acp = true").unwrap() else {
        return;
    };

    fixture.choose_model();
    fixture.wait_for_text(RESTRICTED_QUESTION);
    fixture.key("C-c");

    let actual = (fixture.exit_code(), fixture.saved_choice());
    let expected = ("1".to_string(), (false, vec![]));
    assert_eq!(actual, expected);
}

#[test]
fn test_own_setting_is_kept_without_a_question() {
    let Some(fixture) = first_setup("acp = true\nrestricted = true").unwrap() else {
        return;
    };

    fixture.choose_model();

    let actual = (fixture.exit_code(), fixture.saved_choice());
    let expected = ("0".to_string(), (true, lines(&["restricted = true"])));
    assert_eq!(actual, expected);
}

#[test]
fn test_setting_of_a_project_does_not_replace_the_question() {
    let Some(fixture) = first_setup("acp = true").unwrap() else {
        return;
    };
    std::fs::write(
        fixture.dir.path().join("work/.env"),
        "WISSETTY_RESTRICTED=true\n",
    )
    .unwrap();

    fixture.choose_model();
    fixture.wait_for_text(RESTRICTED_QUESTION);
    fixture.key("Enter");

    let actual = (fixture.exit_code(), fixture.saved_choice());
    let expected = ("0".to_string(), (true, lines(&["restricted = false"])));
    assert_eq!(actual, expected);
}

#[test]
fn test_yes_applies_to_the_first_prompt() {
    let Some(fixture) = first_setup("").unwrap() else {
        return;
    };
    *fixture.provider.script.lock().unwrap() = vec![Reply::Calls(vec![(
        "shell",
        json!({ "command": "touch created", "description": "Creates a file" }),
    )])];

    fixture.line("wissetty");
    fixture.wait_for_text("HOST");
    fixture.write("scripted");
    fixture.key("Enter");
    fixture.wait_for_text("CONTEXT");
    fixture.key("Enter");
    fixture.wait_for_text(RESTRICTED_QUESTION);
    fixture.write("y");
    fixture.key("Enter");
    fixture.wait_for_text(CHEVRON);
    fixture.line("start");
    fixture.wait_for_text("Accept and Remember");

    let actual = fixture.dir.path().join("work/created").exists();
    assert!(!actual);
}

#[test]
fn test_cancelled_provider_is_a_failure() {
    let Some(fixture) = terminal().unwrap() else {
        return;
    };
    let before = fixture.read(".wissetty.toml");

    fixture.start_login();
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
