//! Copies text to the clipboard of the user, also over SSH, and reads images
//! from the clipboard of this machine.

use std::io::{IsTerminal, Write};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

/// Way in which a text was copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOutcome {
    /// The clipboard of this machine has the text.
    Native,
    /// The text was sent to the terminal, which does not confirm that it
    /// changed its clipboard.
    Terminal,
    /// There is neither a clipboard nor a terminal.
    Failed,
}

/// Copies a text to the clipboard of this machine. Over SSH, or if that failed,
/// also sends it to the terminal with OSC 52.
///
/// # Arguments
/// * `text` - Text to copy
pub fn copy(text: &str) -> CopyOutcome {
    let stdout = std::io::stdout();
    let terminal = stdout.is_terminal().then(|| stdout.lock());
    copy_with(text, copy_native(text), is_ssh(), terminal)
}

/// Returns whether this session runs over SSH.
pub(crate) fn is_ssh() -> bool {
    ["SSH_CONNECTION", "SSH_TTY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// Reason why there is no image from the clipboard, as shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadImageError {
    /// The clipboard is empty or has something else.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    #[error("There is no image on the clipboard.{}", ssh_hint(*.ssh))]
    NoImage {
        /// Whether the session runs over SSH
        ssh: bool,
    },
    /// The clipboard of this machine cannot be read.
    #[error("The clipboard cannot be read: {reason}.{}", ssh_hint(*.ssh))]
    NoAccess {
        /// What the system reported
        reason: String,
        /// Whether the session runs over SSH
        ssh: bool,
    },
}

fn ssh_hint(ssh: bool) -> &'static str {
    if ssh {
        " Over SSH, Wissetty cannot reach the clipboard of your computer. Copy the image to a file on this machine and attach it with @[path]."
    } else {
        ""
    }
}

/// Reads the image on the clipboard of this machine as a PNG file.
///
/// # Errors
///
/// Returns an error if there is no image or the clipboard cannot be read
pub fn read_image() -> Result<Vec<u8>, ReadImageError> {
    let ssh = is_ssh();
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    if let Some(png) = read_wayland_image() {
        return png.ok_or(ReadImageError::NoImage { ssh });
    }
    read_native_image(ssh)
}

/// Returns nothing if Wayland cannot answer, and an inner nothing if it has no
/// image. Without this, only programs that use X11 would provide an image on
/// some desktops.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn read_wayland_image() -> Option<Option<Vec<u8>>> {
    use std::io::Read;

    use wl_clipboard_rs::paste::{ClipboardType, Error, MimeType, Seat, get_contents};

    std::env::var_os("WAYLAND_DISPLAY").filter(|name| !name.is_empty())?;
    for mime_type in ["image/png", "image/jpeg"] {
        match get_contents(
            ClipboardType::Regular,
            Seat::Unspecified,
            MimeType::Specific(mime_type),
        ) {
            Ok((mut pipe, _)) => {
                let mut bytes = Vec::new();
                pipe.read_to_end(&mut bytes).ok()?;
                let image = image::load_from_memory(&bytes).ok();
                return Some(image.and_then(|image| to_png(&image).ok()));
            }
            Err(Error::NoMimeType) => {}
            Err(Error::NoSeats | Error::ClipboardEmpty) => return Some(None),
            Err(error) => {
                tracing::debug!(error = ?error, "Wayland does not give access to the clipboard");
                return None;
            }
        }
    }
    Some(None)
}

#[cfg(not(target_os = "android"))]
fn to_png(image: &image::DynamicImage) -> image::ImageResult<Vec<u8>> {
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(png.into_inner())
}

