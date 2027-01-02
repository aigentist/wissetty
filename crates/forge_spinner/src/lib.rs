use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use colored::Colorize;
use forge_domain::ConsoleWriter;
use forge_select::Screen;
use rand::RngExt;

const TICK_DURATION_MS: u64 = 60;
const TICKS: &[&str; 10] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MIN_TERMINAL_WIDTH: usize = 12;
const WRAP_GUARD_COLUMNS: usize = 8;
const STATUS_INDENT: &str = "  ";
const STATUS_SEPARATOR: &str = " · ";
const WRAP_OFF: &str = "\x1b[?7l";
const WRAP_ON: &str = "\x1b[?7h";
const RESET_STYLE: &str = "\x1b[0m";

/// How much a text of the status row stands out. Only states and warnings have
/// a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Descriptions and values that rarely change.
    Muted,
    /// Values that change and names of keys.
    Normal,
    /// The selected row.
    Strong,
    /// Something that works.
    Active,
    /// A value that needs attention soon.
    Warning,
    /// Something that has failed.
    Error,
}

impl Tone {
    fn paint(self, text: &str) -> String {
        match self {
            Self::Muted => text.dimmed(),
            Self::Normal => text.normal(),
            Self::Strong => text.bold(),
            Self::Active => text.green(),
            Self::Warning => text.yellow(),
            Self::Error => text.red(),
        }
        .to_string()
    }
}

/// One part of the status row below the spinner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPart {
    texts: Vec<(String, Tone)>,
    rank: u8,
    short: Option<Box<StatusPart>>,
}

impl StatusPart {
    /// Creates a muted part of the status row.
    ///
    /// # Arguments
    ///
    /// * `text` - The text to show, without control characters
    /// * `rank` - The importance; parts with the lowest rank are left out first
    ///   when the terminal is too narrow
    pub fn new(text: impl Into<String>, rank: u8) -> Self {
        Self::with_tone(text, Tone::Muted, rank)
    }

    /// Creates a part of the status row that starts with the given tone.
    ///
    /// # Arguments
    ///
    /// * `text` - The text to show, without control characters
    /// * `tone` - How much the text stands out
    /// * `rank` - The importance, as in `new`
    pub fn with_tone(text: impl Into<String>, tone: Tone, rank: u8) -> Self {
        Self { texts: vec![(text.into(), tone)], rank, short: None }
    }

    /// Appends a text to the part, without a separator.
    ///
    /// # Arguments
    ///
    /// * `text` - The text to show, without control characters
    /// * `tone` - How much the text stands out
    pub fn then(mut self, text: impl Into<String>, tone: Tone) -> Self {
        self.texts.push((text.into(), tone));
        self
    }

    /// Mutes the texts of the part that are neither a state nor a warning.
    pub fn quiet(mut self) -> Self {
        for (_, tone) in &mut self.texts {
            if matches!(tone, Tone::Normal | Tone::Strong) {
                *tone = Tone::Muted;
            }
        }
        self.short = self.short.map(|part| Box::new(part.quiet()));
        self
    }

