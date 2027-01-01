//! Puts the output of a command behind `│` while it is printed.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use unicode_width::UnicodeWidthChar;

/// Longest escape sequence that is held back until it is complete.
const MAX_ESCAPE_BYTES: usize = 4096;

const TAB_WIDTH: usize = 8;

#[derive(Debug)]
struct Lines {
    prefix: String,
    /// `None` when the output does not go to a terminal
    width: Option<usize>,
    column: usize,
    needs_prefix: bool,
    /// Whether something of the current line is already on the screen
    is_started: bool,
    is_redrawn: bool,
    escape: String,
}

impl Lines {
    fn new(prefix: String, width: Option<usize>) -> Self {
        Self {
            prefix,
            width,
            column: 0,
            needs_prefix: true,
            is_started: false,
            is_redrawn: false,
            escape: String::new(),
        }
    }

    fn indent(&mut self, text: &str) -> String {
        let mut output = String::with_capacity(text.len());
        for char in text.chars() {
            if self.escape.is_empty() && char != '\u{1b}' {
                self.push(char, &mut output);
                continue;
            }
            self.escape.push(char);
            if is_complete(&self.escape) || self.escape.len() > MAX_ESCAPE_BYTES {
                self.push_escape(&mut output);
            }
        }
        output
    }

    fn finish(&mut self) -> String {
        let mut output = String::new();
        self.push_escape(&mut output);
        if self.is_started {
            self.push('\n', &mut output);
        }
        output
    }

    fn push_prefix(&mut self, output: &mut String) {
        if self.needs_prefix {
            output.push_str(&self.prefix);
            self.column = self.prefix.chars().filter_map(char::width).sum();
            self.needs_prefix = false;
            self.is_started = true;
        }
    }

    fn push(&mut self, char: char, output: &mut String) {
        match char {
            '\n' => {
                if !self.is_started {
                    self.push_prefix(output);
                }
                output.push(char);
                self.column = 0;
                self.needs_prefix = true;
                self.is_started = false;
                self.is_redrawn = false;
            }
            '\r' => {
                if !self.is_started {
                    self.push_prefix(output);
                }
                output.push(char);
                self.column = 0;
                self.needs_prefix = true;
                self.is_redrawn = true;
            }
            '\u{8}' => {
                output.push(char);
                self.column = self.column.saturating_sub(1);
            }
            _ => {
                self.push_prefix(output);
                let width = match char {
                    '\t' => TAB_WIDTH - self.column % TAB_WIDTH,
                    _ => char.width().unwrap_or_default(),
                };
                let end = self.column.saturating_add(width);
                // A bar that wraps would leave a row behind each time
                if self.is_redrawn && self.width.is_some_and(|width| end > width) {
                    self.column = usize::MAX;
                    return;
                }
                output.push(char);
                self.column = end;
            }
        }
    }

    /// Adds the escape sequence that was held back. A colour belongs to the
    /// text, so it comes after the prefix. Anything else, such as clearing the
    /// line, comes before it.
    fn push_escape(&mut self, output: &mut String) {
        if self.escape.ends_with('m') {
            self.push_prefix(output);
        }
        output.push_str(&std::mem::take(&mut self.escape));
    }
}

fn is_complete(escape: &str) -> bool {
    let mut chars = escape.chars().skip(1);
    let Some(kind) = chars.next() else {
        return false;
    };
    match kind {
        '[' => chars
            .last()
            .is_some_and(|char| !matches!(char, '\u{20}'..='\u{3f}')),
        ']' | 'P' | 'X' | '^' | '_' => escape.ends_with('\u{7}') || escape.ends_with("\u{1b}\\"),
        // Others can have more characters in this range before the last one
        _ => !matches!(escape.chars().next_back(), Some('\u{20}'..='\u{2f}')),
    }
}

/// Writes the output of a command with a prefix before each line.
pub struct IndentedOutput<W> {
    target: W,
    lines: Arc<Mutex<Lines>>,
}

