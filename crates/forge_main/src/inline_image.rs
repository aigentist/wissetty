//! Shows images in the terminal with the graphics protocol of Kitty.
//!
//! A picture is sent once and then shown by rows of placeholder characters, so
//! that it scrolls with the text and also works in tmux.

use std::fmt::Write;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

/// Largest size of a picture in cells
const MAX_COLUMNS: u32 = 100;
const MAX_ROWS: u32 = 20;
/// Size of a cell in pixels in a terminal that does not tell it
const DEFAULT_CELL: (u32, u32) = (10, 20);
/// Largest width and height in pixels, and largest memory of a decoded image
const MAX_SIDE: u32 = 20_000;
const MAX_MEMORY: u64 = 256 * 1024 * 1024;
/// Largest part of an image in one sequence that the protocol allows
const PART: usize = 4096;
/// Character that shows a cell of a picture
pub const PLACEHOLDER: char = '\u{10EEEE}';

/// What the terminal of this program can do. It does not change while the
/// program runs.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Terminal {
    /// It draws pictures
    Direct,
    /// tmux, where the terminal around it decides
    Tmux,
    Unsupported,
}

/// Finds out whether pictures can be shown.
#[derive(Default)]
pub struct ImageSupport {
    terminal: Option<Terminal>,
}

impl ImageSupport {
    /// Returns how to draw pictures, or nothing if the terminal cannot show
    /// them or stdout is not a terminal.
    ///
    /// The terminal is asked only once. It must not be in use by a prompt.
    pub async fn canvas(&mut self) -> Option<Canvas> {
        let terminal = match self.terminal {
            Some(terminal) => terminal,
            None => *self.terminal.insert(query::terminal().await),
        };
        let is_tmux = match terminal {
            Terminal::Direct => false,
            Terminal::Tmux => query::is_tmux_ready().await,
            Terminal::Unsupported => return None,
        };
        (is_tmux || terminal == Terminal::Direct).then_some(Canvas { is_tmux })
    }
}

/// Draws pictures for a terminal that supports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Canvas {
    is_tmux: bool,
}

impl Canvas {
    /// Returns the text that shows an image file on rows of its own.
    ///
    /// # Arguments
    ///
    /// * `path` - The file
    /// * `max_bytes` - Largest size of the file
    ///
    /// # Errors
    ///
    /// Fails when the path is not a regular file, the file is too large or it
    /// is no supported image.
    pub fn draw_file(&self, path: &Path, max_bytes: u64) -> anyhow::Result<String> {
        // Checked first, because opening a pipe would wait
        let metadata = std::fs::metadata(path)?;
        anyhow::ensure!(metadata.is_file(), "It is not a regular file");
        anyhow::ensure!(metadata.len() <= max_bytes, "The file is too large");
        // Limited again, because the file can grow
        let mut content = Vec::new();
        std::fs::File::open(path)?
            .take(max_bytes)
            .read_to_end(&mut content)?;
        self.draw(&content)
    }

    /// Returns the text that shows a base64 encoded image on rows of its own.
    ///
    /// # Arguments
    ///
    /// * `data` - The encoded content of an image file
    ///
    /// # Errors
    ///
    /// Fails when the data is no supported image.
    pub fn draw_base64(&self, data: &str) -> anyhow::Result<String> {
        self.draw(&BASE64_STANDARD.decode(data)?)
    }

    fn draw(&self, content: &[u8]) -> anyhow::Result<String> {
        self.render(content, Area::of_terminal(), Id::next())
    }

    fn render(&self, content: &[u8], area: Area, id: Id) -> anyhow::Result<String> {
        let image = decode(content)?;
        let (width, height) = area.fit(image.width(), image.height());
        let image = if (width, height) == (image.width(), image.height()) {
            image
        } else {
            image.thumbnail_exact(width, height)
        };
        let mut png = Cursor::new(Vec::new());
        DynamicImage::from(image.to_rgba8()).write_to(&mut png, ImageFormat::Png)?;

        let columns = width.div_ceil(area.cell.0);
        let rows = height.div_ceil(area.cell.1);
        let mut output =
            self.transmission(&BASE64_STANDARD.encode(png.get_ref()), id, columns, rows);
        output.push_str(&placeholders(id, columns, rows)?);
        Ok(output)
    }

