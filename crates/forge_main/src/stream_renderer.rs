use std::borrow::Cow;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use bstr::ByteSlice;
use colored::Colorize;
use forge_domain::ConsoleWriter;
use forge_markdown_stream::{StreamdownRenderer, is_remote_image};
use forge_spinner::{SpinnerManager, StatusPart};
use percent_encoding::percent_decode_str;

use crate::inline_image::Canvas;

pub(crate) const REASONING_INDENT: &str = "  ";

pub(crate) fn reasoning_header() -> String {
    format!("{} {}", "✻".dimmed(), "Thinking".bold())
}

/// Shared spinner wrapper that encapsulates locking for thread-safe spinner
/// operations.
///
/// Provides the same API as `SpinnerManager` but handles mutex locking
/// internally, releasing the lock immediately after each operation completes.
pub struct SharedSpinner<P: ConsoleWriter>(Arc<Mutex<SpinnerManager<P>>>);

impl<P: ConsoleWriter> Clone for SharedSpinner<P> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<P: ConsoleWriter + 'static> SharedSpinner<P> {
    /// Creates a new shared spinner from a SpinnerManager.
    pub fn new(spinner: SpinnerManager<P>) -> Self {
        Self(Arc::new(Mutex::new(spinner)))
    }

    /// Start the spinner with a message.
    pub fn start(&self, message: Option<&str>) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .start(message)
    }

    /// Stop the active spinner if any.
    pub fn stop(&self, message: Option<String>) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop(message)
    }

    /// Pause the active spinner if any.
    pub fn pause(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).pause()
    }

    /// Makes room for output to stdout, see `SpinnerManager`.
    pub fn pause_for_output(&self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pause_for_output()
    }

    /// Returns whether there is a spinner that is paused.
    pub fn is_paused(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_paused()
    }

    /// Resume the active spinner if any.
    pub fn resume(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).resume()
    }

    /// Sets the status row below the spinner; an empty list removes it.
    pub fn set_status(&self, parts: Vec<StatusPart>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_status(parts)
    }

    /// Sets the hint next to the animation; nothing removes it.
    pub fn set_hint(&self, hint: Option<String>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_hint(hint)
    }

    /// Sets the rows below the status row; an empty list removes them.
    pub fn set_rows(&self, rows: Vec<String>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_rows(rows)
    }

    /// Sets the rows above those of `set_rows`; an empty list removes them.
    pub fn set_first_rows(&self, rows: Vec<String>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_first_rows(rows)
    }

    /// Resets the stopwatch to zero and removes the hint, the status row and
    /// the rows below it.
    pub fn reset(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).reset()
    }

    /// Writes a line to stdout, suspending the spinner if active.
    pub fn write_ln(&self, message: impl ToString) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write_ln(message)
    }

    /// Writes a line to stderr, suspending the spinner if active.
    pub fn ewrite_ln(&self, message: impl ToString) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ewrite_ln(message)
    }
}

/// Content styling for output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Normal,
    Dimmed,
}

impl Style {
    /// Applies styling to content string.
    fn apply(self, content: String) -> String {
        match self {
            Self::Normal => content,
            Self::Dimmed => content.dimmed().to_string(),
        }
    }
}

pub(crate) fn term_width() -> usize {
    terminal_size::terminal_size()
        .map(|(w, _)| w.0 as usize)
        .unwrap_or(80)
}

/// How the images of an answer are shown.
#[derive(Clone)]
pub struct AnswerImages {
    /// Draws local images; without it they are only placeholders
    pub canvas: Option<Canvas>,
    /// Directory of relative paths
    pub directory: PathBuf,
    /// Largest size of a file
    pub max_bytes: u64,
}

impl AnswerImages {
    /// Returns the picture of a local image, or nothing if it cannot be shown
    fn draw(&self, url: &str) -> Option<String> {
        let canvas = self.canvas.filter(|_| !is_remote_image(url))?;
        // An address can have escaped characters, such as %20 for a space
        let path = Some(self.directory.join(url))
            .filter(|path| path.exists())
            .unwrap_or_else(|| {
                let url = percent_decode_str(url).decode_utf8_lossy();
                self.directory.join(url.as_ref())
            });
        canvas
            .draw_file(&path, self.max_bytes)
            .inspect_err(|error| tracing::debug!(%error, "Image of an answer is not shown"))
            .ok()
    }
}

