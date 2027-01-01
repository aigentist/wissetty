use crate::agent_threads::{Cleaner, TextAction};

const RESET_STYLE: &str = "\x1b[0m";
/// Size of the collected styles at which they are dropped, for output that
/// never resets them
const MAX_STYLE_SIZE: usize = 256;
/// Characters and styles after which a line is printed without its end
const MAX_LINE_LENGTH: usize = 16_384;

/// Splits the output of a command into lines that can be printed above the
/// footer. Only styles are left of the sequences that control the terminal.
#[derive(Debug, Default)]
pub struct CommandLines {
    cleaner: Cleaner,
    /// Characters and styles since the last line end
    line: Vec<TextAction>,
    /// Styles at the start of the line
    first_style: String,
    /// Styles at the end of the line
    style: String,
}

impl CommandLines {
    /// Adds a piece of the output and returns the lines that it finishes.
    ///
    /// # Arguments
    ///
    /// * `piece` - The next piece, which can end anywhere
    pub fn push(&mut self, piece: &str) -> Vec<String> {
        let mut actions = Vec::new();
        self.cleaner.clean(piece, |action| actions.push(action));

        let mut lines = Vec::new();
        for action in actions {
            match action {
                TextAction::NewLine => lines.push(self.end_line()),
                TextAction::LineStart => self.clear_line(),
                TextAction::Back => {
                    let is_char = |action: &TextAction| matches!(action, TextAction::Char(_));
                    if let Some(position) = self.line.iter().rposition(is_char) {
                        self.line.remove(position);
                    }
                }
                TextAction::Style(style) => {
                    self.set_style(&style);
                    self.line.push(TextAction::Style(style));
                }
                TextAction::Char(_) => self.line.push(action),
            }
            if self.line.len() >= MAX_LINE_LENGTH {
                lines.push(self.end_line());
            }
        }
        lines
    }

    /// Returns the line that has no end yet, such as a progress bar, if it has
    /// any text.
    pub fn unfinished(&self) -> Option<String> {
        let has_text =
            |action: &TextAction| matches!(action, TextAction::Char(c) if !c.is_whitespace());
        self.line
            .iter()
            .any(has_text)
            .then(|| self.text().replace('\t', "    "))
    }

    /// Ends the output and returns the text after the last line end.
    pub fn finish(&mut self) -> Option<String> {
        let rest = self.unfinished().map(|_| self.text());
        *self = Self::default();
        rest
    }

    fn end_line(&mut self) -> String {
        let text = self.text();
        self.clear_line();
        text
    }

    fn clear_line(&mut self) {
        self.line.clear();
        self.first_style = self.style.clone();
    }

    fn set_style(&mut self, style: &str) {
        if matches!(style, "\x1b[m" | RESET_STYLE) || self.style.len() > MAX_STYLE_SIZE {
            self.style.clear();
        } else {
            self.style.push_str(style);
        }
    }

    fn text(&self) -> String {
        let mut text = self.first_style.clone();
        for action in &self.line {
            match action {
                TextAction::Char(c) => text.push(*c),
                TextAction::Style(style) => text.push_str(style),
                TextAction::NewLine | TextAction::LineStart | TextAction::Back => {}
            }
        }
        if !self.style.is_empty() {
            text.push_str(RESET_STYLE);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    /// Returns the finished lines of all pieces and the rest.
    fn read(pieces: &[&str]) -> (Vec<String>, Option<String>) {
        let mut lines = CommandLines::default();
        let finished = pieces.iter().flat_map(|piece| lines.push(piece)).collect();
        (finished, lines.finish())
    }

    fn output(lines: &[&str], rest: Option<&str>) -> (Vec<String>, Option<String>) {
        let lines = lines.iter().map(|line| line.to_string()).collect();
        (lines, rest.map(str::to_string))
    }

    #[test]
    fn test_lines_are_split_between_pieces() {
        let actual = read(&["one\n\ntw", "o\r", "\nthr", "ee"]);

        let expected = output(&["one", "", "two"], Some("three"));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_overwritten_text_is_dropped() {
        let actual = read(&["10%\r", "20%\r100%\nab\x08c", "\n  "]);

        let expected = output(&["100%", "ac"], None);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_colours_continue_over_lines_and_pieces() {
        let actual = read(&["\x1b[3", "1mred\nstill", " red\x1b[0m\nplain\n"]);

        let expected = output(
            &["\x1b[31mred\x1b[0m", "\x1b[31mstill red\x1b[0m", "plain"],
            None,
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_other_control_sequences_are_removed() {
        let actual = read(&["\x1b[2J\x1b[5Aone\x1b]0;title", "\x07\x1b[K\ntwo\x07\n"]);

        let expected = output(&["one", "two"], None);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_unfinished_line_is_the_last_state() {
        let mut fixture = CommandLines::default();
        let mut actual = vec![fixture.unfinished()];
        for piece in ["a\t10%", "\ra\t20%\r", "\n"] {
            fixture.push(piece);
            actual.push(fixture.unfinished());
        }

        let expected = [None, Some("a    10%"), Some("a    20%"), None]
            .map(|text| text.map(str::to_string))
            .to_vec();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_endless_line_is_split() {
        let (lines, rest) = read(&["a".repeat(MAX_LINE_LENGTH + 1).as_str()]);

        let actual = (lines.iter().map(String::len).collect(), rest);
        let expected = (vec![MAX_LINE_LENGTH], Some("a".to_string()));
        assert_eq!(actual, expected);
    }
}
