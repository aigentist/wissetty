//! Reads the last lines of the user's own tmux pane for the shell plugins.

#[cfg(any(unix, test))]
use crate::inline_image::PLACEHOLDER;

/// Largest number of lines that are sent
#[cfg(any(unix, test))]
const MAX_LINES: usize = 100;
/// Largest size in bytes that is sent
#[cfg(any(unix, test))]
const MAX_BYTES: usize = 16 * 1024;

/// Lines of the history that are read. They are more than are sent, because the
/// rows of pictures are left out.
#[cfg(unix)]
const HISTORY: usize = 5 * MAX_LINES;

/// Returns the last lines of the tmux pane in which the user typed the prompt.
///
/// The shell plugins ask for it with `_WISSETTY_TERM_OUTPUT=tmux`. Without this
/// variable, outside tmux, in another terminal than the pane and after any
/// error or timeout there is no text.
#[cfg(unix)]
pub async fn capture() -> Option<String> {
    let variable = |name| std::env::var(name).ok();
    if variable("_WISSETTY_TERM_OUTPUT")? != "tmux" {
        return None;
    }
    variable("TMUX").filter(|server| !server.is_empty())?;
    let pane = variable("TMUX_PANE").filter(|pane| is_pane(pane))?;
    let session = nix::unistd::getsid(None).ok()?;

    match read_pane(&pane).await {
        Ok(output) => own_text(&output, session.as_raw()).and_then(clean),
        Err(error) => {
            tracing::debug!(error = %error, "The tmux pane could not be read");
            None
        }
    }
}

/// tmux does not run on this system, so there is never any text.
#[cfg(not(unix))]
pub async fn capture() -> Option<String> {
    None
}

/// Checks that the text is the ID of a pane and not another tmux target
#[cfg(any(unix, test))]
fn is_pane(text: &str) -> bool {
    text.strip_prefix('%')
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Returns the ID of the first process in the pane, and in the lines after it
/// the end of the history and the visible screen
#[cfg(unix)]
async fn read_pane(pane: &str) -> anyhow::Result<String> {
    use bstr::ByteSlice;

    let history = format!("-{HISTORY}");
    let output = tokio::process::Command::new("tmux")
        .args(["display-message", "-p", "-t", pane, "#{pane_pid}", ";"])
        .args(["capture-pane", "-p", "-J", "-t", pane, "-S", &history])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_millis(500), output).await??;
    anyhow::ensure!(output.status.success(), "tmux ended with {}", output.status);
    Ok(output.stdout.to_str_lossy().into_owned())
}

/// Returns the text of the pane if this program runs in it.
///
/// tmux starts each pane in a session of its own. A terminal that was started
/// from a pane, for example in an editor, inherits `TMUX_PANE` but has another
/// session, and the pane shows something else.
#[cfg(any(unix, test))]
fn own_text(output: &str, session: i32) -> Option<&str> {
    let (process, text) = output.split_once('\n')?;
    (process.parse() == Ok(session)).then_some(text)
}

/// Removes control characters, the rows of pictures and the space at the end
/// of lines and text, and keeps the end within the limits. Returns nothing if
/// no text is left.
#[cfg(any(unix, test))]
fn clean(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|char| matches!(char, '\n' | '\t') || !char.is_control())
        .collect();
    let lines: Vec<_> = text
        .trim_end()
        .lines()
        .filter(|line| !line.contains(PLACEHOLDER))
        .map(str::trim_end)
        .collect();
    let text = lines
        .iter()
        .skip(lines.len().saturating_sub(MAX_LINES))
        .copied()
        .collect::<Vec<_>>()
        .join("\n");

    let start = (text.len().saturating_sub(MAX_BYTES)..=text.len())
        .find(|index| text.is_char_boundary(*index))?;
    text.get(start..)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_only_pane_ids_are_accepted() {
        let actual = ["%0", "%12", "%", "", "0", "-a", "%1;", "main:0.1"].map(is_pane);
        let expected = [true, true, false, false, false, false, false, false];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_text_of_another_session_is_not_used() {
        let fixture = "42\n$ make\nfailed\n";
        let actual = [own_text(fixture, 42), own_text(fixture, 4)];
        let expected = [Some("$ make\nfailed\n"), None];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_text_without_a_process_is_not_used() {
        let actual = [own_text("", 42), own_text("\ntext\n", 42)];
        let expected = [None, None];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_clean_removes_control_characters_and_empty_ends() {
        let fixture = "a\u{1b}[31mb\u{7}\r  \n\tzażółć\u{9b}\n\n  \n";
        let actual = clean(fixture);
        let expected = Some("a[31mb\n\tzażółć".to_string());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_clean_removes_the_rows_of_pictures() {
        let picture = format!("{PLACEHOLDER}\u{305}\u{305}\n").repeat(MAX_LINES);
        let actual = clean(&format!("$ make\n{picture}failed\n"));
        let expected = Some("$ make\nfailed".to_string());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_clean_returns_nothing_for_an_empty_screen() {
        let actual = clean("\n  \n\u{1b}\n");
        let expected = None;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_clean_keeps_the_last_lines() {
        let fixture: String = (1..=150).map(|line| format!("{line}\n")).collect();
        let actual = clean(&fixture).unwrap();
        let expected = (51..=150)
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_clean_keeps_the_last_bytes_at_a_character_boundary() {
        // The limit falls inside a character, which is left out
        let fixture = format!("{}x", "ż".repeat(MAX_BYTES));
        let actual = clean(&fixture).unwrap();
        let expected = format!("{}x", "ż".repeat(MAX_BYTES / 2 - 1));
        assert_eq!(actual, expected);
    }
}