/// Streaming markdown writer with automatic spinner management.
///
/// Coordinates between markdown rendering and spinner visibility:
/// - Stops spinner when content is being written
/// - Restarts spinner when idle
pub struct StreamingWriter<P: ConsoleWriter + 'static> {
    active: Option<ActiveRenderer<P>>,
    spinner: SharedSpinner<P>,
    printer: Arc<P>,
    images: Option<AnswerImages>,
    has_reasoning_header: bool,
}

impl<P: ConsoleWriter + 'static> StreamingWriter<P> {
    /// Creates a new stream writer.
    ///
    /// # Arguments
    ///
    /// * `spinner` - The shared spinner
    /// * `printer` - The output
    /// * `images` - How images are shown; without it only as placeholders
    pub fn new(spinner: SharedSpinner<P>, printer: Arc<P>, images: Option<AnswerImages>) -> Self {
        Self {
            active: None,
            spinner,
            printer,
            images,
            has_reasoning_header: false,
        }
    }

    /// Sets whether reasoning is shown below a header of its own.
    pub fn has_reasoning_header(mut self, has_header: bool) -> Self {
        self.has_reasoning_header = has_header;
        self
    }

    /// Writes markdown content with normal styling.
    pub fn write(&mut self, text: &str) -> Result<()> {
        self.write_styled(text, Style::Normal)
    }

    /// Writes markdown content with dimmed styling (for reasoning blocks).
    pub fn write_dimmed(&mut self, text: &str) -> Result<()> {
        self.write_styled(text, Style::Dimmed)
    }

    /// Finishes any active renderer.
    pub fn finish(&mut self) -> Result<()> {
        let result = self.finish_renderer();
        self.show_unfinished_line();
        result
    }

    fn finish_renderer(&mut self) -> Result<()> {
        if let Some(active) = self.active.take() {
            let urls = active.finish()?;
            self.show_images(&urls)?;
        }
        Ok(())
    }

    fn write_styled(&mut self, text: &str, style: Style) -> Result<()> {
        let result = self.write_lines(text, style);
        self.show_unfinished_line();
        result
    }

    /// Ends the output for which the spinner was paused, when the spinner does
    /// not do that because the last line is not finished.
    fn show_unfinished_line(&self) {
        if self.spinner.is_paused() {
            self.spinner.pause();
        }
    }

    fn write_lines(&mut self, text: &str, style: Style) -> Result<()> {
        self.ensure_renderer(style)?;
        // A picture directly follows the line that has it
        for line in text.split_inclusive('\n') {
            let Some(active) = &mut self.active else {
                break;
            };
            active.push(line)?;
            let urls = active.renderer.take_images();
            self.show_images(&urls)?;
        }
        Ok(())
    }

    fn show_images(&self, urls: &[String]) -> Result<()> {
        let Some(images) = &self.images else {
            return Ok(());
        };
        for picture in urls.iter().filter_map(|url| images.draw(url)) {
            self.spinner.write_ln(picture)?;
        }
        Ok(())
    }

    fn ensure_renderer(&mut self, new_style: Style) -> Result<()> {
        let needs_switch = self.active.as_ref().is_some_and(|a| a.style != new_style);

        if needs_switch {
            self.finish_renderer()?;
        }

        if self.active.is_none() {
            let reasoning = (self.has_reasoning_header && new_style == Style::Dimmed)
                .then(ReasoningBlock::default);
            let indent = reasoning.as_ref().map_or(0, |_| REASONING_INDENT.len());
            let writer = StreamDirectWriter {
                spinner: self.spinner.clone(),
                printer: self.printer.clone(),
                style: new_style,
                reasoning,
            };
            // Reasoning is dimmed, which would break the picture
            let has_images = self.images.is_some() && new_style == Style::Normal;
            let renderer = StreamdownRenderer::new(writer, term_width().saturating_sub(indent))
                .image_urls(has_images);
            self.active = Some(ActiveRenderer { renderer, style: new_style });
        }
        Ok(())
    }
}

