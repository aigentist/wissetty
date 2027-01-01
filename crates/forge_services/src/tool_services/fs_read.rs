use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use forge_app::{
    Content, EnvironmentInfra, FileInfoInfra, FileReaderInfra as InfraFsReadService, FsReadService,
    ReadOutput, compute_hash,
};
use forge_config::ForgeConfig;
use forge_domain::{FileInfo, Image};
use forge_fs::has_text_extension;

use crate::image_scale::{can_scale, fit_image};
use crate::range::resolve_range;
use crate::utils::assert_absolute_path;
use crate::visual_file::{PROBE_BYTES, detect_visual_type, max_pdf_size};

/// Truncates a line to the maximum length if it exceeds the limit. A line
/// whose bytes were partially discarded by the streaming reader still gets
/// the note, even when the kept text alone is within the limit.
fn truncate_line(line: &str, max_length: usize, overflowed: bool) -> String {
    if overflowed || line.len() > max_length {
        // Use char indices to avoid panicking on unicode boundaries
        let truncated = line
            .char_indices()
            .take_while(|(idx, _)| *idx < max_length)
            .map(|(_, ch)| ch)
            .collect::<String>();
        format!(
            "{}... [truncated, line exceeds {} chars]",
            truncated, max_length
        )
    } else {
        line.to_string()
    }
}

/// Validates that file size does not exceed the maximum allowed file size.
///
/// # Arguments
/// * `infra` - The infrastructure instance providing file metadata services
/// * `path` - The file path to check
/// * `max_file_size` - Maximum allowed file size in bytes
///
/// # Returns
/// * `Ok(())` if file size is within limits
/// * `Err(anyhow::Error)` if file exceeds max_file_size
pub async fn assert_file_size<F: FileInfoInfra>(
    infra: &F,
    path: &Path,
    max_file_size: u64,
) -> anyhow::Result<()> {
    let file_size = infra.file_size(path).await?;
    if file_size > max_file_size {
        return Err(anyhow::anyhow!(
            "File size ({file_size} bytes) exceeds the maximum allowed size of {max_file_size} bytes"
        ));
    }
    Ok(())
}

/// Reads file contents from the specified absolute path. Ideal for analyzing
/// code, configuration files, documentation, or textual data. Returns the
/// content as a string. For files larger than the configured
/// max_read_lines limit (2,000 lines by default), the tool automatically
/// returns only the first max_read_lines lines. You should always rely
/// on this default behavior and avoid specifying custom ranges unless
/// absolutely necessary. If needed, specify a range with the start_line and
/// end_line parameters, ensuring the total range does not exceed the
/// max_read_lines limit; a wider range is clamped to it. Text files of any
/// size can be read this way, and a range loads only the requested lines.
/// Images and PDFs are returned as visual content for the model. A PNG, JPEG or
/// WebP above the max_image_size_bytes limit is reduced to it, a GIF above it
/// is an error. PDFs have a higher limit, which max_image_size_bytes can raise.
pub struct ForgeFsRead<F> {
    infra: Arc<F>,
}

impl<F> ForgeFsRead<F> {
    pub fn new(infra: Arc<F>) -> Self {
        Self { infra }
    }
}

impl<F: InfraFsReadService> ForgeFsRead<F> {
    /// Streams the text content and returns only the requested lines
    async fn read_text(
        &self,
        path: &Path,
        start_line: Option<u64>,
        end_line: Option<u64>,
        config: &ForgeConfig,
    ) -> anyhow::Result<ReadOutput> {
        let (start_line, end_line) = resolve_range(start_line, end_line, config.max_read_lines);

        // A line of max_line_chars characters is at most four times as many
        // bytes, so this cap never cuts the characters the line truncation
        // keeps. Overflow-safe for the degenerate limit of zero.
        let max_line_bytes = config.max_line_chars.saturating_mul(4);

        let output = self
            .infra
            .read_lines_utf8(path, start_line, end_line, max_line_bytes)
            .await?;

        let content = output
            .lines
            .iter()
            .map(|line| truncate_line(&line.text, config.max_line_chars, line.truncated))
            .collect::<Vec<_>>()
            .join("\n");

        let file_info = FileInfo::new(
            start_line,
            end_line,
            output.total_lines,
            output.content_hash,
        );

        Ok(ReadOutput { content: Content::file(content), info: file_info })
    }
}

