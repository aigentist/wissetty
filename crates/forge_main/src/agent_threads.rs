use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Utc};
use colored::Colorize;
use convert_case::{Case, Casing};
use forge_domain::{
    AgentId, CallHeader, CallKind, Category, ChatResponse, ChatResponseContent, InterruptionReason,
    SubagentEvent, ThreadId, TitleFormat, ToolResult,
};
use forge_spinner::{StatusPart, Tone, format_elapsed_time, join_parts, max_row_width};

use crate::status_line::StatusLine;

/// Bytes that are kept of the start and of the end of the output of one
/// command.
const OUTPUT_LIMIT: usize = 512 * 1024;
/// Largest part of an output that is drawn as one piece.
const CHUNK_SIZE: usize = 8 * 1024;
const MAX_ROWS: usize = 5;
/// Lines of the terminal that rows of threads never use: the spinner, the
/// status row, the number of hidden threads and one line of the output.
const RESERVED_LINES: usize = 4;
const MAX_NAME_WIDTH: usize = 24;
const MIN_TASK_WIDTH: usize = 8;
const SELECTED_MARKER: &str = "❯ ";
const MARKER: &str = "  ";
/// Columns of one level in the tree of threads.
const LEVEL_WIDTH: usize = 3;

/// What a text does to the terminal, reduced to what can be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextAction {
    /// A character that can be printed, or a tab.
    Char(char),
    /// The end of the line.
    NewLine,
    /// The next text overwrites the line.
    LineStart,
    /// The cursor goes back by one character.
    Back,
    /// A sequence that changes only the style.
    Style(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum CleanerState {
    #[default]
    Text,
    /// After a carriage return, which can belong to a line end.
    Return,
    Escape,
    /// After an escape character and an intermediate character, such as in the
    /// choice of a character set.
    EscapeIntermediate,
    /// In a sequence such as a style or a movement of the cursor.
    Control,
    /// In a text for the terminal itself, such as its title.
    Command,
    CommandEscape,
}

/// Removes everything from a text that controls the terminal. It keeps its
/// state, so a sequence can be split between two pieces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cleaner {
    state: CleanerState,
    parameters: String,
}

impl Cleaner {
    /// Reads a piece of the text.
    ///
    /// # Arguments
    ///
    /// * `text` - The next piece
    /// * `apply` - Gets what is left of it
    pub fn clean(&mut self, text: &str, mut apply: impl FnMut(TextAction)) {
        for c in text.chars() {
            if self.state == CleanerState::Return {
                self.state = CleanerState::Text;
                if c != '\n' && c != '\r' {
                    apply(TextAction::LineStart);
                }
            }
            if let Some(action) = self.next(c) {
                apply(action);
            }
        }
    }

    fn next(&mut self, c: char) -> Option<TextAction> {
        // A sequence without an end must not hide the rest of the text
        if c == '\n' {
            self.state = CleanerState::Text;
            return Some(TextAction::NewLine);
        }
        match (self.state, c) {
            (CleanerState::Command, '\x07' | '\u{9c}') => self.state = CleanerState::Text,
            (CleanerState::Command, '\x1b') => self.state = CleanerState::CommandEscape,
            (CleanerState::Command, _) => {}
            (CleanerState::CommandEscape, '\\') => self.state = CleanerState::Text,
            (_, '\x1b') => self.state = CleanerState::Escape,
            (CleanerState::Escape | CleanerState::CommandEscape, c) => {
                self.state = match c {
                    '[' => self.start_control(),
                    ']' | 'P' | 'X' | '^' | '_' => CleanerState::Command,
                    ' '..='/' => CleanerState::EscapeIntermediate,
                    _ => CleanerState::Text,
                }
            }
            (CleanerState::EscapeIntermediate, ' '..='/') => {}
            (CleanerState::EscapeIntermediate, _) => self.state = CleanerState::Text,
            (CleanerState::Control, ' '..='?') => self.parameters.push(c),
            (CleanerState::Control, '@'..='~') => {
                self.state = CleanerState::Text;
                let is_style = c == 'm'
                    && self.parameters.len() <= 64
                    && self
                        .parameters
                        .chars()
                        .all(|c| c.is_ascii_digit() || matches!(c, ';' | ':'));
                if is_style {
                    return Some(TextAction::Style(format!("\x1b[{}m", self.parameters)));
                }
            }
            (_, '\u{9b}') => self.state = self.start_control(),
            (_, '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}') => self.state = CleanerState::Command,
            (_, '\r') => self.state = CleanerState::Return,
            (_, c) => {
                self.state = CleanerState::Text;
                return match c {
                    '\t' => Some(TextAction::Char(c)),
                    '\x08' => Some(TextAction::Back),
                    // Characters that change the direction of the whole line
                    '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => None,
                    c if c.is_control() => None,
                    c => Some(TextAction::Char(c)),
                };
            }
        }
        None
    }

    fn start_control(&mut self) -> CleanerState {
        self.parameters.clear();
        CleanerState::Control
    }

    /// Adds a piece of a text that has no progress bars. Its complete lines
    /// never change again.
    fn append(&mut self, target: &mut String, text: &str, is_styled: bool) {
        self.clean(text, |action| match action {
            TextAction::Char(c) => target.push(c),
            TextAction::NewLine => target.push('\n'),
            TextAction::Style(style) if is_styled => target.push_str(&style),
            TextAction::Style(_) | TextAction::LineStart | TextAction::Back => {}
        });
    }
}

pub(crate) fn clean(text: &str, is_styled: bool) -> String {
    let mut cleaned = String::with_capacity(text.len());
    Cleaner::default().append(&mut cleaned, text, is_styled);
    cleaned
}

/// Returns the text on one line and without characters that join others, which
/// many terminals draw wider than they are measured.
pub(crate) fn one_line(text: &str) -> String {
    let text = clean(text, false).replace(['\u{200b}', '\u{200d}', '\u{2060}', '\u{feff}'], "");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_title(title: TitleFormat) -> TitleFormat {
    TitleFormat {
        title: clean(&title.title, false),
        sub_title: title.sub_title.map(|text| clean(&text, false)),
        ..title
    }
}

/// Returns the line that tells the user that a subagent has started.
///
/// # Arguments
///
/// * `agent` - The agent that does the task
/// * `task` - Its task, which is shown on one line
/// * `is_fork` - Whether it is a copy of its caller
/// * `now` - The current time
pub fn started_title(
    agent: &AgentId,
    task: &str,
    is_fork: bool,
    now: DateTime<Utc>,
) -> TitleFormat {
    TitleFormat::debug(format!("{} [{}]", agent_name(agent), agent_kind(is_fork)))
        .sub_title(one_line(task))
        .timestamp(now)
}

fn agent_kind(is_fork: bool) -> &'static str {
    if is_fork { "Fork" } else { "Agent" }
}

