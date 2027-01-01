use std::fmt;

use chrono::Local;
use colored::Colorize;
use forge_domain::{Category, TitleFormat};

use crate::file_link::{file_url, has_links, hyperlink};
use crate::ui::escape_control_characters;

/// Implementation of Display for TitleFormat in the presentation layer
pub struct TitleDisplay {
    inner: TitleFormat,
    with_colors: bool,
    with_links: bool,
}

impl TitleDisplay {
    pub fn new(title: TitleFormat) -> Self {
        Self { inner: title, with_colors: true, with_links: has_links() }
    }

    pub fn with_colors(mut self, with_colors: bool) -> Self {
        self.with_colors = with_colors;
        self
    }

    /// Sets whether the subtitle links to its file when colors are on.
    ///
    /// # Arguments
    /// * `with_links` - Whether links are allowed, by default only in a
    ///   terminal
    pub fn with_links(mut self, with_links: bool) -> Self {
        self.with_links = with_links;
        self
    }

    /// A file name with control characters could end the link.
    fn sub_title(&self) -> Option<String> {
        let sub_title = self.inner.sub_title.as_deref()?;
        Some(match self.inner.path {
            Some(_) => escape_control_characters(sub_title),
            None => sub_title.to_string(),
        })
    }

    fn format_with_colors(&self) -> String {
        let mut buf = String::new();

        let icon = match self.inner.category {
            Category::Action => "●".yellow(),
            Category::Info => "●".white(),
            Category::Debug => "●".cyan(),
            Category::Error | Category::Blocked => "●".red(),
            Category::Completion => "●".yellow(),
            Category::Warning => "⚠️".bright_yellow(),
        };

        buf.push_str(format!("{icon} ").as_str());

        let local_time: chrono::DateTime<Local> = self.inner.timestamp.into();
        let timestamp_str = format!("[{}] ", local_time.format("%H:%M:%S"));
        buf.push_str(timestamp_str.dimmed().to_string().as_str());

        let title = match self.inner.category {
            Category::Action => self.inner.title.white(),
            Category::Info => self.inner.title.white(),
            Category::Debug => self.inner.title.dimmed(),
            Category::Error | Category::Blocked => {
                format!("{} {}", "ERROR:".bold(), self.inner.title).red()
            }
            Category::Completion => self.inner.title.white().bold(),
            Category::Warning => {
                format!("{} {}", "WARNING:".bold(), self.inner.title).bright_yellow()
            }
        };

        buf.push_str(title.to_string().as_str());

        if let Some(sub_title) = self.sub_title() {
            let sub_title = sub_title.dimmed().to_string();
            let path = self.inner.path.as_deref().filter(|_| self.with_links);
            let sub_title = match path.and_then(file_url) {
                Some(url) => hyperlink(&sub_title, &url),
                None => sub_title,
            };
            buf.push_str(&format!(" {sub_title}"));
        }

        buf
    }

    fn format_plain(&self) -> String {
        let mut buf = String::new();

        buf.push_str("● ");

        let local_time: chrono::DateTime<Local> = self.inner.timestamp.into();
        let timestamp_str = format!("[{}] ", local_time.format("%H:%M:%S"));
        buf.push_str(&timestamp_str);

        buf.push_str(&self.inner.title);

        if let Some(sub_title) = self.sub_title() {
            buf.push_str(&format!(" {sub_title}"));
        }

        buf
    }
}

impl fmt::Display for TitleDisplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.with_colors {
            write!(f, "{}", self.format_with_colors())
        } else {
            write!(f, "{}", self.format_plain())
        }
    }
}

/// Extension trait to easily convert TitleFormat to displayable form
pub trait TitleDisplayExt {
    fn display(self) -> TitleDisplay;
    fn display_with_colors(self, with_colors: bool) -> TitleDisplay;
}

impl TitleDisplayExt for TitleFormat {
    fn display(self) -> TitleDisplay {
        TitleDisplay::new(self)
    }

    fn display_with_colors(self, with_colors: bool) -> TitleDisplay {
        TitleDisplay::new(self).with_colors(with_colors)
    }
}

#[cfg(test)]
mod tests {
    use forge_domain::CallKind;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_header_does_not_change_the_default_display() {
        let fixture = TitleFormat::debug("Execute [/bin/zsh]").sub_title("ls");

        let actual = fixture.clone().kind(CallKind::Run).display().to_string();

        let expected = fixture.display().to_string();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_blocked_call_looks_like_an_error() {
        let fixture = TitleFormat::error("Blocked by hook").sub_title("no");

        let actual = fixture
            .clone()
            .category(Category::Blocked)
            .display()
            .to_string();

        let expected = fixture.display().to_string();
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[test]
    fn test_path_is_a_link_only_when_links_are_on() {
        let fixture = TitleFormat::debug("Read")
            .sub_title("a\u{1b}]8;;b.rs:1-2")
            .path("/w/a\u{1b}]8;;b.rs");

        let actual = [true, false].map(|with_links| {
            let text = fixture.clone().display().with_links(with_links).to_string();
            text.matches("\u{1b}]8;;").count()
        });

        let expected = [2, 0];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_plain_display_has_no_link() {
        let fixture = TitleFormat::debug("Read").sub_title("a.rs").path("/w/a.rs");

        let actual = fixture
            .display_with_colors(false)
            .with_links(true)
            .to_string();

        assert!(!actual.contains('\u{1b}'));
    }
}
