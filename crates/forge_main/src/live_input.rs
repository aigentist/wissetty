use std::fmt::{self, Display};

use colored::Colorize;
use forge_domain::{MessageEdit, WaitingMessages};
use forge_select::ForgeWidget;

use crate::agent_threads::one_line;

const DESCRIPTION: &str =
    "The agent waits while this input is open. Enter sends the message, Ctrl+C closes the input.";
const COMMAND_HINT: &str = "Commands do not run while the agent works. To send this text as a message, put \": \" in front of it.";

const EDIT_DESCRIPTION: &str = "The agent waits while this input is open. Enter saves the message, an empty text withdraws it, Ctrl+C keeps it as it was.";
/// Messages in the footer; the others are only counted
const MAX_ROWS: usize = 3;

/// Meaning of a text that the user wrote where commands do not run: while the
/// agent works or as a follow-up prompt.
#[derive(Debug, PartialEq)]
pub enum LiveInput {
    /// No text
    Empty,
    /// A text for the agent
    Message(String),
    /// A command, which does not run here
    Command,
}

impl LiveInput {
    /// Reads a line of the user.
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        if text.is_empty() || text == ":" {
            Self::Empty
        } else if let Some(message) = prefixed_message(text) {
            Self::Message(message)
        } else if text.starts_with([':', '/', '!']) {
            Self::Command
        } else {
            Self::Message(text.to_string())
        }
    }
}

/// Returns the text after a colon and a space, which is always a message, as in
/// the shell plugins.
pub fn prefixed_message(text: &str) -> Option<String> {
    let message = text.trim().strip_prefix(':')?;
    message
        .starts_with(char::is_whitespace)
        .then(|| message.trim().to_string())
}

/// Lets the user write a message to the agent. Returns nothing if they close
/// the input or send no text. Blocks the thread.
///
/// # Arguments
///
/// * `key` - The character that opened the input and starts the text, or
///   nothing if a colon only opened it
///
/// # Errors
///
/// Returns an error if the terminal cannot be read
pub fn ask_for_message(key: Option<char>) -> anyhow::Result<Option<String>> {
    let mut text = key.map(String::from).unwrap_or_default();
    let mut description = DESCRIPTION.to_string();
    loop {
        let answer = ForgeWidget::input("Message to the agent")
            .allow_empty(true)
            .with_description(description)
            .with_initial_text(text)
            .prompt()?;
        let Some(answer) = answer else {
            return Ok(None);
        };
        match LiveInput::parse(&answer) {
            LiveInput::Empty => return Ok(None),
            LiveInput::Message(message) => return Ok(Some(message)),
            LiveInput::Command => {
                text = answer;
                description = format!("{DESCRIPTION}\n{COMMAND_HINT}");
            }
        }
    }
}

/// A waiting message in the list to choose from.
#[derive(Clone)]
struct Choice {
    position: usize,
    text: String,
}

impl Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}. {}", self.position + 1, one_line(&self.text))
    }
}

/// Lets the user change or withdraw a waiting message. With several messages
/// they choose one first. Returns nothing if they change none. Blocks the
/// thread.
///
/// # Arguments
///
/// * `messages` - The waiting messages, the oldest first
///
/// # Errors
///
/// Returns an error if the terminal cannot be read
pub fn ask_for_edit(messages: Vec<String>) -> anyhow::Result<Option<MessageEdit>> {
    let mut choices: Vec<_> = messages
        .into_iter()
        .enumerate()
        .map(|(position, text)| Choice { position, text })
        .collect();
    let choice = if choices.len() > 1 {
        ForgeWidget::select("Message to change", choices).prompt()?
    } else {
        choices.pop()
    };
    let Some(Choice { position, text }) = choice else {
        return Ok(None);
    };
    let answer = ForgeWidget::input("Change the message")
        .allow_empty(true)
        .with_description(EDIT_DESCRIPTION)
        .with_initial_text(text.clone())
        .prompt()?;
    Ok(answer.and_then(|answer| edit(position, &text, answer)))
}

/// Returns the change that an answer means. The text is not read as a command,
/// because it already is a message.
fn edit(position: usize, text: &str, answer: String) -> Option<MessageEdit> {
    if answer.is_empty() {
        Some(MessageEdit::Withdraw { position })
    } else if answer == text {
        None
    } else {
        Some(MessageEdit::Replace { position, text: answer })
    }
}

/// Returns the rows of the footer about the messages that the agent does not
/// have yet.
///
/// # Arguments
///
/// * `messages` - The messages
pub fn waiting_rows(messages: &WaitingMessages) -> Vec<String> {
    let in_delivery = messages.in_delivery.iter().map(|text| ("Sending:", text));
    let pending = messages.pending.iter().enumerate().map(|(index, text)| {
        let label = if index == 0 {
            "Waiting (tab to edit):"
        } else {
            "Waiting:"
        };
        (label, text)
    });
    let mut rows: Vec<_> = in_delivery
        .chain(pending)
        .map(|(label, text)| format!("  {} {}", label.yellow(), one_line(text)))
        .collect();
    let more = rows.len().saturating_sub(MAX_ROWS);
    if more > 0 {
        rows.truncate(MAX_ROWS);
        rows.push(format!("  {}", format!("+{more} more").dimmed()));
    }
    rows
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_parse() {
        let fixture = [
            "",
            ":",
            ": ",
            "use tabs",
            ": use tabs",
            ": /tmp is full",
            ": :new",
            ":new",
            ":use tabs",
            "/compact",
            "!ls",
        ];

        let actual = fixture.map(LiveInput::parse);

        let message = |text: &str| LiveInput::Message(text.to_string());
        let expected = [
            LiveInput::Empty,
            LiveInput::Empty,
            LiveInput::Empty,
            message("use tabs"),
            message("use tabs"),
            message("/tmp is full"),
            message(":new"),
            LiveInput::Command,
            LiveInput::Command,
            LiveInput::Command,
            LiveInput::Command,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_edit_takes_the_text_as_it_is() {
        let fixture = ["", "use tabs", ": :new", "/tmp is full"];

        let actual = fixture.map(|answer| edit(1, "use tabs", answer.to_string()));

        let replace = |text: &str| {
            let text = text.to_string();
            Some(MessageEdit::Replace { position: 1, text })
        };
        let expected = [
            Some(MessageEdit::Withdraw { position: 1 }),
            None,
            replace(": :new"),
            replace("/tmp is full"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_waiting_rows_are_few_and_on_one_line() {
        let fixture = WaitingMessages {
            in_delivery: Some("first".to_string()),
            pending: ["second\nline\x1b[2J", "third", "fourth", "fifth"]
                .map(String::from)
                .to_vec(),
        };

        let actual: Vec<_> = waiting_rows(&fixture)
            .iter()
            .map(|row| console::strip_ansi_codes(row).into_owned())
            .collect();

        let expected = [
            "  Sending: first",
            "  Waiting (tab to edit): second line",
            "  Waiting: third",
            "  +2 more",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(actual, expected);
    }
}