    /// Sends the image to the terminal without showing it
    fn transmission(&self, data: &str, id: Id, columns: u32, rows: u32) -> String {
        let mut output = String::new();
        let mut keys = format!("a=T,U=1,f=100,q=2,i={},c={columns},r={rows},", id.number());
        let mut rest = data;
        loop {
            // base64 has only characters of one byte
            let (part, next) = rest.split_at(rest.len().min(PART));
            let is_more = u8::from(!next.is_empty());
            let sequence = format!("\x1b_G{keys}m={is_more};{part}\x1b\\");
            if self.is_tmux {
                let escaped = sequence.replace('\x1b', "\x1b\x1b");
                output.push_str(&format!("\x1bPtmux;{escaped}\x1b\\"));
            } else {
                output.push_str(&sequence);
            }
            if next.is_empty() {
                return output;
            }
            keys.clear();
            rest = next;
        }
    }
}

/// Name of a picture in the terminal.
///
/// The placeholders carry it as one of the 240 colours that tmux and themes do
/// not change, and as a diacritic.
#[derive(Clone, Copy)]
struct Id {
    color: u8,
    high: u8,
}

impl Id {
    /// Returns a name that this process has not used for its last 61,440
    /// pictures, because the terminal replaces a picture with the same name.
    /// The start is random, so that other processes seldom use the same ones.
    fn next() -> Self {
        static NEXT: LazyLock<AtomicU64> =
            LazyLock::new(|| AtomicU64::new(RandomState::new().build_hasher().finish()));
        Self::new(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    fn new(index: u64) -> Self {
        let [high, ..] = (index / 240).to_le_bytes();
        // The remainder is less than 240
        let [color, ..] = (index % 240).to_le_bytes();
        Self { color: 16 + color, high }
    }

    fn number(self) -> u32 {
        u32::from_be_bytes([self.high, 0, 0, self.color])
    }
}

/// Returns the rows of characters that the terminal replaces with the picture
fn placeholders(id: Id, columns: u32, rows: u32) -> anyhow::Result<String> {
    let diacritic = |index: u32| {
        DIACRITICS
            .get(index as usize)
            .context("The picture has too many cells")
    };
    let high = diacritic(id.high.into())?;
    let mut output = String::new();
    for row in 0..rows {
        if row > 0 {
            output.push('\n');
        }
        write!(output, "\x1b[38;5;{}m", id.color)?;
        for column in 0..columns {
            let (row, column) = (diacritic(row)?, diacritic(column)?);
            output.extend([PLACEHOLDER, *row, *column, *high]);
        }
        output.push_str("\x1b[39m");
    }
    Ok(output)
}

/// Decodes the first picture of a file in the orientation of its metadata
fn decode(content: &[u8]) -> anyhow::Result<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(content)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    // The reader does not count the memory of the decoded image itself
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// Space for a picture
#[derive(Clone, Copy)]
struct Area {
    columns: u32,
    rows: u32,
    /// Width and height of a cell in pixels
    cell: (u32, u32),
}

impl Area {
    fn new(columns: u16, rows: u16, width: u16, height: u16) -> Self {
        let size = |pixels: u16, cells: u16| u32::from(pixels.checked_div(cells).unwrap_or(0));
        let cell = match (size(width, columns), size(height, rows)) {
            (0, _) | (_, 0) => DEFAULT_CELL,
            cell => cell,
        };
        Self {
            columns: u32::from(columns).clamp(1, MAX_COLUMNS),
            rows: u32::from(rows).clamp(1, MAX_ROWS),
            cell,
        }
    }

    fn of_terminal() -> Self {
        let (columns, rows, width, height) = query::window_size().unwrap_or((80, 24, 0, 0));
        Self::new(columns, rows, width, height)
    }

    /// Shrinks a size in pixels until it fits. The proportions stay the same.
    fn fit(&self, width: u32, height: u32) -> (u32, u32) {
        let (width, height) = (u64::from(width.max(1)), u64::from(height.max(1)));
        let max_width = u64::from(self.columns * self.cell.0);
        let max_height = u64::from(self.rows * self.cell.1);
        let (width, height) = if width <= max_width && height <= max_height {
            (width, height)
        } else if width * max_height > height * max_width {
            (max_width, (height * max_width / width).max(1))
        } else {
            ((width * max_height / height).max(1), max_height)
        };
        (width as u32, height as u32)
    }
}

/// Checks a name that a terminal reports, such as `kitty(0.32.2)`
#[cfg(any(unix, test))]
fn is_supported(name: &str) -> bool {
    let kitty = name
        .strip_prefix("kitty(")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|version| {
            let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
            Some((parts.next()??, parts.next()??))
        });
    // Older versions have no placeholders or show them wrongly
    kitty.is_some_and(|version| version >= (0, 30))
        || name == "ghostty"
        || name.starts_with("ghostty ")
}

/// Reads what tmux says about passthrough and the terminals of its clients
#[cfg(any(unix, test))]
fn is_passed_through(output: &str) -> bool {
    let mut lines = output.lines();
    let is_allowed = matches!(lines.next(), Some("on" | "all"));
    let clients: Vec<_> = lines.collect();
    is_allowed && !clients.is_empty() && clients.into_iter().all(is_supported)
}

/// Returns the name in the answer to the query for it
#[cfg(any(unix, test))]
fn name(answer: &str) -> Option<&str> {
    let (_, rest) = answer.split_once("\x1bP>|")?;
    rest.split_once("\x1b\\").map(|(name, _)| name)
}

/// Checks whether an answer has the device attributes, which every terminal
/// sends
#[cfg(any(unix, test))]
fn has_attributes(answer: &str) -> bool {
    answer.split("\x1b[?").skip(1).any(|rest| {
        rest.trim_start_matches(|char: char| char.is_ascii_digit() || char == ';')
            .starts_with('c')
    })
}

#[cfg(unix)]
mod query {
    use std::fs::File;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    use bstr::ByteSlice;
    use nix::libc;
    use nix::sys::termios::{
        LocalFlags, SetArg, SpecialCharacterIndices, Termios, tcgetattr, tcsetattr,
    };