pub(crate) fn agent_name(agent: &AgentId) -> String {
    one_line(&agent.as_str().to_case(Case::UpperSnake))
}

/// Returns the name in the header of a subagent in the tool layout.
pub(crate) fn numbered_title(agent: &AgentId, number: &str, is_fork: bool) -> String {
    format!("{} {number} [{}]", agent_name(agent), agent_kind(is_fork))
}

/// Numbers the subagents of a turn like the sections of a text: `#2.1` is the
/// first one that `#2` has started. The main screen and the panel count on
/// their own and get the same numbers, because both see each start in the same
/// order.
#[derive(Debug, Default)]
pub(crate) struct AgentNumbers {
    numbers: HashMap<ThreadId, String>,
    /// Started subagents of each thread, those of the main agent are `None`.
    counts: HashMap<Option<ThreadId>, usize>,
}

impl AgentNumbers {
    /// Returns the number of a new thread.
    pub(crate) fn add(&mut self, thread: ThreadId, parent: ThreadId) -> String {
        let above = self.numbers.get(&parent);
        let count = self.counts.entry(above.map(|_| parent)).or_default();
        *count += 1;
        let number = match above {
            Some(above) => format!("{above}.{count}"),
            None => format!("#{count}"),
        };
        self.numbers.insert(thread, number.clone());
        number
    }
}

/// A part of the output of a command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputPart {
    /// Rises from part to part and stays the same while the output grows.
    pub number: u64,
    /// Rises with each change of the text.
    pub version: u64,
    /// Lines without control characters except tabs.
    pub text: String,
}

/// The output of one command as the user would see it: a line that is
/// overwritten, such as a progress bar, has only its last content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    cleaner: Cleaner,
    /// The line that has not ended yet.
    line: String,
    head: VecDeque<OutputPart>,
    head_size: usize,
    tail: VecDeque<OutputPart>,
    tail_size: usize,
    /// Bytes left out between both.
    omitted: usize,
    /// Number of the line about the omitted part, set when the head is full.
    omitted_number: Option<u64>,
    next_number: u64,
    version: u64,
}

impl CommandOutput {
    fn push(&mut self, text: &str) {
        self.version += 1;
        let mut cleaner = std::mem::take(&mut self.cleaner);
        cleaner.clean(text, |action| match action {
            TextAction::Char(c) => {
                self.line.push(c);
                if self.line.len() >= CHUNK_SIZE {
                    self.commit();
                }
            }
            TextAction::NewLine => {
                self.line.push('\n');
                self.commit();
            }
            TextAction::LineStart => self.line.clear(),
            TextAction::Back => {
                self.line.pop();
            }
            TextAction::Style(_) => {}
        });
        self.cleaner = cleaner;
        self.trim();
    }

    /// Moves the line to the head, or to the tail when the head is full.
    fn commit(&mut self) {
        let mut line = std::mem::take(&mut self.line);
        if self.omitted_number.is_none() {
            let rest = line.split_off(line.floor_char_boundary(OUTPUT_LIMIT - self.head_size));
            self.head_size += line.len();
            Self::add(&mut self.head, &line, &mut self.next_number, self.version);
            if rest.is_empty() {
                return;
            }
            self.omitted_number = Some(self.next_number);
            self.next_number += 1;
            line = rest;
        }
        self.tail_size += line.len();
        Self::add(&mut self.tail, &line, &mut self.next_number, self.version);
        self.trim();
    }

    fn add(parts: &mut VecDeque<OutputPart>, text: &str, next_number: &mut u64, version: u64) {
        if text.is_empty() {
            return;
        }
        match parts.back_mut() {
            Some(part) if part.text.len() + text.len() <= CHUNK_SIZE => {
                part.text.push_str(text);
                part.version = version;
            }
            _ => {
                parts.push_back(OutputPart {
                    number: *next_number,
                    version,
                    text: text.to_string(),
                });
                *next_number += 1;
            }
        }
    }

    fn trim(&mut self) {
        let limit = OUTPUT_LIMIT.saturating_sub(self.line.len());
        while self.tail_size > limit
            && let Some(part) = self.tail.front_mut()
        {
            let removed = part.text.ceil_char_boundary(self.tail_size - limit);
            if removed == part.text.len() {
                self.tail.pop_front();
            } else {
                part.text.drain(..removed);
                part.version = self.version;
            }
            self.tail_size -= removed;
            self.omitted += removed;
        }
    }

    /// Returns the parts in display order, with a line about the omitted part.
    pub fn parts(&self) -> impl Iterator<Item = OutputPartRef<'_>> {
        let omitted = self
            .omitted_number
            .filter(|_| self.omitted > 0)
            .map(|number| OutputPartRef::Omitted { number, bytes: self.omitted });
        let line = (!self.line.is_empty())
            .then_some(OutputPartRef::Line { version: self.version, text: &self.line });
        self.head
            .iter()
            .map(OutputPartRef::Part)
            .chain(omitted)
            .chain(self.tail.iter().map(OutputPartRef::Part))
            .chain(line)
    }
}

/// A part of the output of a command in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputPartRef<'a> {
    Part(&'a OutputPart),
    /// Stands for the part that is not kept.
    Omitted {
        number: u64,
        bytes: usize,
    },
    /// The last line, which has not ended yet.
    Line {
        version: u64,
        text: &'a str,
    },
}

/// What an entry of a thread shows. All texts are without control characters.
#[derive(Debug, Clone, PartialEq)]
pub enum EntryContent {
    /// The task as Markdown.
    Prompt(String),
    /// Reasoning as Markdown.
    Reasoning(String),
    /// Text as Markdown.
    Text(String),
    /// A line about a tool call, a failure, a new attempt, an interruption or
    /// the start of a nested subagent.
    Title(TitleFormat),
    /// Why the call directly above failed or how long it took, on one line.
    /// Only in the layout `tool_layout`.
    Outcome(Category, String),
    /// Output that a tool has formatted, with styles.
    ToolOutput(String),
    /// Output of a command.
    CommandOutput(CommandOutput),
}

/// One entry of a thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Rises from entry to entry.
    pub id: u64,
    /// The content, which can grow while the entry is the last one.
    pub content: EntryContent,
}

/// How far a subagent is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    Running,
    Done,
    Failed,
}

