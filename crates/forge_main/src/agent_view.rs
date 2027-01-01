use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use bstr::ByteSlice;
use chrono::{DateTime, Utc};
use colored::Colorize;
use forge_domain::{ConsoleWriter, ThreadId};
use forge_markdown_stream::StreamdownRenderer;
use forge_spinner::{StatusPart, Tone, format_elapsed_time, join_parts};

use crate::agent_threads::{
    AgentThread, AgentThreads, Cleaner, EntryContent, OutputPartRef, TextAction, ThreadState,
};
use crate::key::Key;
use crate::stream_renderer::{REASONING_INDENT, reasoning_header};
use crate::title_display::TitleDisplayExt;
use crate::tool_layout::{end_rows, outcome_rows, output_rows, title_rows};

/// Shortest time between two redraws of the view.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(100);
/// How long leaving the screen waits for a redraw of another thread.
const LEAVE_TIMEOUT: Duration = Duration::from_millis(100);
/// Alternate screen without cursor and without automatic line breaks.
const ENTER_SCREEN: &str = "\x1b[?1049h\x1b[?25l\x1b[?7l";
const LEAVE_SCREEN: &str = "\x1b[0m\x1b[?7h\x1b[?25h\x1b[?1049l";
/// The terminal shows everything between both at once.
const BEGIN_FRAME: &str = "\x1b[?2026h";
const END_FRAME: &str = "\x1b[?2026l";
const RESET_STYLE: &str = "\x1b[0m";
const DIM_STYLE: &str = "\x1b[2m";
const TAB_WIDTH: usize = 8;
/// Below this width reasoning is not indented.
const MIN_INDENTED_WIDTH: usize = 16;
/// Longest styles that a row takes over from the one before.
const MAX_STYLE_SIZE: usize = 256;

/// State of the alternate screen, shared with panic hook and signal thread.
struct Screen {
    is_open: AtomicBool,
    /// Held while something is written to the open screen.
    drawing: Mutex<()>,
}

static SCREEN: Screen = Screen::new();

impl Screen {
    const fn new() -> Self {
        Self { is_open: AtomicBool::new(false), drawing: Mutex::new(()) }
    }

    fn enter<P: ConsoleWriter>(&self, printer: &P) -> io::Result<()> {
        let _drawing = self.drawing.lock().unwrap_or_else(PoisonError::into_inner);
        self.is_open.store(true, Ordering::SeqCst);
        write_all(printer, ENTER_SCREEN)
    }

    /// Writes to the screen unless it was left in the meantime.
    fn draw<P: ConsoleWriter>(&self, printer: &P, frame: &str) -> io::Result<()> {
        let _drawing = self.drawing.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_open.load(Ordering::SeqCst) {
            write_all(printer, frame)?;
        }
        Ok(())
    }

    /// Restores the normal screen once, however often it is called.
    fn leave(&self, write: impl FnOnce(&str) -> io::Result<()>) -> io::Result<()> {
        if !self.is_open.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        // The lock can belong to this very thread if drawing has panicked
        let start = Instant::now();
        let _drawing = loop {
            match self.drawing.try_lock() {
                Ok(guard) => break Some(guard),
                Err(TryLockError::Poisoned(error)) => break Some(error.into_inner()),
                Err(TryLockError::WouldBlock) if start.elapsed() > LEAVE_TIMEOUT => break None,
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(2)),
            }
        };
        write(LEAVE_SCREEN)
    }
}

fn write_all<P: ConsoleWriter>(printer: &P, text: &str) -> io::Result<()> {
    let mut rest = text.as_bytes();
    while !rest.is_empty() {
        match printer.write(rest) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => rest = rest.get(count..).unwrap_or_default(),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    printer.flush()
}

/// Restores the normal screen and the cursor if the view is open, otherwise
/// does nothing. It can be called from a panic hook and from any thread: it
/// waits only a short time for a redraw and never for the lock of stdout.
pub fn leave_alternate_screen() {
    let _ = SCREEN.leave(write_to_terminal);
}

#[cfg(unix)]
fn write_to_terminal(text: &str) -> io::Result<()> {
    use std::os::fd::AsFd;

    let stdout = io::stdout().as_fd().try_clone_to_owned()?;
    std::fs::File::from(stdout).write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_to_terminal(text: &str) -> io::Result<()> {
    let mut stdout = io::stdout();
    stdout.write_all(text.as_bytes())?;
    stdout.flush()
}

/// Leaves the alternate screen when it is dropped.
struct ScreenGuard<P: ConsoleWriter> {
    screen: &'static Screen,
    printer: Arc<P>,
}

impl<P: ConsoleWriter> Drop for ScreenGuard<P> {
    fn drop(&mut self) {
        let _ = self.screen.leave(|text| write_all(&*self.printer, text));
    }
}

/// What the caller does after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The view stays open.
    Stay,
    /// Close the view and show the main screen.
    Close,
    /// Close the view and start a message with this character.
    Message(char),
}

/// Identifies a block: its entry and, in the output of a command, its part.
type BlockKey = (u64, u64);

/// A line of the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Anchor {
    block: BlockKey,
    line: usize,
}

/// A piece of a thread that is rendered on its own.
struct Block<'a> {
    key: BlockKey,
    /// Whether an empty line separates it from the block before.
    has_gap: bool,
    source: Source<'a>,
}

