/// Replaces control and invisible characters, except line breaks, with their
/// escape sequences, so that a text cannot hide or reorder what is shown.
pub fn escape_invisible(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\n' | '"' | '\'' | '\\' => ch.to_string(),
            _ => ch.escape_debug().to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_escape_invisible_shows_hidden_characters() {
        let fixture = "a\u{1b}[2K\r\u{9b}\u{202e}\u{200b}\n\"zażółć\" 漢";
        let actual = escape_invisible(fixture);
        let expected = "a\\u{1b}[2K\\r\\u{9b}\\u{202e}\\u{200b}\n\"zażółć\" 漢";
        assert_eq!(actual, expected);
    }
}