/// Active renderer with its style.
struct ActiveRenderer<P: ConsoleWriter + 'static> {
    renderer: StreamdownRenderer<StreamDirectWriter<P>>,
    style: Style,
}

impl<P: ConsoleWriter + 'static> ActiveRenderer<P> {
    pub fn push(&mut self, text: &str) -> Result<()> {
        self.renderer.push(text)?;
        Ok(())
    }

    /// Returns the addresses of the images that are not shown yet
    pub fn finish(self) -> Result<Vec<String>> {
        Ok(self.renderer.finish()?)
    }
}

/// Turns rendered reasoning into a header with the text below it. An empty line
/// stands before and after the block.
#[derive(Default)]
struct ReasoningBlock {
    line: String,
    has_text: bool,
    has_gap: bool,
}

impl ReasoningBlock {
    /// Returns what the text adds to the output, only whole lines.
    fn push(&mut self, text: &str) -> String {
        let mut output = String::new();
        for part in text.split_inclusive('\n') {
            self.line.push_str(part);
            if part.ends_with('\n') {
                self.end_line(&mut output);
            }
        }
        output
    }

    fn end_line(&mut self, output: &mut String) {
        let line = std::mem::take(&mut self.line);
        let line = line.trim_end();
        if strip_ansi_escapes::strip_str(line).trim().is_empty() {
            self.has_gap = self.has_text;
        } else {
            if !std::mem::replace(&mut self.has_text, true) {
                output.push_str(&format!("\n{}\n", reasoning_header()));
            }
            if std::mem::take(&mut self.has_gap) {
                output.push('\n');
            }
            output.push_str(&format!("{REASONING_INDENT}{}\n", line.dimmed()));
        }
    }

    fn finish(&mut self) -> String {
        let mut output = String::new();
        self.end_line(&mut output);
        if self.has_text {
            output.push('\n');
        }
        output
    }
}

/// Writer for streamdown that outputs to printer and manages spinner.
struct StreamDirectWriter<P: ConsoleWriter + 'static> {
    spinner: SharedSpinner<P>,
    printer: Arc<P>,
    style: Style,
    reasoning: Option<ReasoningBlock>,
}

impl<P: ConsoleWriter + 'static> StreamDirectWriter<P> {
    /// Prints whole lines.
    fn print_block(&self, text: &str) -> io::Result<()> {
        if !text.is_empty() {
            self.pause_spinner();
            self.printer.write(text.as_bytes())?;
            self.printer.flush()?;
            self.resume_spinner();
        }
        Ok(())
    }

    fn pause_spinner(&self) {
        self.spinner.pause_for_output();
    }

    fn resume_spinner(&self) {
        self.spinner.resume();
    }
}

impl<P: ConsoleWriter + 'static> Drop for StreamDirectWriter<P> {
    fn drop(&mut self) {
        if let Some(mut reasoning) = self.reasoning.take() {
            let _ = self.print_block(&reasoning.finish());
        }
        let _ = self.printer.flush();
        let _ = self.printer.flush_err();
    }
}