    use super::{Terminal, has_attributes, is_passed_through, is_supported, name};
    use crate::key_listener::is_foreground;

    const TIME_LIMIT: Duration = Duration::from_secs(1);

    /// Finds out what the terminal can do
    pub async fn terminal() -> Terminal {
        // The query goes to the terminal of this program, so stdout must be the
        // same one
        if !is_foreground(std::io::stdout()) {
            return Terminal::Unsupported;
        }
        // Ctrl+C must not open the next prompt while this still reads the keys
        // and changes the terminal, so the task cannot be cancelled here
        match tokio::task::block_in_place(ask_terminal) {
            Ok(terminal) => terminal,
            Err(error) => {
                tracing::debug!(error = %error, "The terminal could not be asked for images");
                Terminal::Unsupported
            }
        }
    }

    fn ask_terminal() -> anyhow::Result<Terminal> {
        let tty = File::options().read(true).write(true).open("/dev/tty")?;
        let connection = Connection::new(tty)?;

        // The name comes first, because tmux takes a graphics query for a new
        // title of the pane
        let answer = connection.ask("\x1b[>q")?;
        let Some(name) = name(&answer) else {
            return Ok(Terminal::Unsupported);
        };
        if name.starts_with("tmux ") {
            return Ok(Terminal::Tmux);
        }
        if !is_supported(name) {
            return Ok(Terminal::Unsupported);
        }
        let answer = connection.ask("\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\")?;
        Ok(if answer.contains("\x1b_Gi=31;OK\x1b\\") {
            Terminal::Direct
        } else {
            Terminal::Unsupported
        })
    }

    /// Terminal that does not show or wait for typed lines until this is
    /// dropped
    struct Connection {
        tty: File,
        original: Termios,
        start: Instant,
    }

    impl Connection {
        fn new(tty: File) -> anyhow::Result<Self> {
            let original = tcgetattr(&tty)?;
            let mut mode = original.clone();
            mode.local_flags
                .remove(LocalFlags::ICANON | LocalFlags::ECHO);
            // A read ends after a tenth of a second without an answer
            for (index, value) in [
                (SpecialCharacterIndices::VMIN, 0),
                (SpecialCharacterIndices::VTIME, 1),
            ] {
                if let Some(entry) = mode.control_chars.get_mut(index as usize) {
                    *entry = value;
                }
            }
            tcsetattr(&tty, SetArg::TCSANOW, &mode)?;
            Ok(Self { tty, original, start: Instant::now() })
        }

        /// Sends a query and returns all that arrives until the device
        /// attributes or the time limit, which all queries share
        fn ask(&self, query: &str) -> anyhow::Result<String> {
            let mut tty = &self.tty;
            tty.write_all(format!("{query}\x1b[c").as_bytes())?;
            let mut answer = Vec::new();
            let mut buffer = [0; 1024];
            while self.start.elapsed() < TIME_LIMIT {
                let length = tty.read(&mut buffer)?;
                answer.extend(buffer.iter().take(length));
                if has_attributes(&answer.to_str_lossy()) {
                    break;
                }
            }
            Ok(answer.to_str_lossy().into_owned())
        }
    }

    impl Drop for Connection {
        fn drop(&mut self) {
            let _ = tcsetattr(&self.tty, SetArg::TCSANOW, &self.original);
        }
    }

    /// Checks whether tmux passes pictures on and all terminals that show its
    /// session support them. Both can change while the program runs.
    pub async fn is_tmux_ready() -> bool {
        match ask_tmux().await {
            Ok(output) => is_passed_through(&output),
            Err(error) => {
                tracing::debug!(error = %error, "tmux could not be asked for images");
                false
            }
        }
    }

    async fn ask_tmux() -> anyhow::Result<String> {
        let pane = std::env::var("TMUX_PANE")?;
        let output = tokio::process::Command::new("tmux")
            .args(["display-message", "-p", "-t", &pane, "#{allow-passthrough}"])
            .args([";", "list-clients", "-t", &pane, "-F", "#{client_termtype}"])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_millis(500), output).await??;
        anyhow::ensure!(output.status.success(), "tmux ended with {}", output.status);
        Ok(output.stdout.to_str_lossy().into_owned())
    }

