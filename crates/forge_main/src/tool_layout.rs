//! The experimental layout `tool_layout`: a header for each call and
//! everything that belongs to it below the header.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use derive_setters::Setters;
use forge_domain::{
    CallHeader, CallKind, Category, ChatResponse, ChatResponseContent, SubagentEvent, ThreadId,
    TitleFormat, detail_prefix, format_duration,
};
use nu_ansi_term::{Color, Style};

use crate::agent_threads::{
    AgentNumbers, Cleaner, TextAction, agent_name, clean, numbered_title, one_line,
};
use crate::agent_view::{WrapMode, wrap_all};
use crate::file_link::{file_url, has_links, hyperlink};
use crate::utils::format_period;

/// Lines of a prompt that are shown without `--verbose`.
const MAX_LINES: usize = 3;
const MIN_PARAMETER_WIDTH: usize = 12;
/// The same for every kind of call, so that it always means the input.
const PARAMETER_COLOR: Color = Color::Cyan;
const MAX_STYLE_SIZE: usize = 256;
const RESET_STYLE: &str = "\x1b[0m";

fn hidden_lines(count: usize) -> String {
    let unit = if count == 1 { "line" } else { "lines" };
    format!("… +{count} {unit}")
}

/// Returns the rows of a title in the agent view, where each agent has its own
/// screen and nothing is indented.
///
/// # Arguments
///
/// * `title` - The title of a call or another message
/// * `width` - Columns that the rows can use
pub(crate) fn title_rows(title: &TitleFormat, width: usize) -> Vec<String> {
    // The layout leaves the last column free, which `width` does not contain
    let columns = width + 1;
    let mut layout = ToolLayout::default();
    let is_failure = matches!(title.category, Category::Error | Category::Blocked);
    let text = match title.header.clone() {
        Some(mut header) if header.kind == CallKind::Agent && !is_failure => {
            let task = header.parameters.take().unwrap_or_default();
            layout.start_agent(0, header, &task, columns)
        }
        _ => layout.show_title(None, title, columns),
    };
    wrap_all(&text, width, WrapMode::Words)
}

/// Returns the rows below a call in the agent view that tell how it ended.
///
/// # Arguments
///
/// * `category` - Whether the call failed
/// * `text` - Why it failed or how long it took, on one line
/// * `width` - Columns that the rows can use
pub(crate) fn outcome_rows(category: &Category, text: &str, width: usize) -> Vec<String> {
    let text = ToolLayout::default().outcome_line(0, category, text);
    wrap_all(&text, width, WrapMode::Words)
}

/// Returns the last rows of a subagent in the agent view: how long it took,
/// when it started and when it ended.
///
/// # Arguments
///
/// * `is_failure` - Whether the subagent failed
/// * `started_at` - When it started
/// * `ended_at` - When it ended
/// * `width` - Columns that the rows can use
pub(crate) fn end_rows(
    is_failure: bool,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    width: usize,
) -> Vec<String> {
    let layout = ToolLayout::default().started_at(started_at);
    let text = layout.end_line(is_failure, ended_at, None, width + 1);
    wrap_all(&text, width, WrapMode::Words)
}

/// Returns the rows of output below its call in the agent view.
///
/// # Arguments
///
/// * `output` - The output, which can have styles
/// * `width` - Columns that the rows can use
pub(crate) fn output_rows(output: &str, width: usize) -> Vec<String> {
    let prefix = detail_prefix(0);
    let used = console::measure_text_width(&prefix);
    if width < used + MIN_PARAMETER_WIDTH {
        return wrap_all(output, width, WrapMode::Characters);
    }
    wrap_all(output, width - used, WrapMode::Characters)
        .iter()
        .map(|row| format!("{prefix}{row}").trim_end().to_string())
        .collect()
}

struct Subagent {
    depth: usize,
    name: String,
}