#[cfg(not(target_os = "android"))]
fn read_native_image(ssh: bool) -> Result<Vec<u8>, ReadImageError> {
    let no_access = |reason: String| ReadImageError::NoAccess {
        reason: reason.trim_end_matches('.').to_string(),
        ssh,
    };
    let mut clipboard = arboard::Clipboard::new().map_err(|error| no_access(error.to_string()))?;
    let image = clipboard.get_image().map_err(|error| match error {
        arboard::Error::ContentNotAvailable => ReadImageError::NoImage { ssh },
        // Some X11 programs, such as xclip, answer a request for an image with
        // their text
        arboard::Error::Unknown { .. } if clipboard.get_text().is_ok() => {
            ReadImageError::NoImage { ssh }
        }
        error => no_access(error.to_string()),
    })?;
    let image = image::RgbaImage::from_raw(
        image.width as u32,
        image.height as u32,
        image.bytes.into_owned(),
    )
    .ok_or_else(|| no_access("the image has a wrong size".to_string()))?;
    to_png(&image.into()).map_err(|error| no_access(error.to_string()))
}

#[cfg(target_os = "android")]
fn read_native_image(ssh: bool) -> Result<Vec<u8>, ReadImageError> {
    let reason = "Android does not support it".to_string();
    Err(ReadImageError::NoAccess { reason, ssh })
}

#[cfg(not(target_os = "android"))]
fn copy_native(text: &str) -> bool {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text))
        .is_ok()
}

#[cfg(target_os = "android")]
fn copy_native(_text: &str) -> bool {
    false
}

fn copy_with(text: &str, native: bool, ssh: bool, terminal: Option<impl Write>) -> CopyOutcome {
    let sent = (ssh || !native)
        && terminal.is_some_and(|mut terminal| {
            terminal
                .write_all(osc52(text).as_bytes())
                .and_then(|()| terminal.flush())
                .is_ok()
        });
    // Over SSH a native success may only mean the clipboard of the remote
    // machine
    if sent {
        CopyOutcome::Terminal
    } else if native {
        CopyOutcome::Native
    } else {
        CopyOutcome::Failed
    }
}

fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", BASE64_STANDARD.encode(text))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_osc52_encodes_the_whole_text() {
        let fixture = "- Zażółć\nend";
        let actual = osc52(fixture);
        let expected = "\x1b]52;c;LSBaYcW8w7PFgsSHCmVuZA==\x07";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_image_error_names_ssh() {
        let reason = "no display".to_string();
        let fixture = [
            ReadImageError::NoImage { ssh: false },
            ReadImageError::NoAccess { reason: reason.clone(), ssh: false },
            ReadImageError::NoAccess { reason, ssh: true },
        ];

        let actual = fixture.map(|error| error.to_string());

        let expected = [
            "There is no image on the clipboard.",
            "The clipboard cannot be read: no display.",
            "The clipboard cannot be read: no display. Over SSH, Wissetty cannot reach the clipboard of your computer. Copy the image to a file on this machine and attach it with @[path].",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_outcome_depends_on_what_was_written() {
        // Native success, SSH, terminal
        let fixture = [
            (true, false, true),
            (true, false, false),
            (true, true, true),
            (true, true, false),
            (false, false, true),
            (false, false, false),
            (false, true, true),
            (false, true, false),
        ];
        let actual = fixture.map(|(native, ssh, is_terminal)| {
            let mut written = Vec::new();
            let outcome = copy_with("a", native, ssh, is_terminal.then_some(&mut written));
            (outcome, String::from_utf8(written).unwrap())
        });
        let sent = "\x1b]52;c;YQ==\x07";
        let expected = [
            (CopyOutcome::Native, ""),
            (CopyOutcome::Native, ""),
            (CopyOutcome::Terminal, sent),
            (CopyOutcome::Native, ""),
            (CopyOutcome::Terminal, sent),
            (CopyOutcome::Failed, ""),
            (CopyOutcome::Terminal, sent),
            (CopyOutcome::Failed, ""),
        ]
        .map(|(outcome, written)| (outcome, written.to_string()));
        assert_eq!(actual, expected);
    }
}