    /// Sets a shorter part that replaces this one before it is left out.
    ///
    /// # Arguments
    ///
    /// * `part` - The shorter part
    pub fn short(mut self, part: StatusPart) -> Self {
        self.short = Some(Box::new(part));
        self
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

fn write_err(printer: &impl ConsoleWriter, text: &str) {
    let _ = printer.write_err(text.as_bytes());
    let _ = printer.flush_err();
}

/// Returns the columns and lines of the terminal.
fn terminal_size() -> (usize, usize) {
    terminal_size::terminal_size()
        .map(|(width, height)| (width.0 as usize, height.0 as usize))
        .unwrap_or((80, 24))
}

/// Returns whether the terminal is known to support synchronized output. It is
/// not asked, because waiting for the answer would delay every `:` prompt and
/// take keys that were typed ahead.
///
/// # Arguments
///
/// * `variable` - Returns the value of an environment variable
fn is_synchronized(variable: impl Fn(&str) -> Option<String>) -> bool {
    let value = |name: &str| variable(name).unwrap_or_default();
    // Inside tmux and screen the variables describe the terminal around them
    if !value("TMUX").is_empty() || !value("STY").is_empty() {
        return false;
    }

    let term = value("TERM");
    let program = value("TERM_PROGRAM");
    matches!(term.as_str(), "xterm-kitty" | "xterm-ghostty" | "foot")
        || term.starts_with("foot-")
        || matches!(program.as_str(), "ghostty" | "WezTerm")
        || (program == "iTerm.app" && is_synchronized_iterm(&value("TERM_PROGRAM_VERSION")))
        || (value("LC_TERMINAL") == "iTerm2"
            && is_synchronized_iterm(&value("LC_TERMINAL_VERSION")))
}

/// Returns whether this version of iTerm2 is 3.5 or later, also for a version
/// such as `3.5beta1`.
fn is_synchronized_iterm(version: &str) -> bool {
    let mut numbers = version
        .split(|character: char| !character.is_ascii_digit())
        .map_while(|number| number.parse::<u32>().ok());
    let version = (numbers.next(), numbers.next());
    version >= (Some(3), Some(5))
}

/// Returns whether another program reads stdout.
#[cfg(unix)]
fn is_stdout_pipe() -> bool {
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;

    std::io::stdout()
        .as_fd()
        .try_clone_to_owned()
        .and_then(|stdout| std::fs::File::from(stdout).metadata())
        .is_ok_and(|stdout| stdout.file_type().is_fifo() || stdout.file_type().is_socket())
}

/// Returns whether stdout is not a terminal, which includes files here.
#[cfg(not(unix))]
fn is_stdout_pipe() -> bool {
    !std::io::stdout().is_terminal()
}

fn visible_width(value: &str) -> usize {
    console::measure_text_width(value)
}

fn truncate_to_visible_width(value: &str, max_width: usize) -> String {
    let mut output = value.to_string();

    while visible_width(&output) > max_width {
        if output.pop().is_none() {
            break;
        }
    }

    output
}

fn max_line_width(terminal_width: usize) -> usize {
    terminal_width
        .saturating_sub(WRAP_GUARD_COLUMNS)
        .max(MIN_TERMINAL_WIDTH)
}

/// Returns the columns that a row below the spinner can use. Some stay free, so
/// that a terminal that becomes a little narrower does not wrap it.
///
/// # Arguments
///
/// * `terminal_width` - The columns of the terminal
pub fn max_row_width(terminal_width: usize) -> usize {
    max_line_width(terminal_width).min(terminal_width.saturating_sub(1))
}

/// Joins the parts that fit into the terminal, or returns `None` when there is
/// nothing to show.
fn status_text(parts: &[StatusPart], terminal_width: usize) -> Option<String> {
    let max_width = max_row_width(terminal_width).saturating_sub(visible_width(STATUS_INDENT));
    let text = join_parts(parts, max_width);
    (!text.is_empty()).then_some(text)
}

/// Joins and styles parts in the form of the status row. Parts with the lowest
/// rank are shortened or left out until the text fits, and the last one is cut.
///
/// # Arguments
///
/// * `parts` - The parts in display order
/// * `max_width` - The columns that the text can use
pub fn join_parts(parts: &[StatusPart], max_width: usize) -> String {
    fit_parts(parts, max_width)
        .iter()
        .map(|(text, tone)| tone.paint(text))
        .collect()
}

fn fit_parts(parts: &[StatusPart], max_width: usize) -> Vec<(String, Tone)> {
    let mut parts = parts.to_vec();

    loop {
        let separator = [(STATUS_SEPARATOR.to_string(), Tone::Muted)];
        let texts: Vec<_> = parts.iter().map(|part| part.texts.as_slice()).collect();
        let texts = texts.join(separator.as_slice());
        let width: usize = texts.iter().map(|(text, _)| visible_width(text)).sum();
        if parts.len() <= 1 || width <= max_width {
            return truncate_texts(texts, max_width);
        }
        let lowest = parts
            .iter()
            .enumerate()
            .min_by_key(|(_, part)| part.rank)
            .map(|(index, _)| index)
            .unwrap_or_default();
        let part = parts.remove(lowest);
        if let Some(short) = part.short {
            parts.insert(lowest, *short);
        }
    }
}

fn truncate_texts(texts: Vec<(String, Tone)>, max_width: usize) -> Vec<(String, Tone)> {
    let mut free = max_width;
    let mut output = Vec::new();
    for (text, tone) in texts {
        let cut = truncate_to_visible_width(&text, free);
        free -= visible_width(&cut);
        let is_cut = cut.len() < text.len();
        if !cut.is_empty() {
            output.push((cut, tone));
        }
        if is_cut {
            break;
        }
    }
    output
}

/// Builds the output of one tick. With a status the cursor returns to the
/// first row, so that the next tick and clearing start there.
fn frame(line: &str, status: Option<&str>) -> String {
    match status {
        Some(status) => {
            format!("{line}\r\n{STATUS_INDENT}{status}\x1b[1A\r")
        }
        None => line.to_string(),
    }
}

/// Builds the output of one tick with rows below the status row. The cursor
/// returns to the first row, so that the next tick and clearing, which erase
/// everything below it, need not know how many rows there were.
fn frame_with_rows(
    line: &str,
    status: Option<&str>,
    rows: &[String],
    (width, height): (usize, usize),
) -> String {
    // A row that does not fit would scroll the first one out of reach
    let above = 1 + usize::from(status.is_some());
    let count = rows.len().min(height.saturating_sub(above));
    if count == 0 {
        return frame(line, status);
    }

    let mut output = line.to_string();
    if let Some(status) = status {
        output.push_str(&format!("\r\n{STATUS_INDENT}{status}"));
    }
    // Some terminals draw a character wider than it is measured
    output.push_str(WRAP_OFF);
    for row in rows.iter().take(count) {
        let row = console::truncate_str(row, max_row_width(width), "");
        output.push_str(&format!("\r\n{row}"));
        if row.contains('\x1b') {
            output.push_str(RESET_STYLE);
        }
    }
    let up = count + above - 1;
    output.push_str(&format!("{WRAP_ON}\x1b[{up}A\r"));
    output
}

/// Builds the row with the animation. A hint is more important than the way to
/// interrupt, which is left out when both do not fit.
fn styled_loader_line(
    tick: &str,
    message: &str,
    hint: Option<&str>,
    elapsed: Duration,
    terminal_width: usize,
) -> String {
    let elapsed = format_elapsed_time(elapsed);
    let interrupt = "· Ctrl+C to interrupt".white().dimmed().to_string();
    let max_width = max_line_width(terminal_width);

    let tick = tick.green().to_string();
    let elapsed = elapsed.white().to_string();
    let suffix = match hint {
        Some(hint) => {
            let hint = format!("{} {}", "·".white().dimmed(), hint.white().bold());
            let both = format!("{hint} {interrupt}");
            let line = format!("{tick} {message} {elapsed} {both}");
            if visible_width(&line) <= max_width {
                both
            } else {
                hint
            }
        }
        None => interrupt,
    };
    let fixed = format!("{tick}  {elapsed} {suffix}");
    let message_width = max_width.saturating_sub(visible_width(&fixed)).max(1);
    let message = truncate_to_visible_width(message, message_width)
        .green()
        .bold()
        .to_string();
    let styled = format!("{tick} {message} {elapsed} {suffix}");

    truncate_to_visible_width(&styled, max_width)
}

struct ActiveSpinner<P: ConsoleWriter> {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    started_at: Instant,
    accumulated_elapsed: Duration,
    printer: Arc<P>,
    screen: &'static Screen,
    is_synchronized: bool,
}

impl<P: ConsoleWriter + 'static> ActiveSpinner<P> {
    fn start(
        printer: Arc<P>,
        (screen, is_synchronized): (&'static Screen, bool),
        accumulated_elapsed: Duration,
        message: String,
        hint: Arc<Mutex<Option<String>>>,
        status: Arc<Mutex<Vec<StatusPart>>>,
        rows: [Arc<Mutex<Vec<String>>>; 2],
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let stop_signal = Arc::clone(&stop);
        let paused_signal = Arc::clone(&paused);
        let thread_printer = Arc::clone(&printer);
        let started_at = Instant::now();

        let handle = thread::spawn(move || {
            loop {
                if stop_signal.load(Ordering::Acquire) {
                    break;
                }

                if paused_signal.load(Ordering::Acquire) {
                    thread::park_timeout(Duration::from_millis(TICK_DURATION_MS));
                    continue;
                }

                let elapsed = accumulated_elapsed + started_at.elapsed();
                let tick_index = ((elapsed.as_millis() / TICK_DURATION_MS as u128)
                    % TICKS.len() as u128) as usize;
                let tick = TICKS.get(tick_index).unwrap_or(&"⠋");
                let size = terminal_size();
                let hint = lock(&hint).clone();
                let line = styled_loader_line(tick, &message, hint.as_deref(), elapsed, size.0);

                let draw = || {
                    // Checked again, so that nothing is drawn after `pause` has
                    // cleared the rows
                    let is_active = !stop_signal.load(Ordering::Acquire)
                        && !paused_signal.load(Ordering::Acquire);
                    is_active.then(|| {
                        let status = status_text(&lock(&status), size.0);
                        let rows = rows.each_ref().map(|rows| lock(rows).clone()).concat();
                        frame_with_rows(&line, status.as_deref(), &rows, size)
                    })
                };
                screen.draw_spinner(is_synchronized, draw, |text| {
                    write_err(thread_printer.as_ref(), text)
                });

                thread::park_timeout(Duration::from_millis(TICK_DURATION_MS));
            }
        });

        Self {
            stop,
            paused,
            handle: Some(handle),
            started_at,
            accumulated_elapsed,
            printer,
            screen,
            is_synchronized,
        }
    }
}

impl<P: ConsoleWriter> ActiveSpinner<P> {
    fn elapsed(&self) -> Duration {
        self.accumulated_elapsed + self.started_at.elapsed()
    }

    fn pause(&self) {
        self.paused.store(true, Ordering::Release);
        self.clear_rows();
        self.wake();
    }

    /// Pauses for output; `resume` or `pause` must follow it.
    fn pause_for_output(&self) {
        self.paused.store(true, Ordering::Release);
        self.screen
            .clear_spinner_for_output(self.is_synchronized, |text| {
                write_err(self.printer.as_ref(), text)
            });
        self.wake();
    }

    fn resume(&self) {
        self.paused.store(false, Ordering::Release);
        self.wake();
    }

    fn wake(&self) {
        if let Some(handle) = &self.handle {
            handle.thread().unpark();
        }
    }

    fn clear_rows(&self) {
        self.screen
            .clear_spinner(|text| write_err(self.printer.as_ref(), text));
    }

    fn finish(&mut self) -> Duration {
        self.stop.store(true, Ordering::Release);
        self.wake();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let elapsed = self.elapsed();
        self.clear_rows();
        elapsed
    }
}

impl<P: ConsoleWriter> Drop for ActiveSpinner<P> {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Formats elapsed time into a compact string representation.
///
/// # Arguments
///
/// * `duration` - The elapsed time duration
///
/// # Returns
///
/// A formatted string:
/// - Less than 1 minute: "01s", "02s", etc.
/// - Less than 1 hour: "1:01m", "1:59m", etc.
/// - 1 hour or more: "1:01h", "2:30h", etc.
pub fn format_elapsed_time(duration: Duration) -> String {
    let total_seconds = duration.as_secs();
    if total_seconds < 60 {
        format!("{:02}s", total_seconds)
    } else if total_seconds < 3600 {
        let minutes = total_seconds / 60;
        let seconds = total_seconds % 60;
        format!("{}:{:02}m", minutes, seconds)
    } else {
        let hours = total_seconds / 3600;
        let minutes = (total_seconds % 3600) / 60;
        format!("{}:{:02}h", hours, minutes)
    }
}

/// Manages spinner functionality for the UI.
///
/// Renders the loader through a resize-safe manual terminal writer that clears
/// and redraws a truncated line on each tick, and below it the status row if
/// there is one, followed by any other rows. Accumulated time is
/// preserved across start/stop cycles so paused output can resume without
/// resetting the elapsed timer.
pub struct SpinnerManager<P: ConsoleWriter> {
    spinner: Option<ActiveSpinner<P>>,
    accumulated_elapsed: Duration,
    word_index: Option<usize>,
    message: Option<String>,
    /// Hint next to the animation, read by the render thread on every tick.
    hint: Arc<Mutex<Option<String>>>,
    /// Parts of the status row, read by the render thread on every tick.
    status: Arc<Mutex<Vec<StatusPart>>>,
    /// Rows below the status row and above `rows`, read on every tick too.
    first_rows: Arc<Mutex<Vec<String>>>,
    /// Rows below them, read by the render thread on every tick.
    rows: Arc<Mutex<Vec<String>>>,
    printer: Arc<P>,
    screen: &'static Screen,
    /// Whether the spinner can be shown, at first if stderr is a terminal. When
    /// false, the spinner thread is never started and no ANSI escape codes are
    /// emitted, keeping piped output clean.
    is_enabled: bool,
    is_stdout_pipe: bool,
    /// Whether the terminal can show output and the spinner in one frame.
    is_synchronized: bool,
}

impl<P: ConsoleWriter + 'static> SpinnerManager<P> {
    /// Creates a new SpinnerManager with the given output printer.
    /// Automatically detects whether stderr is a terminal and stdout a pipe,
    /// and whether the terminal supports synchronized output.
    pub fn new(printer: Arc<P>) -> Self {
        Self {
            spinner: None,
            accumulated_elapsed: Duration::ZERO,
            word_index: None,
            message: None,
            hint: Default::default(),
            status: Default::default(),
            first_rows: Default::default(),
            rows: Default::default(),
            printer,
            screen: Screen::shared(),
            is_enabled: std::io::stderr().is_terminal(),
            is_stdout_pipe: is_stdout_pipe(),
            is_synchronized: is_synchronized(|name| std::env::var(name).ok()),
        }
    }

    /// Start the spinner with a message.
    /// No-ops when stderr is not a terminal, or after output to a pipe.
    pub fn start(&mut self, message: Option<&str>) -> Result<()> {
        self.stop(None)?;

        if !self.is_enabled {
            return Ok(());
        }

        let words = [
            "Thinking",
            "Processing",
            "Analyzing",
            "Forging",
            "Researching",
            "Synthesizing",
            "Reasoning",
            "Contemplating",
        ];

        // Use a random word from the list, caching the index for consistency
        let word = match message {
            Some(msg) => msg.to_string(),
            None => {
                let idx = *self
                    .word_index
                    .get_or_insert_with(|| rand::rng().random_range(0..words.len()));
                words.get(idx).unwrap_or(&"Loading").to_string()
            }
        };

        self.message = Some(word.clone());

        let spinner = ActiveSpinner::start(
            self.printer.clone(),
            (self.screen, self.is_synchronized),
            self.accumulated_elapsed,
            word,
            self.hint.clone(),
            self.status.clone(),
            [self.first_rows.clone(), self.rows.clone()],
        );
        self.spinner = Some(spinner);

        Ok(())
    }

    /// Pauses the active spinner without stopping its render thread.
    pub fn pause(&mut self) {
        if let Some(spinner) = &self.spinner {
            spinner.pause();
        }
    }

    /// Makes room for output to stdout; call it before each write. Pauses the
    /// active spinner, or removes it for good if stdout is a pipe. Call
    /// `resume` after the last write, or `pause` if the spinner must stay away,
    /// because some terminals show the output only then.
    pub fn pause_for_output(&mut self) {
        if !self.is_stdout_pipe {
            if let Some(spinner) = &self.spinner {
                spinner.pause_for_output();
            }
            return;
        }
        // The reader of the pipe can print to the same terminal at any later
        // time, and a spinner would draw into its text or erase it
        self.is_enabled = false;
        if let Some(mut spinner) = self.spinner.take() {
            self.accumulated_elapsed = spinner.finish();
        }
    }

    /// Returns whether there is a spinner that is paused.
    pub fn is_paused(&self) -> bool {
        self.spinner
            .as_ref()
            .is_some_and(|spinner| spinner.paused.load(Ordering::Acquire))
    }

    /// Resumes a previously paused spinner.
    pub fn resume(&mut self) {
        if let Some(spinner) = &self.spinner {
            spinner.resume();
        }
    }

    /// Stop the active spinner if any
    pub fn stop(&mut self, message: Option<String>) -> Result<()> {
        if let Some(mut spinner) = self.spinner.take() {
            // Capture elapsed time before finishing
            self.accumulated_elapsed = spinner.finish();
            if let Some(msg) = message {
                self.println(&msg);
            }
        } else if let Some(message) = message {
            self.println(&message);
        }

        self.message = None;

        Ok(())
    }

    /// Updates the spinner's displayed message.
    pub fn set_message(&mut self, message: &str) -> Result<()> {
        self.message = Some(message.to_owned());
        if self.spinner.is_some() {
            self.stop(None)?;
            self.start(Some(message))?;
        }
        Ok(())
    }

    /// Sets the status row below the spinner. It appears with the next tick and
    /// stays when the spinner is stopped and started again.
    ///
    /// # Arguments
    ///
    /// * `parts` - The parts in display order; an empty list removes the row
    pub fn set_status(&mut self, parts: Vec<StatusPart>) {
        *lock(&self.status) = parts;
    }

    /// Sets the rows below the status row. They appear with the next tick and
    /// stay when the spinner is stopped and started again. Rows that are wider
    /// than the terminal are cut, and rows that do not fit into its height are
    /// left out.
    ///
    /// # Arguments
    ///
    /// * `rows` - One line of text each, without control characters except
    ///   styles; an empty list removes the rows
    pub fn set_rows(&mut self, rows: Vec<String>) {
        *lock(&self.rows) = rows;
    }

    /// Sets rows between the status row and those of `set_rows`, for which the
    /// same applies. When the height is too small they are kept first.
    ///
    /// # Arguments
    ///
    /// * `rows` - One line of text each, without control characters except
    ///   styles; an empty list removes the rows
    pub fn set_first_rows(&mut self, rows: Vec<String>) {
        *lock(&self.first_rows) = rows;
    }

    /// Sets a hint that is shown in bold next to the animation. It appears with
    /// the next tick and stays when the spinner is stopped and started again.
    ///
    /// # Arguments
    ///
    /// * `hint` - The text without control characters, or nothing to remove it
    pub fn set_hint(&mut self, hint: Option<String>) {
        *lock(&self.hint) = hint;
    }

    /// Resets the elapsed time to zero and removes the hint, the status row and
    /// the rows below it.
    /// Call this when starting a completely new task/conversation.
    pub fn reset(&mut self) {
        self.accumulated_elapsed = Duration::ZERO;
        self.word_index = None;
        self.message = None;
        self.set_hint(None);
        self.set_status(Vec::new());
        self.set_first_rows(Vec::new());
        self.set_rows(Vec::new());
    }

    /// Writes a line to stdout, suspending the spinner if active.
    pub fn write_ln(&mut self, message: impl ToString) -> Result<()> {
        self.println(&message.to_string());
        self.resume();
        Ok(())
    }

    /// Writes a line to stderr, suspending the spinner if active.
    pub fn ewrite_ln(&mut self, message: impl ToString) -> Result<()> {
        let msg = message.to_string();
        if let Some(spinner) = &self.spinner {
            spinner.pause_for_output();
        }
        self.eprintln(&msg);
        self.resume();
        Ok(())
    }

    /// Prints a line to stdout through the printer.
    fn println(&mut self, msg: &str) {
        self.pause_for_output();
        let line = format!("{msg}\n");
        let _ = self.printer.write(line.as_bytes());
        let _ = self.printer.flush();
    }

    /// Prints a line to stderr through the printer.
    fn eprintln(&self, msg: &str) {
        let line = format!("{msg}\n");
        let _ = self.printer.write_err(line.as_bytes());
        let _ = self.printer.flush_err();
    }

    /// Creates a spinner for tests, also of other crates, that acts as in a
    /// terminal with synchronized output. It uses its own screen, so that tests
    /// do not affect each other.
    #[doc(hidden)]
    pub fn test_synchronized(printer: Arc<P>) -> Self {
        let mut spinner = Self::new(printer);
        spinner.screen = Box::leak(Box::default());
        spinner.is_enabled = true;
        spinner.is_stdout_pipe = false;
        spinner.is_synchronized = true;
        spinner
    }

    /// Uses its own screen, so that tests do not affect each other.
    #[cfg(test)]
    fn test(printer: Arc<P>) -> Self {
        let mut spinner = Self::new(printer);
        spinner.screen = Box::leak(Box::default());
        spinner.is_synchronized = false;
        spinner
    }

    /// Force terminal detection for testing purposes.
    #[cfg(test)]
    fn set_terminal_for_testing(&mut self, is_terminal: bool) {
        self.is_enabled = is_terminal;
        self.is_stdout_pipe = false;
    }
}

impl<P: ConsoleWriter> Drop for SpinnerManager<P> {
    fn drop(&mut self) {
        // Stop spinner before flushing to ensure finish_and_clear() is called.
        if let Some(mut spinner) = self.spinner.take() {
            self.accumulated_elapsed = spinner.finish();
        }
        // Flush both stdout and stderr to ensure all output is visible
        // This prevents race conditions with shell prompt resets
        let _ = self.printer.flush();
        let _ = self.printer.flush_err();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use forge_domain::ConsoleWriter;
    use pretty_assertions::assert_eq;

    use super::{
        SpinnerManager, StatusPart, Tone, fit_parts, format_elapsed_time, frame, frame_with_rows,
        is_synchronized, status_text, styled_loader_line,
    };

    /// A simple printer that writes directly to stdout/stderr.
    /// Used for testing when synchronized output is not needed.
    #[derive(Clone, Copy)]
    struct DirectPrinter;

    impl ConsoleWriter for DirectPrinter {
        fn write(&self, buf: &[u8]) -> std::io::Result<usize> {
            std::io::stdout().write(buf)
        }

        fn write_err(&self, buf: &[u8]) -> std::io::Result<usize> {
            std::io::stderr().write(buf)
        }

        fn flush(&self) -> std::io::Result<()> {
            std::io::stdout().flush()
        }

        fn flush_err(&self) -> std::io::Result<()> {
            std::io::stderr().flush()
        }
    }

    /// A printer that keeps everything written to stdout and stderr.
    #[derive(Default)]
    struct RecordingPrinter {
        stdout: Mutex<Vec<u8>>,
        stderr: Mutex<Vec<u8>>,
    }

    impl RecordingPrinter {
        fn output(&self) -> (String, String) {
            let text = |buf: &Mutex<Vec<u8>>| String::from_utf8(buf.lock().unwrap().clone());
            (text(&self.stdout).unwrap(), text(&self.stderr).unwrap())
        }
    }

    impl ConsoleWriter for RecordingPrinter {
        fn write(&self, buf: &[u8]) -> std::io::Result<usize> {
            self.stdout.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn write_err(&self, buf: &[u8]) -> std::io::Result<usize> {
            self.stderr.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }

        fn flush_err(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn fixture_spinner() -> SpinnerManager<DirectPrinter> {
        SpinnerManager::test(Arc::new(DirectPrinter))
    }

    #[test]
    fn test_spinner_reset_clears_accumulated_time() {
        let mut fixture_spinner = fixture_spinner();

        // Simulate some accumulated time
        fixture_spinner.accumulated_elapsed = std::time::Duration::from_secs(100);

        // Reset should clear accumulated time
        fixture_spinner.reset();

        let actual = fixture_spinner.accumulated_elapsed;
        let expected = std::time::Duration::ZERO;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_spinner_reset_clears_word_index() {
        let mut fixture_spinner = fixture_spinner();

        // Set a word index
        fixture_spinner.word_index = Some(3);

        // Reset should clear it
        fixture_spinner.reset();

        let actual = fixture_spinner.word_index;
        let expected = None;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_spinner_reset_clears_message() {
        let mut fixture_spinner = fixture_spinner();

        // Set a message
        fixture_spinner.message = Some("Test".to_string());

        // Reset should clear it
        fixture_spinner.reset();

        let actual = fixture_spinner.message.clone();
        let expected = None;
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_word_index_caching_behavior() {
        let mut fixture_spinner = fixture_spinner();
        fixture_spinner.set_terminal_for_testing(true);

        // Start spinner without message multiple times
        fixture_spinner.start(None).unwrap();
        let first_index = fixture_spinner.word_index;
        fixture_spinner.stop(None).unwrap();

        fixture_spinner.start(None).unwrap();
        let second_index = fixture_spinner.word_index;
        fixture_spinner.stop(None).unwrap();

        // Word index should be identical because it's cached
        assert!(first_index.is_some());
        assert_eq!(first_index, second_index);
    }

    #[test]
    fn test_spinner_writes_only_messages_when_not_a_terminal() {
        let fixture_printer = Arc::new(RecordingPrinter::default());
        let mut fixture_spinner = SpinnerManager::test(fixture_printer.clone());
        fixture_spinner.set_terminal_for_testing(false);

        fixture_spinner.set_status(fixture_status());
        fixture_spinner.start(Some("Thinking")).unwrap();
        fixture_spinner.set_message("Compacting").unwrap();
        fixture_spinner.write_ln("answer").unwrap();
        fixture_spinner.ewrite_ln("warning").unwrap();
        fixture_spinner.stop(Some("done".to_string())).unwrap();
        drop(fixture_spinner);

        let actual = fixture_printer.output();
        let expected = ("answer\ndone\n".to_string(), "warning\n".to_string());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_spinner_stays_away_after_output_to_a_pipe() {
        let fixture_printer = Arc::new(RecordingPrinter::default());
        let mut fixture_spinner = SpinnerManager::test(fixture_printer.clone());
        fixture_spinner.set_terminal_for_testing(true);
        fixture_spinner.is_stdout_pipe = true;
        let wait = || std::thread::sleep(Duration::from_millis(200));

        fixture_spinner.start(Some("Thinking")).unwrap();
        wait();
        let was_shown = fixture_printer.output().1.contains("Thinking");
        fixture_spinner.write_ln("answer").unwrap();
        let before = fixture_printer.output().1;
        wait();
        fixture_spinner.start(Some("Processing")).unwrap();
        wait();
        fixture_spinner.stop(None).unwrap();
        drop(fixture_spinner);

        let actual = (was_shown, fixture_printer.output());
        let expected = (true, ("answer\n".to_string(), before));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_spinner_pause_resume_keeps_same_active_spinner() {
        let mut fixture_spinner = fixture_spinner();
        fixture_spinner.set_terminal_for_testing(true);
        fixture_spinner.start(Some("Thinking")).unwrap();

        fixture_spinner.pause();
        let was_paused = fixture_spinner
            .spinner
            .as_ref()
            .map(|spinner| spinner.paused.load(Ordering::Acquire));
        fixture_spinner.resume();
        let was_resumed = fixture_spinner
            .spinner
            .as_ref()
            .map(|spinner| !spinner.paused.load(Ordering::Acquire));
        let actual = (was_paused, was_resumed);
        fixture_spinner.stop(None).unwrap();

        let expected = (Some(true), Some(true));
        assert_eq!(actual, expected);
    }

    fn fixture_status() -> Vec<StatusPart> {
        vec![
            StatusPart::new("agent", 2),
            StatusPart::new("directory", 1),
            StatusPart::new("context", 3),
        ]
    }

    #[test]
    fn test_status_text_drops_lowest_rank_first() {
        let fixture = fixture_status();

        let actual = [80, 30, 20, 13, 2].map(|width| status_text(&fixture, width));

        let expected = [
            Some("agent · directory · context".to_string()),
            Some("agent · context".to_string()),
            Some("context".to_string()),
            Some("context".to_string()),
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_status_text_shortens_a_part_before_leaving_it_out() {
        let fixture = vec![
            StatusPart::new("directory", 1),
            StatusPart::new("speed (average)", 2).short(StatusPart::new("speed", 2)),
            StatusPart::new("context", 3),
        ];

        let actual = [80, 40, 30, 20].map(|width| status_text(&fixture, width));

        let expected = [
            Some("directory · speed (average) · context".to_string()),
            Some("speed (average) · context".to_string()),
            Some("speed · context".to_string()),
            Some("context".to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_status_text_truncates_last_part() {
        let fixture = vec![StatusPart::new("a long directory", 1)];

        let actual = status_text(&fixture, 20);

        let expected = Some("a long dir".to_string());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parts_keep_their_tones_when_they_are_cut() {
        let fixture = [
            StatusPart::new("directory", 1),
            StatusPart::new("ctx ", 2)
                .then("12.3k", Tone::Normal)
                .then("/200.0k", Tone::Muted),
        ];

        let actual = [80, 16, 7].map(|width| fit_parts(&fixture, width));

        let text = |text: &str, tone| (text.to_string(), tone);
        let expected = [
            vec![
                text("directory", Tone::Muted),
                text(" · ", Tone::Muted),
                text("ctx ", Tone::Muted),
                text("12.3k", Tone::Normal),
                text("/200.0k", Tone::Muted),
            ],
            vec![
                text("ctx ", Tone::Muted),
                text("12.3k", Tone::Normal),
                text("/200.0k", Tone::Muted),
            ],
            vec![text("ctx ", Tone::Muted), text("12.", Tone::Normal)],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_loader_line_prefers_the_hint_in_a_narrow_terminal() {
        colored::control::set_override(false);
        let line = |hint, width| styled_loader_line("*", "Thinking", hint, Duration::ZERO, width);

        let actual = [
            line(None, 80),
            line(Some("Type to write a message"), 80),
            line(Some("Type to write a message"), 60),
        ];

        let expected = [
            "* Thinking 00s · Ctrl+C to interrupt",
            "* Thinking 00s · Type to write a message · Ctrl+C to interrupt",
            "* Thinking 00s · Type to write a message",
        ]
        .map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_frame_returns_to_first_row_only_with_status() {
        colored::control::set_override(false);

        let actual = (frame("line", Some("status")), frame("line", None));

        let expected = ("line\r\n  status\x1b[1A\r".to_string(), "line".to_string());
        assert_eq!(actual, expected);
    }

    fn fixture_rows() -> Vec<String> {
        ["one", "two", "three"].map(String::from).to_vec()
    }

    #[test]
    fn test_frame_returns_to_first_row_with_any_number_of_rows() {
        colored::control::set_override(false);
        let fixture = fixture_rows();
        let draw = |status, count: usize| {
            frame_with_rows("line", status, &fixture[..count], (80, 24)).replace('\x1b', "^")
        };

        let actual = [
            draw(Some("status"), 3),
            draw(Some("status"), 1),
            draw(None, 2),
        ];

        let expected = [
            "line\r\n  status^[?7l\r\none\r\ntwo\r\nthree^[?7h^[4A\r",
            "line\r\n  status^[?7l\r\none^[?7h^[2A\r",
            "line^[?7l\r\none\r\ntwo^[?7h^[2A\r",
        ]
        .map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_frame_without_rows_is_the_frame_of_the_status() {
        let actual =
            [Some("status"), None].map(|status| frame_with_rows("line", status, &[], (80, 24)));

        let expected = [Some("status"), None].map(|status| frame("line", status));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_frame_leaves_out_rows_that_do_not_fit_into_the_height() {
        let fixture = fixture_rows();

        let actual = [5, 4, 3, 2, 1, 0]
            .map(|height| frame_with_rows("line", Some("status"), &fixture, (80, height)))
            .map(|frame| frame.matches("\r\n").count());

        let expected = [4, 3, 2, 1, 1, 1];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_frame_cuts_wide_rows_and_ends_their_style() {
        let fixture = [
            "\x1b[2m漢字漢字漢字漢字漢字\x1b[0m".to_string(),
            "x".repeat(200),
        ];

        let actual = frame_with_rows("line", None, &fixture, (20, 24)).replace('\x1b', "^");

        let expected =
            "line^[?7l\r\n^[2m漢字漢字漢字^[0m^[0m\r\nxxxxxxxxxxxx^[?7h^[2A\r".to_string();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_spinner_draws_changed_rows_and_removes_them() {
        let fixture_printer = Arc::new(RecordingPrinter::default());
        let mut fixture_spinner = SpinnerManager::test(fixture_printer.clone());
        fixture_spinner.set_terminal_for_testing(true);
        fixture_spinner.set_rows(fixture_rows());

        fixture_spinner.start(Some("Thinking")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        fixture_spinner.set_rows(vec!["two".to_string()]);
        std::thread::sleep(Duration::from_millis(200));
        fixture_spinner.set_rows(Vec::new());
        std::thread::sleep(Duration::from_millis(200));
        fixture_spinner.stop(None).unwrap();

        let output = fixture_printer.output().1;
        // One count of line breaks for each frame, without repeated ones
        let mut actual: Vec<_> = output
            .split("\r\x1b[J")
            .filter(|frame| !frame.is_empty())
            .map(|frame| frame.matches("\r\n").count())
            .collect();
        actual.dedup();
        let expected = vec![3, 1, 0];
        assert_eq!(actual, expected);
        assert!(output.ends_with("\r\x1b[J"));
    }

    #[test]
    fn test_spinner_draws_the_first_rows_above_the_others() {
        let fixture_printer = Arc::new(RecordingPrinter::default());
        let mut fixture_spinner = SpinnerManager::test(fixture_printer.clone());
        fixture_spinner.set_terminal_for_testing(true);
        fixture_spinner.set_rows(vec!["agent".to_string()]);
        fixture_spinner.set_first_rows(vec!["message".to_string()]);

        fixture_spinner.start(Some("Thinking")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        fixture_spinner.reset();
        fixture_spinner.stop(None).unwrap();

        let output = fixture_printer.output().1;
        assert!(output.contains("message\r\nagent"), "{output}");
    }

    #[test]
    fn test_spinner_writes_no_rows_while_paused_or_after_reset() {
        let fixture_printer = Arc::new(RecordingPrinter::default());
        let mut fixture_spinner = SpinnerManager::test(fixture_printer.clone());
        fixture_spinner.set_terminal_for_testing(true);
        fixture_spinner.start(Some("Thinking")).unwrap();
        fixture_spinner.pause();
        let before = fixture_printer.output().1;

        fixture_spinner.set_rows(fixture_rows());
        std::thread::sleep(Duration::from_millis(200));
        let paused = fixture_printer.output().1;
        fixture_spinner.reset();
        fixture_spinner.resume();
        std::thread::sleep(Duration::from_millis(200));
        fixture_spinner.stop(None).unwrap();

        assert_eq!(paused, before);
        assert!(!fixture_printer.output().1.contains("two"));
    }

    /// Waits until the thread of the spinner has drawn, for at most 5 seconds.
    fn wait_for_frame(printer: &RecordingPrinter) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while printer.output().1.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Starts a spinner in a terminal with synchronized output and waits until
    /// it is drawn.
    fn fixture_synchronized(printer: &Arc<RecordingPrinter>) -> SpinnerManager<RecordingPrinter> {
        let mut spinner = SpinnerManager::test_synchronized(printer.clone());
        spinner.start(Some("Thinking")).unwrap();
        wait_for_frame(printer);
        spinner
    }

    #[test]
    fn test_line_and_the_next_tick_are_one_frame() {
        let fixture_printer = Arc::new(RecordingPrinter::default());
        let mut fixture_spinner = fixture_synchronized(&fixture_printer);

        fixture_spinner.ewrite_ln("warning").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        fixture_spinner.stop(None).unwrap();

        let output = fixture_printer.output().1;
        let frame = output
            .split("\x1b[?2026h")
            .find(|frame| frame.contains("warning"))
            .unwrap();
        assert!(frame.starts_with("\r\x1b[Jwarning\n\r\x1b[J"), "{output:?}");
        assert!(frame.contains("Thinking"), "{output:?}");
        assert!(frame.ends_with("\x1b[?2026l"), "{output:?}");
        assert!(output.ends_with("\x1b[?2026l\r\x1b[J"), "{output:?}");
    }

    #[test]
    fn test_pause_and_stop_after_output_end_the_frame() {
        let fixture: [fn(&mut SpinnerManager<RecordingPrinter>); 2] = [
            |spinner| spinner.pause(),
            |spinner| spinner.stop(None).unwrap(),
        ];

        let actual = fixture.map(|end| {
            let printer = Arc::new(RecordingPrinter::default());
            let mut spinner = fixture_synchronized(&printer);
            spinner.pause_for_output();
            end(&mut spinner);
            let output = printer.output().1;
            output.ends_with("\x1b[?2026h\r\x1b[J\x1b[?2026l")
        });

        let expected = [true, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_only_known_terminals_are_synchronized() {
        let fixture = [
            "TERM=xterm-kitty",
            "TERM=xterm-kitty TMUX=",
            "TERM=xterm-ghostty",
            "TERM=foot",
            "TERM=foot-extra",
            "TERM=xterm-256color TERM_PROGRAM=ghostty",
            "TERM=xterm-256color TERM_PROGRAM=WezTerm",
            "TERM_PROGRAM=iTerm.app TERM_PROGRAM_VERSION=3.5.0",
            "LC_TERMINAL=iTerm2 LC_TERMINAL_VERSION=3.10beta2",
            "LC_TERMINAL=iTerm2 LC_TERMINAL_VERSION=4.0",
            "TERM_PROGRAM=iTerm.app TERM_PROGRAM_VERSION=3.4.23",
            "LC_TERMINAL=iTerm2",
            "TERM=xterm-kitty TMUX=/tmp/tmux-1000/default,1,0",
            "TERM_PROGRAM=WezTerm STY=1.pts-0.host",
            "TERM=xterm-256color",
            "TERM=footage",
            "",
        ];

        let actual: Vec<_> = fixture
            .into_iter()
            .filter(|variables| {
                is_synchronized(|name| {
                    variables
                        .split(' ')
                        .filter_map(|variable| variable.split_once('='))
                        .find(|(key, _)| *key == name)
                        .map(|(_, value)| value.to_string())
                })
            })
            .collect();

        let expected = fixture[..10].to_vec();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_spinner_draws_status_and_clears_it_on_pause() {
        let fixture_printer = Arc::new(RecordingPrinter::default());
        let mut fixture_spinner = SpinnerManager::test(fixture_printer.clone());
        fixture_spinner.set_terminal_for_testing(true);
        fixture_spinner.set_status(fixture_status());

        fixture_spinner.start(Some("Thinking")).unwrap();
        wait_for_frame(&fixture_printer);
        fixture_spinner.pause();
        let paused = fixture_printer.output().1;
        std::thread::sleep(Duration::from_millis(200));
        let later = fixture_printer.output().1;

        assert!(paused.contains("agent · directory · context"));
        assert!(paused.ends_with("\r\x1b[J"));
        assert_eq!(later, paused);
    }

    #[test]
    fn test_spinner_writes_nothing_while_a_question_is_open() {
        let fixture_printer = Arc::new(RecordingPrinter::default());
        let mut fixture_spinner = SpinnerManager::test(fixture_printer.clone());
        fixture_spinner.set_terminal_for_testing(true);
        let question = fixture_spinner.screen.open_question();

        fixture_spinner.start(Some("Thinking")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        fixture_spinner.pause();
        fixture_spinner.resume();
        fixture_spinner.set_message("Compacting").unwrap();
        fixture_spinner.stop(None).unwrap();
        fixture_spinner.start(Some("Thinking")).unwrap();
        let during = fixture_printer.output();
        drop(question);
        wait_for_frame(&fixture_printer);
        drop(fixture_spinner);
        let after = fixture_printer.output().1;

        let expected = (String::new(), String::new());
        assert_eq!(during, expected);
        assert!(after.len() > "\r\x1b[J".len());
        assert!(after.ends_with("\r\x1b[J"));
    }

    #[test]
    fn test_spinner_reset_removes_status() {
        let mut fixture_spinner = fixture_spinner();
        fixture_spinner.set_status(fixture_status());

        fixture_spinner.reset();

        let actual = fixture_spinner.status.lock().unwrap().clone();
        let expected = Vec::new();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_format_elapsed_time_seconds_only() {
        let actual = format_elapsed_time(Duration::from_secs(5));
        let expected = "05s";
        assert_eq!(actual, expected);

        let actual = format_elapsed_time(Duration::from_secs(59));
        let expected = "59s";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_format_elapsed_time_minutes_and_seconds() {
        let actual = format_elapsed_time(Duration::from_secs(60));
        let expected = "1:00m";
        assert_eq!(actual, expected);

        let actual = format_elapsed_time(Duration::from_secs(125));
        let expected = "2:05m";
        assert_eq!(actual, expected);

        let actual = format_elapsed_time(Duration::from_secs(3599));
        let expected = "59:59m";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_format_elapsed_time_hours_and_minutes() {
        let actual = format_elapsed_time(Duration::from_secs(3600));
        let expected = "1:00h";
        assert_eq!(actual, expected);

        let actual = format_elapsed_time(Duration::from_secs(3661));
        let expected = "1:01h";
        assert_eq!(actual, expected);

        let actual = format_elapsed_time(Duration::from_secs(7200));
        let expected = "2:00h";
        assert_eq!(actual, expected);

        let actual = format_elapsed_time(Duration::from_secs(9000));
        let expected = "2:30h";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_format_elapsed_time_zero() {
        let actual = format_elapsed_time(Duration::ZERO);
        let expected = "00s";
        assert_eq!(actual, expected);
    }
}
