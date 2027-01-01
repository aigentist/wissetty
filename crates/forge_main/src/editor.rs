use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use console::{measure_text_width, strip_ansi_codes};
use forge_api::Environment;
use nu_ansi_term::Style;
use rustyline::completion::{Completer, Pair};
use rustyline::config::{ColorMode, CompletionType, Config, Configurer};
use rustyline::error::ReadlineError as RustyReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::{Hint, Hinter, HistoryHinter};
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::{
    Cmd, ConditionalEventHandler, Context as RustylineContext, Editor, Event, EventContext,
    EventHandler, ExternalPrinter, Helper, KeyCode, KeyEvent, Modifiers, Movement,
    Prompt as RustylinePrompt, RepeatCount,
};

use super::completer::InputCompleter;
use super::shell::paste::{
    is_long_paste, needs_placeholder, normalise_line_breaks, placeholder, wrap_paths,
};
use crate::highlighter::ForgeHighlighter;
use crate::model::ForgeCommandManager;
use crate::pasted_image::paste_image;
use crate::prompt::ForgePrompt;

const HISTORY_CAPACITY: usize = 1024 * 1024;
const FOLLOW_UP_PROMPT: &str = ": ";
const FOLLOW_UP_HINT: &str = "next prompt | ESC - end";
/// How long the editor waits for the rest of a key sequence before it reads ESC
/// alone.
const ESCAPE_TIMEOUT_MS: u16 = 100;

/// Interactive terminal editor used by the Forge prompt.
pub struct ForgeEditor {
    editor: Editor<ForgeHelper, DefaultHistory>,
    history_file: PathBuf,
    pending_buffer: Option<String>,
    pastes: Arc<Mutex<LongPastes>>,
    images_dir: PathBuf,
    image_key: Arc<Mutex<Option<ImageKey>>>,
}

/// Collects pasted text and remembers it if it is long. The texts are kept
/// after the line is sent, because a line can come back from the history.
#[derive(Debug, Default)]
pub(crate) struct LongPastes {
    /// The text of a paste that has not ended yet
    pasted: Option<String>,
    /// Texts whose file paths are not attached
    texts: Vec<String>,
    /// The placeholders of the current prompt with their texts
    placeholders: Vec<(String, String)>,
    /// The results of the lines with a placeholder, by their complete text
    results: HashMap<String, ReadResult>,
}

impl LongPastes {
    /// Forgets the placeholders and a paste without an end.
    fn start_prompt(&mut self) {
        self.pasted = None;
        self.placeholders.clear();
    }

    /// Returns what the editor does for a key, or nothing for its default.
    fn handle_key(&mut self, key: KeyEvent, repeat: RepeatCount) -> Option<Cmd> {
        let Some(pasted) = self.pasted.as_mut() else {
            return match key {
                KeyEvent(KeyCode::BracketedPasteStart, _) => {
                    self.pasted = Some(String::new());
                    Some(Cmd::Noop)
                }
                KeyEvent(KeyCode::Enter, Modifiers::ALT) => Some(Cmd::Newline),
                KeyEvent(KeyCode::Char('K'), Modifiers::CTRL) => Some(Cmd::ClearScreen),
                _ => None,
            };
        };
        match key {
            KeyEvent(KeyCode::BracketedPasteEnd, _) => {
                let text = normalise_line_breaks(pasted);
                self.pasted = None;
                let shown = self.add(text);
                return Some(insert_once(shown, repeat));
            }
            KeyEvent(KeyCode::Char(c), Modifiers::NONE) => pasted.push(c),
            // The editor reads a control character as Ctrl and a letter
            KeyEvent(KeyCode::Char(c), Modifiers::CTRL) if c.is_ascii() => {
                pasted.push(char::from(c as u8 & 0x1f))
            }
            KeyEvent(KeyCode::Enter, Modifiers::NONE) => pasted.push('\r'),
            KeyEvent(KeyCode::Tab, Modifiers::NONE) => pasted.push('\t'),
            KeyEvent(KeyCode::Backspace, Modifiers::NONE) => pasted.push('\x08'),
            _ => {}
        }
        Some(Cmd::Noop)
    }