/// Turns the events of calls into text. It remembers the last header, so that
/// output never seems to belong to the call of another agent.
#[derive(Setters)]
pub struct ToolLayout {
    /// Whether nothing is shortened.
    is_verbose: bool,
    with_colors: bool,
    /// Whether paths link to their files.
    with_links: bool,
    /// Whether the agent view shows the calls of the subagents.
    has_agent_view: bool,
    /// When the turn has started.
    started_at: DateTime<Utc>,
    #[setters(skip)]
    subagents: HashMap<ThreadId, Subagent>,
    #[setters(skip)]
    numbers: AgentNumbers,
    /// Running call of each agent, the main agent is `None`.
    #[setters(skip)]
    calls: HashMap<Option<ThreadId>, CallHeader>,
    /// Whose call the last header describes.
    #[setters(skip)]
    last_header: Option<Option<ThreadId>>,
    /// Whether the next header needs an empty line above.
    #[setters(skip)]
    needs_gap: bool,
    /// Whether the last text is about a call.
    #[setters(skip)]
    follows_call: bool,
}

impl Default for ToolLayout {
    fn default() -> Self {
        Self {
            is_verbose: false,
            with_colors: colored::control::SHOULD_COLORIZE.should_colorize(),
            with_links: has_links(),
            has_agent_view: false,
            started_at: Utc::now(),
            subagents: HashMap::new(),
            numbers: AgentNumbers::default(),
            calls: HashMap::new(),
            last_header: None,
            needs_gap: false,
            follows_call: false,
        }
    }
}

impl ToolLayout {
    /// Returns whether the agent view shows the calls of the subagents.
    pub fn is_agent_view(&self) -> bool {
        self.has_agent_view
    }

    /// Takes over an event and returns the text to print for it, without the
    /// last line end. Events that are not about calls return nothing.
    ///
    /// # Arguments
    ///
    /// * `event` - The event of the main agent or of a subagent
    /// * `width` - Columns of the terminal
    pub fn show(&mut self, event: &ChatResponse, width: usize) -> Option<String> {
        match event {
            ChatResponse::Subagent { thread, event } => match event {
                SubagentEvent::Started { parent, agent, task, is_fork } => {
                    let number = self.numbers.add(*thread, *parent);
                    let title = numbered_title(agent, &number, *is_fork);
                    let depth = self.subagents.get(parent).map_or(0, |parent| parent.depth);
                    let header = CallHeader::new(CallKind::Agent, title);
                    let text = self.start_agent(depth, header, task, width);
                    let name = format!("{} {number}", agent_name(agent));
                    self.subagents
                        .insert(*thread, Subagent { depth: depth + 1, name });
                    Some(text)
                }
                SubagentEvent::Finished { .. } => {
                    self.subagents.remove(thread);
                    self.calls.remove(&Some(*thread));
                    self.needs_gap = true;
                    None
                }
                SubagentEvent::Response(event) => self.show_event(Some(*thread), event, width),
                SubagentEvent::CommandOutput(_) => None,
            },
            event => self.show_event(None, event, width),
        }
    }

    /// Returns the last header of the turn: how long it took, when it started
    /// and ended, and the id of its conversation.
    ///
    /// # Arguments
    ///
    /// * `id` - The id of the conversation
    /// * `now` - The current time
    /// * `width` - Columns of the terminal
    pub fn finish(&mut self, id: &str, now: DateTime<Utc>, width: usize) -> String {
        let gap = self.gap();
        format!("{gap}{}", self.end_line(false, now, Some(id), width))
    }

    fn end_line(
        &self,
        is_failure: bool,
        now: DateTime<Utc>,
        id: Option<&str>,
        width: usize,
    ) -> String {
        let duration = format_duration((now - self.started_at).to_std().unwrap_or_default());
        let (name, look) = if is_failure {
            let name = format!("Failed after {duration}");
            (name, Look::new("✗", Color::Red))
        } else {
            let name = format!("Finished in {duration}");
            (name, Look::new("●", Color::Cyan))
        };
        let header =
            CallHeader::new(CallKind::Read, name).parameters(format_period(self.started_at, now));
        let (mut text, mut rest) = self.header_line(0, look, &header, None, None, width);
        rest.extend(id.map(str::to_string));
        self.push_parameters(&mut text, 0, &rest, look.text);
        text
    }

