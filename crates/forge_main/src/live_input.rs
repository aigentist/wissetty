use forge_select::ForgeWidget;

const DESCRIPTION: &str =
    "The agent waits while this input is open. Enter sends the message, Ctrl+C closes the input.";
const COMMAND_HINT: &str = "Commands do not run while the agent works. To send this text as a message, put \": \" in front of it.";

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
}
