use std::io::{IsTerminal, Write};

use crate::ask_tmux;

/// Whether tmux passes sequences on, and whether the pane is on the screen
const PANE_FORMAT: &str =
    "#{allow-passthrough} #{window_active} #{window_zoomed_flag} #{pane_active}";

/// An event for which the user should look at the terminal again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Notification {
    /// The turn has ended with an answer.
    Finished,
    /// The turn has ended with an error.
    Failed,
    /// A question is on the screen.
    Waiting,
}

/// How the terminal is told about an event
#[derive(Clone, Copy, Debug, PartialEq)]
enum Channel {
    Kitty,
    Ghostty,
    Bell,
}

impl Notification {
    /// Shows a desktop notification in Kitty and Ghostty and rings the bell in
    /// other terminals. Does nothing if the standard output is no terminal.
    pub async fn send(self) {
        if !std::io::stdout().is_terminal() {
            return;
        }
        // Inside tmux, `TERM` can have the name of the terminal around it
        let sequence = if std::env::var_os("TMUX_PANE").is_some() {
            let output = ask_tmux(PANE_FORMAT).await.unwrap_or_else(|error| {
                tracing::debug!(error = %error, "tmux could not be asked for notifications");
                String::new()
            });
            self.tmux_sequence(Channel::from_tmux(&output))
        } else {
            let term = std::env::var("TERM").unwrap_or_default();
            self.sequence(Channel::from_term(&term))
        };

        // Questions are drawn on the standard error, which would not flush this
        let mut stdout = std::io::stdout().lock();
        let result = stdout
            .write_all(sequence.as_bytes())
            .and_then(|()| stdout.flush());
        if let Err(error) = result {
            tracing::debug!(error = %error, "The notification could not be sent");
        }
    }

    /// The text must not start with a number, which has another meaning in
    /// Ghostty
    fn text(self) -> &'static str {
        match self {
            Notification::Finished => "Wissetty: finished",
            Notification::Failed => "Wissetty: failed",
            Notification::Waiting => "Wissetty: waiting for your answer",
        }
    }

    fn sequence(self, channel: Channel) -> String {
        let text = self.text();
        match channel {
            Channel::Kitty => format!("\x1b]99;o=unfocused;{text}\x1b\\"),
            Channel::Ghostty => format!("\x1b]9;{text}\x1b\\"),
            Channel::Bell => "\x07".to_string(),
        }
    }

    fn tmux_sequence(self, channel: Channel) -> String {
        let sequence = self.sequence(channel);
        match channel {
            // tmux shows the bell at the window itself
            Channel::Bell => sequence,
            Channel::Kitty | Channel::Ghostty => {
                format!("\x1bPtmux;{}\x1b\\", sequence.replace('\x1b', "\x1b\x1b"))
            }
        }
    }
}

impl Channel {
    fn from_term(term: &str) -> Self {
        match term {
            "xterm-kitty" => Channel::Kitty,
            "xterm-ghostty" => Channel::Ghostty,
            _ => Channel::Bell,
        }
    }

    /// Chooses from the answer of tmux to [`PANE_FORMAT`]. In a hidden pane the
    /// bell is better, because tmux marks the window.
    fn from_tmux(output: &str) -> Self {
        let mut lines = output.lines();
        let pane: Vec<_> = lines.next().unwrap_or_default().split(' ').collect();
        let is_ready = matches!(
            pane.as_slice(),
            ["on" | "all", "1", "0", _] | ["on" | "all", "1", "1", "1"]
        );
        let mut clients = lines.map(Self::from_client);
        match clients.next() {
            Some(first) if is_ready && clients.all(|client| client == first) => first,
            _ => Channel::Bell,
        }
    }

    fn from_client(name: &str) -> Self {
        if name.starts_with("kitty(") {
            Channel::Kitty
        } else if name.starts_with("ghostty ") {
            Channel::Ghostty
        } else {
            Channel::Bell
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_term_chooses_the_channel() {
        let fixture = ["xterm-kitty", "xterm-ghostty", "xterm-256color", ""];
        let actual = fixture.map(Channel::from_term);
        let expected = [
            Channel::Kitty,
            Channel::Ghostty,
            Channel::Bell,
            Channel::Bell,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_tmux_passes_notifications_on_to_terminals_of_one_kind() {
        let fixture = [
            "on 1 0 1\nkitty(0.32.2)\n",
            "all 1 0 0\nghostty 1.2.0\nghostty 1.3.0\n",
            "on 1 1 1\nkitty(0.32.2)\n",
        ];
        let actual = fixture.map(Channel::from_tmux);
        let expected = [Channel::Kitty, Channel::Ghostty, Channel::Kitty];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_tmux_gets_the_bell_if_a_notification_can_be_lost() {
        let fixture = [
            ("no answer", ""),
            ("passthrough is off", "off 1 0 1\nkitty(0.32.2)\n"),
            ("old tmux without the option", " 1 0 1\nkitty(0.32.2)\n"),
            ("another window", "on 0 0 1\nkitty(0.32.2)\n"),
            ("another pane is zoomed", "on 1 1 0\nkitty(0.32.2)\n"),
            ("no terminal", "on 1 0 1\n"),
            ("other terminal", "on 1 0 1\nXTerm(390)\n"),
            ("mixed", "on 1 0 1\nkitty(0.32.2)\nghostty 1.2.0\n"),
        ];
        let actual = fixture.map(|(name, output)| (name, Channel::from_tmux(output)));
        let expected = fixture.map(|(name, _)| (name, Channel::Bell));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_sequences() {
        let fixture = [Channel::Kitty, Channel::Ghostty, Channel::Bell];
        let actual = fixture.map(|channel| Notification::Waiting.sequence(channel));
        let expected = [
            "\x1b]99;o=unfocused;Wissetty: waiting for your answer\x1b\\",
            "\x1b]9;Wissetty: waiting for your answer\x1b\\",
            "\x07",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_sequences_in_tmux() {
        let fixture = [Channel::Kitty, Channel::Ghostty, Channel::Bell];
        let actual = fixture.map(|channel| Notification::Failed.tmux_sequence(channel));
        let expected = [
            "\x1bPtmux;\x1b\x1b]99;o=unfocused;Wissetty: failed\x1b\x1b\\\x1b\\",
            "\x1bPtmux;\x1b\x1b]9;Wissetty: failed\x1b\x1b\\\x1b\\",
            "\x07",
        ];
        assert_eq!(actual, expected);
    }
}