impl ThreadState {
    /// The shapes differ, so that the state is visible without colors.
    fn symbol(self) -> (&'static str, Tone) {
        match self {
            Self::Running => ("● ", Tone::Active),
            Self::Done => ("✓ ", Tone::Muted),
            Self::Failed => ("✗ ", Tone::Error),
        }
    }
}

/// One run of a subagent.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentThread {
    /// The thread itself.
    pub id: ThreadId,
    /// The thread that has started it.
    pub parent: ThreadId,
    /// Name of the agent for display.
    pub agent: String,
    /// Its place among the subagents, only in the tool layout.
    pub number: Option<String>,
    /// The task on one line.
    pub task: String,
    /// Whether it is a copy of its caller.
    pub is_fork: bool,
    /// How far it is.
    pub state: ThreadState,
    /// When it has started.
    pub started_at: DateTime<Utc>,
    /// When it has ended.
    pub ended_at: Option<DateTime<Utc>>,
    /// Everything it has done, in this order.
    pub entries: Vec<Entry>,
    /// Number of subagents above it, 0 if main has started it.
    depth: usize,
    /// Holds only the size of the context and the speed.
    status: StatusLine,
    /// Whether the last entry can grow.
    is_open: bool,
    /// Number of entries before the last start or end of a tool call. The text
    /// after it is the current answer.
    answer_start: usize,
    cleaner: Cleaner,
    /// The running call, if its title has a header.
    call: Option<CallHeader>,
}

impl AgentThread {
    /// Returns how long it has worked.
    ///
    /// # Arguments
    ///
    /// * `now` - The current time
    pub fn elapsed(&self, now: DateTime<Utc>) -> std::time::Duration {
        (self.ended_at.unwrap_or(now) - self.started_at)
            .to_std()
            .unwrap_or_default()
    }

    /// Returns when the search has started that runs now, if there is one.
    pub fn search_started_at(&self) -> Option<DateTime<Utc>> {
        let call = self.call.as_ref()?;
        let is_search = call.kind == CallKind::Read && call.name == "Search";
        match &self.entries.last()?.content {
            EntryContent::Title(title) if is_search && title.header.as_ref() == Some(call) => {
                (self.state == ThreadState::Running).then_some(title.timestamp)
            }
            _ => None,
        }
    }

    fn ends_with_call(&self, call: &CallHeader) -> bool {
        let is_output = |content: &EntryContent| {
            matches!(
                content,
                EntryContent::ToolOutput(_) | EntryContent::CommandOutput(_)
            )
        };
        let mut contents = self.entries.iter().rev().map(|entry| &entry.content);
        let last = contents.find(|content| !is_output(content));
        matches!(last, Some(EntryContent::Title(title)) if title.header.as_ref() == Some(call))
    }

    /// Returns whether the last entry can still grow.
    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// Describes the thread on one line in the form of the status row: state,
    /// name, task, duration, context and speed. The task gets the columns that
    /// the others leave.
    ///
    /// # Arguments
    ///
    /// * `width` - The columns that the text can use
    /// * `now` - The current time
    /// * `is_selected` - Whether the name and the task stand out
    pub fn summary(&self, width: usize, now: DateTime<Utc>, is_selected: bool) -> String {
        let name = console::truncate_str(&self.agent, MAX_NAME_WIDTH, "…");
        let mut name = name.into_owned();
        if let Some(number) = &self.number {
            name = format!("{name} {number}");
        }
        if self.is_fork {
            name.push_str(" [Fork]");
        }
        let (name_tone, task_tone) = match (is_selected, self.state) {
            (true, _) => (Tone::Strong, Tone::Strong),
            (false, ThreadState::Running) => (Tone::Normal, Tone::Muted),
            (false, _) => (Tone::Muted, Tone::Muted),
        };
        let (symbol, symbol_tone) = self.state.symbol();
        let mut parts = vec![StatusPart::with_tone(symbol, symbol_tone, 10).then(name, name_tone)];
        if self.state == ThreadState::Failed {
            parts.push(StatusPart::with_tone("failed", Tone::Error, 9));
        }
        parts.push(StatusPart::new(format_elapsed_time(self.elapsed(now)), 8));
        parts.extend(self.status.parts().into_iter().map(StatusPart::quiet));

        let used = console::measure_text_width(&join_parts(&parts, usize::MAX));
        let separator = 3;
        let free = width.saturating_sub(used + separator);
        if free >= MIN_TASK_WIDTH && !self.task.is_empty() {
            let task = console::truncate_str(&self.task, free, "…");
            parts.insert(1, StatusPart::with_tone(task, task_tone, 1));
        }
        join_parts(&parts, width)
    }
}

/// The subagents of the current turn, without any input or output.
#[derive(Debug, Default)]
pub struct AgentThreads {
    /// As a tree: each one after the thread that has started it, and those with
    /// the same parent in the order of their start.
    threads: Vec<AgentThread>,
    selected: Option<ThreadId>,
    next_entry: u64,
    revision: u64,
    has_layout: bool,
    numbers: AgentNumbers,
}

impl AgentThreads {
    /// Creates an empty list.
    ///
    /// # Arguments
    ///
    /// * `has_layout` - Whether the experiment `tool_layout` is on
    pub fn new(has_layout: bool) -> Self {
        Self { has_layout, ..Default::default() }
    }

    /// Returns whether the experiment `tool_layout` is on.
    pub fn has_layout(&self) -> bool {
        self.has_layout
    }

    /// Takes over an event of a subagent. The start of a tool call is
    /// acknowledged at once, also for an unknown thread, because the subagent
    /// waits for it. Returns the line for the main screen if a subagent has
    /// started.
    ///
    /// # Arguments
    ///
    /// * `id` - The thread of the event
    /// * `event` - What happened in it
    /// * `now` - The current time
    pub fn apply(
        &mut self,
        id: ThreadId,
        event: SubagentEvent,
        now: DateTime<Utc>,
    ) -> Option<TitleFormat> {
        self.revision += 1;
        match event {
            SubagentEvent::Started { parent, agent, task, is_fork } => {
                if self.get(id).is_some() {
                    return None;
                }
                let title = started_title(&agent, &task, is_fork, now);
                let mut nested = title.clone();
                let number = self.has_layout.then(|| self.numbers.add(id, parent));
                if let Some(number) = &number {
                    let name = numbered_title(&agent, number, is_fork);
                    let header = CallHeader::new(CallKind::Agent, name);
                    nested.header = Some(header.parameters(clean(&task, false)));
                }
                self.push(parent, EntryContent::Title(nested));
                let (index, depth) = self.place_below(parent);
                let thread = AgentThread {
                    id,
                    parent,
                    agent: agent_name(&agent),
                    number,
                    task: one_line(&task),
                    is_fork,
                    state: ThreadState::Running,
                    started_at: now,
                    ended_at: None,
                    entries: Vec::new(),
                    depth,
                    status: StatusLine::default(),
                    is_open: false,
                    answer_start: 0,
                    cleaner: Cleaner::default(),
                    call: None,
                };
                self.threads.insert(index, thread);
                self.push(id, EntryContent::Prompt(clean(&task, false)));
                Some(title)
            }
            SubagentEvent::Response(response) => self.apply_response(id, *response, now),
            SubagentEvent::CommandOutput(text) => {
                self.append_output(id, &text);
                None
            }
            SubagentEvent::Finished { is_error } => {
                if let Some(thread) = self.get_mut(id) {
                    thread.is_open = false;
                    thread.ended_at = Some(now);
                    thread.state = if is_error {
                        ThreadState::Failed
                    } else {
                        ThreadState::Done
                    };
                }
                None
            }
        }
    }