    /// Returns the columns, rows, width and height of the terminal
    pub fn window_size() -> Option<(u16, u16, u16, u16)> {
        let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: The call only writes to `size`, which lives longer
        let result = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) };
        (result == 0 && size.ws_col > 0).then_some((
            size.ws_col,
            size.ws_row,
            size.ws_xpixel,
            size.ws_ypixel,
        ))
    }
}

/// No terminal that shows pictures runs on this system.
#[cfg(not(unix))]
mod query {
    use super::Terminal;

    pub async fn terminal() -> Terminal {
        Terminal::Unsupported
    }

    pub async fn is_tmux_ready() -> bool {
        false
    }

    pub fn window_size() -> Option<(u16, u16, u16, u16)> {
        None
    }
}

/// Diacritics that stand for the numbers from 0 to 255, from
/// `rowcolumn-diacritics.txt` of Kitty
#[rustfmt::skip]
const DIACRITICS: [char; 256] = [
    '\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}', '\u{033D}',
    '\u{033E}', '\u{033F}', '\u{0346}', '\u{034A}', '\u{034B}', '\u{034C}',
    '\u{0350}', '\u{0351}', '\u{0352}', '\u{0357}', '\u{035B}', '\u{0363}',
    '\u{0364}', '\u{0365}', '\u{0366}', '\u{0367}', '\u{0368}', '\u{0369}',
    '\u{036A}', '\u{036B}', '\u{036C}', '\u{036D}', '\u{036E}', '\u{036F}',
    '\u{0483}', '\u{0484}', '\u{0485}', '\u{0486}', '\u{0487}', '\u{0592}',
    '\u{0593}', '\u{0594}', '\u{0595}', '\u{0597}', '\u{0598}', '\u{0599}',
    '\u{059C}', '\u{059D}', '\u{059E}', '\u{059F}', '\u{05A0}', '\u{05A1}',
    '\u{05A8}', '\u{05A9}', '\u{05AB}', '\u{05AC}', '\u{05AF}', '\u{05C4}',
    '\u{0610}', '\u{0611}', '\u{0612}', '\u{0613}', '\u{0614}', '\u{0615}',
    '\u{0616}', '\u{0617}', '\u{0657}', '\u{0658}', '\u{0659}', '\u{065A}',
    '\u{065B}', '\u{065D}', '\u{065E}', '\u{06D6}', '\u{06D7}', '\u{06D8}',
    '\u{06D9}', '\u{06DA}', '\u{06DB}', '\u{06DC}', '\u{06DF}', '\u{06E0}',
    '\u{06E1}', '\u{06E2}', '\u{06E4}', '\u{06E7}', '\u{06E8}', '\u{06EB}',
    '\u{06EC}', '\u{0730}', '\u{0732}', '\u{0733}', '\u{0735}', '\u{0736}',
    '\u{073A}', '\u{073D}', '\u{073F}', '\u{0740}', '\u{0741}', '\u{0743}',
    '\u{0745}', '\u{0747}', '\u{0749}', '\u{074A}', '\u{07EB}', '\u{07EC}',
    '\u{07ED}', '\u{07EE}', '\u{07EF}', '\u{07F0}', '\u{07F1}', '\u{07F3}',
    '\u{0816}', '\u{0817}', '\u{0818}', '\u{0819}', '\u{081B}', '\u{081C}',
    '\u{081D}', '\u{081E}', '\u{081F}', '\u{0820}', '\u{0821}', '\u{0822}',
    '\u{0823}', '\u{0825}', '\u{0826}', '\u{0827}', '\u{0829}', '\u{082A}',
    '\u{082B}', '\u{082C}', '\u{082D}', '\u{0951}', '\u{0953}', '\u{0954}',
    '\u{0F82}', '\u{0F83}', '\u{0F86}', '\u{0F87}', '\u{135D}', '\u{135E}',
    '\u{135F}', '\u{17DD}', '\u{193A}', '\u{1A17}', '\u{1A75}', '\u{1A76}',
    '\u{1A77}', '\u{1A78}', '\u{1A79}', '\u{1A7A}', '\u{1A7B}', '\u{1A7C}',
    '\u{1B6B}', '\u{1B6D}', '\u{1B6E}', '\u{1B6F}', '\u{1B70}', '\u{1B71}',
    '\u{1B72}', '\u{1B73}', '\u{1CD0}', '\u{1CD1}', '\u{1CD2}', '\u{1CDA}',
    '\u{1CDB}', '\u{1CE0}', '\u{1DC0}', '\u{1DC1}', '\u{1DC3}', '\u{1DC4}',
    '\u{1DC5}', '\u{1DC6}', '\u{1DC7}', '\u{1DC8}', '\u{1DC9}', '\u{1DCB}',
    '\u{1DCC}', '\u{1DD1}', '\u{1DD2}', '\u{1DD3}', '\u{1DD4}', '\u{1DD5}',
    '\u{1DD6}', '\u{1DD7}', '\u{1DD8}', '\u{1DD9}', '\u{1DDA}', '\u{1DDB}',
    '\u{1DDC}', '\u{1DDD}', '\u{1DDE}', '\u{1DDF}', '\u{1DE0}', '\u{1DE1}',
    '\u{1DE2}', '\u{1DE3}', '\u{1DE4}', '\u{1DE5}', '\u{1DE6}', '\u{1DFE}',
    '\u{20D0}', '\u{20D1}', '\u{20D4}', '\u{20D5}', '\u{20D6}', '\u{20D7}',
    '\u{20DB}', '\u{20DC}', '\u{20E1}', '\u{20E7}', '\u{20E9}', '\u{20F0}',
    '\u{2CEF}', '\u{2CF0}', '\u{2CF1}', '\u{2DE0}', '\u{2DE1}', '\u{2DE2}',
    '\u{2DE3}', '\u{2DE4}', '\u{2DE5}', '\u{2DE6}', '\u{2DE7}', '\u{2DE8}',
    '\u{2DE9}', '\u{2DEA}', '\u{2DEB}', '\u{2DEC}', '\u{2DED}', '\u{2DEE}',
    '\u{2DEF}', '\u{2DF0}', '\u{2DF1}', '\u{2DF2}', '\u{2DF3}', '\u{2DF4}',
    '\u{2DF5}', '\u{2DF6}', '\u{2DF7}', '\u{2DF8}', '\u{2DF9}', '\u{2DFA}',
    '\u{2DFB}', '\u{2DFC}', '\u{2DFD}', '\u{2DFE}', '\u{2DFF}', '\u{A66F}',
    '\u{A67C}', '\u{A67D}', '\u{A6F0}', '\u{A6F1}', '\u{A8E0}', '\u{A8E1}',
    '\u{A8E2}', '\u{A8E3}', '\u{A8E4}', '\u{A8E5}',
];