    fn show_event(
        &mut self,
        source: Option<ThreadId>,
        event: &ChatResponse,
        width: usize,
    ) -> Option<String> {
        match event {
            ChatResponse::TaskMessage { content } => match content {
                ChatResponseContent::ToolInput(title) => {
                    Some(self.show_title(source, title, width))
                }
                ChatResponseContent::ToolOutput(text) => self.show_output(source, text, width),
                ChatResponseContent::Markdown { .. } => {
                    self.needs_gap = true;
                    std::mem::take(&mut self.follows_call).then(String::new)
                }
            },
            ChatResponse::TaskReasoning { content } if !content.trim().is_empty() => {
                // Its block already ends with an empty line
                self.needs_gap = false;
                self.follows_call = false;
                None
            }
            ChatResponse::ToolCallStart { has_title: false, .. } | ChatResponse::ToolCallEnd(_) => {
                self.calls.remove(&source);
                None
            }
            _ => None,
        }
    }

    fn start_agent(
        &mut self,
        depth: usize,
        header: CallHeader,
        task: &str,
        width: usize,
    ) -> String {
        self.follows_call = true;
        let look = Look::of(header.kind);
        let mut text = self.gap().to_string();
        text.push_str(&self.header_line(depth, look, &header, None, None, width).0);

        let task = clean(task, false);
        let mut rows = wrap_all(task.trim(), detail_width(depth, width), WrapMode::Words);
        rows.retain(|row| !row.trim().is_empty());
        let hidden = match self.is_verbose {
            true => 0,
            false => rows.len().saturating_sub(MAX_LINES),
        };
        rows.truncate(rows.len() - hidden);
        self.push_parameters(&mut text, depth, &rows, look.text);
        if hidden > 0 {
            self.push_parameters(&mut text, depth, &[hidden_lines(hidden)], Style::new());
        }
        self.last_header = None;
        self.needs_gap = true;
        text
    }

    fn show_title(
        &mut self,
        source: Option<ThreadId>,
        title: &TitleFormat,
        width: usize,
    ) -> String {
        self.follows_call = true;
        let depth = self.depth(source);
        let is_message = title
            .header
            .as_ref()
            .is_some_and(|header| header.kind == CallKind::User);
        let is_call = title.header.is_some() && !is_message;
        let mut header = title.header.clone().unwrap_or_else(|| CallHeader {
            kind: CallKind::Mcp,
            name: title.title.clone(),
            parameters: title.sub_title.clone(),
        });

        let is_outcome = title.is_outcome() && is_call;
        // A failed agent is reported by its caller, whose last call it is not
        if is_outcome
            && header.kind != CallKind::Agent
            && let Some(call) = self.calls.get(&source)
        {
            if self.last_header == Some(source) {
                let text = one_line(header.parameters.as_deref().unwrap_or_default());
                self.needs_gap = true;
                return self.outcome_line(depth, &title.category, &text);
            }
            header.name = call.name.clone();
        }

        if is_message {
            header.name = format!("You · {}", header.name);
        }

        let mut look = match title.category {
            _ if is_message => Look::of(CallKind::User),
            Category::Error | Category::Completion => Look::of_outcome(&title.category),
            Category::Blocked => Look::new("⊘", Color::Yellow),
            Category::Warning => Look::new("⚠", Color::Yellow),
            _ if is_call => Look::of(header.kind),
            Category::Action => Look::new("●", Color::Yellow),
            Category::Info => Look::new("●", Color::White),
            Category::Debug => Look::new("●", Color::Cyan),
        };
        if is_call && !is_outcome {
            look.text = PARAMETER_COLOR.normal();
        }
        let mut text = self.gap().to_string();
        let agent = self.agent_label(source);
        let path = title.path.as_deref().filter(|_| self.with_links);
        let url = path.and_then(file_url);
        let (line, rest) = self.header_line(depth, look, &header, url.as_deref(), agent, width);
        text.push_str(&line);
        self.push_parameters(&mut text, depth, &rest, look.text);

        self.needs_gap = true;
        self.last_header = (is_call && header.kind != CallKind::Agent).then_some(source);
        if is_call && !is_outcome {
            self.calls.insert(source, header);
        }
        text
    }

    fn outcome_line(&self, depth: usize, category: &Category, text: &str) -> String {
        let indent = "  ".repeat(depth + 1);
        let look = Look::of_outcome(category);
        let text = self.paint(&format!("{} {text}", look.sign), look.color.normal());
        format!("{indent}{text}")
    }

