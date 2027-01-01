use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use forge_api::Environment;

use crate::editor::{ForgeEditor, LongPastes, ReadResult};
use crate::live_input::{LiveInput, prefixed_message};
use crate::model::{AppCommand, ForgeCommandManager};
use crate::prompt::ForgePrompt;

/// Console implementation for handling user input via command line.
pub struct Console {
    command: Arc<ForgeCommandManager>,
    editor: Mutex<ForgeEditor>,
}

impl Console {
    /// Creates a new instance of `Console`.
    pub fn new(
        env: Environment,
        custom_history_path: Option<PathBuf>,
        command: Arc<ForgeCommandManager>,
    ) -> Self {
        let editor = Mutex::new(ForgeEditor::new(env, custom_history_path, command.clone()));
        Self { command, editor }
    }
}

impl Console {
    /// Waits for the next command or message of the user.
    ///
    /// # Arguments
    ///
    /// * `prompt` - The prompt to show
    /// * `is_colon_message` - Whether a text after a colon and a space is a
    ///   message and not a command
    /// * `is_image_key` - Whether Alt+V attaches the image of the clipboard
    ///
    /// # Errors
    ///
    /// Returns an error if the input cannot be read or the command is unknown
    pub async fn prompt(
        &self,
        prompt: &mut ForgePrompt,
        is_colon_message: bool,
        is_image_key: bool,
    ) -> anyhow::Result<AppCommand> {
        loop {
            let mut forge_editor = self.editor.lock().unwrap();
            let user_input = forge_editor.prompt(prompt, is_image_key)?;

            drop(forge_editor);
            match user_input {
                ReadResult::Continue => continue,
                ReadResult::Exit => return Ok(AppCommand::Exit),
                ReadResult::Empty => continue,
                ReadResult::Success(text) => {
                    return match prefixed_message(&text).filter(|_| is_colon_message) {
                        Some(message) if message.is_empty() => continue,
                        Some(message) => Ok(AppCommand::Message(message)),
                        None => self.command.parse(&text),
                    };
                }
                ReadResult::Pasted { line, text } => {
                    let forge_editor = self.editor.lock().unwrap();
                    let mut pastes = forge_editor.pastes();
                    return parse_pasted(
                        &self.command,
                        &mut pastes,
                        &line,
                        &text,
                        is_colon_message,
                    );
                }
                ReadResult::Message(text) => return Ok(AppCommand::Message(text)),
            }
        }
    }

    /// Waits for a follow-up prompt below an answer.
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal cannot be read
    pub fn follow_up(&self) -> anyhow::Result<FollowUp> {
        let mut editor = self.editor.lock().unwrap();
        loop {
            let input = editor.follow_up()?;
            let result = read_follow_up(&mut editor.pastes(), input);
            match result {
                Some(FollowUp::Command(text)) => {
                    editor.set_buffer(text.clone());
                    return Ok(FollowUp::Command(text));
                }
                Some(result) => return Ok(result),
                None => continue,
            }
        }
    }

    /// Sets the buffer content for the next prompt
    pub fn set_buffer(&self, content: String) {
        let mut editor = self.editor.lock().unwrap();
        editor.set_buffer(content);
    }
}

/// What the user wrote in the line for a follow-up prompt.
#[derive(Debug, PartialEq)]
pub enum FollowUp {
    /// The next prompt
    Prompt(String),
    /// A command, which does not run here
    Command(String),
    /// The user ended the program
    End,
}

/// Returns the meaning of a follow-up line, or nothing if it has no text.
fn read_follow_up(pastes: &mut LongPastes, input: ReadResult) -> Option<FollowUp> {
    // Pasted text must not decide whether a line is a command
    let (line, text) = match input {
        ReadResult::Exit => return Some(FollowUp::End),
        ReadResult::Continue | ReadResult::Empty => return None,
        ReadResult::Message(text) => return Some(FollowUp::Prompt(text)),
        ReadResult::Success(text) => (text.clone(), text),
        ReadResult::Pasted { line, text } => (line, text),
    };
    match LiveInput::parse(&line) {
        LiveInput::Empty => None,
        LiveInput::Command => Some(FollowUp::Command(text)),
        LiveInput::Message(message) => {
            if line == text {
                return Some(FollowUp::Prompt(message));
            }
            let prompt = pastes.wrap(&message);
            pastes.remember_message(&text, prompt.clone());
            Some(FollowUp::Prompt(prompt))
        }
    }
}