    fn apply_response(
        &mut self,
        id: ThreadId,
        response: ChatResponse,
        now: DateTime<Utc>,
    ) -> Option<TitleFormat> {
        if let ChatResponse::ToolCallStart { notifier, .. } = &response {
            notifier.notify_one();
        }
        if response.is_empty() {
            return None;
        }
        match response {
            ChatResponse::TaskMessage { content } => match content {
                ChatResponseContent::ToolInput(title) => self.push_call(id, title),
                ChatResponseContent::ToolOutput(text) => {
                    self.push(id, EntryContent::ToolOutput(clean(&text, true)));
                }
                ChatResponseContent::Markdown { text, partial } => {
                    if !partial {
                        self.remove_answer(id);
                    }
                    self.append_text(id, &text, false);
                }
            },
            ChatResponse::TaskReasoning { content } => self.append_text(id, &content, true),
            ChatResponse::ToolCallStart { has_title, .. } => {
                if !has_title {
                    self.end_call(id);
                }
                self.end_answer(id);
            }
            ChatResponse::ToolCallEnd(result) => {
                self.end_call(id);
                // In the new layout the failure has already got its own title
                if result.is_error() && !self.has_layout {
                    self.push_title(id, failure_title(&result).timestamp(now));
                }
                self.end_answer(id);
            }
            ChatResponse::RetryAttempt { cause, .. } => {
                self.push_title(id, TitleFormat::error(cause.as_str()).timestamp(now));
            }
            ChatResponse::Interrupt { reason } => {
                self.push_title(id, interruption_title(&reason).timestamp(now));
            }
            ChatResponse::ContextUsage { tokens, context_window, .. } => {
                if let Some(thread) = self.get_mut(id) {
                    thread.status.tokens = Some(tokens);
                    thread.status.context_window = context_window;
                }
            }
            ChatResponse::GenerationSpeed { speed } => {
                if let Some(thread) = self.get_mut(id) {
                    thread.status.set_speed(speed);
                }
            }
            ChatResponse::Subagent { thread, event } => return self.apply(thread, event, now),
            // Not sent when the request has a thread
            ChatResponse::SubagentContextUsage { .. }
            | ChatResponse::SubagentGenerationSpeed { .. }
            | ChatResponse::SubagentFinished { .. }
            | ChatResponse::CommandOutput(_)
            // The output of the tool already shows these
            | ChatResponse::FileChanged(_)
            | ChatResponse::TodosChanged(_)
            | ChatResponse::TaskComplete => {}
        }
        None
    }

    fn push(&mut self, id: ThreadId, content: EntryContent) {
        let entry = Entry { id: self.next_entry, content };
        self.next_entry += 1;
        if let Some(thread) = self.get_mut(id) {
            thread.entries.push(entry);
            thread.is_open = false;
        }
    }

    fn push_title(&mut self, id: ThreadId, title: TitleFormat) {
        self.push(id, EntryContent::Title(clean_title(title)));
    }

    /// Adds the title of a call, or how it ended if that is what the title
    /// says.
    fn push_call(&mut self, id: ThreadId, mut title: TitleFormat) {
        let is_outcome = title.is_outcome();
        if self.has_layout
            && let Some(header) = title.header.as_mut()
            && let Some(thread) = self.get_mut(id)
        {
            if !is_outcome {
                thread.call = Some(header.clone());
            } else if header.kind != CallKind::Agent
                && let Some(call) = &thread.call
            {
                if thread.ends_with_call(call) {
                    let text = one_line(header.parameters.as_deref().unwrap_or_default());
                    return self.push(id, EntryContent::Outcome(title.category, text));
                }
                header.name = call.name.clone();
            }
        }
        self.push_title(id, title);
    }

    fn end_call(&mut self, id: ThreadId) {
        if let Some(thread) = self.get_mut(id) {
            thread.call = None;
        }
    }

    /// Adds a piece of text or reasoning to the last entry if it is of the same
    /// kind, otherwise to a new one.
    fn append_text(&mut self, id: ThreadId, text: &str, is_reasoning: bool) {
        let is_same = self.get(id).is_some_and(|thread| {
            thread.is_open
                && matches!(
                    (
                        thread.entries.last().map(|entry| &entry.content),
                        is_reasoning
                    ),
                    (Some(EntryContent::Reasoning(_)), true) | (Some(EntryContent::Text(_)), false)
                )
        });
        if !is_same {
            self.push(
                id,
                if is_reasoning {
                    EntryContent::Reasoning(String::new())
                } else {
                    EntryContent::Text(String::new())
                },
            );
        }
        let Some(thread) = self.get_mut(id) else {
            return;
        };
        if !is_same {
            thread.is_open = true;
            thread.cleaner = Cleaner::default();
        }
        if let Some(Entry {
            content: EntryContent::Reasoning(target) | EntryContent::Text(target),
            ..
        }) = thread.entries.last_mut()
        {
            thread.cleaner.append(target, text, false);
        }
    }

    fn append_output(&mut self, id: ThreadId, text: &str) {
        let is_same = self.get(id).is_some_and(|thread| {
            thread.is_open
                && matches!(
                    thread.entries.last().map(|entry| &entry.content),
                    Some(EntryContent::CommandOutput(_))
                )
        });
        if !is_same {
            self.push(id, EntryContent::CommandOutput(CommandOutput::default()));
        }
        let Some(thread) = self.get_mut(id) else {
            return;
        };
        thread.is_open = true;
        if let Some(Entry { content: EntryContent::CommandOutput(output), .. }) =
            thread.entries.last_mut()
        {
            output.push(text);
        }
    }