    fn show_output(
        &mut self,
        source: Option<ThreadId>,
        output: &str,
        width: usize,
    ) -> Option<String> {
        let depth = self.depth(source);
        let details = self.styled_details(output, depth)?;
        let mut text = String::new();
        if self.last_header != Some(source) {
            let name = source
                .and_then(|thread| self.subagents.get(&thread))
                .map(|agent| agent.name.clone());
            let header = match (self.calls.get(&source).cloned(), name.clone()) {
                (Some(call), _) => Some(CallHeader { parameters: None, ..call }),
                (None, Some(name)) => Some(CallHeader::new(CallKind::Agent, name)),
                (None, None) => None,
            };
            if let Some(header) = header {
                let agent = name.filter(|name| *name != header.name);
                let look = Look::of(header.kind);
                let (line, _) = self.header_line(depth, look, &header, None, agent, width);
                text = format!("{}{line}\n", self.gap());
                self.last_header = Some(source);
            }
        }
        self.needs_gap = true;
        Some(text + &details)
    }

    fn depth(&self, source: Option<ThreadId>) -> usize {
        source
            .and_then(|thread| self.subagents.get(&thread))
            .map_or(0, |agent| agent.depth)
    }

    fn agent_label(&self, source: Option<ThreadId>) -> Option<String> {
        let agent = self.subagents.get(&source?)?;
        (self.subagents.len() > 1).then(|| agent.name.clone())
    }

    fn gap(&self) -> &'static str {
        if self.needs_gap { "\n" } else { "" }
    }

    fn paint(&self, text: &str, style: Style) -> String {
        if self.with_colors && !text.is_empty() {
            style.paint(text).to_string()
        } else {
            text.to_string()
        }
    }

    /// Adds rows whose style does not reach the prefix.
    fn push_parameters(&self, text: &mut String, depth: usize, rows: &[String], style: Style) {
        let prefix = detail_prefix(depth);
        for row in rows {
            text.push('\n');
            text.push_str(format!("{prefix}{}", self.paint(row, style)).trim_end());
        }
    }

    /// Returns the header and the rows of its parameters that do not fit.
    fn header_line(
        &self,
        depth: usize,
        look: Look,
        header: &CallHeader,
        url: Option<&str>,
        agent: Option<String>,
        width: usize,
    ) -> (String, Vec<String>) {
        let columns = width.saturating_sub(1);
        let indent = "  ".repeat(depth);
        let agent = agent.map(|agent| format!("{agent} · ")).unwrap_or_default();
        let name = one_line(&header.name);

        let used = console::measure_text_width(&format!("{indent}{} {agent}{name}", look.sign));
        let free = columns.saturating_sub(used + 2);
        let parameters = header.parameters.as_deref().unwrap_or_default();
        let (first, rest) = split_parameters(parameters, free, detail_width(depth, width));

        let link = |text: String| match url {
            Some(url) if !text.is_empty() => hyperlink(&text, url),
            _ => text,
        };
        let rest = rest.into_iter().map(link).collect();
        let first = if first.is_empty() {
            first
        } else {
            format!("  {}", link(self.paint(&first, look.text)))
        };
        let line = format!(
            "{indent}{} {agent}{}{first}",
            self.paint(look.sign, look.color.normal()),
            self.paint(&name, look.name),
        );
        (line, rest)
    }

    /// Puts each line behind the prefix, which never gets a style of the text.
    fn styled_details(&self, text: &str, depth: usize) -> Option<String> {
        let mut lines = vec![(String::new(), false)];
        let mut style = String::new();
        Cleaner::default().clean(text, |action| {
            let Some((line, has_text)) = lines.last_mut() else {
                return;
            };
            match action {
                TextAction::Char(c) => {
                    line.push(c);
                    *has_text |= !c.is_whitespace();
                }
                TextAction::NewLine => {
                    if !style.is_empty() {
                        line.push_str(RESET_STYLE);
                    }
                    lines.push((style.clone(), false));
                }
                TextAction::Style(new) if self.with_colors => {
                    line.push_str(&new);
                    if matches!(new.as_str(), "\x1b[m" | RESET_STYLE)
                        || style.len() > MAX_STYLE_SIZE
                    {
                        style.clear();
                    } else {
                        style.push_str(&new);
                    }
                }
                TextAction::Style(_) | TextAction::LineStart | TextAction::Back => {}
            }
        });
        if !style.is_empty()
            && let Some((line, _)) = lines.last_mut()
        {
            line.push_str(RESET_STYLE);
        }

        let start = lines.iter().position(|(_, has_text)| *has_text)?;
        let end = lines.iter().rposition(|(_, has_text)| *has_text)?;
        let mut details = String::new();
        let lines = lines.get(start..=end)?.iter();
        push_details(
            &mut details,
            depth,
            lines.map(|(line, has_text)| if *has_text { line.as_str() } else { "" }),
        );
        Some(details.trim_start_matches('\n').to_string())
    }
}