enum Source<'a> {
    Prose {
        content: &'a EntryContent,
        text: &'a str,
        is_open: bool,
    },
    Lines(&'a EntryContent),
    Output(OutputPartRef<'a>),
    /// A search that runs for this many seconds.
    Searching(u64),
    End {
        is_failure: bool,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
    },
}

fn is_prose(content: &EntryContent) -> bool {
    matches!(
        content,
        EntryContent::Prompt(_) | EntryContent::Reasoning(_) | EntryContent::Text(_)
    )
}

fn blocks(thread: &AgentThread, has_layout: bool, now: DateTime<Utc>) -> Vec<Block<'_>> {
    let mut blocks = Vec::new();
    let mut previous = None;
    let last = thread.entries.last().map(|entry| entry.id);
    for entry in &thread.entries {
        let content = &entry.content;
        let has_gap = previous.is_some_and(|previous| {
            is_prose(previous)
                || is_prose(content)
                || has_layout && matches!(content, EntryContent::Title(_))
        });
        previous = Some(content);
        let block = |part, has_gap, source| Block { key: (entry.id, part), has_gap, source };
        match content {
            EntryContent::Prompt(text)
            | EntryContent::Reasoning(text)
            | EntryContent::Text(text) => {
                let is_open = thread.is_open() && last == Some(entry.id);
                blocks.push(block(0, has_gap, Source::Prose { content, text, is_open }));
            }
            EntryContent::Title(_) | EntryContent::Outcome(..) | EntryContent::ToolOutput(_) => {
                blocks.push(block(0, has_gap, Source::Lines(content)));
            }
            EntryContent::CommandOutput(output) => {
                blocks.extend(output.parts().enumerate().map(|(index, part)| {
                    let number = match part {
                        OutputPartRef::Part(part) => part.number,
                        OutputPartRef::Omitted { number, .. } => number,
                        OutputPartRef::Line { .. } => u64::MAX,
                    };
                    block(number, has_gap && index == 0, Source::Output(part))
                }));
            }
        }
    }
    if let Some(started_at) = thread.search_started_at() {
        let seconds = (now - started_at).num_seconds().unsigned_abs();
        // The last key, because the blocks are sorted by it
        let key = (u64::MAX, 0);
        blocks.push(Block { key, has_gap: false, source: Source::Searching(seconds) });
    }
    if let Some(ended_at) = thread.ended_at.filter(|_| has_layout) {
        let source = Source::End {
            is_failure: thread.state == ThreadState::Failed,
            started_at: thread.started_at,
            ended_at,
        };
        blocks.push(Block { key: (u64::MAX, 1), has_gap: true, source });
    }
    blocks
}

/// Buffer that the Markdown renderer writes into.
#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Buffer {
    /// Takes the complete lines, or everything.
    fn take(&self, is_everything: bool) -> String {
        let mut buffer = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let end = if is_everything {
            buffer.len()
        } else {
            buffer.rfind_byte(b'\n').map_or(0, |index| index + 1)
        };
        let taken: Vec<u8> = buffer.drain(..end).collect();
        taken.to_str_lossy().into_owned()
    }
}

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Markdown that can grow. Each line is rendered once.
struct Prose {
    /// Gone when the text is complete.
    renderer: Option<StreamdownRenderer<Buffer>>,
    buffer: Buffer,
    /// Bytes of the text that the renderer has.
    consumed: usize,
    lines: Vec<String>,
    /// How many lines are final. The others show the last line of the text,
    /// which has not ended yet.
    complete: usize,
    /// How many lines are above the text.
    label: usize,
    is_dimmed: bool,
    indent: &'static str,
}

impl Prose {
    fn new(content: &EntryContent, width: usize, has_layout: bool) -> Self {
        let buffer = Buffer::default();
        let is_reasoning = matches!(content, EntryContent::Reasoning(_));
        let lines = match content {
            EntryContent::Prompt(_) => vec!["Prompt".bold().to_string()],
            EntryContent::Reasoning(_) if has_layout => {
                wrap(&reasoning_header(), width, WrapMode::Words, false)
            }
            _ => Vec::new(),
        };
        let has_indent = has_layout && is_reasoning && width >= MIN_INDENTED_WIDTH;
        let indent = if has_indent { REASONING_INDENT } else { "" };
        Self {
            renderer: Some(StreamdownRenderer::new(
                buffer.clone(),
                width - indent.len(),
            )),
            buffer,
            consumed: 0,
            complete: lines.len(),
            label: lines.len(),
            lines,
            is_dimmed: is_reasoning,
            indent,
        }
    }

    fn update(&mut self, text: &str, is_open: bool, width: usize) -> io::Result<()> {
        let Some(renderer) = self.renderer.as_mut() else {
            return Ok(());
        };
        let rest = text.get(self.consumed..).unwrap_or_default();
        let end = rest.rfind('\n').map_or(0, |index| index + 1);
        let (complete, partial) = rest.split_at_checked(end).unwrap_or((rest, ""));
        // A renderer that gets many lines at once copies the rest for each one
        for line in complete.split_inclusive('\n') {
            renderer.push(line)?;
        }
        self.consumed += end;
        self.lines.truncate(self.complete);

        if is_open {
            self.append(&self.buffer.take(false), width);
            self.complete = self.lines.len();
            if !partial.trim().is_empty() {
                self.append(partial, width);
            }
        } else {
            renderer.push(partial)?;
            if let Some(renderer) = self.renderer.take() {
                renderer.finish()?;
            }
            self.append(&self.buffer.take(true), width);
            while self.lines.last().is_some_and(|line| is_blank(line)) {
                self.lines.pop();
            }
            self.complete = self.lines.len();
        }
        Ok(())
    }

    fn append(&mut self, text: &str, width: usize) {
        for line in text.lines() {
            if self.lines.len() > self.label || !is_blank(line) {
                let width = width.saturating_sub(self.indent.len());
                let rows = wrap(line, width, WrapMode::Words, self.is_dimmed);
                self.lines
                    .extend(rows.iter().map(|row| format!("{}{row}", self.indent)));
            }
        }
    }
}

fn is_blank(line: &str) -> bool {
    console::strip_ansi_codes(line).trim().is_empty()
}

enum Rendered {
    Prose(Box<Prose>),
    /// Lines of a certain version of a block.
    Lines(u64, Vec<String>),
}

impl Rendered {
    fn lines(&self) -> &[String] {
        match self {
            Self::Prose(prose) => &prose.lines,
            Self::Lines(_, lines) => lines,
        }
    }
}

/// Rendered blocks of one thread for one width.
#[derive(Default)]
struct Cache {
    width: usize,
    has_layout: bool,
    blocks: HashMap<BlockKey, Rendered>,
}