    /// Remembers a pasted text if it is long and returns what the line shows.
    pub(crate) fn add(&mut self, text: String) -> String {
        if is_long_paste(&text) {
            self.texts.push(text.trim().to_string());
        }
        if !needs_placeholder(&text) {
            return text;
        }
        let shown = placeholder(self.placeholders.len() + 1, &text);
        self.placeholders.push((shown.clone(), text));
        shown
    }

    /// Wraps the file paths of a line, except those in long pasted texts, and
    /// replaces the placeholders with their texts.
    pub(crate) fn wrap(&self, line: &str) -> String {
        let visible = self.texts.iter().map(|text| (text, text));
        let hidden = self.placeholders.iter().map(|(shown, text)| (shown, text));
        let found = visible
            .chain(hidden)
            .find_map(|(shown, text)| line.split_once(shown).map(|parts| (text, parts)));
        match found {
            Some((text, (left, right))) => {
                format!("{}{text}{}", self.wrap(left), self.wrap(right))
            }
            None => wrap_paths(line),
        }
    }

    /// Reads a line of the editor.
    pub(crate) fn read(&mut self, buffer: &str) -> ReadResult {
        let line = buffer.trim();
        if line.is_empty() {
            return ReadResult::Empty;
        }
        if let Some(result) = self.results.get(line) {
            return result.clone();
        }
        let text = self.wrap(line);
        // Without the wrapping, the path at the start of a long paste would
        // look like a `/` command
        let is_path_first = text.starts_with('/') && wrap_paths(line).starts_with("@[");
        if is_path_first || self.starts_with_placeholder(line) {
            self.remember_message(&text, text.clone());
            return ReadResult::Message(text);
        }
        if !self
            .placeholders
            .iter()
            .any(|(shown, _)| line.contains(shown))
        {
            return ReadResult::Success(text);
        }
        // A message with the same text must not become a command
        self.results
            .entry(text.trim().to_string())
            .or_insert_with(|| ReadResult::Success(text.clone()));
        ReadResult::Pasted { line: line.to_string(), text }
    }

    /// Returns whether a line starts with pasted text, which must not run
    /// anything.
    pub(crate) fn starts_with_placeholder(&self, line: &str) -> bool {
        self.placeholders
            .iter()
            .any(|(shown, _)| line.starts_with(shown))
    }

    /// Reads a line with this complete text as a message if it comes back.
    pub(crate) fn remember_message(&mut self, line: &str, message: String) {
        self.results
            .insert(line.trim().to_string(), ReadResult::Message(message));
    }
}

/// Inserts a text once. The editor repeats an insertion after ESC and a digit,
/// but not this replacement, which removes nothing.
fn insert_once(text: String, repeat: RepeatCount) -> Cmd {
    if repeat == 1 {
        Cmd::Insert(1, text)
    } else {
        Cmd::Replace(Movement::ViFirstPrint, Some(text))
    }
}

/// Attaches the image of the clipboard with Alt+V.
struct ImageKey {
    dir: PathBuf,
    /// Shows a message above the line
    messages: Sender<String>,
}

impl ImageKey {
    fn handle_key(&self, key: KeyEvent, repeat: RepeatCount) -> Option<Cmd> {
        if key != KeyEvent::alt('v') {
            return None;
        }
        Some(match paste_image(&self.dir) {
            Ok(reference) => insert_once(reference, repeat),
            Err(error) => {
                let _ = self.messages.send(format!("{error:#}"));
                Cmd::Noop
            }
        })
    }
}

/// Passes each key to the pastes and then to the key for images. It is bound to
/// all keys, because an exact binding would also run for a character in a
/// paste.
struct PasteHandler {
    pastes: Arc<Mutex<LongPastes>>,
    image_key: Arc<Mutex<Option<ImageKey>>>,
}

impl ConditionalEventHandler for PasteHandler {
    fn handle(&self, event: &Event, repeat: RepeatCount, _: bool, _: &EventContext) -> Option<Cmd> {
        let key = *event.get(0)?;
        let mut pastes = self.pastes.lock().expect("paste mutex poisoned");
        pastes.handle_key(key, repeat).or_else(|| {
            let image_key = self.image_key.lock().expect("image mutex poisoned");
            image_key.as_ref()?.handle_key(key, repeat)
        })
    }
}