#[derive(Clone, Copy)]
struct Look {
    sign: &'static str,
    color: Color,
    name: Style,
    text: Style,
}

impl Look {
    fn new(sign: &'static str, color: Color) -> Self {
        Self { sign, color, name: Style::new().bold(), text: Style::new() }
    }

    fn of(kind: CallKind) -> Self {
        let color = match kind {
            CallKind::Read => Color::Cyan,
            CallKind::Change => Color::Green,
            CallKind::Remove | CallKind::Agent => Color::Magenta,
            CallKind::Run => Color::Blue,
            CallKind::Mcp => Color::White,
            CallKind::User => {
                let bold = Style::new().bold();
                // Inverse stands out with light and dark themes
                return Self {
                    sign: "❯",
                    color: Color::Default,
                    name: bold.reverse(),
                    text: bold,
                };
            }
        };
        Self { text: PARAMETER_COLOR.normal(), ..Self::new("●", color) }
    }

    fn of_outcome(category: &Category) -> Self {
        match category {
            Category::Completion => Self::new("✓", Color::Green),
            _ => Self::new("✗", Color::Red),
        }
    }
}

fn detail_width(depth: usize, width: usize) -> usize {
    let prefix = console::measure_text_width(&detail_prefix(depth));
    width.saturating_sub(prefix + 1).max(MIN_PARAMETER_WIDTH)
}

fn push_details<'a>(text: &mut String, depth: usize, lines: impl Iterator<Item = &'a str>) {
    let prefix = detail_prefix(depth);
    for line in lines {
        text.push('\n');
        text.push_str(format!("{prefix}{line}").trim_end());
    }
}