#[cfg(test)]
mod tests {
    use image::{Rgba, RgbaImage};
    use pretty_assertions::assert_eq;

    use super::*;

    const AREA: Area = Area { columns: 80, rows: 20, cell: (10, 20) };
    const ID: Id = Id { color: 42, high: 1 };

    fn picture(width: u32, height: u32) -> DynamicImage {
        RgbaImage::from_pixel(width, height, Rgba([200, 10, 10, 255])).into()
    }

    fn encode(image: DynamicImage, format: ImageFormat) -> anyhow::Result<Vec<u8>> {
        let mut content = Cursor::new(Vec::new());
        // JPEG has no transparency
        let image = match format {
            ImageFormat::Jpeg => image.to_rgb8().into(),
            _ => image,
        };
        image.write_to(&mut content, format)?;
        Ok(content.into_inner())
    }

    /// Number of columns and rows of placeholders in the output
    fn cells(output: &str) -> (usize, usize) {
        let rows = output.lines().count();
        (output.matches(PLACEHOLDER).count() / rows, rows)
    }

    #[test]
    fn test_a_picture_is_sent_and_then_shown_by_placeholders() {
        let fixture = Canvas { is_tmux: false };

        let actual = fixture.transmission("QUJD", ID, 2, 2) + &placeholders(ID, 2, 2).unwrap();

        let expected = "\u{1b}_Ga=T,U=1,f=100,q=2,i=16777258,c=2,r=2,m=0;QUJD\u{1b}\\\
            \u{1b}[38;5;42m\u{10EEEE}\u{305}\u{305}\u{30D}\u{10EEEE}\u{305}\u{30D}\u{30D}\u{1b}[39m\n\
            \u{1b}[38;5;42m\u{10EEEE}\u{30D}\u{305}\u{30D}\u{10EEEE}\u{30D}\u{30D}\u{30D}\u{1b}[39m";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_tmux_passes_each_sequence_on() {
        let fixture = "A".repeat(PART + 1);

        let actual = Canvas { is_tmux: true }.transmission(&fixture, ID, 1, 1);

        let expected = format!(
            "\u{1b}Ptmux;\u{1b}\u{1b}_Ga=T,U=1,f=100,q=2,i=16777258,c=1,r=1,m=1;{}\u{1b}\u{1b}\\\u{1b}\\\
             \u{1b}Ptmux;\u{1b}\u{1b}_Gm=0;A\u{1b}\u{1b}\\\u{1b}\\",
            "A".repeat(PART)
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_ids_use_only_stable_colors_and_repeat_late() {
        let actual = [0, 239, 240, 61_439, 61_440].map(|index| {
            let id = Id::new(index);
            (id.color, id.high)
        });
        let expected = [(16, 0), (255, 0), (16, 1), (255, 255), (16, 0)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_large_pictures_shrink_and_small_ones_stay() {
        let actual = [(30, 30), (1600, 100), (100, 4000), (1, 100_000), (800, 400)]
            .map(|(width, height)| AREA.fit(width, height));
        let expected = [(30, 30), (800, 50), (10, 400), (1, 400), (800, 400)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_area_uses_the_cells_of_the_terminal() {
        let actual = [
            Area::new(111, 37, 999, 666),
            Area::new(80, 24, 0, 0),
            Area::new(0, 0, 0, 0),
            Area::new(80, 8, 800, 160),
        ]
        .map(|area| (area.columns, area.rows, area.cell));
        let expected = [
            (100, 20, (9, 18)),
            (80, 20, (10, 20)),
            (1, 1, (10, 20)),
            (80, 8, (10, 20)),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_every_supported_format_is_drawn() {
        let actual = [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::WebP,
            ImageFormat::Gif,
        ]
        .map(|format| {
            let fixture = encode(picture(40, 40), format).unwrap();
            let output = Canvas { is_tmux: false }
                .render(&fixture, AREA, ID)
                .unwrap();
            cells(&output)
        });
        let expected = [(4, 2); 4];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_the_orientation_of_a_photo_is_applied() {
        // Orientation 6 in the metadata: turn to the right
        let exif = b"\xff\xe1\x00\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut fixture = encode(picture(40, 20), ImageFormat::Jpeg).unwrap();
        fixture.splice(2..2, exif.iter().copied());

        let actual = decode(&fixture).unwrap();

        let expected = (20, 40);
        assert_eq!((actual.width(), actual.height()), expected);
    }

    #[test]
    fn test_files_that_are_no_usable_image_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let png = encode(picture(40, 40), ImageFormat::Png).unwrap();
        let file = |name: &str, content: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path
        };
        let fixture = [
            file("good.png", &png),
            file("broken.png", &png[..40]),
            file("text.png", b"text"),
            file("large.png", &[0; 2000]),
            dir.path().join("missing.png"),
            dir.path().to_path_buf(),
        ];

        let actual = fixture.map(|path| Canvas { is_tmux: false }.draw_file(&path, 1000).is_ok());

        let expected = [true, false, false, false, false, false];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_a_picture_over_the_limit_is_refused() {
        let fixture = encode(picture(MAX_SIDE + 1, 1), ImageFormat::Png).unwrap();
        let actual = decode(&fixture).is_err();
        assert!(actual);
    }

    #[test]
    fn test_only_terminals_with_placeholders_are_supported() {
        let actual = [
            "kitty(0.32.2)",
            "kitty(0.30.0)",
            "kitty(1.0.0)",
            "kitty(0.29.0)",
            "kitty",
            "ghostty 1.2.0",
            "ghostty",
            "WezTerm 20240203-110809-5046fc22",
            "tmux 3.4",
            "",
        ]
        .map(is_supported);
        let expected = [
            true, true, true, false, false, true, true, false, false, false,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_all_clients_of_tmux_must_show_pictures() {
        let actual = [
            "on\nkitty(0.32.2)\n",
            "all\nkitty(0.32.2)\nghostty 1.2.0\n",
            "off\nkitty(0.32.2)\n",
            "\nkitty(0.32.2)\n",
            "on\nkitty(0.32.2)\nXTerm(390)\n",
            "on\nkitty(0.32.2)\n\n",
            "on\n",
            "",
        ]
        .map(is_passed_through);
        let expected = [true, true, false, false, false, false, false, false];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_answers_of_terminals() {
        let actual = [
            "\u{1b}P>|kitty(0.32.2)\u{1b}\\\u{1b}[?62;c",
            "x\u{1b}[A\u{1b}P>|tmux 3.4\u{1b}\\\u{1b}[?1;2;4c",
            "\u{1b}[?1;2c",
            "\u{1b}P>|kitty(0.3",
            "\u{1b}[?2026;2$y",
        ]
        .map(|answer| (name(answer), has_attributes(answer)));
        let expected = [
            (Some("kitty(0.32.2)"), true),
            (Some("tmux 3.4"), true),
            (None, true),
            (None, false),
            (None, false),
        ];
        assert_eq!(actual, expected);
    }
}