/// Handles the keys of the line for a follow-up prompt, which only ESC ends.
struct FollowUpHandler(Arc<Mutex<LongPastes>>);

impl FollowUpHandler {
    /// Returns what the editor does for a key outside a paste, or nothing for
    /// its usual action.
    fn command(key: KeyEvent, line: &str) -> Option<Cmd> {
        match key {
            KeyEvent(KeyCode::Esc, _) if line.is_empty() => Some(Cmd::EndOfFile),
            KeyEvent(KeyCode::Esc, _) | KeyEvent(KeyCode::Char('C'), Modifiers::CTRL) => {
                Some(Cmd::Kill(Movement::WholeBuffer))
            }
            KeyEvent(KeyCode::Char('D'), Modifiers::CTRL) => Some(Cmd::Noop),
            KeyEvent(KeyCode::Enter, Modifiers::NONE)
            | KeyEvent(KeyCode::Char('J' | 'M'), Modifiers::CTRL)
                if line.trim().is_empty() =>
            {
                Some(Cmd::Noop)
            }
            _ => None,
        }
    }
}

impl ConditionalEventHandler for FollowUpHandler {
    fn handle(
        &self,
        event: &Event,
        repeat: RepeatCount,
        _: bool,
        context: &EventContext,
    ) -> Option<Cmd> {
        let key = *event.get(0)?;
        let mut pastes = self.0.lock().expect("paste mutex poisoned");
        let command = match pastes.pasted {
            Some(_) => None,
            None => Self::command(key, context.line()),
        };
        command.or_else(|| pastes.handle_key(key, repeat))
    }
}

/// Result of reading one prompt interaction from the terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadResult {
    /// A prompt or a command
    Success(String),
    /// A prompt that starts with a path or a placeholder and must not be read
    /// as a command
    Message(String),
    /// A prompt or a command with placeholders, as shown and with the complete
    /// text
    Pasted {
        line: String,
        text: String,
    },
    Empty,
    Continue,
    Exit,
}

impl ForgeEditor {
    /// Creates a new interactive editor with history, completion, and
    /// highlighting.
    pub fn new(
        env: Environment,
        custom_history_path: Option<PathBuf>,
        manager: Arc<ForgeCommandManager>,
    ) -> Self {
        let history_file = env.history_path(custom_history_path.as_ref());
        let images_dir = env.pasted_images_path();
        let pastes = Arc::new(Mutex::new(LongPastes::default()));
        let image_key = Arc::new(Mutex::new(None));
        let helper = ForgeHelper::new(env.cwd, manager);
        let config = Config::builder()
            .max_history_size(HISTORY_CAPACITY)
            .expect("rustyline history capacity should be valid")
            .completion_type(CompletionType::List)
            .completion_show_all_if_ambiguous(true)
            .color_mode(ColorMode::Forced)
            .enable_signals(true)
            .build();
        let mut editor = Editor::<ForgeHelper, DefaultHistory>::with_config(config)
            .expect("rustyline editor should initialize for an interactive terminal");
        editor.bind_sequence(
            Event::Any,
            EventHandler::Conditional(Box::new(PasteHandler {
                pastes: pastes.clone(),
                image_key: image_key.clone(),
            })),
        );
        editor.set_helper(Some(helper));
        let _ = editor.load_history(&history_file);
        Self {
            editor,
            history_file,
            pending_buffer: None,
            pastes,
            images_dir,
            image_key,
        }
    }

    /// Turns the key for images on or off.
    fn set_image_key(&mut self, is_on: bool) {
        let mut image_key = self.image_key.lock().expect("image mutex poisoned");
        if !is_on {
            *image_key = None;
        } else if image_key.is_none() {
            let (messages, received) = channel::<String>();
            // Without a terminal there are no keys and no messages
            if let Ok(mut printer) = self.editor.create_external_printer() {
                // The printer waits until the editor has shown the message
                // before, so the thread of the editor must not call it
                std::thread::spawn(move || {
                    for message in received {
                        let _ = printer.print(message);
                    }
                });
            }
            *image_key = Some(ImageKey { dir: self.images_dir.clone(), messages });
        }
    }