impl Cache {
    /// Returns the lines of a block and renders them first if it has changed.
    fn lines(&mut self, block: &Block<'_>) -> io::Result<&[String]> {
        let (width, has_layout) = (self.width, self.has_layout);
        let output = |text: &str| match has_layout {
            true => output_rows(text, width),
            false => wrap_all(text, width, WrapMode::Characters),
        };
        match &block.source {
            Source::Prose { content, text, is_open } => {
                let rendered = self.blocks.entry(block.key).or_insert_with(|| {
                    Rendered::Prose(Box::new(Prose::new(content, width, has_layout)))
                });
                if let Rendered::Prose(prose) = rendered {
                    prose.update(text, *is_open, width)?;
                }
                Ok(rendered.lines())
            }
            Source::Lines(content) => Ok(self.versioned(block.key, 0, || match content {
                EntryContent::Title(title) if has_layout => title_rows(title, width),
                EntryContent::Outcome(category, text) => outcome_rows(category, text, width),
                EntryContent::Title(title) => {
                    wrap_all(&title.clone().display().to_string(), width, WrapMode::Words)
                }
                EntryContent::ToolOutput(text) if has_layout => output(text.trim_matches('\n')),
                EntryContent::ToolOutput(text) => output(text),
                _ => Vec::new(),
            })),
            Source::Searching(seconds) => Ok(self.versioned(block.key, *seconds, || {
                let elapsed = format_elapsed_time(Duration::from_secs(*seconds));
                output(&format!("Searching… {elapsed}").dimmed().to_string())
            })),
            Source::End { is_failure, started_at, ended_at } => {
                Ok(self.versioned(block.key, 0, || {
                    end_rows(*is_failure, *started_at, *ended_at, width)
                }))
            }
            Source::Output(OutputPartRef::Part(part)) => {
                Ok(self.versioned(block.key, part.version, || output(&part.text)))
            }
            Source::Output(OutputPartRef::Line { version, text }) => {
                Ok(self.versioned(block.key, *version, || output(text)))
            }
            Source::Output(OutputPartRef::Omitted { bytes, .. }) => {
                Ok(self.versioned(block.key, *bytes as u64, || {
                    let text = format!("… {} KiB of the output omitted …", bytes.div_ceil(1024));
                    let text = text.dimmed().to_string();
                    match has_layout {
                        true => output(&text),
                        false => wrap_all(&text, width, WrapMode::Words),
                    }
                }))
            }
        }
    }

    fn versioned(
        &mut self,
        key: BlockKey,
        version: u64,
        render: impl FnOnce() -> Vec<String>,
    ) -> &[String] {
        let rendered = self
            .blocks
            .entry(key)
            .or_insert_with(|| Rendered::Lines(version.wrapping_add(1), Vec::new()));
        if !matches!(rendered, Rendered::Lines(current, _) if *current == version) {
            *rendered = Rendered::Lines(version, render());
        }
        rendered.lines()
    }

    /// Returns the number of lines of a block with the empty line before it.
    fn height(&mut self, block: &Block<'_>) -> io::Result<usize> {
        Ok(self.lines(block)?.len() + usize::from(block.has_gap))
    }

    /// Forgets blocks that no longer exist, such as omitted output.
    fn prune(&mut self, blocks: &[Block<'_>]) {
        if self.blocks.len() > blocks.len() + 64 {
            let keys: HashSet<_> = blocks.iter().map(|block| block.key).collect();
            self.blocks.retain(|key, _| keys.contains(key));
        }
    }
}

/// Finds lines in the blocks of a thread and renders only those it passes.
struct Body<'a> {
    blocks: Vec<Block<'a>>,
    cache: &'a mut Cache,
}

/// Index of a block and a line in it.
type Position = (usize, usize);

impl Body<'_> {
    /// Goes up by a number of lines, at most to the first one.
    fn up(&mut self, (mut index, mut line): Position, mut count: usize) -> io::Result<Position> {
        while count > line {
            if index == 0 {
                return Ok((0, 0));
            }
            count -= line;
            index -= 1;
            line = match self.blocks.get(index) {
                Some(block) => self.cache.height(block)?,
                None => 0,
            };
        }
        Ok((index, line - count))
    }

    /// Goes down by a number of lines, at most to the end.
    fn down(&mut self, (mut index, line): Position, count: usize) -> io::Result<Position> {
        let mut line = line + count;
        while let Some(block) = self.blocks.get(index) {
            let height = self.cache.height(block)?;
            if line < height {
                break;
            }
            line -= height;
            index += 1;
        }
        Ok(if index < self.blocks.len() {
            (index, line)
        } else {
            (index, 0)
        })
    }

    /// Returns the first line of a screen that shows the end.
    fn bottom(&mut self, height: usize) -> io::Result<Position> {
        self.up((self.blocks.len(), 0), height)
    }

    fn position(&self, anchor: Anchor) -> Position {
        let index = self
            .blocks
            .partition_point(|block| block.key < anchor.block);
        match self.blocks.get(index) {
            Some(block) if block.key == anchor.block => (index, anchor.line),
            _ => (index, 0),
        }
    }

    fn anchor(&self, (index, line): Position) -> Option<Anchor> {
        let block = self.blocks.get(index)?;
        Some(Anchor { block: block.key, line })
    }

    /// Returns the lines of a screen from a position on.
    fn lines(&mut self, (first, mut skip): Position, count: usize) -> io::Result<Vec<String>> {
        let mut lines = Vec::with_capacity(count);
        for block in self.blocks.iter().skip(first) {
            if lines.len() >= count {
                break;
            }
            let gap = block.has_gap.then(String::new);
            let rendered = self.cache.lines(block)?;
            lines.extend(gap.into_iter().chain(rendered.iter().cloned()).skip(skip));
            skip = 0;
        }
        lines.truncate(count);
        Ok(lines)
    }
}

/// Everything besides the scroll position that a frame depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Frame {
    revision: u64,
    size: (u16, u16),
    elapsed: u64,
}

/// Live view of a subagent on the alternate screen.
pub struct View<P: ConsoleWriter> {
    guard: ScreenGuard<P>,
    thread: ThreadId,
    hint: Option<String>,
    /// First line of the body, nothing while it follows the end.
    top: Option<Anchor>,
    /// Lines and pages to scroll with the next frame, negative for up.
    scroll: (isize, isize),
    cache: Cache,
    /// Rows on the screen.
    rows: Vec<String>,
    frame: Option<Frame>,
    drawn_at: Option<DateTime<Utc>>,
    is_changed: bool,
}

impl<P: ConsoleWriter> View<P> {
    /// Opens the alternate screen. The first `draw` fills it.
    ///
    /// # Arguments
    ///
    /// * `printer` - Where the view is drawn
    /// * `thread` - The subagent to show
    /// * `hint` - Text about the message keys for the last row, if there are
    ///   any
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal cannot be written. The screen is
    /// restored then.
    pub fn open(printer: Arc<P>, thread: ThreadId, hint: Option<String>) -> io::Result<Self> {
        Self::open_on(&SCREEN, printer, thread, hint)
    }

