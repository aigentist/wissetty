//! Runs the first choice of a provider with the real binary in a separate tmux
//! server while stdout is captured, as the shell plugins do.
//!
//! Every test needs tmux and the shell; without them it is skipped.
#![cfg(unix)]

#[allow(dead_code)] // Other tests use the rest
mod scripted_provider;
#[allow(dead_code)] // Other tests use the rest
mod terminal;

use pretty_assertions::assert_eq;
use terminal::{Mode, Terminal};

impl Terminal {
    /// Starts a shell whose settings have no provider and no model yet
    fn without_session(mode: Mode) -> anyhow::Result<Option<Self>> {
        let Some(terminal) = Self::new(mode, "")? else {
            return Ok(None);
        };
        let path = terminal.dir.path().join(".wissetty.toml");
        let session = "[session]\nprovider_id = \"scripted\"\nmodel_id = \"scripted\"\n";
        let settings = std::fs::read_to_string(&path)?.replace(session, "");
        std::fs::write(path, settings)?;
        Ok(Some(terminal))
    }

    /// Answers all questions for a vLLM server at the address of the scripted
    /// provider
    fn set_up_vllm(&self) {
        let address = self.provider.url.split('/').nth(2).unwrap();
        let (host, port) = address.split_once(':').unwrap();

        self.wait_for_text("Provider");
        self.line("vllm");
        self.wait_for_text("Select VLLM_SSL_SCHEME");
        self.key("Enter");
        self.wait_for_text("Enter VLLM_HOST");
        self.line(host);
        self.wait_for_text("Enter VLLM_PORT");
        self.line(port);
        self.wait_for_text("Enter your Vllm API key");
        self.key("Enter");
        self.wait_for_text("local-model");
        self.key("Enter");
    }

    /// Chooses the other model in the picker that follows the setup, which only
    /// offers the models of vLLM
    fn choose_scripted_model(&self) {
        self.wait_for_text("scripted");
        self.line("scripted");
        self.wait_for_text("Switched to model: local-model");
    }
}

#[test]
fn test_first_setup_prints_only_the_choice() {
    let Some(fixture) = Terminal::without_session(Mode::Bash).unwrap() else {
        return;
    };

    fixture.line("wissetty select model </dev/tty 2>/dev/tty >choice; echo \"$?\" >status");
    fixture.set_up_vllm();
    fixture.choose_scripted_model();
    let status = fixture.wait_for_file("status");
    let choice = fixture.wait_for_file("choice");
    fixture.check_the_end();

    let actual = (status.as_str(), choice.as_str());
    let expected = ("0\n", "scripted\nscripted\n");
    assert_eq!(actual, expected);
}

#[test]
fn test_first_setup_in_the_shells() {
    for mode in [Mode::Bash, Mode::Zsh] {
        let Some(fixture) = Terminal::without_session(mode).unwrap() else {
            continue;
        };

        fixture.line(":model");
        fixture.set_up_vllm();
        fixture.choose_scripted_model();
        fixture.wait_for_text("Session model set to scripted (provider: scripted)");
        fixture.check_the_end();
    }
}