    /// Returns the long pastes, which know the texts of the placeholders.
    pub(crate) fn pastes(&self) -> MutexGuard<'_, LongPastes> {
        self.pastes.lock().expect("paste mutex poisoned")
    }

    fn normalize_result(&mut self, buffer: String) -> ReadResult {
        let result = self.pastes().read(&buffer);
        if let ReadResult::Success(text)
        | ReadResult::Message(text)
        | ReadResult::Pasted { text, .. } = &result
        {
            let _ = self.editor.add_history_entry(text.as_str());
            let _ = self.editor.save_history(&self.history_file);
        }
        result
    }

    /// Reads one logical input from the terminal.
    ///
    /// # Arguments
    /// * `prompt` - The prompt to show
    /// * `is_image_key` - Whether Alt+V attaches the image of the clipboard
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal cannot be read
    pub fn prompt(
        &mut self,
        prompt: &mut ForgePrompt,
        is_image_key: bool,
    ) -> anyhow::Result<ReadResult> {
        self.set_image_key(is_image_key);
        let prompt_text = render_prompt(prompt);
        let result = self.read_line(&prompt_text);
        prompt.refresh();
        result
    }

    /// Reads the next prompt of a program that otherwise ends. The result is
    /// [`ReadResult::Exit`] if the user ends it.
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal cannot be read
    pub fn follow_up(&mut self) -> anyhow::Result<ReadResult> {
        self.editor.set_keyseq_timeout(Some(ESCAPE_TIMEOUT_MS));
        // Ctrl+C must arrive as a key
        self.editor.set_enable_signals(false);
        self.editor.bind_sequence(
            Event::Any,
            EventHandler::Conditional(Box::new(FollowUpHandler(self.pastes.clone()))),
        );
        if let Some(helper) = self.editor.helper_mut() {
            helper.is_follow_up = true;
        }
        self.read_line(&ResponsivePrompt {
            raw: FOLLOW_UP_PROMPT.to_string(),
            styled: FOLLOW_UP_PROMPT.to_string(),
        })
    }

    fn read_line(&mut self, prompt: &ResponsivePrompt) -> anyhow::Result<ReadResult> {
        self.pastes().start_prompt();
        let initial = self.pending_buffer.take().unwrap_or_default();
        let readline = if initial.is_empty() {
            self.editor.readline(prompt)
        } else {
            self.editor.readline_with_initial(prompt, (&initial, ""))
        };

        match readline {
            Ok(buffer) => Ok(self.normalize_result(buffer)),
            Err(RustyReadlineError::Interrupted) => Ok(ReadResult::Continue),
            Err(RustyReadlineError::Eof) => Ok(ReadResult::Exit),
            Err(error) => Err(anyhow::anyhow!(ReadLineError(error))),
        }
    }

    /// Sets the buffer content to be pre-filled on the next prompt.
    pub fn set_buffer(&mut self, content: String) {
        self.pending_buffer = Some(content);
    }
}

#[derive(Debug, thiserror::Error)]
#[error("failed to read line from terminal: {0}")]
pub struct ReadLineError(RustyReadlineError);

fn render_prompt(prompt: &ForgePrompt) -> ResponsivePrompt {
    let left = prompt.render_prompt_left();
    let indicator = prompt.render_prompt_indicator();
    let right = prompt.render_prompt_right();
    let right = right.trim_start();

    // `raw` is what rustyline measures to position the cursor; `styled` is what
    // it prints. `raw` MUST be free of ANSI escapes: rustyline's Windows
    // console backend computes cursor columns by counting grapheme widths of
    // `raw` (it cannot interpret escape sequences and debug-asserts against
    // them), so any styling left in `raw` is counted as visible width and
    // pushes the cursor past where the text actually is. The left prompt and
    // indicator are styled via `nu_ansi_term`, so strip those codes for `raw`.
    // The right prompt is positioned off to the side with cursor save/restore
    // and is not part of the input-line geometry, so it is excluded from `raw`
    // entirely.
    if right.trim().is_empty() {
        let styled = format!("{left}{indicator}");
        let raw = strip_ansi_codes(&styled).into_owned();
        return ResponsivePrompt { raw, styled };
    }

    if let Some((first_line, remaining)) = left.split_once('\n') {
        let right = render_right_prompt(right);
        let raw = strip_ansi_codes(&format!("{first_line}\n{remaining}{indicator}")).into_owned();
        return ResponsivePrompt {
            raw,
            styled: format!("{first_line}{right}\n{remaining}{indicator}"),
        };
    }

    let right = render_right_prompt(right);
    let raw = strip_ansi_codes(&format!("{left}{indicator}")).into_owned();
    ResponsivePrompt { raw, styled: format!("{left}{right}{indicator}") }
}