    fn open_on(
        screen: &'static Screen,
        printer: Arc<P>,
        thread: ThreadId,
        hint: Option<String>,
    ) -> io::Result<Self> {
        let guard = ScreenGuard { screen, printer };
        screen.enter(&*guard.printer)?;
        Ok(Self {
            guard,
            thread,
            hint,
            top: None,
            scroll: (0, 0),
            cache: Cache::default(),
            rows: Vec::new(),
            frame: None,
            drawn_at: None,
            is_changed: true,
        })
    }

    /// Restores the normal screen. Dropping the view does the same.
    pub fn close(self) {}

    /// Takes over a key. Left and right go to the other subagents, which also
    /// moves the selection, and past the first and the last one to main.
    ///
    /// # Arguments
    ///
    /// * `key` - The pressed key
    /// * `threads` - The subagents of the turn
    pub fn handle_key(&mut self, key: Key, threads: &mut AgentThreads) -> Outcome {
        match key {
            Key::Up => self.scroll.0 -= 1,
            Key::Down => self.scroll.0 += 1,
            Key::PageUp => self.scroll.1 -= 1,
            Key::PageDown => self.scroll.1 += 1,
            Key::Left => return self.show(threads.previous(Some(self.thread)), threads),
            Key::Right => return self.show(threads.next(Some(self.thread)), threads),
            Key::Enter | Key::Edit | Key::Wanted => return Outcome::Stay,
            Key::Escape => return Outcome::Close,
            Key::Message(c) => return Outcome::Message(c),
        }
        self.is_changed = true;
        Outcome::Stay
    }

    fn show(&mut self, thread: Option<ThreadId>, threads: &mut AgentThreads) -> Outcome {
        let Some(thread) = thread else {
            return Outcome::Close;
        };
        threads.select(Some(thread));
        self.thread = thread;
        self.top = None;
        self.scroll = (0, 0);
        self.cache = Cache::default();
        self.is_changed = true;
        Outcome::Stay
    }

    /// Draws what has changed, at most once in `FRAME_INTERVAL`. The caller
    /// calls it after each event and each key and at least once in this
    /// interval, so that the last change appears too.
    ///
    /// # Arguments
    ///
    /// * `threads` - The subagents of the turn
    /// * `now` - The current time
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal cannot be written.
    pub fn draw(&mut self, threads: &AgentThreads, now: DateTime<Utc>) -> io::Result<()> {
        let is_early = self.drawn_at.is_some_and(|drawn_at| {
            // Also right after the clock was changed
            (now - drawn_at).abs().to_std().unwrap_or_default() < FRAME_INTERVAL
        });
        if is_early {
            return Ok(());
        }
        let size = terminal_size::terminal_size()
            .map(|(width, height)| (width.0, height.0))
            .unwrap_or((80, 24));
        self.draw_at(threads, now, size)
    }

    fn draw_at(
        &mut self,
        threads: &AgentThreads,
        now: DateTime<Utc>,
        size: (u16, u16),
    ) -> io::Result<()> {
        let Some(thread) = threads.get(self.thread) else {
            return Ok(());
        };
        let elapsed = thread.elapsed(now).as_secs();
        let frame = Frame { revision: threads.revision(), size, elapsed };
        if !self.is_changed && self.frame == Some(frame) {
            return Ok(());
        }
        let is_resized = self.frame.is_none_or(|last| last.size != size);
        self.is_changed = false;
        self.frame = Some(frame);
        self.drawn_at = Some(now);

        let rows = self.build(threads, thread, now, size)?;
        let mut output = String::new();
        if is_resized {
            self.rows.clear();
            output.push_str("\x1b[2J");
        }
        for (index, row) in rows.iter().enumerate() {
            let is_same = match self.rows.get(index) {
                Some(last) => last == row,
                None => row.is_empty(),
            };
            if !is_same {
                output.push_str(&format!("\x1b[{};1H{row}{RESET_STYLE}\x1b[K", index + 1));
            }
        }
        self.rows = rows;
        if output.is_empty() {
            return Ok(());
        }
        self.guard.screen.draw(
            &*self.guard.printer,
            &format!("{BEGIN_FRAME}{output}{END_FRAME}"),
        )
    }

    /// Builds the rows of the whole screen.
    fn build(
        &mut self,
        threads: &AgentThreads,
        thread: &AgentThread,
        now: DateTime<Utc>,
        size: (u16, u16),
    ) -> io::Result<Vec<String>> {
        // The last column stays free, because erasing the rest of a full row
        // would erase its last character
        let width = usize::from(size.0).saturating_sub(1).max(1);
        let height = usize::from(size.1);
        let has_header = height >= 5;
        let has_footer = height >= 3;
        let body_height = height
            .saturating_sub(if has_header { 2 } else { 0 })
            .saturating_sub(usize::from(has_footer));

        let body = self.body(thread, threads.has_layout(), now, width, body_height)?;

        let mut rows = Vec::with_capacity(height);
        if has_header {
            rows.push(self.header(threads, thread, now, width));
            rows.push("─".repeat(width).dimmed().to_string());
        }
        rows.extend(body);
        rows.resize(
            height.saturating_sub(usize::from(has_footer)),
            String::new(),
        );
        if has_footer {
            rows.push(self.footer(width));
        }
        Ok(rows)
    }

    fn body(
        &mut self,
        thread: &AgentThread,
        has_layout: bool,
        now: DateTime<Utc>,
        width: usize,
        height: usize,
    ) -> io::Result<Vec<String>> {
        if self.cache.width != width {
            self.cache = Cache { width, has_layout, ..Default::default() };
        }
        let blocks = blocks(thread, has_layout, now);
        self.cache.prune(&blocks);
        let mut body = Body { blocks, cache: &mut self.cache };

        let bottom = body.bottom(height)?;
        let mut top = match self.top {
            // Fewer lines than before, for example in a wider terminal
            Some(anchor) => body.position(anchor),
            None => bottom,
        };
        let (lines, pages) = std::mem::take(&mut self.scroll);
        let page = isize::try_from(height.saturating_sub(1).max(1)).unwrap_or(isize::MAX);
        let distance = lines.saturating_add(pages.saturating_mul(page));
        top = if distance < 0 {
            body.up(top, distance.unsigned_abs())?
        } else {
            body.down(top, distance.unsigned_abs())?
        };
        if top >= bottom {
            top = bottom;
            self.top = None;
        } else {
            self.top = body.anchor(top);
        }
        body.lines(top, height)
    }