impl<W: Write> IndentedOutput<W> {
    /// Creates the writers for stdout and stderr of a command. A width is
    /// `None` when the stream does not go to a terminal.
    pub fn pair(
        stdout: W,
        stderr: W,
        prefix: String,
        widths: (Option<usize>, Option<usize>),
    ) -> (Self, Self) {
        let lines = Arc::new(Mutex::new(Lines::new(prefix.clone(), widths.0)));
        // Both write to the same lines of the terminal
        let error_lines = if widths.0.is_some() && widths.1.is_some() {
            lines.clone()
        } else {
            Arc::new(Mutex::new(Lines::new(prefix, widths.1)))
        };
        (
            Self { target: stdout, lines },
            Self { target: stderr, lines: error_lines },
        )
    }

    /// Ends the last line if the command has not done it.
    ///
    /// # Errors
    ///
    /// Fails when the text cannot be written.
    pub fn finish(&mut self) -> io::Result<()> {
        let mut lines = self.lines.lock().unwrap_or_else(|error| error.into_inner());
        self.target.write_all(lines.finish().as_bytes())?;
        self.target.flush()
    }
}

impl<W: Write> Write for IndentedOutput<W> {
    /// Takes all of `buf`, which has to be valid UTF-8.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Kept until the text is written, so that both streams stay in order
        let mut lines = self.lines.lock().unwrap_or_else(|error| error.into_inner());
        let text = lines.indent(&bstr::ByteSlice::to_str_lossy(buf));
        self.target.write_all(text.as_bytes())?;
        self.target.flush()?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.target.flush()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn shown(pieces: &[&str], width: Option<usize>) -> String {
        let mut lines = Lines::new("  │ ".to_string(), width);
        let mut output: String = pieces.iter().map(|piece| lines.indent(piece)).collect();
        output.push_str(&lines.finish());
        output
    }

    #[test]
    fn test_each_line_gets_the_prefix_once() {
        let fixture = ["one\ntw", "o\n\nthree"];

        let actual = shown(&fixture, None);

        let expected = "  │ one\n  │ two\n  │ \n  │ three\n";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_no_output_shows_nothing() {
        let actual = shown(&[], Some(20));
        let expected = "";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_carriage_return_draws_the_prefix_again() {
        let fixture = ["10%\r", "20%\r100%\n", "done\r\n", "next\r", "\n"];

        let actual = shown(&fixture, Some(20));

        let expected = "  │ 10%\r  │ 20%\r  │ 100%\n  │ done\r\n  │ next\r\n";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_redrawn_line_is_cut_to_the_terminal() {
        let fixture = [
            "\r########",
            "####\r\u{1b}[32m日本語日本語\u{1b}[0m\nlong line stays",
        ];

        let actual = [Some(12), None].map(|width| shown(&fixture, width));

        let expected = [
            "  │ \r  │ ########\r  │ \u{1b}[32m日本語日\u{1b}[0m\n  │ long line stays\n",
            "  │ \r  │ ############\r  │ \u{1b}[32m日本語日本語\u{1b}[0m\n  │ long line stays\n",
        ]
        .map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_prefix_has_no_colour_and_survives_a_cleared_line() {
        let fixture = [
            "\u{1b}[3",
            "1mred\u{1b}[0m\r",
            "\u{1b}[2K\u{1b}]0;title\u{7}new\n",
        ];

        let actual = shown(&fixture, Some(20));

        let expected = "  │ \u{1b}[31mred\u{1b}[0m\r\u{1b}[2K\u{1b}]0;title\u{7}  │ new\n";
        assert_eq!(actual, expected);
    }

    fn both(widths: (Option<usize>, Option<usize>)) -> (String, String) {
        let (mut stdout, mut stderr) =
            IndentedOutput::pair(Vec::new(), Vec::new(), "│ ".to_string(), widths);
        stdout.write_all(b"question? ").unwrap();
        stderr.write_all(b"problem").unwrap();
        stdout.finish().unwrap();
        stderr.finish().unwrap();
        (
            String::from_utf8(stdout.target).unwrap(),
            String::from_utf8(stderr.target).unwrap(),
        )
    }

    #[test]
    fn test_streams_share_a_line_only_on_the_same_terminal() {
        let fixture = [(Some(80), Some(80)), (Some(80), None), (None, None)];

        let actual = fixture.map(both);

        let separate = ("│ question? \n".to_string(), "│ problem\n".to_string());
        let expected = [
            ("│ question? \n".to_string(), "problem".to_string()),
            separate.clone(),
            separate,
        ];
        assert_eq!(actual, expected);
    }
}