impl<F: FileInfoInfra + InfraFsReadService> ForgeFsRead<F> {
    /// Reads an image or PDF with its MIME type and returns nothing for a text
    /// file. Only PDFs and images that can be scaled down may be above the
    /// limit for images.
    async fn load_visual(
        &self,
        path: &Path,
        config: &ForgeConfig,
    ) -> anyhow::Result<Option<(Vec<u8>, &'static str)>> {
        // Known text files stream, so their size does not matter
        if has_text_extension(path) {
            return Ok(None);
        }

        // Classify everything else by a bounded probe. It is long enough to
        // hold every image within the limit, so those need no second read.
        let probe_len = config
            .max_image_size_bytes
            .saturating_add(1)
            .max(PROBE_BYTES);
        let probe = self.infra.read_prefix(path, probe_len).await?;
        let probe_size = probe.len() as u64;
        let is_complete = probe_size < probe_len;
        let size = if is_complete {
            probe_size
        } else {
            self.infra.file_size(path).await?.max(probe_size)
        };

        let Some(mime_type) = detect_visual_type(path, &probe, size, max_pdf_size(config))? else {
            return Ok(None);
        };
        if can_scale(mime_type) {
            let limit = config.max_file_size_bytes.max(config.max_image_size_bytes);
            assert_file_size(&*self.infra, path, limit).await?;
        } else if mime_type != "application/pdf" {
            assert_file_size(&*self.infra, path, config.max_image_size_bytes)
                .await
                .context("Image exceeds size limit. Compress the image or increase WISSETTY_MAX_IMAGE_SIZE_BYTES.")?;
        }

        if is_complete {
            return Ok(Some((probe, mime_type)));
        }
        let content = self
            .infra
            .read(path)
            .await
            .with_context(|| format!("Failed to read file from {}", path.display()))?;
        Ok(Some((content, mime_type)))
    }
}

/// Hash of an image or PDF as it is on disk, also when a smaller image is sent.
/// Stored conversations have the hash of the data URL.
fn visual_hash(content: &[u8], mime_type: &str) -> String {
    compute_hash(Image::new_bytes(content.to_vec(), mime_type).url())
}