fn render_right_prompt(right: &str) -> String {
    let width = measure_text_width(strip_ansi_codes(right).as_ref());
    format!("\x1b[s\x1b[999C\x1b[{width}D{right}\x1b[K\x1b[u")
}

struct ResponsivePrompt {
    raw: String,
    styled: String,
}

impl RustylinePrompt for ResponsivePrompt {
    fn raw(&self) -> &str {
        &self.raw
    }

    fn styled(&self) -> &str {
        &self.styled
    }
}

struct ForgeHelper {
    completer: Mutex<InputCompleter>,
    highlighter: ForgeHighlighter,
    hinter: HistoryHinter,
    is_follow_up: bool,
}

/// Dimmed text behind the cursor.
#[derive(Debug, PartialEq)]
enum PromptHint {
    /// The rest of an earlier line, which the right arrow inserts
    History(String),
    /// An explanation, which cannot be inserted
    Help(&'static str),
}

impl Hint for PromptHint {
    fn display(&self) -> &str {
        match self {
            Self::History(text) => text,
            Self::Help(text) => text,
        }
    }

    fn completion(&self) -> Option<&str> {
        match self {
            Self::History(text) => Some(text),
            Self::Help(_) => None,
        }
    }
}

impl ForgeHelper {
    fn new(cwd: PathBuf, command_manager: Arc<ForgeCommandManager>) -> Self {
        Self {
            completer: Mutex::new(InputCompleter::new(cwd, command_manager)),
            highlighter: ForgeHighlighter,
            hinter: HistoryHinter {},
            is_follow_up: false,
        }
    }
}

impl Helper for ForgeHelper {}

impl Completer for ForgeHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &RustylineContext<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let mut completer = self
            .completer
            .lock()
            .expect("input completer mutex poisoned");
        let suggestions = completer.complete(line, pos);
        let start = suggestions
            .iter()
            .map(|suggestion| suggestion.span.start)
            .min()
            .unwrap_or(pos);
        let pairs = suggestions
            .into_iter()
            .map(|suggestion| {
                let replacement = if suggestion.append_whitespace {
                    format!("{} ", suggestion.value)
                } else {
                    suggestion.value
                };
                Pair { display: replacement.clone(), replacement }
            })
            .collect();
        Ok((start, pairs))
    }
}

impl Hinter for ForgeHelper {
    type Hint = PromptHint;

    fn hint(&self, line: &str, pos: usize, ctx: &RustylineContext<'_>) -> Option<Self::Hint> {
        if self.is_follow_up && line.is_empty() {
            return Some(PromptHint::Help(FOLLOW_UP_HINT));
        }
        self.hinter.hint(line, pos, ctx).map(PromptHint::History)
    }
}

impl Highlighter for ForgeHelper {
    fn highlight<'l>(&self, line: &'l str, pos: usize) -> Cow<'l, str> {
        let styled = self.highlighter.highlight(line, pos);
        if styled.buffer.is_empty() {
            return Cow::Borrowed(line);
        }

        let default_style = Style::new();
        let mut rendered = String::with_capacity(line.len());
        for (style, text) in styled.buffer {
            if style == default_style {
                rendered.push_str(&text);
            } else {
                rendered.push_str(&style.paint(text).to_string());
            }
        }
        Cow::Owned(rendered)
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(Style::new().dimmed().paint(hint).to_string())
    }
}