    fn header(
        &self,
        threads: &AgentThreads,
        thread: &AgentThread,
        now: DateTime<Utc>,
        width: usize,
    ) -> String {
        let (index, count) = threads.place(thread.id);
        let place = format!("{index}/{count} ");
        let summary = thread.summary(width.saturating_sub(place.len()), now, true);
        if place.len() >= width {
            return String::new();
        }
        format!("{}{summary}", place.dimmed())
    }

    fn footer(&self, width: usize) -> String {
        let key = |keys: &str, action: &str, rank| {
            StatusPart::with_tone(keys, Tone::Normal, rank).then(format!(" {action}"), Tone::Muted)
        };
        let mut parts = vec![
            key("esc", "main", 5),
            key("←/→", "threads", 4),
            key("↑/↓ pgup/pgdn", "scroll", 3).short(key("↑/↓", "scroll", 3)),
        ];
        parts.extend(self.hint.iter().map(|hint| StatusPart::new(hint, 2)));
        if self.top.is_some() {
            parts.push(StatusPart::with_tone("more below", Tone::Normal, 6));
        }
        join_parts(&parts, width)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WrapMode {
    /// Breaks at spaces if possible.
    Words,
    /// Fills each row.
    Characters,
}

pub(crate) fn wrap_all(text: &str, width: usize, mode: WrapMode) -> Vec<String> {
    text.lines()
        .flat_map(|line| wrap(line, width, mode, false))
        .collect()
}

/// Splits a line into rows of at most `width` columns. Styles continue on the
/// next row, tabs become spaces and all other sequences are removed.
fn wrap(line: &str, width: usize, mode: WrapMode, is_dimmed: bool) -> Vec<String> {
    let base = if is_dimmed && colored::control::SHOULD_COLORIZE.should_colorize() {
        DIM_STYLE
    } else {
        ""
    };
    let mut wrapper = Wrapper {
        width,
        mode,
        base,
        rows: Vec::new(),
        row: base.to_string(),
        columns: 0,
        has_text: false,
        style: base.to_string(),
        space: None,
    };
    Cleaner::default().clean(line, |action| match action {
        TextAction::Char('\t') => {
            for _ in 0..TAB_WIDTH - wrapper.columns % TAB_WIDTH {
                wrapper.push(' ');
            }
        }
        TextAction::Char(c) => wrapper.push(c),
        TextAction::Style(style) => wrapper.set_style(&style),
        TextAction::NewLine | TextAction::LineStart | TextAction::Back => {}
    });
    wrapper.rows.push(wrapper.row);
    wrapper.rows
}

/// The last place where a row can end.
struct Space {
    /// Bytes and columns of the row up to and with the space.
    bytes: usize,
    columns: usize,
    style: String,
}

struct Wrapper {
    width: usize,
    mode: WrapMode,
    /// Style that a reset returns to.
    base: &'static str,
    rows: Vec<String>,
    row: String,
    columns: usize,
    /// Whether the row has more than spaces.
    has_text: bool,
    /// Sequences since the last reset.
    style: String,
    space: Option<Space>,
}

impl Wrapper {
    fn push(&mut self, c: char) {
        let columns = char_width(c);
        if columns > self.width {
            return;
        }
        while self.columns + columns > self.width {
            // A space at the end of a row needs no place
            if c == ' ' && self.mode == WrapMode::Words {
                self.end_row();
                return;
            }
            match self.space.take() {
                Some(space) => {
                    let rest = self.row.split_off(space.bytes);
                    let row = std::mem::replace(&mut self.row, space.style + &rest);
                    self.rows.push(row);
                    self.columns -= space.columns;
                }
                None => self.end_row(),
            }
        }
        self.row.push(c);
        self.columns += columns;
        // Spaces at the start are the indentation
        self.has_text |= c != ' ';
        if c == ' ' && self.has_text && self.mode == WrapMode::Words {
            self.space = Some(Space {
                bytes: self.row.len(),
                columns: self.columns,
                style: self.style.clone(),
            });
        }
    }

    fn end_row(&mut self) {
        let row = std::mem::replace(&mut self.row, self.style.clone());
        self.rows.push(row);
        self.columns = 0;
        self.has_text = false;
        self.space = None;
    }

    fn set_style(&mut self, style: &str) {
        if matches!(style, "\x1b[m" | RESET_STYLE) {
            self.style = self.base.to_string();
            self.row.push_str(RESET_STYLE);
            self.row.push_str(self.base);
        } else {
            if self.style.len() > MAX_STYLE_SIZE {
                self.style = self.base.to_string();
            }
            self.style.push_str(style);
            self.row.push_str(style);
        }
    }
}

fn char_width(c: char) -> usize {
    if c.is_ascii() {
        1
    } else {
        console::measure_text_width(c.encode_utf8(&mut [0; 4]))
    }
}

#[cfg(test)]
mod tests {
    use forge_domain::{
        AgentId, CallKind, ChatResponse, ChatResponseContent, SubagentEvent, TitleFormat,
        TokenCount, ToolResult,
    };
    use pretty_assertions::assert_eq;

    use super::*;

    /// Takes only a few bytes of each write, as a terminal may do.
    #[derive(Default)]
    struct RecordingPrinter(Mutex<Vec<u8>>);

    impl RecordingPrinter {
        fn take(&self) -> String {
            String::from_utf8(std::mem::take(&mut *self.0.lock().unwrap())).unwrap()
        }
    }

    impl ConsoleWriter for RecordingPrinter {
        fn write(&self, buf: &[u8]) -> io::Result<usize> {
            let count = buf.len().min(1000);
            self.0.lock().unwrap().extend_from_slice(&buf[..count]);
            Ok(count)
        }

        fn write_err(&self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&self) -> io::Result<()> {
            Ok(())
        }

        fn flush_err(&self) -> io::Result<()> {
            Ok(())
        }
    }

    struct Fixture {
        threads: AgentThreads,
        ids: Vec<ThreadId>,
        printer: Arc<RecordingPrinter>,
        screen: &'static Screen,
        view: View<RecordingPrinter>,
        size: (u16, u16),
        now: DateTime<Utc>,
    }

    impl Fixture {
        /// Shows the first of some subagents.
        fn new(tasks: &[&str], size: (u16, u16)) -> Self {
            Self::with_threads(AgentThreads::default(), tasks, size)
        }

        fn with_threads(mut threads: AgentThreads, tasks: &[&str], size: (u16, u16)) -> Self {
            let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
            let ids: Vec<_> = tasks
                .iter()
                .map(|task| {
                    let id = ThreadId::generate();
                    let event = SubagentEvent::Started {
                        parent: ThreadId::generate(),
                        agent: AgentId::new("sage"),
                        task: task.to_string(),
                        is_fork: false,
                    };
                    threads.apply(id, event, now);
                    id
                })
                .collect();
            let printer = Arc::new(RecordingPrinter::default());
            let screen: &'static Screen = Box::leak(Box::new(Screen::new()));
            let view = View::open_on(screen, printer.clone(), ids[0], None).unwrap();
            Self { threads, ids, printer, screen, view, size, now }
        }

        fn apply(&mut self, event: SubagentEvent) {
            self.threads.apply(self.ids[0], event, self.now);
        }

        fn respond(&mut self, response: impl Into<ChatResponse>) {
            self.apply(SubagentEvent::Response(Box::new(response.into())));
        }

        fn text(&mut self, text: &str) {
            self.respond(ChatResponseContent::Markdown { text: text.to_string(), partial: true });
        }

        fn output(&mut self, text: &str) {
            self.apply(SubagentEvent::CommandOutput(text.to_string()));
        }

        fn key(&mut self, key: Key) -> Outcome {
            self.view.handle_key(key, &mut self.threads)
        }

        /// Draws a frame and returns its rows without styles.
        fn draw(&mut self) -> Vec<String> {
            self.view
                .draw_at(&self.threads, self.now, self.size)
                .unwrap();
            self.view
                .rows
                .iter()
                .map(strip_ansi_escapes::strip_str)
                .collect()
        }

        /// The rows between header and footer on one line.
        fn body(&mut self) -> String {
            let rows = self.draw();
            rows[2..rows.len() - 1].join(" ").trim().to_string()
        }
    }

    fn numbers(range: std::ops::Range<usize>) -> String {
        range.map(|number| format!("{number}\n")).collect()
    }

    #[test]
    fn test_view_shows_all_kinds_of_entries() {
        let mut fixture = Fixture::new(&["Find the **callers** of `foo`", "other"], (60, 30));
        let local: DateTime<chrono::Local> = fixture.now.into();
        fixture.respond(ChatResponse::TaskReasoning { content: "I should search.".to_string() });
        fixture.respond(
            TitleFormat::debug("Execute [/bin/bash]")
                .sub_title("rg foo")
                .timestamp(fixture.now),
        );
        fixture.output("\x1b[32msrc/a.rs\x1b[0m:1:\tfoo()\r\n10%\r100%");
        fixture.text("# Result\n\nThere is **one** caller:\n\n- `a.rs` with a long description that needs a second row\n\nDo");
        fixture.text("ne");
        fixture.respond(ChatResponse::ContextUsage {
            tokens: TokenCount::Actual(12_300),
            compaction_limit: None,
            context_window: Some(200_000),
        });

        let actual = fixture.draw().join("\n");

        let actual = actual.replace(&local.format("%H:%M:%S").to_string(), "TIME");
        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_view_with_the_tool_layout() {
        let threads = AgentThreads::new(true);
        let mut fixture = Fixture::with_threads(threads, &["Fix the tests"], (60, 40));
        let now = fixture.now;
        let call = |kind, name: &str, parameters: &str| {
            TitleFormat::debug(name)
                .sub_title(parameters)
                .kind(kind)
                .timestamp(now)
        };
        let failure = |kind, name: &str, reason: &str| {
            TitleFormat::error(name)
                .sub_title(reason)
                .kind(kind)
                .timestamp(now)
        };
        let end = || {
            let result = ToolResult::new("shell").failure(anyhow::anyhow!("not shown twice"));
            ChatResponse::ToolCallEnd(result)
        };
        let content = "I look for the failing test and compare both of its places.".to_string();
        fixture.respond(ChatResponse::TaskReasoning { content });
        fixture.respond(call(CallKind::Read, "Read", "src/a.rs"));
        fixture.respond(call(CallKind::Read, "Read", "src/b.rs"));
        fixture.respond(call(CallKind::Run, "Execute", "cargo test"));
        fixture.output(&format!("{}\n\nfailed\n", "0123456789".repeat(6)));
        fixture.respond(failure(CallKind::Run, "Execute", "exit code 101"));
        fixture.respond(end());
        fixture.respond(call(CallKind::Mcp, "search [docs]", "query=\"parser\""));
        fixture.respond(ChatResponseContent::ToolOutput("\none hit\n".to_string()));
        fixture.respond(failure(CallKind::Agent, "SAGE", "no answer"));
        fixture.respond(end());
        fixture.apply(SubagentEvent::Response(Box::new(ChatResponse::Subagent {
            thread: ThreadId::generate(),
            event: SubagentEvent::Started {
                parent: fixture.ids[0],
                agent: AgentId::new("sage"),
                task: "Compare the parsers\n\nRead both\nList the differences\nBe short\nAnswer"
                    .to_string(),
                is_fork: false,
            },
        })));
        fixture.text("Done");

        let actual = fixture.draw().join("\n");

        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_view_ends_with_the_time_of_the_subagent() {
        let actual = [false, true].map(|is_error| {
            let threads = AgentThreads::new(true);
            let mut fixture = Fixture::with_threads(threads, &["Build"], (70, 20));
            let start = fixture.now;
            fixture.text("Done");
            fixture.now += chrono::Duration::seconds(125);
            fixture.apply(SubagentEvent::Finished { is_error });

            let rows = fixture.draw().join("\n");
            let (_, end) = rows.split_once("\nDone\n").unwrap();
            let period = crate::utils::format_period(start, fixture.now);
            end.replace(&period, "PERIOD")
                .lines()
                .take(2)
                .collect::<Vec<_>>()
                .join("\n")
        });

        let expected = [
            "\n● Finished in 2m 5s  PERIOD",
            "\n✗ Failed after 2m 5s  PERIOD",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_view_shows_how_long_a_command_took() {
        let threads = AgentThreads::new(true);
        let mut fixture = Fixture::with_threads(threads, &["Build"], (60, 20));
        let now = fixture.now;
        let show =
            |title: TitleFormat, text| title.sub_title(text).kind(CallKind::Run).timestamp(now);
        fixture.respond(show(TitleFormat::debug("Execute"), "make"));
        fixture.output("built\n");

        fixture.respond(show(TitleFormat::completion("Execute"), "took 42s"));

        let actual = fixture.draw().join("\n");
        assert!(actual.contains("\n  │ built\n  ✓ took 42s\n"), "{actual}");
    }

    #[test]
    fn test_view_shows_how_long_a_search_runs() {
        let threads = AgentThreads::new(true);
        let mut fixture = Fixture::with_threads(threads, &["Find foo"], (60, 20));
        let title = TitleFormat::debug("Search")
            .sub_title("'foo' in .")
            .kind(CallKind::Read)
            .timestamp(fixture.now);
        fixture.respond(title);

        fixture.now += chrono::Duration::seconds(12);
        let running = fixture.body();
        fixture.respond(ChatResponseContent::ToolOutput("no matches".to_string()));
        let done = fixture.body();

        let actual = [running, done].map(|body| {
            let (_, output) = body.split_once('│').unwrap();
            output.trim().to_string()
        });
        let expected = ["Searching… 12s", "no matches"].map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_view_in_narrow_and_low_terminals() {
        let mut fixture = Fixture::new(&["A task with several words"], (20, 9));
        fixture.output("漢字漢字漢字漢字漢字漢字\nlast");

        let actual = [(20, 9), (12, 4), (8, 2), (2, 3), (1, 1), (0, 0)].map(|size| {
            fixture.size = size;
            let rows = fixture.draw();
            assert_eq!(rows.len(), usize::from(size.1));
            assert!(rows.iter().all(|row| {
                console::measure_text_width(row) <= usize::from(size.0).saturating_sub(1).max(1)
            }));
            rows.join("\n")
        });

        insta::assert_snapshot!(actual.join("\n=====\n"));
    }

    #[test]
    fn test_view_follows_until_the_user_scrolls() {
        let mut fixture = Fixture::new(&["task"], (40, 7));
        fixture.output(&numbers(0..100));

        let mut actual = vec![fixture.body()];
        for key in [Key::Up, Key::Up, Key::PageUp] {
            fixture.key(key);
            actual.push(fixture.body());
        }
        fixture.output(&numbers(100..102));
        actual.push(fixture.body());
        fixture.key(Key::PageDown);
        actual.push(fixture.body());
        fixture.key(Key::PageDown);
        fixture.key(Key::PageDown);
        actual.push(fixture.body());
        fixture.output(&numbers(102..103));
        actual.push(fixture.body());

        let expected = [
            "96 97 98 99",
            "95 96 97 98",
            "94 95 96 97",
            "91 92 93 94",
            "91 92 93 94",
            "94 95 96 97",
            "98 99 100 101",
            "99 100 101 102",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_view_stops_scrolling_at_the_start() {
        let mut fixture = Fixture::new(&["task"], (40, 8));
        fixture.output(&numbers(0..10));
        for _ in 0..10 {
            fixture.key(Key::PageUp);
        }

        let first = fixture.body();
        fixture.key(Key::Down);
        let second = fixture.body();

        let actual = [first, second];
        let expected = ["Prompt task  0 1", "task  0 1 2"].map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_view_keeps_its_place_when_output_is_omitted() {
        let mut fixture = Fixture::new(&["task"], (40, 7));
        fixture.output(&numbers(0..300_000));
        fixture.key(Key::PageUp);
        let before = fixture.body();
        fixture.output(&numbers(300_000..310_000));
        let after = fixture.body();
        fixture.output(&numbers(310_000..700_000));
        let omitted = fixture.body();

        let actual = (before == after, omitted.split(' ').count());

        let expected = (true, 4);
        assert_eq!(actual, expected);
        assert!(!omitted.contains("699999"));
    }

    #[test]
    fn test_growing_text_looks_like_the_complete_text() {
        let text = "# Title\n\nSome **bold** text\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```rust\nfn main() {}\n```\n\n1. one\n2. two";
        let mut fixture = Fixture::new(&["task"], (40, 40));
        for piece in text.split_inclusive(' ') {
            fixture.text(piece);
            fixture.draw();
        }
        fixture.apply(SubagentEvent::Finished { is_error: false });
        let actual = fixture.draw();

        let mut fixture = Fixture::new(&["task"], (40, 40));
        fixture.text(text);
        fixture.apply(SubagentEvent::Finished { is_error: false });
        let expected = fixture.draw();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_view_shows_a_line_that_has_not_ended() {
        let mut fixture = Fixture::new(&["task"], (40, 10));
        fixture.text("first\nsec");

        let before = fixture.body();
        fixture.text("ond");
        let after = fixture.body();

        let actual =
            [before, after].map(|body| body.split_whitespace().collect::<Vec<_>>().join(" "));
        let expected = ["Prompt task first sec", "Prompt task first second"].map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_view_writes_only_changed_rows() {
        let mut fixture = Fixture::new(&["task"], (40, 12));
        fixture.output("one\n");
        fixture.draw();
        fixture.printer.take();

        fixture.draw();
        let unchanged = fixture.printer.take();
        fixture.output("two\n");
        fixture.draw();
        let changed = fixture.printer.take();
        fixture.size = (50, 12);
        fixture.draw();
        let resized = fixture.printer.take();

        let actual = (unchanged, changed.replace('\x1b', "^"));
        let expected = (
            String::new(),
            "^[?2026h^[7;1Htwo^[0m^[K^[?2026l".to_string(),
        );
        assert_eq!(actual, expected);
        assert!(resized.contains("\x1b[2J") && resized.contains("one"));
    }

    #[test]
    fn test_view_draws_at_most_ten_times_per_second() {
        let mut fixture = Fixture::new(&["task"], (40, 12));
        fixture.printer.take();

        let mut actual = Vec::new();
        for (milliseconds, text) in [(0, "a\n"), (50, "b\n"), (99, "c\n"), (100, "d\n")] {
            fixture.output(text);
            let now = fixture.now + chrono::Duration::milliseconds(milliseconds);
            fixture.view.draw(&fixture.threads, now).unwrap();
            actual.push(!fixture.printer.take().is_empty());
        }

        let expected = vec![true, false, false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_key_outcomes() {
        let mut fixture = Fixture::new(&["one", "two"], (40, 12));
        let ids = fixture.ids.clone();

        let actual = [
            Key::Up,
            Key::PageDown,
            Key::Enter,
            Key::Right,
            Key::Message('x'),
            Key::Escape,
            Key::Right,
            Key::Left,
            Key::Left,
        ]
        .map(|key| (fixture.key(key), fixture.view.thread));

        let expected = [
            (Outcome::Stay, ids[0]),
            (Outcome::Stay, ids[0]),
            (Outcome::Stay, ids[0]),
            (Outcome::Stay, ids[1]),
            (Outcome::Message('x'), ids[1]),
            (Outcome::Close, ids[1]),
            (Outcome::Close, ids[1]),
            (Outcome::Stay, ids[0]),
            (Outcome::Close, ids[0]),
        ];
        assert_eq!(actual, expected);
        assert_eq!(fixture.threads.selected(), Some(ids[0]));
    }

    #[test]
    fn test_other_thread_replaces_the_body() {
        let mut fixture = Fixture::new(&["one", "two"], (40, 8));
        fixture.output(&numbers(0..50));
        fixture.key(Key::PageUp);
        fixture.draw();

        fixture.key(Key::Right);
        let actual = fixture.body();

        let expected = "Prompt two";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_screen_is_restored_once() {
        let fixture = Fixture::new(&["task"], (40, 12));
        let opened = fixture.printer.take();
        fixture.view.close();
        let closed = fixture.printer.take();
        fixture
            .screen
            .leave(|text| write_all(&*fixture.printer, text))
            .unwrap();
        let again = fixture.printer.take();

        let actual = [opened, closed, again];
        let expected = [ENTER_SCREEN, LEAVE_SCREEN, ""].map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_nothing_is_drawn_after_another_thread_left_the_screen() {
        let mut fixture = Fixture::new(&["task"], (40, 12));
        fixture.printer.take();
        let (screen, printer) = (fixture.screen, fixture.printer.clone());

        std::thread::spawn(move || screen.leave(|text| write_all(&*printer, text)))
            .join()
            .unwrap()
            .unwrap();
        fixture.draw();
        drop(fixture.view);

        let actual = fixture.printer.take();
        let expected = LEAVE_SCREEN;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_screen_is_restored_while_drawing_hangs() {
        let fixture = Fixture::new(&["task"], (40, 12));
        fixture.printer.take();
        let _drawing = fixture.screen.drawing.lock().unwrap();

        fixture
            .screen
            .leave(|text| write_all(&*fixture.printer, text))
            .unwrap();

        let actual = fixture.printer.take();
        let expected = LEAVE_SCREEN;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_hostile_text_cannot_control_the_terminal() {
        let hostile = "a\x1b[2Jb\x1b]0;title\x07c\x1b[?1049ld\x1b[10;10He\x07\x08\u{9b}2Jf\x1b]8;;http://x\x1b\\g\x1b[31mh\n";
        for has_layout in [false, true] {
            let threads = AgentThreads::new(has_layout);
            let mut fixture = Fixture::with_threads(threads, &[hostile], (60, 60));
            fixture.printer.take();
            fixture.text(hostile);
            fixture.respond(ChatResponse::TaskReasoning { content: hostile.to_string() });
            for title in [TitleFormat::debug(hostile), TitleFormat::error(hostile)] {
                fixture.respond(title.sub_title(hostile).kind(CallKind::Mcp));
            }
            fixture.respond(ChatResponseContent::ToolOutput(hostile.to_string()));
            fixture.output(hostile);
            fixture.draw();

            // Left are the sequences of the view itself and styles
            let actual = fixture
                .printer
                .take()
                .replace("\x1b[2J", "")
                .replace(BEGIN_FRAME, "")
                .replace(END_FRAME, "");
            let is_harmless = actual.split('\x1b').skip(1).all(|sequence| {
                sequence.starts_with("[K")
                    || sequence.contains(";1H")
                    || sequence
                        .split_once('m')
                        .is_some_and(|(style, _)| style.starts_with('['))
            });
            assert!(is_harmless, "{actual:?}");
            assert!(
                !actual
                    .replace('\x1b', "")
                    .contains(|c: char| c.is_control())
            );
            assert!(!actual.contains("title") && !actual.contains("http"));
        }
    }

    #[test]
    fn test_wrap() {
        let wrapped = |line, width, mode| {
            wrap(line, width, mode, false)
                .join("|")
                .replace('\x1b', "^")
        };

        let actual = [
            wrapped("one two three", 8, WrapMode::Words),
            wrapped("one two three", 8, WrapMode::Characters),
            wrapped("    indentation", 8, WrapMode::Words),
            wrapped("a漢字漢字漢字", 4, WrapMode::Characters),
            wrapped("a 漢字漢字", 9, WrapMode::Words),
            wrapped("a\tb\tc", 10, WrapMode::Characters),
            wrapped("\x1b[31mred and\x1b[0m plain", 5, WrapMode::Words),
            wrapped("", 5, WrapMode::Words),
            wrapped("漢a", 1, WrapMode::Words),
        ];

        let expected = [
            "one two |three",
            "one two |three",
            "    inde|ntation",
            "a漢|字漢|字漢|字",
            "a |漢字漢字",
            "a       b |      c",
            "^[31mred |^[31mand^[0m |plain",
            "",
            "a",
        ]
        .map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_view_stays_fast_with_several_megabytes() {
        let mut fixture = Fixture::new(&["task"], (100, 40));
        for _ in 0..4 {
            fixture.text(&"Some **bold** text with `code` in a line.\n".repeat(25_000));
            fixture.output(&"0123456789 0123456789\n".repeat(50_000));
        }
        let start = Instant::now();
        fixture.draw();
        let first = start.elapsed();

        let start = Instant::now();
        for _ in 0..100 {
            fixture.output("line\n");
            fixture.draw();
        }
        let growing = start.elapsed() / 100;

        // Far above the real time, so that a busy machine does not matter
        assert!(first < Duration::from_secs(2));
        assert!(growing < Duration::from_millis(100));
    }
}