#[async_trait::async_trait]
impl<F: FileInfoInfra + EnvironmentInfra<Config = forge_config::ForgeConfig> + InfraFsReadService>
    FsReadService for ForgeFsRead<F>
{
    async fn read(
        &self,
        path: String,
        start_line: Option<u64>,
        end_line: Option<u64>,
    ) -> anyhow::Result<ReadOutput> {
        let path = Path::new(&path);
        assert_absolute_path(path)?;

        let config = self.infra.get_config()?;

        if let Some((content, mime_type)) = self.load_visual(path, &config).await? {
            let hash = visual_hash(&content, mime_type);
            let image = if can_scale(mime_type) {
                fit_image(content, mime_type, config.max_image_size_bytes).await?
            } else {
                Image::new_bytes(content, mime_type)
            };

            return Ok(ReadOutput {
                content: Content::image(image),
                info: FileInfo::new(0, 0, 0, hash),
            });
        }

        // Handle text content (including Jupyter notebooks)
        self.read_text(path, start_line, end_line, &config).await
    }

    async fn content_hash(&self, path: String) -> anyhow::Result<String> {
        let path = Path::new(&path);
        assert_absolute_path(path)?;

        let config = self.infra.get_config()?;
        if let Some((content, mime_type)) = self.load_visual(path, &config).await? {
            return Ok(visual_hash(&content, mime_type));
        }
        let output = self.read_text(path, None, None, &config).await?;
        Ok(output.info.content_hash)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use image::ImageFormat;
    use pretty_assertions::assert_eq;
    use tempfile::NamedTempFile;
    use tokio::fs;

    use super::*;
    use crate::attachment::tests::{MockCompositeService, MockFileService};
    use crate::image_scale::tests::{file, noise};

    fn typescript_with_embedded_pdf_magic() -> String {
        let mut fixture = "// ".to_string();
        fixture.push_str(&" ".repeat(449 - fixture.len()));
        fixture.push_str("%PDF-1.4");
        fixture
    }

    // Helper to create a temporary file with specific content size
    async fn create_test_file_with_size(size: usize) -> anyhow::Result<NamedTempFile> {
        let file = NamedTempFile::new()?;
        let content = "x".repeat(size);
        fs::write(file.path(), content).await?;
        Ok(file)
    }

    #[tokio::test]
    async fn test_assert_file_size_within_limit() {
        let fixture = create_test_file_with_size(13).await.unwrap();
        let infra = MockFileService::new();
        // Add the file to the mock infrastructure
        infra.add_file(fixture.path().to_path_buf(), "x".repeat(13));
        let actual = assert_file_size(&infra, fixture.path(), 20u64).await;
        assert!(actual.is_ok());
    }

    #[tokio::test]
    async fn test_assert_file_size_exactly_at_limit() {
        let fixture = create_test_file_with_size(6).await.unwrap();
        let infra = MockFileService::new();
        infra.add_file(fixture.path().to_path_buf(), "x".repeat(6));
        let actual = assert_file_size(&infra, fixture.path(), 6u64).await;
        assert!(actual.is_ok());
    }

    #[tokio::test]
    async fn test_assert_file_size_exceeds_limit() {
        let fixture = create_test_file_with_size(45).await.unwrap();
        let infra = MockFileService::new();
        infra.add_file(fixture.path().to_path_buf(), "x".repeat(45));
        let actual = assert_file_size(&infra, fixture.path(), 10u64).await;
        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_assert_file_size_empty_content() {
        let fixture = create_test_file_with_size(0).await.unwrap();
        let infra = MockFileService::new();
        infra.add_file(fixture.path().to_path_buf(), "".to_string());
        let actual = assert_file_size(&infra, fixture.path(), 100u64).await;
        assert!(actual.is_ok());
    }

    #[tokio::test]
    async fn test_assert_file_size_zero_limit() {
        let fixture = create_test_file_with_size(1).await.unwrap();
        let infra = MockFileService::new();
        infra.add_file(fixture.path().to_path_buf(), "x".to_string());
        let actual = assert_file_size(&infra, fixture.path(), 0u64).await;
        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_assert_file_size_large_content() {
        let fixture = create_test_file_with_size(1000).await.unwrap();
        let infra = MockFileService::new();
        infra.add_file(fixture.path().to_path_buf(), "x".repeat(1000));
        let actual = assert_file_size(&infra, fixture.path(), 999u64).await;
        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_assert_file_size_large_content_within_limit() {
        let fixture = create_test_file_with_size(1000).await.unwrap();
        let infra = MockFileService::new();
        infra.add_file(fixture.path().to_path_buf(), "x".repeat(1000));
        let actual = assert_file_size(&infra, fixture.path(), 1000u64).await;
        assert!(actual.is_ok());
    }

    #[tokio::test]
    async fn test_assert_file_size_unicode_content() {
        let file = NamedTempFile::new().unwrap();
        fs::write(file.path(), "🚀🚀🚀").await.unwrap(); // Each emoji is 4 bytes in UTF-8 = 12 bytes total
        let infra = MockFileService::new();
        infra.add_file(file.path().to_path_buf(), "🚀🚀🚀".to_string());
        let actual = assert_file_size(&infra, file.path(), 12u64).await;
        assert!(actual.is_ok());
    }

    #[tokio::test]
    async fn test_assert_file_size_unicode_content_exceeds() {
        let file = NamedTempFile::new().unwrap();
        fs::write(file.path(), "🚀🚀🚀🚀").await.unwrap(); // 4 emojis = 16 bytes, exceeds 12 byte limit
        let infra = MockFileService::new();
        infra.add_file(file.path().to_path_buf(), "🚀🚀🚀🚀".to_string());
        let actual = assert_file_size(&infra, file.path(), 12u64).await;
        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_assert_file_size_error_message() {
        let file = NamedTempFile::new().unwrap();
        fs::write(file.path(), "too long content").await.unwrap(); // 16 bytes
        let infra = MockFileService::new();
        infra.add_file(file.path().to_path_buf(), "too long content".to_string());
        let actual = assert_file_size(&infra, file.path(), 5u64).await;
        let expected = "File size (16 bytes) exceeds the maximum allowed size of 5 bytes";
        assert!(actual.is_err());
        assert_eq!(actual.unwrap_err().to_string(), expected);
    }

    #[tokio::test]
    async fn test_fs_read_returns_typescript_with_embedded_pdf_magic_as_text() {
        let path = PathBuf::from("/test/src/media/kind.ts");
        let source = typescript_with_embedded_pdf_magic();
        let infra = Arc::new(MockCompositeService::new());
        infra.add_file(path.clone(), source.clone());
        let fixture = ForgeFsRead::new(infra);
        let output = fixture
            .read(path.display().to_string(), None, None)
            .await
            .unwrap();
        let actual = (output.content.file_content().to_string(), output.info);
        let expected = (
            source.clone(),
            FileInfo::new(1, 2000, 1, compute_hash(&source)),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fs_read_unknown_and_extensionless_pdf_magic_remains_visual() {
        let content = typescript_with_embedded_pdf_magic();
        for path in [
            "/test/document.pdf",
            "/test/document.unknown",
            "/test/document",
        ] {
            let infra = Arc::new(MockCompositeService::new());
            infra.add_file(PathBuf::from(path), content.clone());
            let fixture = ForgeFsRead::new(infra);

            let output = fixture.read(path.to_string(), None, None).await.unwrap();
            let actual = (output.content.as_image().cloned(), output.info);

            let image = Image::new_bytes(content.as_bytes().to_vec(), "application/pdf");
            let info = FileInfo::new(0, 0, 0, compute_hash(image.url()));
            let expected = (Some(image), info);
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_fs_read_reduces_a_large_image_and_keeps_the_hash_of_the_file() {
        let path = "/test/large.png";
        let content = file(&noise(400, 300), ImageFormat::Png);
        let before = content.len() as u64;
        let infra = Arc::new(MockCompositeService::new());
        infra.add_file(PathBuf::from(path), content.clone());
        let fixture = ForgeFsRead::new(infra);

        let output = fixture.read(path.to_string(), None, None).await.unwrap();

        let image = output.content.as_image().unwrap();
        let after = BASE64_STANDARD.decode(image.data()).unwrap().len() as u64;
        assert!(after <= 262_144, "{after} bytes");
        let actual = (
            *image.reduction(),
            output.info.content_hash,
            fixture.content_hash(path.to_string()).await.unwrap(),
        );
        let hash = compute_hash(Image::new_bytes(content, "image/png").url());
        let expected = (Some((before, after)), hash.clone(), hash);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_content_hash_of_text_is_the_one_of_read() {
        let path = "/test/file1.txt".to_string();
        let fixture = ForgeFsRead::new(Arc::new(MockCompositeService::new()));

        let actual = fixture.content_hash(path.clone()).await.unwrap();

        let expected = fixture.read(path, None, None).await.unwrap();
        assert_eq!(actual, expected.info.content_hash);
    }

    fn read_fixture(
        path: &str,
        content: String,
        config: ForgeConfig,
    ) -> ForgeFsRead<MockCompositeService> {
        let infra = MockCompositeService::new().with_config(config);
        infra.add_file(PathBuf::from(path), content);
        ForgeFsRead::new(Arc::new(infra))
    }

    fn limits(max_file_size_bytes: u64, max_image_size_bytes: u64) -> ForgeConfig {
        ForgeConfig {
            max_file_size_bytes,
            max_image_size_bytes,
            ..config_with(2000)
        }
    }

    #[tokio::test]
    async fn test_fs_read_applies_the_pdf_limit() {
        let path = "/test/document.pdf";
        let pdf = |size: usize| format!("%PDF-1.4{}", " ".repeat(size - 8));
        let fixture = [
            (300_000, limits(1000, 262_144)),
            (4_500_001, limits(104_857_600, 262_144)),
            (4_500_001, limits(1000, 5_000_000)),
        ];

        let mut actual = Vec::new();
        for (size, config) in fixture {
            let output = read_fixture(path, pdf(size), config)
                .read(path.to_string(), None, None)
                .await;
            actual.push(
                output
                    .map(|output| {
                        let image = output.content.as_image().unwrap();
                        let length = BASE64_STANDARD.decode(image.data()).unwrap().len();
                        (image.mime_type().clone(), length)
                    })
                    .map_err(|error| error.to_string()),
            );
        }

        let expected = vec![
            Ok(("application/pdf".to_string(), 300_000)),
            Err("PDF `/test/document.pdf` has 4500001 bytes, more than the limit of 4500000 bytes. Use a smaller PDF or increase WISSETTY_MAX_IMAGE_SIZE_BYTES.".to_string()),
            Ok(("application/pdf".to_string(), 4_500_001)),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fs_read_refuses_a_large_gif() {
        let path = "/test/animation.gif";
        let fixture = [(8, 3), (300_000, 262_144)];

        let mut actual = Vec::new();
        for (size, limit) in fixture {
            let content = format!("GIF89a{}", " ".repeat(size - 6));
            let error = read_fixture(path, content, limits(104_857_600, limit))
                .read(path.to_string(), None, None)
                .await
                .unwrap_err();
            actual.push(format!("{error:#}"));
        }

        let expected = fixture.map(|(size, limit)| {
            format!("Image exceeds size limit. Compress the image or increase WISSETTY_MAX_IMAGE_SIZE_BYTES.: File size ({size} bytes) exceeds the maximum allowed size of {limit} bytes")
        });
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fs_read_rejects_other_images() {
        let path = "/test/old.bmp";
        let fixture = read_fixture(path, "BM\0\0".to_string(), limits(1000, 1000));
        let actual = fixture
            .read(path.to_string(), None, None)
            .await
            .unwrap_err()
            .to_string();
        let expected = "Images of type image/bmp are not supported: `/test/old.bmp`. Use a PNG, JPEG, WebP or GIF image or a PDF.";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_truncate_line_short_line() {
        let line = "short line";
        let actual = truncate_line(line, 100, false);
        assert_eq!(actual, "short line");
    }

    #[test]
    fn test_truncate_line_exact_length() {
        let line = "exactly 17 chars!";
        assert_eq!(line.len(), 17);
        let actual = truncate_line(line, 17, false);
        assert_eq!(actual, "exactly 17 chars!");
    }

    #[test]
    fn test_truncate_line_long_line() {
        let line = "this is a very long line that exceeds the maximum length";
        let actual = truncate_line(line, 20, false);
        assert_eq!(actual.len(), 58); // 20 chars + "... [truncated, line exceeds 20 chars]"
        assert!(actual.starts_with("this is a very long"));
        assert!(actual.contains("[truncated"));
        assert!(!actual.contains("exceeds the maximum length"));
    }

    #[test]
    fn test_truncate_line_empty() {
        let line = "";
        let actual = truncate_line(line, 100, false);
        assert_eq!(actual, "");
    }

    #[test]
    fn test_truncate_line_unicode() {
        let line = "🚀🚀🚀🚀🚀"; // Each emoji is 4 chars, total 20
        let actual = truncate_line(line, 12, false);
        // Should truncate at byte boundary, not character boundary
        println!("{}", actual);
        assert_eq!(actual.len(), 50); // 12 bytes + truncation message
        assert!(actual.contains("truncated"));
    }

    #[test]
    fn test_truncate_line_overflowed_forces_note_below_limit() {
        // The streaming reader kept only "a" of "a🚀" because the four-byte
        // cap cut the emoji; the note must still fire like for the full line
        let actual = truncate_line("a", 1, true);
        let expected = "a... [truncated, line exceeds 1 chars]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_truncate_line_zero_limit_note_alone() {
        let actual = truncate_line("x", 0, true);
        let expected = "... [truncated, line exceeds 0 chars]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_truncate_line_zero_limit_blank_line_stays_blank() {
        let actual = truncate_line("", 0, false);
        assert_eq!(actual, "");
    }

    /// Config matching the mock defaults with one overridden field
    fn config_with(max_line_chars: usize) -> forge_config::ForgeConfig {
        forge_config::ForgeConfig {
            max_read_lines: 2000,
            max_line_chars,
            max_image_size_bytes: 262_144,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn test_fs_read_range_returns_only_requested_lines() {
        let path = PathBuf::from("/test/lines.txt");
        let infra = Arc::new(MockCompositeService::new());
        infra.add_file(path.clone(), "l1\nl2\nl3\nl4\nl5".to_string());
        let fixture = ForgeFsRead::new(infra);

        let output = fixture
            .read(path.display().to_string(), Some(2), Some(4))
            .await
            .unwrap();
        let source = "l1\nl2\nl3\nl4\nl5";
        let actual = (output.content.file_content().to_string(), output.info);
        let expected = (
            "l2\nl3\nl4".to_string(),
            FileInfo::new(2, 4, 5, compute_hash(source)),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fs_read_start_beyond_end_clamps_to_last_line() {
        let path = PathBuf::from("/test/lines.txt");
        let source = "l1\nl2\nl3\nl4\nl5";
        let infra = Arc::new(MockCompositeService::new());
        infra.add_file(path.clone(), source.to_string());
        let fixture = ForgeFsRead::new(infra);

        let output = fixture
            .read(path.display().to_string(), Some(10), None)
            .await
            .unwrap();
        let actual = (output.content.file_content().to_string(), output.info);
        let expected = (
            "l5".to_string(),
            FileInfo::new(10, 2009, 5, compute_hash(source)),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fs_read_reads_text_larger_than_file_size_limit() {
        let path = PathBuf::from("/test/big.txt");
        let source = "y".repeat(64);
        let infra = Arc::new(
            MockCompositeService::new().with_config(forge_config::ForgeConfig {
                max_file_size_bytes: 8,
                ..config_with(2000)
            }),
        );
        infra.add_file(path.clone(), source.clone());
        let fixture = ForgeFsRead::new(infra);

        let output = fixture
            .read(path.display().to_string(), None, None)
            .await
            .unwrap();
        let actual = (output.content.file_content().to_string(), output.info);
        let expected = (
            source.clone(),
            FileInfo::new(1, 2000, 1, compute_hash(&source)),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fs_read_multibyte_line_cut_at_cap_keeps_truncation_note() {
        // "a🚀" is five bytes; a four-byte cap cuts the emoji and the kept
        // text alone is within the limit of one char, but the note must fire
        let path = PathBuf::from("/test/rocket.txt");
        let source = "a🚀";
        let infra = Arc::new(MockCompositeService::new().with_config(config_with(1)));
        infra.add_file(path.clone(), source.to_string());
        let fixture = ForgeFsRead::new(infra);

        let output = fixture
            .read(path.display().to_string(), None, None)
            .await
            .unwrap();
        let actual = (output.content.file_content().to_string(), output.info);
        let expected = (
            "a... [truncated, line exceeds 1 chars]".to_string(),
            FileInfo::new(1, 2000, 1, compute_hash(source)),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fs_read_zero_line_limit_blank_line_stays_blank() {
        let path = PathBuf::from("/test/mixed.txt");
        let source = "x\n\ny";
        let infra = Arc::new(MockCompositeService::new().with_config(config_with(0)));
        infra.add_file(path.clone(), source.to_string());
        let fixture = ForgeFsRead::new(infra);

        let output = fixture
            .read(path.display().to_string(), None, None)
            .await
            .unwrap();
        let actual = (output.content.file_content().to_string(), output.info);
        let expected = (
            "... [truncated, line exceeds 0 chars]\n\n... [truncated, line exceeds 0 chars]"
                .to_string(),
            FileInfo::new(1, 2000, 3, compute_hash(source)),
        );
        assert_eq!(actual, expected);
    }
}