impl Validator for ForgeHelper {}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    /// Sends the keys of a bracketed paste and returns the last command.
    fn paste(pastes: &mut LongPastes, text: &str, repeat: RepeatCount) -> Option<Cmd> {
        let key = |code| KeyEvent(code, Modifiers::NONE);
        pastes.handle_key(key(KeyCode::BracketedPasteStart), 1);
        for c in text.chars() {
            let actual = pastes.handle_key(KeyEvent::from(c), 1);
            assert_eq!(actual, Some(Cmd::Noop));
        }
        pastes.handle_key(key(KeyCode::BracketedPasteEnd), repeat)
    }

    fn log(first: &str) -> String {
        format!("{first}\n{}", "  in /usr/bin/env\n".repeat(11))
    }

    #[test]
    fn test_keys_of_the_follow_up_line() {
        let key = |code| KeyEvent(code, Modifiers::NONE);
        let fixture = [
            key(KeyCode::Esc),
            KeyEvent::ctrl('C'),
            KeyEvent::ctrl('D'),
            key(KeyCode::Enter),
            KeyEvent::ctrl('J'),
            key(KeyCode::Char('a')),
        ];

        let actual =
            ["", " ", "text"].map(|line| fixture.map(|key| FollowUpHandler::command(key, line)));

        let clear = Some(Cmd::Kill(Movement::WholeBuffer));
        let ignore = Some(Cmd::Noop);
        let expected = [
            [
                Some(Cmd::EndOfFile),
                clear.clone(),
                ignore.clone(),
                ignore.clone(),
                ignore.clone(),
                None,
            ],
            [
                clear.clone(),
                clear.clone(),
                ignore.clone(),
                ignore.clone(),
                ignore.clone(),
                None,
            ],
            [clear.clone(), clear, ignore, None, None, None],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_paste_becomes_one_insertion() {
        let mut fixture = LongPastes::default();

        let actual = [
            paste(&mut fixture, "a\tb\r\nc\rd\n\u{b}\u{1}ż", 1),
            paste(&mut fixture, &log("first"), 1),
            paste(&mut fixture, &"x".repeat(1001), 5),
        ];

        let expected = [
            Some(Cmd::Insert(1, "a\tb\nc\nd\n\u{b}\u{1}ż".to_string())),
            Some(Cmd::Insert(
                1,
                "[Pasted\u{a0}text\u{a0}#1,\u{a0}12\u{a0}lines]".to_string(),
            )),
            Some(Cmd::Replace(
                Movement::ViFirstPrint,
                Some("[Pasted\u{a0}text\u{a0}#2,\u{a0}1\u{a0}line]".to_string()),
            )),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_keys_outside_a_paste_keep_their_actions() {
        let mut fixture = LongPastes::default();
        paste(&mut fixture, "text", 1);

        let actual = [
            KeyEvent::ctrl('K'),
            KeyEvent(KeyCode::Enter, Modifiers::ALT),
            KeyEvent(KeyCode::Enter, Modifiers::NONE),
            KeyEvent::from('a'),
        ]
        .map(|key| fixture.handle_key(key, 1));

        let expected = [Some(Cmd::ClearScreen), Some(Cmd::Newline), None, None];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_image_key_does_not_run_in_a_paste() {
        let mut fixture = LongPastes::default();
        let outside = fixture.handle_key(KeyEvent::alt('v'), 1);
        fixture.handle_key(KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE), 1);

        let actual = [outside, fixture.handle_key(KeyEvent::alt('v'), 1)];

        let expected = [None, Some(Cmd::Noop)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_image_key_leaves_other_keys_to_the_editor() {
        let (messages, _received) = channel();
        let fixture = ImageKey { dir: PathBuf::new(), messages };

        let actual = [KeyEvent::from('v'), KeyEvent::ctrl('V'), KeyEvent::alt('b')]
            .map(|key| fixture.handle_key(key, 1));

        let expected = [None, None, None];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_wraps_existing_pasted_path() {
        let mut fixture = LongPastes::default();

        let actual = fixture.read("/usr/bin/env");

        let expected = ReadResult::Success("@[/usr/bin/env]".to_string());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_keeps_paths_of_a_long_visible_paste() {
        let mut fixture = LongPastes::default();
        let shown = fixture.add("error in /usr/bin/env\nand in /usr/bin/env\n".to_string());
        // A dropped file is not long
        let dropped = fixture.add("/usr/bin/env".to_string());

        let actual = fixture.read(&format!("see {shown} now {dropped}"));

        let expected = ReadResult::Success(format!("see {shown} now @[/usr/bin/env]"));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_reads_a_long_visible_paste_with_a_path_first_as_message() {
        let log = "/usr/bin/env failed\nin two lines";
        let command = "/review the text\nin two lines";
        let mut fixture = LongPastes::default();
        for paste in [log, command] {
            fixture.add(paste.to_string());
        }

        let actual = [log, command].map(|line| fixture.read(line));

        let expected = [
            ReadResult::Message(log.to_string()),
            ReadResult::Success(command.to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_replaces_placeholders() {
        let mut fixture = LongPastes::default();
        let first = fixture.add(log("  first"));
        // The placeholder in the second text stays as it is
        let second = fixture.add(log(&first));
        let line = format!("compare {first} with {second} and /usr/bin/env");

        let actual = fixture.read(&line);

        let text = format!(
            "compare {} with {} and @[/usr/bin/env]",
            log("  first"),
            log(&first)
        );
        let expected = ReadResult::Pasted { line, text };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_keeps_other_text_like_a_placeholder() {
        let mut fixture = LongPastes::default();
        let shown = fixture.add(log("first"));
        let lines = [
            shown.replace(']', ""),
            shown.replace('\u{a0}', " "),
            shown.replace("#1", "#2"),
        ];

        let actual = lines.clone().map(|line| fixture.read(&line));

        let expected = lines.map(ReadResult::Success);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_placeholders_belong_to_one_prompt() {
        let mut fixture = LongPastes::default();
        let shown = fixture.add(log("first"));
        fixture.handle_key(KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE), 1);
        fixture.start_prompt();

        let actual = (
            fixture.handle_key(KeyEvent::from('a'), 1),
            fixture.read(&shown),
            fixture.add(log("second")),
        );

        let expected = (None, ReadResult::Success(shown.clone()), shown);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_reads_a_visible_path_before_a_placeholder_as_message() {
        let mut fixture = LongPastes::default();
        let visible = fixture.add("/usr/bin/env failed\nin two lines".to_string());
        let shown = fixture.add(log("first"));

        let actual = fixture.read(&format!("{visible} {shown}"));

        let expected = ReadResult::Message(format!("{visible} {}", log("first")));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_never_runs_a_paste_with_a_placeholder() {
        let text = log("!first");
        let mut fixture = LongPastes::default();
        let shown = fixture.add(text.clone());
        let sent = fixture.read(&shown);
        fixture.start_prompt();
        let recalled = fixture.read(&text);
        let changed = fixture.read(&format!("{text}more"));

        let actual = [sent, recalled, changed];

        let expected = [
            ReadResult::Message(text.clone()),
            ReadResult::Message(text.clone()),
            // A changed text is like a typed one, but its paths stay
            ReadResult::Success(format!("{text}more")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_render_prompt_raw_has_no_ansi_escapes() {
        use std::path::PathBuf;

        use forge_api::{AgentId, ModelId};

        // rustyline measures `raw()` to position the cursor and, on Windows,
        // cannot interpret ANSI escapes (it counts their bytes as visible
        // columns). `raw()` must therefore be free of escape sequences even
        // though the visible prompt is styled.
        let mut prompt = ForgePrompt::new(PathBuf::from("project"), AgentId::default());
        prompt.model(ModelId::new("anthropic/claude-opus-4"));

        let rendered = render_prompt(&prompt);

        assert!(
            !rendered.raw.contains('\u{1b}'),
            "raw prompt must not contain ANSI escape sequences: {:?}",
            rendered.raw
        );
        // The styled prompt, by contrast, does carry styling for display.
        assert!(rendered.styled.contains('\u{1b}'));
    }
}