impl<P: ConsoleWriter + 'static> io::Write for StreamDirectWriter<P> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(reasoning) = &mut self.reasoning {
            let output = reasoning.push(&buf.to_str_lossy());
            self.print_block(&output)?;
            return Ok(buf.len());
        }
        self.pause_spinner();

        let content = match buf.to_str() {
            Ok(content) => Cow::Borrowed(content),
            Err(_) => buf.to_str_lossy(),
        };
        let styled = self.style.apply(content.into_owned());
        self.printer.write(styled.as_bytes())?;
        self.printer.flush()?;

        // Track if we ended on a newline - only safe to show spinner at line
        // start
        if buf.last() == Some(&b'\n') {
            self.resume_spinner();
        }

        // Return `buf.len()`, not `styled.as_bytes().len()`. The `io::Write`
        // contract requires returning how many bytes were consumed from
        // the input buffer, not how many bytes were written to the
        // output. Styling adds ANSI escape codes which makes the output
        // larger than the input.
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.printer.flush()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[derive(Default)]
    struct RecordingPrinter(Mutex<Vec<u8>>);

    impl ConsoleWriter for RecordingPrinter {
        fn write(&self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn write_err(&self, buf: &[u8]) -> io::Result<usize> {
            self.write(buf)
        }

        fn flush(&self) -> io::Result<()> {
            Ok(())
        }

        fn flush_err(&self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Returns what a terminal with synchronized output gets from this output,
    /// without the animation before it
    fn synchronized(write: impl FnOnce(&mut StreamingWriter<RecordingPrinter>)) -> String {
        let printer = Arc::new(RecordingPrinter::default());
        let output = || printer.0.lock().unwrap().to_str_lossy().into_owned();
        let spinner = SharedSpinner::new(SpinnerManager::test_synchronized(printer.clone()));
        spinner.start(Some("Thinking")).unwrap();
        while !output().contains("Thinking") {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut writer = StreamingWriter::new(spinner, printer.clone(), None);

        write(&mut writer);

        let output = output();
        let text = output.find("Plain").unwrap();
        let frame = output[..text].rfind("\x1b[?2026h").unwrap();
        output[frame..].to_string()
    }

    #[test]
    fn test_line_of_several_writes_is_one_frame() {
        let output = synchronized(|writer| {
            writer.write("Plain **bold** and `code` end\n").unwrap();
        });

        let line = output.split_inclusive('\n').next().unwrap();
        let actual = (line.matches("\x1b[?2026").count(), line.contains("end"));
        let expected = (1, true);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_unfinished_line_does_not_keep_the_frame_open() {
        let actual = synchronized(|writer| {
            // The renderer waits for whole lines, so only an error leaves one
            // unfinished
            let mut output = StreamDirectWriter {
                spinner: writer.spinner.clone(),
                printer: writer.printer.clone(),
                style: Style::Normal,
                reasoning: None,
            };
            io::Write::write_all(&mut output, b"Plain").unwrap();
            writer.finish().unwrap();
        });

        let expected = "\x1b[?2026h\r\x1b[JPlain\x1b[?2026l";
        assert_eq!(actual, expected);
    }

    fn reason(has_header: bool, parts: &[&str]) -> String {
        let printer = Arc::new(RecordingPrinter::default());
        let spinner = SharedSpinner::new(SpinnerManager::new(printer.clone()));
        let mut writer =
            StreamingWriter::new(spinner, printer.clone(), None).has_reasoning_header(has_header);
        for part in parts {
            writer.write_dimmed(part).unwrap();
        }
        writer.write("Answer\n").unwrap();
        writer.finish().unwrap();
        let output = printer.0.lock().unwrap().to_vec();
        strip_ansi_escapes::strip_str(output.to_str().unwrap())
    }

    #[test]
    fn test_short_reasoning_has_a_header() {
        let actual = reason(true, &["The token is ", "read twice."]);

        let expected = "\n✻ Thinking\n  The token is read twice.\n\nAnswer\n";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_long_reasoning_is_shown_whole() {
        let fixture = ["- a\n- b\n- c\n- d\n- e\n"];

        let actual = reason(true, &fixture);

        let expected = "\n✻ Thinking\n  • a\n  • b\n  • c\n  • d\n  • e\n\nAnswer\n";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_reasoning_keeps_its_paragraphs() {
        let fixture = ["a\n\nb\n\nc\n\nd\n"];

        let actual = reason(true, &fixture);

        let expected = "\n✻ Thinking\n  a\n\n  b\n\n  c\n\n  d\n\nAnswer\n";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_reasoning_has_no_header_by_default() {
        let actual = reason(false, &["a\n\nb\n"]);

        let expected = "a\n\nb\nAnswer\n";
        assert_eq!(actual, expected);
    }
}
