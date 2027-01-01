use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use forge_app::{
    Content, EnvironmentInfra, FileInfoInfra, FileReaderInfra as InfraFsReadService, FsReadService,
    ReadOutput, compute_hash,
};
use forge_domain::{FileInfo, Image};

use crate::range::resolve_range;
use crate::utils::assert_absolute_path;
use crate::visual_file::{detect_visual_type, max_loaded_size, max_pdf_size};

/// Truncates a line to the maximum length if it exceeds the limit
fn truncate_line(line: &str, max_length: usize) -> String {
    if line.len() > max_length {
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
/// max_read_lines limit. A range exceeding this limit results in an error.
/// Images and PDFs are returned as visual content for the model. Images are
/// subject to the max_image_size_bytes limit; PDFs have a higher limit, which
/// max_image_size_bytes can raise further.
pub struct ForgeFsRead<F> {
    infra: Arc<F>,
}

impl<F> ForgeFsRead<F> {
    pub fn new(infra: Arc<F>) -> Self {
        Self { infra }
    }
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

        // Validate with the larger limit initially since we don't know file
        // type yet
        assert_file_size(&*self.infra, path, max_loaded_size(&config)).await?;

        // Read file content to detect MIME type
        let raw_content = self
            .infra
            .read(path)
            .await
            .with_context(|| format!("Failed to read file from {}", path.display()))?;

        // Handle visual content (PDFs and images)
        if let Some(mime_type) = detect_visual_type(path, &raw_content, max_pdf_size(&config))? {
            // Convert to base64 image
            let image = Image::new_bytes(raw_content, mime_type);
            if !image.is_pdf() {
                assert_file_size(&*self.infra, path, config.max_image_size_bytes)
                    .await
                    .context(
                        "Image exceeds size limit. Compress the image or increase WISSETTY_MAX_IMAGE_SIZE_BYTES.",
                    )?;
            }
            let hash = compute_hash(image.url());

            return Ok(ReadOutput {
                content: Content::image(image),
                info: FileInfo::new(0, 0, 0, hash),
            });
        }

        // Handle text content (including Jupyter notebooks)
        // The first check allows the size of a PDF, which can be larger
        let max_text_size = config.max_file_size_bytes.max(config.max_image_size_bytes);
        assert_file_size(&*self.infra, path, max_text_size).await?;

        let (start_line, end_line) = resolve_range(start_line, end_line, config.max_read_lines);

        // Convert bytes to UTF-8 string
        let full_content = String::from_utf8(raw_content)
            .with_context(|| format!("Failed to read file as UTF-8 from {}", path.display()))?;

        let hash = compute_hash(&full_content);

        // Now extract the requested range from the content we already have
        let lines: Vec<&str> = full_content.lines().collect();
        let total_lines = lines.len() as u64;

        // Convert to 0-based indexing and clamp to valid range
        let start_pos = start_line
            .saturating_sub(1)
            .min(total_lines.saturating_sub(1));
        let end_pos = end_line
            .saturating_sub(1)
            .min(total_lines.saturating_sub(1));

        // Extract requested lines
        let content = if start_pos == 0 && end_pos >= total_lines.saturating_sub(1) {
            // Return full content with line truncation
            lines
                .iter()
                .map(|line| truncate_line(line, config.max_line_chars))
                .collect::<Vec<_>>()
                .join("\n")
        } else if total_lines == 0 {
            String::new()
        } else {
            // Return range with line truncation
            lines
                .get(start_pos as usize..=end_pos as usize)
                .map(|slice| {
                    slice
                        .iter()
                        .map(|line| truncate_line(line, config.max_line_chars))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default()
        };

        let file_info = FileInfo::new(start_line, end_line, total_lines, hash);

        Ok(ReadOutput { content: Content::file(content), info: file_info })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use forge_config::ForgeConfig;
    use pretty_assertions::assert_eq;
    use tempfile::NamedTempFile;
    use tokio::fs;

    use super::*;
    use crate::attachment::tests::{MockCompositeService, MockFileService};

    fn typescript_with_embedded_pdf_magic() -> String {
        format!("// {}%PDF-1.4", " ".repeat(446))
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

    fn read_fixture(
        path: &str,
        content: String,
        config: ForgeConfig,
    ) -> ForgeFsRead<MockCompositeService> {
        let infra = MockCompositeService::new().config(config);
        infra.add_file(PathBuf::from(path), content);
        ForgeFsRead::new(Arc::new(infra))
    }

    fn limits(max_file_size_bytes: u64, max_image_size_bytes: u64) -> ForgeConfig {
        ForgeConfig {
            max_file_size_bytes,
            max_image_size_bytes,
            max_read_lines: 2000,
            max_line_chars: 2000,
            ..Default::default()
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
                    .map(|output| output.content.as_image().unwrap().mime_type().clone())
                    .map_err(|error| error.to_string()),
            );
        }

        let expected = vec![
            Ok("application/pdf".to_string()),
            Err("PDF `/test/document.pdf` has 4500001 bytes, more than the limit of 4500000 bytes. Use a smaller PDF or increase WISSETTY_MAX_IMAGE_SIZE_BYTES.".to_string()),
            Ok("application/pdf".to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fs_read_keeps_the_limits_for_text_and_images() {
        let fixture = [
            ("/test/server.log", "x".repeat(2000)),
            ("/test/image.gif", format!("{:<2000}", "GIF89a")),
        ];

        let mut actual = Vec::new();
        for (path, content) in fixture {
            let error = read_fixture(path, content, limits(1000, 500))
                .read(path.to_string(), None, None)
                .await
                .unwrap_err();
            actual.push(format!("{error:#}"));
        }

        let expected = vec![
            "File size (2000 bytes) exceeds the maximum allowed size of 1000 bytes".to_string(),
            "Image exceeds size limit. Compress the image or increase WISSETTY_MAX_IMAGE_SIZE_BYTES.: File size (2000 bytes) exceeds the maximum allowed size of 500 bytes".to_string(),
        ];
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
        let actual = truncate_line(line, 100);
        assert_eq!(actual, "short line");
    }

    #[test]
    fn test_truncate_line_exact_length() {
        let line = "exactly 17 chars!";
        assert_eq!(line.len(), 17);
        let actual = truncate_line(line, 17);
        assert_eq!(actual, "exactly 17 chars!");
    }

    #[test]
    fn test_truncate_line_long_line() {
        let line = "this is a very long line that exceeds the maximum length";
        let actual = truncate_line(line, 20);
        assert_eq!(actual.len(), 58); // 20 chars + "... [truncated, line exceeds 20 chars]"
        assert!(actual.starts_with("this is a very long"));
        assert!(actual.contains("[truncated"));
        assert!(!actual.contains("exceeds the maximum length"));
    }

    #[test]
    fn test_truncate_line_empty() {
        let line = "";
        let actual = truncate_line(line, 100);
        assert_eq!(actual, "");
    }

    #[test]
    fn test_truncate_line_unicode() {
        let line = "🚀🚀🚀🚀🚀"; // Each emoji is 4 chars, total 20
        let actual = truncate_line(line, 12);
        // Should truncate at byte boundary, not character boundary
        println!("{}", actual);
        assert_eq!(actual.len(), 50); // 12 bytes + truncation message
        assert!(actual.contains("truncated"));
    }
}