/// Splits parameters into the part for the header and the rows below it.
fn split_parameters(text: &str, first_width: usize, width: usize) -> (String, Vec<String>) {
    let text = clean(text, false).replace('\t', "    ");
    let text = text.trim();
    let (line, others) = text.split_once('\n').unwrap_or((text, ""));
    let line = line.trim_end();
    if others.is_empty() && console::measure_text_width(line) <= first_width {
        return (line.to_string(), Vec::new());
    }

    let mut first = String::new();
    if first_width >= MIN_PARAMETER_WIDTH {
        // Place for the sign that more follows
        first = wrap_all(line, first_width - 2, WrapMode::Words)
            .into_iter()
            .next()
            .unwrap_or_default();
    }
    let rest = line
        .strip_prefix(first.as_str())
        .unwrap_or(line)
        .trim_start();
    let rows = [rest, others]
        .into_iter()
        .filter(|text| !text.is_empty())
        .flat_map(|text| wrap_all(text, width, WrapMode::Words))
        .collect();
    let first = format!("{} …", first.trim_end()).trim_start().to_string();
    (first, rows)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use forge_domain::{AgentId, ToolCallFull, ToolResult};
    use pretty_assertions::assert_eq;

    use super::*;

    const WIDTH: usize = 61;

    fn title(kind: CallKind, name: &str, parameters: &str) -> ChatResponse {
        TitleFormat::debug("old")
            .header(CallHeader::new(kind, name).parameters(parameters))
            .into()
    }

    fn failure(kind: CallKind, name: &str, reason: &str) -> ChatResponse {
        TitleFormat::error(name).sub_title(reason).kind(kind).into()
    }

    fn completion(text: &str) -> ChatResponse {
        TitleFormat::completion("Execute")
            .sub_title(text)
            .kind(CallKind::Run)
            .into()
    }

    fn output(text: &str) -> ChatResponse {
        ChatResponseContent::ToolOutput(text.to_string()).into()
    }

    fn call_start(has_title: bool) -> ChatResponse {
        ChatResponse::ToolCallStart {
            tool_call: ToolCallFull::new("shell"),
            notifier: Arc::default(),
            has_title,
            needs_terminal: true,
        }
    }

    fn started(thread: ThreadId, parent: ThreadId, agent: &str, task: &str) -> ChatResponse {
        let event = SubagentEvent::Started {
            parent,
            agent: AgentId::new(agent),
            task: task.to_string(),
            is_fork: false,
        };
        ChatResponse::Subagent { thread, event }
    }

    fn finished(thread: ThreadId) -> ChatResponse {
        let event = SubagentEvent::Finished { is_error: false };
        ChatResponse::Subagent { thread, event }
    }

    fn within(thread: ThreadId, event: ChatResponse) -> ChatResponse {
        let event = SubagentEvent::Response(Box::new(event));
        ChatResponse::Subagent { thread, event }
    }

    fn plain() -> ToolLayout {
        ToolLayout::default().with_colors(false)
    }

    fn show(mut layout: ToolLayout, events: impl IntoIterator<Item = ChatResponse>) -> String {
        events
            .into_iter()
            .filter_map(|event| layout.show(&event, WIDTH))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_output_stands_below_its_header() {
        let fixture = [
            title(CallKind::Read, "Read", "src/auth.rs"),
            title(CallKind::Mcp, "search", ""),
            output("\nfirst\n\n  second\n"),
            title(CallKind::Read, "Read", "src/lib.rs"),
        ];

        let actual = show(plain(), fixture);

        let expected = "\
● Read  src/auth.rs

● search
  │ first
  │
  │   second

● Read  src/lib.rs";
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[test]
    fn test_each_row_of_a_path_is_a_link() {
        let path = "src/a directory with a long name/another one/and a file.rs";
        let fixture: ChatResponse = TitleFormat::debug("Read")
            .sub_title(path)
            .path(format!("/w/{path}"))
            .kind(CallKind::Read)
            .into();

        let actual = [true, false].map(|with_links| {
            let text = show(plain().with_links(with_links), [fixture.clone()]);
            let rows: Vec<_> = text
                .lines()
                .map(|row| row.matches("\u{1b}]8;;").count())
                .collect();
            (rows, console::strip_ansi_codes(&text).to_string())
        });

        let text = "\
● Read  src/a directory with a long name/another one/and a …
  │ file.rs";
        let expected = [
            (vec![2, 2], text.to_string()),
            (vec![0, 0], text.to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_long_command_continues_below_the_header() {
        let fixture = [title(
            CallKind::Run,
            "Execute",
            "cargo test -p forge_app --all-features -- --nocapture one two\n  echo done",
        )];

        let actual = show(plain(), fixture);

        let expected = "\
● Execute  cargo test -p forge_app --all-features -- …
  │ --nocapture one two
  │   echo done";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_failure_stands_below_its_call() {
        let fixture = [
            call_start(false),
            title(CallKind::Run, "Execute", "cargo test"),
            call_start(true),
            failure(CallKind::Run, "Execute", "exit code 101"),
        ];

        let actual = show(plain(), fixture);

        let expected = "\
● Execute  cargo test
  ✗ exit code 101";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_time_of_a_command_stands_below_its_output() {
        let fixture = [
            title(CallKind::Run, "Execute", "make"),
            output("built"),
            completion("took 42s"),
            title(CallKind::Read, "Read", "a.rs"),
        ];

        let actual = show(plain(), fixture);

        let expected = "\
● Execute  make
  │ built
  ✓ took 42s

● Read  a.rs";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_outcome_has_its_own_colour() {
        let call = title(CallKind::Run, "Execute", "make");
        let fixture = [
            completion("took 42s"),
            failure(CallKind::Run, "Execute", "exit code 2"),
        ];

        let actual = fixture.map(|outcome| {
            let mut layout = plain().with_colors(true);
            layout.show(&call, WIDTH);
            layout.show(&outcome, WIDTH).unwrap()
        });

        let expected = [
            format!("  {}", Color::Green.paint("✓ took 42s")),
            format!("  {}", Color::Red.paint("✗ exit code 2")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_failure_without_a_call_has_its_own_header() {
        let fixture = [
            title(CallKind::Read, "Read", "a.rs"),
            ChatResponse::ToolCallEnd(ToolResult::new("read")),
            call_start(false),
            failure(CallKind::Run, "patch", "not found"),
        ];

        let actual = show(plain(), fixture);

        let expected = "\
● Read  a.rs

✗ patch  not found";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_blocked_call_shows_the_reason() {
        let fixture = TitleFormat::error("old")
            .header(CallHeader::new(CallKind::Run, "Execute").parameters("rm a"))
            .category(Category::Blocked);

        let actual = show(plain(), [fixture.into(), output("Not allowed")]);

        let expected = "\
⊘ Execute  rm a
  │ Not allowed";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_calls_of_subagents_are_indented() {
        let [main, child, nested] = [(); 3].map(|_| ThreadId::generate());
        let fixture = [
            started(child, main, "code-reviewer", "one\ntwo\nthree\nfour\nfive"),
            within(child, title(CallKind::Read, "Read", "a.rs")),
            started(nested, child, "helper", "Look"),
            within(nested, title(CallKind::Read, "Read", "b.rs")),
            finished(nested),
            within(child, title(CallKind::Mcp, "search", "")),
            within(child, output("found")),
            finished(child),
            failure(CallKind::Agent, "CODE_REVIEWER [Agent]", "no connection"),
        ];

        let actual = show(plain(), fixture);

        let expected = "\
● CODE_REVIEWER #1 [Agent]
  │ one
  │ two
  │ three
  │ … +2 lines

  ● Read  a.rs

  ● HELPER #1.1 [Agent]
    │ Look

    ● HELPER #1.1 · Read  b.rs

  ● search
    │ found

✗ CODE_REVIEWER [Agent]  no connection";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parallel_subagents_are_named() {
        let [main, a, b] = [(); 3].map(|_| ThreadId::generate());
        let mut fixture = plain();
        for event in [started(a, main, "a", "x"), started(b, main, "b", "y")] {
            fixture.show(&event, WIDTH);
        }
        let events = [
            within(a, title(CallKind::Run, "Execute", "make")),
            within(b, title(CallKind::Run, "Execute", "test")),
            within(a, failure(CallKind::Run, "Execute", "exit code 2")),
            within(b, completion("took 42s")),
        ];

        let actual = show(fixture, events);

        let expected = "
  ● A #1 · Execute  make

  ● B #2 · Execute  test

  ✗ A #1 · Execute  exit code 2

  ✓ B #2 · Execute  took 42s";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_agent_view_shows_who_has_started_a_subagent() {
        let [main, a, b, c, d, e] = [(); 6].map(|_| ThreadId::generate());
        let fixture = [
            started(a, main, "muse", "Security"),
            started(b, main, "muse", "Speed"),
            started(c, b, "sage", "Benchmarks"),
            started(d, a, "sage", "Network"),
            started(e, a, "sage", "Secrets"),
        ];

        let actual = show(plain().has_agent_view(true), fixture);

        let expected = "\
● MUSE #1 [Agent]
  │ Security

● MUSE #2 [Agent]
  │ Speed

  ● SAGE #2.1 [Agent]
    │ Benchmarks

  ● SAGE #1.1 [Agent]
    │ Network

  ● SAGE #1.2 [Agent]
    │ Secrets";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_output_after_the_header_of_another_agent_repeats_the_call() {
        let [main, a, b] = [(); 3].map(|_| ThreadId::generate());
        let mut fixture = plain();
        for event in [
            started(a, main, "a", "x"),
            started(b, main, "b", "y"),
            within(a, title(CallKind::Mcp, "search", "query")),
            within(b, title(CallKind::Read, "Read", "b.rs")),
        ] {
            fixture.show(&event, WIDTH);
        }

        let actual = fixture.show(&within(a, output("found")), WIDTH).unwrap();

        let expected = "
  ● A #1 · search
    │ found";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_empty_line_separates_the_answer_from_a_call() {
        let answer = |text: &str| {
            let text = text.to_string();
            ChatResponse::from(ChatResponseContent::Markdown { text, partial: true })
        };
        let mut fixture = plain();

        let actual = [
            answer("a"),
            title(CallKind::Read, "Read", "a.rs"),
            answer("b"),
            answer("c"),
        ]
        .map(|event| fixture.show(&event, WIDTH));

        let expected = [None, Some("\n● Read  a.rs"), Some(""), None];
        assert_eq!(actual.each_ref().map(Option::as_deref), expected);
    }

    #[test]
    fn test_verbose_shows_the_whole_prompt() {
        let threads = [(); 2].map(|_| ThreadId::generate());
        let fixture = started(threads[0], threads[1], "a", "1\n2\n3\n4\n5");

        let actual = show(plain().is_verbose(true), [fixture]).lines().count();

        let expected = 6;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_message_of_the_user_is_no_call() {
        let message = TitleFormat::info("Queued")
            .sub_title("use tabs, not spaces, and add a test for it, please")
            .kind(CallKind::User);
        let fixture = [
            title(CallKind::Run, "Execute", "ls"),
            message.into(),
            output("one"),
        ];

        let actual = show(plain(), fixture);

        let expected = "\
● Execute  ls

❯ You · Queued  use tabs, not spaces, and add a test for …
  │ it, please

● Execute
  │ one";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_message_of_the_user_stands_out() {
        let fixture = [TitleFormat::info("Delivered")
            .sub_title("use tabs")
            .kind(CallKind::User)
            .into()];

        let actual = show(ToolLayout::default().with_colors(true), fixture);

        let expected = "\x1b[39m❯\x1b[0m \x1b[1;7mYou · Delivered\x1b[0m  \x1b[1muse tabs\x1b[0m";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_input_differs_from_output() {
        let fixture = [
            title(CallKind::Run, "Execute", "make\necho done"),
            output("done"),
            title(CallKind::Mcp, "search", "query"),
        ];

        let actual = show(ToolLayout::default().with_colors(true), fixture);

        let expected = "\x1b[34m●\x1b[0m \x1b[1mExecute\x1b[0m  \x1b[36mmake …\x1b[0m
  │ \x1b[36mecho done\x1b[0m
  │ done

\x1b[37m●\x1b[0m \x1b[1msearch\x1b[0m  \x1b[36mquery\x1b[0m";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_colors_do_not_reach_the_prefix() {
        let fixture = [
            title(CallKind::Change, "Create", "a.rs"),
            output("\x1b[31mone\ntwo\x1b[0m"),
        ];

        let actual = show(ToolLayout::default().with_colors(true), fixture);

        let expected = "\x1b[32m●\x1b[0m \x1b[1mCreate\x1b[0m  \x1b[36ma.rs\x1b[0m\n  │ \x1b[31mone\x1b[0m\n  │ \x1b[31mtwo\x1b[0m";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_end_of_the_turn_shows_its_time() {
        let start = chrono::NaiveDate::from_ymd_opt(2026, 12, 31)
            .and_then(|date| date.and_hms_opt(20, 26, 46))
            .unwrap()
            .and_local_timezone(chrono::Local)
            .unwrap()
            .to_utc();
        let mut fixture = plain().started_at(start);
        fixture.show(&title(CallKind::Read, "Read", "a.rs"), WIDTH);

        let actual = fixture.finish("the-id", start + chrono::Duration::seconds(125), WIDTH);

        let expected = "
● Finished in 2m 5s  2026-12-31 20:26:46 – 20:28:51
  │ the-id";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_control_sequences_are_removed() {
        let threads = [(); 2].map(|_| ThreadId::generate());
        let fixture = [
            title(CallKind::Mcp, "a\x1b[2Jb", "c\x1b]0;title\x07d"),
            output("\x1b[31me\x1b[1A\x1b[0mf"),
            started(threads[0], threads[1], "a", "g\x1b[2Jh"),
        ];

        let actual = show(plain(), fixture);

        let expected = "\
● ab  cd
  │ ef

● A #1 [Agent]
  │ gh";
        assert_eq!(actual, expected);
    }
}