/// Reads a line with placeholders. `/edit` and a message after a colon would
/// lose line breaks or blank ends of the pasted text, so they are found in the
/// visible line.
fn parse_pasted(
    command: &ForgeCommandManager,
    pastes: &mut LongPastes,
    line: &str,
    text: &str,
    is_colon_message: bool,
) -> anyhow::Result<AppCommand> {
    if is_colon_message {
        let message = prefixed_message(line)
            .map(|message| pastes.wrap(&message))
            .or_else(|| prefixed_message(text));
        if let Some(message) = message {
            pastes.remember_message(text, message.clone());
            return Ok(AppCommand::Message(message));
        }
    }
    if let Ok(AppCommand::Edit { .. }) = command.parse(line)
        && let Some((_, visible)) = line.split_once(|c: char| c.is_ascii_whitespace())
    {
        let visible = visible.trim_start();
        let visible = visible.strip_prefix("-- ").unwrap_or(visible).trim_start();
        let content = pastes.wrap(visible);
        if pastes.starts_with_placeholder(visible) {
            pastes.remember_message(&content, content.clone());
        }
        return Ok(AppCommand::Edit { content: vec![content] });
    }
    command.parse(text)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_read_follow_up() {
        // Long enough for a placeholder
        let pasted = ["/one"; 12].join("\n");
        let mut fixture = LongPastes::default();
        let shown = fixture.add(pasted.clone());
        let lines = [
            "  ",
            ":",
            "go on",
            ": go on",
            ": :new",
            ":new",
            "/compact",
            "!ls",
            shown.as_str(),
            &format!(": {shown}"),
            &format!(":new {shown}"),
        ];

        let actual = lines.map(|line| {
            let input = fixture.read(line);
            read_follow_up(&mut fixture, input)
        });

        let prompt = |text: &str| Some(FollowUp::Prompt(text.to_string()));
        let command = |text: &str| Some(FollowUp::Command(text.to_string()));
        let expected = [
            None,
            None,
            prompt("go on"),
            prompt("go on"),
            prompt(":new"),
            command(":new"),
            command("/compact"),
            command("!ls"),
            prompt(&pasted),
            prompt(&pasted),
            command(&format!(":new {pasted}")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_pasted_keeps_the_text() {
        let log = format!("  -first\n{}", "  in /usr/bin/env\n\n".repeat(11));
        let mut fixture = LongPastes::default();
        let shown = fixture.add(log.clone());
        let visible = fixture.add("in /usr/bin/env\nand more".to_string());
        let mut parse = |start: &str| {
            let line = format!("{start}{shown}");
            let ReadResult::Pasted { line, text } = fixture.read(&line) else {
                panic!("The line should have a placeholder")
            };
            parse_pasted(
                &ForgeCommandManager::default(),
                &mut fixture,
                &line,
                &text,
                true,
            )
            .unwrap()
        };

        let actual = [
            parse("/edit "),
            parse("/edit -- "),
            parse("/ed see /usr/bin/env "),
            parse(&format!("/edit {visible} ")),
            parse(": "),
            parse(":"),
            parse("!cat "),
            parse("see "),
        ];

        let expected = [
            AppCommand::Edit { content: vec![log.clone()] },
            AppCommand::Edit { content: vec![log.clone()] },
            AppCommand::Edit { content: vec![format!("see @[/usr/bin/env] {log}")] },
            AppCommand::Edit { content: vec![format!("{visible} {log}")] },
            AppCommand::Message(log.clone()),
            AppCommand::Message(log.trim().to_string()),
            AppCommand::Shell(format!("cat {}", log.trim_end())),
            AppCommand::Message(format!("see {log}")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_pasted_keeps_messages_that_come_back() {
        let log = format!("!first\n{}", "  line\n".repeat(11));
        let mut fixture = LongPastes::default();
        // The last line has the text of the first one after the colon
        for (start, paste) in [("", &log[..]), ("/edit ", &log), (": !", &log[1..])] {
            let line = format!("{start}{}", fixture.add(paste.to_string()));
            if let ReadResult::Pasted { line, text } = fixture.read(&line) {
                parse_pasted(
                    &ForgeCommandManager::default(),
                    &mut fixture,
                    &line,
                    &text,
                    true,
                )
                .unwrap();
            }
        }

        let actual =
            [log.trim().to_string(), format!(": {}", log.trim())].map(|line| fixture.read(&line));

        let expected = [log.clone(), log].map(ReadResult::Message);
        assert_eq!(actual, expected);
    }
}
