//! Forge Markdown Stream - Streaming markdown renderer for terminal output.
//!
//! This crate provides a streaming markdown renderer optimized for LLM output.
//! It renders markdown with syntax highlighting, styled headings, tables,
//! lists, and more.
//!
//! # Example
//!
//! ```no_run
//! use forge_markdown_stream::StreamdownRenderer;
//! use std::io;
//!
//! fn main() -> io::Result<()> {
//!     let mut renderer = StreamdownRenderer::new(io::stdout(), 80);
//!
//!     // Push tokens as they arrive from LLM
//!     renderer.push("Hello ")?;
//!     renderer.push("**world**!\n")?;
//!
//!     // Finish rendering
//!     let _ = renderer.finish()?;
//!     Ok(())
//! }
//! ```

mod code;
mod emphasis;
mod heading;
mod inline;
mod list;
mod literal;
mod renderer;
mod repair;
mod style;
mod table;
mod theme;
mod utils;

use std::borrow::Cow;
use std::io::{self, Write};

use literal::protect_literals;
pub use renderer::Renderer;
pub use repair::repair_line;
pub use streamdown_parser::Parser;
pub use theme::{Style, Theme, is_remote_image};
pub use utils::{ThemeMode, detect_theme_mode};

/// Streaming markdown renderer for terminal output.
///
/// Buffers incoming tokens and renders complete lines with syntax highlighting,
/// styled headings, tables, lists, and more.
///
/// The renderer is generic over the writer type `W`, which must implement
/// `Write`.
pub struct StreamdownRenderer<W: Write> {
    parser: Parser,
    renderer: Renderer<W>,
    line_buffer: String,
}

impl<W: Write> StreamdownRenderer<W> {
    /// Create a new renderer with the given writer and terminal width.
    pub fn new(writer: W, width: usize) -> Self {
        Self {
            parser: Parser::new(),
            renderer: Renderer::new(writer, width),
            line_buffer: String::new(),
        }
    }

    /// Create a new renderer with a custom theme.
    pub fn with_theme(writer: W, width: usize, theme: Theme) -> Self {
        Self {
            parser: Parser::new(),
            renderer: Renderer::with_theme(writer, width, theme),
            line_buffer: String::new(),
        }
    }

    /// Sets whether the URL of a remote image is shown next to its placeholder
    /// and the addresses of all images are kept for [`Self::take_images`]. It
    /// is off by default.
    ///
    /// # Arguments
    ///
    /// * `is_on` - Whether they are shown and kept
    pub fn image_urls(mut self, is_on: bool) -> Self {
        self.renderer.set_image_urls(is_on);
        self
    }

    /// Returns the addresses of the images in what was rendered since the last
    /// call. The images of a table follow after its end.
    pub fn take_images(&mut self) -> Vec<String> {
        self.renderer.take_images()
    }

    /// Push a token to the renderer.
    ///
    /// Tokens are buffered until a complete line is received, then rendered.
    pub fn push(&mut self, token: &str) -> io::Result<()> {
        self.line_buffer.push_str(token);

        while let Some(pos) = self.line_buffer.find('\n') {
            let line = self.line_buffer.get(..pos).unwrap_or("").to_string();

            self.render_line(&line)?;

            self.line_buffer = self.line_buffer.get(pos + 1..).unwrap_or("").to_string();
        }
        Ok(())
    }

    /// Finish rendering, flushing any remaining buffered content.
    /// Returns the addresses of the images that were not taken yet.
    pub fn finish(mut self) -> io::Result<Vec<String>> {
        if !self.line_buffer.is_empty() {
            let line = std::mem::take(&mut self.line_buffer);
            self.render_line(&line)?;
        }
        for event in self.parser.finalize() {
            self.renderer.render_event(&event)?;
        }
        Ok(self.renderer.take_images())
    }