    /// Removes the pieces of the current answer, because its complete text
    /// follows.
    fn remove_answer(&mut self, id: ThreadId) {
        if let Some(thread) = self.get_mut(id) {
            let mut index = 0;
            let start = thread.answer_start;
            thread.entries.retain(|entry| {
                index += 1;
                index <= start || !matches!(entry.content, EntryContent::Text(_))
            });
            thread.is_open = false;
        }
    }

    fn end_answer(&mut self, id: ThreadId) {
        if let Some(thread) = self.get_mut(id) {
            thread.is_open = false;
            thread.answer_start = thread.entries.len();
        }
    }

    /// Returns a thread, or nothing for main and unknown threads.
    pub fn get(&self, id: ThreadId) -> Option<&AgentThread> {
        self.threads.iter().find(|thread| thread.id == id)
    }

    fn get_mut(&mut self, id: ThreadId) -> Option<&mut AgentThread> {
        self.threads.iter_mut().find(|thread| thread.id == id)
    }

    /// Returns whether no subagent has started in this turn.
    pub fn is_empty(&self) -> bool {
        self.threads.is_empty()
    }

    /// Returns a number that changes with each event.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns the selected thread.
    pub fn selected(&self) -> Option<ThreadId> {
        self.selected
    }

    /// Selects a thread, or none.
    pub fn select(&mut self, id: Option<ThreadId>) {
        self.selected = id.filter(|id| self.get(*id).is_some());
    }

    /// Moves the selection up. Without one it starts at the last thread, and
    /// above the first thread nothing is selected.
    pub fn select_up(&mut self) {
        self.selected = self.previous(self.selected);
    }

    /// Moves the selection down. Without one it starts at the first thread, and
    /// below the last thread nothing is selected.
    pub fn select_down(&mut self) {
        self.selected = self.next(self.selected);
    }

    /// Returns the thread before another one. Main is before the first and
    /// after the last one.
    ///
    /// # Arguments
    ///
    /// * `id` - The other thread, nothing for main
    pub fn previous(&self, id: Option<ThreadId>) -> Option<ThreadId> {
        let index = self.index(id).unwrap_or(self.threads.len());
        index
            .checked_sub(1)
            .and_then(|index| self.threads.get(index))
            .map(|thread| thread.id)
    }

    /// Returns the thread after another one. Main is before the first and after
    /// the last one.
    ///
    /// # Arguments
    ///
    /// * `id` - The other thread, nothing for main
    pub fn next(&self, id: Option<ThreadId>) -> Option<ThreadId> {
        let index = self.index(id).map_or(0, |index| index + 1);
        self.threads.get(index).map(|thread| thread.id)
    }

    /// Returns the number of a thread, starting with 1, and the number of all.
    pub fn place(&self, id: ThreadId) -> (usize, usize) {
        let number = self.index(Some(id)).map_or(0, |index| index + 1);
        (number, self.threads.len())
    }

    fn index(&self, id: Option<ThreadId>) -> Option<usize> {
        let id = id?;
        self.threads.iter().position(|thread| thread.id == id)
    }

    /// Returns the index and the depth for a new thread of a parent, after
    /// everything that the parent has already started.
    fn place_below(&self, parent: ThreadId) -> (usize, usize) {
        let Some(index) = self.index(Some(parent)) else {
            return (self.threads.len(), 0);
        };
        let depth = self.get(parent).map_or(0, |thread| thread.depth + 1);
        (index + 1 + self.below(index, depth).count(), depth)
    }

    /// Returns the threads that follow an index and are at least at a depth.
    fn below(&self, index: usize, depth: usize) -> impl Iterator<Item = &AgentThread> {
        self.threads
            .iter()
            .skip(index + 1)
            .take_while(move |thread| thread.depth >= depth)
    }

    /// Returns the lines of the tree before a thread. The outer levels are left
    /// out when they need more than a third of the width.
    fn branch(&self, index: usize, width: usize) -> String {
        let mut levels = Vec::new();
        let mut current = self.threads.get(index).map(|thread| (index, thread));
        while let Some((place, thread)) = current
            && thread.depth > 0
            && levels.len() < width / (3 * LEVEL_WIDTH)
        {
            let has_next = self
                .below(place, thread.depth)
                .any(|next| next.depth == thread.depth);
            levels.push(match (place == index, has_next) {
                (true, true) => "├─ ",
                (true, false) => "└─ ",
                (false, true) => "│  ",
                (false, false) => "   ",
            });
            current = self.index(Some(thread.parent)).zip(self.get(thread.parent));
        }
        levels.into_iter().rev().collect()
    }

    /// Removes all threads and the selection at the end of the turn.
    pub fn clear(&mut self) {
        self.threads.clear();
        self.numbers = AgentNumbers::default();
        self.selected = None;
        self.revision += 1;
    }

    /// Returns the rows for the panel below the status row: the selected thread
    /// or else the newest one, those around it in the tree, and the number of
    /// the others. A very low terminal has no rows.
    ///
    /// # Arguments
    ///
    /// * `size` - The columns and lines of the terminal
    /// * `now` - The current time
    pub fn rows(&self, size: (u16, u16), now: DateTime<Utc>) -> Vec<String> {
        let (width, height) = (usize::from(size.0), usize::from(size.1));
        let visible = MAX_ROWS.min(height.saturating_sub(RESERVED_LINES));
        if visible == 0 {
            return Vec::new();
        }
        let hidden = self.threads.len().saturating_sub(visible);
        let newest = || {
            let threads = self.threads.iter().enumerate();
            threads
                .max_by_key(|(_, thread)| thread.started_at)
                .map(|(index, _)| index)
        };
        let first = self
            .index(self.selected)
            .or_else(newest)
            .map_or(0, |index| index.saturating_sub(visible / 2).min(hidden));

        let width = max_row_width(width).saturating_sub(MARKER.len());
        let mut rows: Vec<_> = self
            .threads
            .iter()
            .enumerate()
            .skip(first)
            .take(visible)
            .map(|(index, thread)| {
                let is_selected = self.selected == Some(thread.id);
                let branch = self.branch(index, width);
                let free = width - console::measure_text_width(&branch);
                let summary = thread.summary(free, now, is_selected);
                let branch = branch.dimmed();
                if is_selected {
                    format!("{}{branch}{summary}", SELECTED_MARKER.green())
                } else {
                    format!("{MARKER}{branch}{summary}")
                }
            })
            .collect();
        if hidden > 0 {
            let more = join_parts(&[StatusPart::new(format!("+{hidden} more"), 1)], width);
            rows.push(format!("{MARKER}{more}"));
        }
        rows
    }
}

