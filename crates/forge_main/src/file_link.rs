//! Hyperlinks (OSC 8) to files for the lines of the tools.

use std::io::IsTerminal;
use std::path::Path;
use std::sync::LazyLock;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use url::Url;

const HOST_ESCAPES: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_');

static HOST: LazyLock<Option<String>> = LazyLock::new(host);

/// Returns whether the output may contain links: stdout is a terminal and
/// colors are on.
pub(crate) fn has_links() -> bool {
    std::io::stdout().is_terminal() && colored::control::SHOULD_COLORIZE.should_colorize()
}

/// Returns the address of a file with the name of this machine, or nothing if
/// the path is relative or the system has no links.
///
/// # Arguments
/// * `path` - Absolute path of the file, which does not have to exist
pub(crate) fn file_url(path: &Path) -> Option<String> {
    url_on(HOST.as_deref()?, path)
}

/// Wraps a text in a link and underlines it, because many terminals show a
/// link only under the mouse.
///
/// # Arguments
/// * `text` - Text without control characters except styles
/// * `url` - Encoded address
pub(crate) fn hyperlink(text: &str, url: &str) -> String {
    format!("\x1b]8;;{url}\x1b\\\x1b[4m{text}\x1b[24m\x1b]8;;\x1b\\")
}

/// `Url::set_host` is not used, because it may change the name and Kitty
/// compares it exactly.
fn url_on(host: &str, path: &Path) -> Option<String> {
    let url = Url::from_file_path(path).ok()?;
    let host = utf8_percent_encode(host, HOST_ESCAPES);
    Some(format!("file://{host}{}", url.path()))
}

#[cfg(unix)]
fn host() -> Option<String> {
    // Ghostty on macOS refuses every other host
    if cfg!(target_os = "macos") && !crate::clipboard::is_ssh() {
        return Some("localhost".to_string());
    }
    let host = nix::unistd::gethostname().ok()?.into_string().ok()?;
    (!host.is_empty()).then_some(host)
}

#[cfg(not(unix))]
fn host() -> Option<String> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_url_encodes_the_path_and_keeps_the_host() {
        let fixture = [
            "/w/a b#1%20?.rs",
            "/w/zażółć.md",
            "/w/a\u{1b}\\\u{7}\n\u{9c}.rs",
            "src/a.rs",
        ];

        let actual = fixture.map(|path| url_on("My-PC.local", Path::new(path)));

        let expected = [
            Some("file://My-PC.local/w/a%20b%231%2520%3F.rs".to_string()),
            Some("file://My-PC.local/w/za%C5%BC%C3%B3%C5%82%C4%87.md".to_string()),
            Some("file://My-PC.local/w/a%1B%5C%07%0A%C2%9C.rs".to_string()),
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_host_cannot_end_the_address() {
        let fixture = "a/b\u{1b}";

        let actual = url_on(fixture, Path::new("/w"));

        let expected = Some("file://a%2Fb%1B/w".to_string());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_hyperlink_is_underlined_and_ends_after_the_text() {
        let actual = hyperlink("a.rs", "file://pc/a.rs");

        let expected = "\u{1b}]8;;file://pc/a.rs\u{1b}\\\u{1b}[4ma.rs\u{1b}[24m\u{1b}]8;;\u{1b}\\";
        assert_eq!(actual, expected);
    }
}