    fn render_line(&mut self, line: &str) -> io::Result<()> {
        for repaired in repair_line(line, self.parser.state()) {
            // The parser does not look for markup inside a code block
            let protected = if self.parser.state().is_in_code() {
                Cow::Borrowed(repaired.as_str())
            } else {
                protect_literals(&repaired)
            };
            for event in self.parser.parse_line(&protected) {
                self.renderer.render_event(&event)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::StreamdownRenderer;

    fn fixture_rendered_output(markdown: &str, width: usize) -> String {
        let mut output = Vec::new();
        let mut fixture = StreamdownRenderer::new(&mut output, width);
        fixture.push(markdown).unwrap();
        fixture.finish().unwrap();

        let actual = strip_ansi_escapes::strip(output);
        String::from_utf8(actual)
            .unwrap()
            .trim_matches('\n')
            .to_string()
    }

    fn fixture_rendered_output_from_chunks(chunks: &[&str], width: usize) -> String {
        let mut output = Vec::new();
        let mut fixture = StreamdownRenderer::new(&mut output, width);
        for chunk in chunks {
            fixture.push(chunk).unwrap();
        }
        fixture.finish().unwrap();

        let actual = strip_ansi_escapes::strip(output);
        String::from_utf8(actual)
            .unwrap()
            .trim_matches('\n')
            .to_string()
    }

    #[test]
    fn test_streaming_renderer_preserves_korean_spacing_in_structured_markdown() {
        let fixture = concat!(
            "## 구현 요약\n",
            "- 각 서비스에서 metadata key를 개별 수정하지 않고, object storage 공통 레이어에서 일괄 정규화하도록 반영했습니다.\n",
            "## 검토 사항\n",
            "- 본 수정은 업로드 시 metadata header 이름 문제를 해결합니다.\n",
            "- 추가적인 권한 정책, bucket policy, reverse proxy 제한이 있으면 별도 오류가 발생할 수 있습니다.\n",
        );
        let actual = fixture_rendered_output(fixture, 200);
        let expected = concat!(
            "## 구현 요약\n",
            "• 각 서비스에서 metadata key를 개별 수정하지 않고, object storage 공통 레이어에서 일괄 정규화하도록 반영했습니다.\n",
            "\n",
            "## 검토 사항\n",
            "• 본 수정은 업로드 시 metadata header 이름 문제를 해결합니다.\n",
            "• 추가적인 권한 정책, bucket policy, reverse proxy 제한이 있으면 별도 오류가 발생할 수 있습니다.",
        );

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_streaming_renderer_preserves_korean_spacing_when_structured_tail_arrives_in_chunks() {
        let fixture = [
            "## 검토 결과\n",
            "- 본 사례는 스트리밍 마크다운 렌더링의 공백 재조합 문제와 관련이 있습니다.\n",
            "- 핵심 구현은 공백 보존 래퍼에 위치합니다.\n",
            "- 회귀 테스트는 스트리밍 렌더러 검증 항목에 추가되어 있습니다.\n\n",
            "후속 작업은 다음과 같습니다.\n",
            "1. 변경 사항을 검토 가능한 형식으로 정리합니다.\n",
            "2. 실제 대화 출력과 유사한 통합 테스트 범위를 ",
            "확장합니다.",
        ];
        let actual = fixture_rendered_output_from_chunks(&fixture, 200);
        let expected = concat!(
            "## 검토 결과\n",
            "• 본 사례는 스트리밍 마크다운 렌더링의 공백 재조합 문제와 관련이 있습니다.\n",
            "• 핵심 구현은 공백 보존 래퍼에 위치합니다.\n",
            "• 회귀 테스트는 스트리밍 렌더러 검증 항목에 추가되어 있습니다.\n",
            "\n",
            "후속 작업은 다음과 같습니다.\n",
            "1. 변경 사항을 검토 가능한 형식으로 정리합니다.\n",
            "2. 실제 대화 출력과 유사한 통합 테스트 범위를 확장합니다.",
        );

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_streaming_renderer_wraps_blockquotes_with_prefix_width_and_long_tokens() {
        let fixture = "> supercalifragilistic\n> 한글 공백\n";
        let actual = fixture_rendered_output(fixture, 10);
        let expected = concat!(
            "│ supercal\n",
            "│ ifragili\n",
            "│ stic\n",
            "│ 한글\n",
            "│ 공백"
        );

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_streaming_renderer_wraps_blockquote_links_without_losing_separator() {
        let fixture = "> [링크](https://example.com/very/long/path) 설명\n";
        let actual = fixture_rendered_output(fixture, 20);
        let expected = concat!(
            "│ 링크\n",
            "│ (https://example.c\n",
            "│ om/very/long/path)\n",
            "│ 설명"
        );

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_streaming_renderer_wraps_nested_blockquotes_with_correct_prefix_width() {
        let fixture = ">> supercalifragilistic\n";
        let actual = fixture_rendered_output(fixture, 12);
        let expected = concat!("│ │ supercal\n", "│ │ ifragili\n", "│ │ stic");

        assert_eq!(actual, expected);
    }

    const IMAGES: &str = "# ![a](h.png)\n\nText ![b](~/my_p.png) and ![c](https://e.f/c_1.png)\n\n- ![d](l.png)\n\n> ![e](q.png)\n\n| ![f](t.png) |\n| --- |\n| ![g](u.png) |\n\n```md\n![h](code.png)\n```\n\n`![i](code.png)`\n\n![j](last.png)";

    #[test]
    fn test_images_are_kept_from_each_kind_of_block() {
        let mut output = Vec::new();
        let mut fixture = StreamdownRenderer::new(&mut output, 80).image_urls(true);
        for chunk in IMAGES.as_bytes().chunks(3) {
            fixture.push(std::str::from_utf8(chunk).unwrap()).unwrap();
        }
        let mut actual = fixture.take_images();
        actual.extend(fixture.finish().unwrap());
        let expected = [
            "h.png",
            "~/my_p.png",
            "https://e.f/c_1.png",
            "l.png",
            "q.png",
            "t.png",
            "u.png",
            "last.png",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_images_follow_after_their_line_or_table() {
        let mut fixture = StreamdownRenderer::new(Vec::new(), 80).image_urls(true);
        let actual: Vec<_> = [
            "![a](a.png)",
            " text\n",
            "| ![b](b.png) |\n",
            "| --- |\n",
            "\n",
        ]
        .into_iter()
        .map(|chunk| {
            fixture.push(chunk).unwrap();
            fixture.take_images()
        })
        .collect();
        let expected = [vec![], vec!["a.png"], vec![], vec![], vec!["b.png"]];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_only_remote_images_show_their_url() {
        let mut output = Vec::new();
        let mut fixture = StreamdownRenderer::new(&mut output, 80).image_urls(true);
        fixture
            .push("![a](https://e.f/a\u{7}_1.png) ![b](//e.f/b.png) ![c](c.png)\n")
            .unwrap();
        fixture.finish().unwrap();
        let actual = String::from_utf8(output).unwrap();
        assert!(!actual.contains('\u{7}'));
        let actual = String::from_utf8(strip_ansi_escapes::strip(actual)).unwrap();
        let expected = "[🖼 a] (https://e.f/a_1.png) [🖼 b] (//e.f/b.png) [🖼 c]\n";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_addresses_in_a_first_level_heading_keep_their_case() {
        let mut output = Vec::new();
        let mut fixture = StreamdownRenderer::new(&mut output, 80).image_urls(true);
        fixture
            .push("# One ![two](https://e.f/Two.png) [three](https://e.f/Three)\n")
            .unwrap();
        fixture.finish().unwrap();
        let actual = strip_ansi_escapes::strip_str(String::from_utf8(output).unwrap());
        let expected = "# ONE [🖼 TWO] (https://e.f/Two.png) THREE (https://e.f/Three)";
        assert_eq!(actual.trim(), expected);
    }

    #[test]
    fn test_images_are_only_placeholders_by_default() {
        let mut output = Vec::new();
        let mut fixture = StreamdownRenderer::new(&mut output, 80);
        fixture
            .push("![a](https://e.f/a.png) ![b](b.png)\n")
            .unwrap();
        let images = fixture.finish().unwrap();
        let actual = (String::from_utf8(output).unwrap(), images);
        let expected = ("[🖼 a] [🖼 b]\n".to_string(), vec![]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_single_tildes_are_kept() {
        let fixture = "# In ~/a\n\ncp ~/a `~/b` **~/c** [d](https://e.f/~g) ~5 ~~old~~\n\n- ~/h\n\n> ~/i\n\n```bash\ncp ~/j ~/k\n```\n\n~~~\n~/l\n~~~\n\n~/m";
        let actual = fixture_rendered_output(fixture, 80);
        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_table_with_single_tildes_is_aligned() {
        let fixture = "| File | Use |\n| --- | --- |\n| ~/a | one |\n| /bc | two |\n";
        let actual = fixture_rendered_output(fixture, 40);
        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_markers_that_are_text_are_kept() {
        let fixture = "# In *.rs\n\nall *.rs files, 2 * 3 = 6, _foo, `*.a` and *italic* **bold**\n\n* src/**/*.rs\n- \\*.toml\n\n> SELECT * FROM t\n\n| File | Use |\n| --- | --- |\n| *.rs | one |\n| a.rs | two |\n\n```sql\nSELECT * FROM _t\n```\n\n***\n\n*.md";
        let actual = fixture_rendered_output(fixture, 80);
        insta::assert_snapshot!(actual);
    }
}