fn failure_title(result: &ToolResult) -> TitleFormat {
    let text: Vec<_> = result
        .output
        .values
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    TitleFormat::error(format!("{} failed", result.name)).sub_title(text.join("\n"))
}

fn interruption_title(reason: &InterruptionReason) -> TitleFormat {
    TitleFormat::action(match reason {
        InterruptionReason::MaxRequestPerTurnLimitReached { limit } => {
            format!("Maximum request ({limit}) per turn achieved")
        }
        InterruptionReason::MaxToolFailurePerTurnLimitReached { limit, .. } => {
            format!("Maximum tool failure limit ({limit}) reached for this turn")
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use forge_domain::{Cause, GenerationSpeed, TokenCount, ToolCallFull};
    use pretty_assertions::assert_eq;
    use tokio::sync::Notify;

    use super::*;

    fn time(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    fn started(task: &str) -> SubagentEvent {
        SubagentEvent::Started {
            parent: ThreadId::generate(),
            agent: AgentId::new("sage"),
            task: task.to_string(),
            is_fork: false,
        }
    }

    fn response(response: impl Into<ChatResponse>) -> SubagentEvent {
        SubagentEvent::Response(Box::new(response.into()))
    }

    fn markdown(text: &str, partial: bool) -> SubagentEvent {
        response(ChatResponseContent::Markdown { text: text.to_string(), partial })
    }

    fn reasoning(text: &str) -> SubagentEvent {
        response(ChatResponse::TaskReasoning { content: text.to_string() })
    }

    fn tool_start(notifier: &Arc<Notify>) -> SubagentEvent {
        response(ChatResponse::ToolCallStart {
            tool_call: ToolCallFull::new("shell"),
            notifier: notifier.clone(),
            has_title: false,
            needs_terminal: true,
        })
    }

    fn tool_end() -> SubagentEvent {
        response(ChatResponse::ToolCallEnd(
            ToolResult::new("shell").success("ok"),
        ))
    }

    /// Threads with one started subagent for each task, one second apart.
    fn fixture(tasks: &[&str]) -> (AgentThreads, Vec<ThreadId>) {
        let mut threads = AgentThreads::default();
        let ids = tasks
            .iter()
            .enumerate()
            .map(|(index, task)| {
                let id = ThreadId::generate();
                threads.apply(id, started(task), time(index as i64));
                id
            })
            .collect();
        (threads, ids)
    }

    /// The entries after the prompt.
    fn contents(threads: &AgentThreads, id: ThreadId) -> Vec<EntryContent> {
        threads
            .get(id)
            .unwrap()
            .entries
            .iter()
            .skip(1)
            .map(|entry| entry.content.clone())
            .collect()
    }

    fn output_text(threads: &AgentThreads, id: ThreadId) -> Vec<String> {
        contents(threads, id)
            .iter()
            .filter_map(|content| match content {
                EntryContent::CommandOutput(output) => Some(output),
                _ => None,
            })
            .map(|output| {
                output
                    .parts()
                    .map(|part| match part {
                        OutputPartRef::Part(part) => part.text.clone(),
                        OutputPartRef::Omitted { bytes, .. } => format!("<{bytes}>"),
                        OutputPartRef::Line { text, .. } => text.to_string(),
                    })
                    .collect()
            })
            .collect()
    }

    fn command_output(pieces: &[&str]) -> String {
        let (mut threads, ids) = fixture(&["task"]);
        for piece in pieces {
            threads.apply(
                ids[0],
                SubagentEvent::CommandOutput(piece.to_string()),
                time(1),
            );
        }
        output_text(&threads, ids[0]).concat()
    }

    fn plain_rows(threads: &AgentThreads, size: (u16, u16)) -> Vec<String> {
        threads
            .rows(size, time(10))
            .iter()
            .map(strip_ansi_escapes::strip_str)
            .collect()
    }

    #[test]
    fn test_apply_joins_pieces_of_the_same_kind() {
        let (mut fixture, ids) = fixture(&["task"]);

        for event in [
            reasoning("Let me "),
            reasoning("think"),
            markdown("The ans", true),
            markdown("wer\n", true),
            reasoning("Again"),
            markdown("End", true),
        ] {
            fixture.apply(ids[0], event, time(1));
        }

        let actual = contents(&fixture, ids[0]);
        let expected = vec![
            EntryContent::Reasoning("Let me think".to_string()),
            EntryContent::Text("The answer\n".to_string()),
            EntryContent::Reasoning("Again".to_string()),
            EntryContent::Text("End".to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_apply_replaces_pieces_with_the_complete_text() {
        let (mut fixture, ids) = fixture(&["task"]);
        let notifier = Arc::new(Notify::new());

        for event in [
            markdown("before the tool", true),
            tool_start(&notifier),
            tool_end(),
            markdown("one", true),
            reasoning("why"),
            markdown("two", true),
            markdown("one two", false),
        ] {
            fixture.apply(ids[0], event, time(1));
        }

        let actual = contents(&fixture, ids[0]);
        let expected = vec![
            EntryContent::Text("before the tool".to_string()),
            EntryContent::Reasoning("why".to_string()),
            EntryContent::Text("one two".to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_apply_shows_failures_attempts_and_interruptions() {
        let (mut fixture, ids) = fixture(&["task"]);
        let failure = ToolResult::new("shell").failure(anyhow::anyhow!("no such file"));

        for event in [
            response(TitleFormat::debug("Execute").sub_title("ls")),
            response(ChatResponse::ToolCallEnd(failure)),
            response(ChatResponse::RetryAttempt {
                cause: Cause::from(&anyhow::anyhow!("overloaded")),
                duration: std::time::Duration::from_secs(1),
            }),
            response(ChatResponse::Interrupt {
                reason: InterruptionReason::MaxRequestPerTurnLimitReached { limit: 7 },
            }),
        ] {
            fixture.apply(ids[0], event, time(1));
        }

        let actual: Vec<_> = contents(&fixture, ids[0])
            .into_iter()
            .map(|content| match content {
                EntryContent::Title(title) => {
                    format!("{} {}", title.title, title.sub_title.unwrap_or_default())
                }
                content => format!("{content:?}"),
            })
            .collect();
        assert_eq!(actual.len(), 4);
        assert_eq!(actual[0], "Execute ls");
        assert!(actual[1].starts_with("shell failed") && actual[1].contains("no such file"));
        assert!(actual[2].contains("overloaded"));
        assert_eq!(actual[3], "Maximum request (7) per turn achieved ");
    }

    #[tokio::test]
    async fn test_apply_acknowledges_tool_calls_of_all_threads() {
        let (mut fixture, ids) = fixture(&["task"]);
        let known = Arc::new(Notify::new());
        let unknown = Arc::new(Notify::new());

        fixture.apply(ids[0], tool_start(&known), time(1));
        fixture.apply(ThreadId::generate(), tool_start(&unknown), time(1));

        let limit = std::time::Duration::from_secs(1);
        assert!(tokio::time::timeout(limit, known.notified()).await.is_ok());
        assert!(
            tokio::time::timeout(limit, unknown.notified())
                .await
                .is_ok()
        );
    }

    #[test]
    fn test_apply_keeps_parallel_threads_apart() {
        let (mut fixture, ids) = fixture(&["one", "two"]);

        fixture.apply(ids[0], markdown("a", true), time(2));
        fixture.apply(ids[1], markdown("b", true), time(2));
        fixture.apply(ids[0], markdown("a", true), time(2));
        fixture.apply(ids[0], SubagentEvent::Finished { is_error: true }, time(5));

        let actual: Vec<_> = ids
            .iter()
            .map(|id| {
                let thread = fixture.get(*id).unwrap();
                (
                    contents(&fixture, *id),
                    thread.state,
                    thread.elapsed(time(9)).as_secs(),
                )
            })
            .collect();
        let text = |text: &str| vec![EntryContent::Text(text.to_string())];
        let expected = vec![
            (text("aa"), ThreadState::Failed, 5),
            (text("b"), ThreadState::Running, 8),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_apply_shows_a_nested_subagent_in_its_parent() {
        let (mut fixture, ids) = fixture(&["outer"]);
        let nested = ThreadId::generate();
        let event = SubagentEvent::Started {
            parent: ids[0],
            agent: AgentId::new("code-reviewer"),
            task: "look\n\x1b[31mat it".to_string(),
            is_fork: true,
        };

        let actual = fixture.apply(nested, event, time(3));

        let expected = TitleFormat::debug("CODE_REVIEWER [Fork]")
            .sub_title("look at it")
            .timestamp(time(3));
        assert_eq!(actual, Some(expected.clone()));
        assert_eq!(
            contents(&fixture, ids[0]),
            vec![EntryContent::Title(expected)]
        );
        assert_eq!(fixture.get(nested).unwrap().parent, ids[0]);
    }

    #[test]
    fn test_command_output_is_split_at_tool_calls() {
        let (mut fixture, ids) = fixture(&["task"]);
        let output = |text: &str| SubagentEvent::CommandOutput(text.to_string());
        let notifier = Arc::new(Notify::new());

        for event in [
            output("one\n"),
            output("two"),
            tool_end(),
            tool_start(&notifier),
            output("three"),
        ] {
            fixture.apply(ids[0], event, time(1));
        }

        let actual = output_text(&fixture, ids[0]);
        let expected = vec!["one\ntwo".to_string(), "three".to_string()];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_command_output_removes_control_sequences() {
        let fixture = [
            vec!["\x1b[31mred\x1b[0m\n"],
            vec!["\x1b", "[3", "1mred\x1b[", "0m\n"],
            vec!["\x1b]0;title\x07a\x1b]8;;http://x\x1b\\b"],
            vec!["10%\r", "50%\r100%\r\ndone\r\n"],
            vec!["\x1b[2J\x1b[1;1Ha\u{9b}2Kb\x1b(Bc\x07"],
            vec!["abc\x08d\te\u{202e}f"],
            vec!["\x1b]0;without an end\nnext"],
        ];

        let actual = fixture.map(|pieces| command_output(&pieces));

        let expected = [
            "red\n",
            "red\n",
            "ab",
            "100%\ndone\n",
            "abc",
            "abd\tef",
            "\nnext",
        ]
        .map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_command_output_keeps_start_and_end_of_multibyte_text() {
        // Three bytes for each character, so the limits are not on a boundary
        let line = format!("{}\n", "漢".repeat(33));
        let fixture = line.repeat(20_000);

        let actual = command_output(&[&fixture]);

        let (head, rest) = actual.split_once('<').unwrap();
        let (omitted, tail) = rest.split_once('>').unwrap();
        assert!(fixture.starts_with(head) && fixture.ends_with(tail));
        assert_eq!(
            head.len() + tail.len() + omitted.parse::<usize>().unwrap(),
            fixture.len()
        );
        assert!((OUTPUT_LIMIT - 3..=OUTPUT_LIMIT).contains(&head.len()));
        assert!((OUTPUT_LIMIT - 3..=OUTPUT_LIMIT).contains(&tail.len()));
    }

    #[test]
    fn test_command_output_below_the_limit_is_complete() {
        let fixture = "0123456789\n".repeat(2 * OUTPUT_LIMIT / 11);

        let actual = command_output(&[&fixture]);

        assert!(actual == fixture);
    }

    #[test]
    fn test_command_output_limits_a_line_without_end() {
        let fixture = "x".repeat(3 * OUTPUT_LIMIT);

        let actual = command_output(&[&fixture]).len();

        let expected = 2 * OUTPUT_LIMIT + format!("<{OUTPUT_LIMIT}>").len();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_selection_moves_over_all_threads() {
        let (mut fixture, ids) = fixture(&["1", "2", "3", "4", "5", "6", "7"]);
        let position =
            |threads: &AgentThreads| ids.iter().position(|id| threads.selected() == Some(*id));

        let mut actual = Vec::new();
        for _ in 0..8 {
            fixture.select_up();
            actual.push(position(&fixture));
        }
        for _ in 0..8 {
            fixture.select_down();
            actual.push(position(&fixture));
        }

        let up = [6, 5, 4, 3, 2, 1, 0].map(Some).into_iter().chain([None]);
        let down = [0, 1, 2, 3, 4, 5, 6].map(Some).into_iter().chain([None]);
        let expected: Vec<_> = up.chain(down).collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_next_and_previous_include_main() {
        let (fixture, ids) = fixture(&["1", "2"]);

        let actual = [
            fixture.next(None),
            fixture.next(Some(ids[0])),
            fixture.next(Some(ids[1])),
            fixture.previous(None),
            fixture.previous(Some(ids[1])),
            fixture.previous(Some(ids[0])),
        ];

        let expected = [
            Some(ids[0]),
            Some(ids[1]),
            None,
            Some(ids[1]),
            Some(ids[0]),
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_clear_removes_threads_and_selection() {
        let (mut fixture, ids) = fixture(&["1"]);
        fixture.select_up();

        fixture.clear();
        fixture.apply(ids[0], markdown("late", true), time(2));

        assert!(fixture.is_empty());
        assert_eq!(fixture.selected(), None);
        assert_eq!(plain_rows(&fixture, (80, 24)), Vec::<String>::new());
    }

    #[test]
    fn test_rows_show_state_and_statistics() {
        let (mut fixture, ids) = fixture(&["Find the callers", "Write the tests"]);
        for event in [
            response(ChatResponse::ContextUsage {
                tokens: TokenCount::Actual(12_300),
                compaction_limit: Some(100_000),
                context_window: Some(200_000),
            }),
            response(ChatResponse::GenerationSpeed { speed: Some(GenerationSpeed::Exact(62.0)) }),
            SubagentEvent::Finished { is_error: false },
        ] {
            fixture.apply(ids[0], event, time(4));
        }
        fixture.select(Some(ids[1]));

        let actual = [100, 70, 40, 20].map(|width| plain_rows(&fixture, (width, 24)).join("\n"));

        insta::assert_snapshot!(actual.join("\n\n"));
    }

    #[test]
    fn test_rows_are_a_window_around_the_selection() {
        let (mut fixture, ids) = fixture(&["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8"]);
        let mut shown = |selected: Option<usize>, height| -> String {
            fixture.select(selected.map(|index| ids[index]));
            plain_rows(&fixture, (80, height))
                .iter()
                .map(|row| row.split(" · ").nth(1).unwrap_or(row).trim())
                .collect::<Vec<_>>()
                .join(" ")
        };

        let actual = [
            shown(None, 24),
            shown(Some(0), 24),
            shown(Some(4), 24),
            shown(Some(7), 24),
            shown(None, 6),
            shown(Some(2), 5),
            shown(None, 4),
        ];

        let expected = [
            "t4 t5 t6 t7 t8 +3 more",
            "t1 t2 t3 t4 t5 +3 more",
            "t3 t4 t5 t6 t7 +3 more",
            "t4 t5 t6 t7 t8 +3 more",
            "t7 t8 +6 more",
            "t3 +7 more",
            "",
        ]
        .map(String::from);
        assert_eq!(actual, expected);
    }

    /// Starts subagents, each with the index of its parent, nothing for main.
    fn tree_fixture(parents: &[Option<usize>]) -> (AgentThreads, Vec<ThreadId>) {
        start_tree(AgentThreads::default(), parents)
    }

    fn start_tree(
        mut threads: AgentThreads,
        parents: &[Option<usize>],
    ) -> (AgentThreads, Vec<ThreadId>) {
        let mut ids: Vec<ThreadId> = Vec::new();
        for (index, parent) in parents.iter().enumerate() {
            let id = ThreadId::generate();
            let event = SubagentEvent::Started {
                parent: parent.map_or_else(ThreadId::generate, |parent| ids[parent]),
                agent: AgentId::new("sage"),
                task: format!("task {index}"),
                is_fork: false,
            };
            threads.apply(id, event, time(index as i64));
            ids.push(id);
        }
        (threads, ids)
    }

    /// The rows up to the task, without the statistics.
    fn tree_rows(threads: &AgentThreads, width: u16) -> Vec<String> {
        plain_rows(threads, (width, 24))
            .iter()
            .map(|row| row.split(" · ").take(2).collect::<Vec<_>>().join(" "))
            .collect()
    }

    #[test]
    fn test_rows_show_nested_subagents_as_a_tree() {
        let (fixture, _) = tree_fixture(&[None, None, Some(0), Some(2), Some(0)]);

        let actual = tree_rows(&fixture, 80);

        let expected = [
            "  ● SAGE task 0",
            "  ├─ ● SAGE task 2",
            "  │  └─ ● SAGE task 3",
            "  └─ ● SAGE task 4",
            "  ● SAGE task 1",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_rows_have_numbers_in_the_tool_layout() {
        let parents = [None, None, Some(1), Some(0), Some(3)];
        let (fixture, _) = start_tree(AgentThreads::new(true), &parents);

        let actual = tree_rows(&fixture, 80);

        let expected = [
            "  ● SAGE #1 task 0",
            "  └─ ● SAGE #1.1 task 3",
            "     └─ ● SAGE #1.1.1 task 4",
            "  ● SAGE #2 task 1",
            "  └─ ● SAGE #2.1 task 2",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_selection_follows_the_tree() {
        let (mut fixture, ids) = tree_fixture(&[None, None, Some(0), Some(2), Some(0)]);

        let actual: Vec<_> = (0..6)
            .map(|_| {
                fixture.select_down();
                ids.iter().position(|id| fixture.selected() == Some(*id))
            })
            .collect();

        let expected = [Some(0), Some(2), Some(3), Some(4), Some(1), None];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_rows_without_a_selection_include_the_newest_subagent() {
        let mut parents = vec![None; 9];
        parents.push(Some(0));
        let (fixture, _) = tree_fixture(&parents);

        let actual = tree_rows(&fixture, 80);

        let expected = [
            "  ● SAGE task 0",
            "  └─ ● SAGE task 9",
            "  ● SAGE task 1",
            "  ● SAGE task 2",
            "  ● SAGE task 3",
            "  +5 more",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_deep_tree_leaves_space_for_the_name() {
        let parents: Vec<_> = (0..5_usize).map(|index| index.checked_sub(1)).collect();
        let (fixture, _) = tree_fixture(&parents);

        let actual: Vec<_> = [80, 24, 6, 1, 0]
            .into_iter()
            .map(|width| plain_rows(&fixture, (width, 24)).pop().unwrap())
            .collect();

        assert!(actual[0].starts_with("           └─ ● SAGE · task 4"));
        assert!(actual[1].starts_with("  └─ ● SAGE"));
        assert!(
            actual
                .iter()
                .zip([80, 24, 6, 1, 0])
                .all(|(row, width)| console::measure_text_width(row)
                    <= max_row_width(width).max(MARKER.len()))
        );
    }

    #[test]
    fn test_rows_are_one_line_within_the_width() {
        let wide = format!("\x1b[2J{}", "漢字".repeat(30));
        let (fixture, _) = fixture(&[&wide, "a\r\nb\x1b]0;title\x07\tc 👩\u{200d}💻"]);

        let actual: Vec<_> = [100_u16, 60, 30, 12, 3, 1, 0]
            .into_iter()
            .flat_map(|width| {
                plain_rows(&fixture, (width, 24))
                    .into_iter()
                    .map(move |row| (usize::from(width), row))
            })
            .collect();

        assert!(actual.iter().all(|(width, row)| {
            !row.contains(char::is_control)
                && console::measure_text_width(row) <= max_row_width(*width).max(MARKER.len())
        }));
        assert!(actual[1].1.contains("a b c 👩💻"));
    }
}
