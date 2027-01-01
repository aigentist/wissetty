use std::path::{Path, PathBuf};

use forge_config::ForgeConfig;
use forge_fs::has_text_extension;

/// Largest PDF that is sent to a model by default: 4.5 MB, the smallest limit
/// that a provider documents for one document (Amazon Bedrock).
const DEFAULT_MAX_PDF_SIZE_BYTES: u64 = 4_500_000;

/// Number of bytes at the start of a file that are enough to find out its type.
pub const PROBE_BYTES: u64 = 64 * 1024;

/// Reasons why an image or a PDF is not sent to a model.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum VisualFileError {
    /// Models do not accept images of this type.
    #[error(
        "Images of type {mime_type} are not supported: `{}`. Use a PNG, JPEG, WebP or GIF image or a PDF.",
        path.display()
    )]
    UnsupportedImage { path: PathBuf, mime_type: String },
    /// The PDF is larger than the configured limit.
    #[error(
        "PDF `{}` has {size} bytes, more than the limit of {limit} bytes. Use a smaller PDF or increase WISSETTY_MAX_IMAGE_SIZE_BYTES.",
        path.display()
    )]
    PdfTooLarge {
        path: PathBuf,
        size: u64,
        limit: u64,
    },
}

/// Returns the largest size of a PDF in bytes. `max_image_size_bytes` raises
/// the default but does not lower it.
///
/// # Arguments
/// * `config` - The configuration with the size limits
pub fn max_pdf_size(config: &ForgeConfig) -> u64 {
    DEFAULT_MAX_PDF_SIZE_BYTES.max(config.max_image_size_bytes)
}

/// Returns the largest size in bytes of an image or a PDF that is loaded. It is
/// the highest of the limits for files, images and PDFs.
///
/// # Arguments
/// * `config` - The configuration with the size limits
pub fn max_loaded_size(config: &ForgeConfig) -> u64 {
    config.max_file_size_bytes.max(max_pdf_size(config))
}

/// Returns the MIME type of an image or a PDF that models accept, or nothing
/// if the file has to be handled as text.
///
/// # Arguments
/// * `path` - The path of the file
/// * `content` - The content of the file or at least its first `PROBE_BYTES`
/// * `size` - The size of the whole file in bytes
/// * `max_pdf_size` - The largest size of a PDF in bytes
///
/// # Errors
/// Returns an error for an image of another type and for a PDF above the limit.
pub fn detect_visual_type(
    path: &Path,
    content: &[u8],
    size: u64,
    max_pdf_size: u64,
) -> Result<Option<&'static str>, VisualFileError> {
    match detect_mime_type(path, content) {
        "application/pdf" if size > max_pdf_size => Err(VisualFileError::PdfTooLarge {
            path: path.to_path_buf(),
            size,
            limit: max_pdf_size,
        }),
        mime_type @ ("application/pdf" | "image/png" | "image/jpeg" | "image/webp"
        | "image/gif") => Ok(Some(mime_type)),
        mime_type if mime_type.starts_with("image/") => Err(VisualFileError::UnsupportedImage {
            path: path.to_path_buf(),
            mime_type: mime_type.to_string(),
        }),
        _ => Ok(None),
    }
}

/// Detects the MIME type of a file based on extension and content
fn detect_mime_type(path: &Path, content: &[u8]) -> &'static str {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);

    // Text extensions are authoritative because source files can contain
    // embedded magic-byte literals that infer would otherwise misclassify.
    match extension.as_deref() {
        Some("ipynb") => return "application/json",
        _ if has_text_extension(path) => return "text/plain",
        _ => {}
    }

    // Try infer crate first (checks magic numbers)
    if let Some(file_type) = infer::get(content) {
        return file_type.mime_type();
    }

    // Fallback to extension-based detection
    match extension.as_deref() {
        Some("pdf") => "application/pdf",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "text/plain",
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    /// Detects the type of a complete file that is within the limit for PDFs.
    fn detect(path: &str, content: &[u8]) -> Result<Option<&'static str>, VisualFileError> {
        detect_visual_type(Path::new(path), content, content.len() as u64, 1000)
    }

    #[test]
    fn test_detect_visual_type_by_content() {
        let fixture = [
            ("document", b"header%PDF-1.4".as_slice()),
            ("document.pdf", b"%PDF-1.4".as_slice()),
            ("image", b"\x89PNG\r\n\x1a\n".as_slice()),
            ("photo.unknown", b"\xFF\xD8\xFF".as_slice()),
            ("animation.png", b"GIF89a".as_slice()),
            ("picture", b"RIFF\0\0\0\0WEBPVP8 ".as_slice()),
        ];
        let actual = fixture.map(|(path, content)| detect(path, content));
        let expected = [
            Ok(Some("application/pdf")),
            Ok(Some("application/pdf")),
            Ok(Some("image/png")),
            Ok(Some("image/jpeg")),
            Ok(Some("image/gif")),
            Ok(Some("image/webp")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_detect_visual_type_by_extension() {
        let fixture = [
            "document.PDF",
            "image.png",
            "photo.JPG",
            "photo.jpeg",
            "animation.Gif",
            "picture.WEBP",
        ];
        let actual = fixture.map(|path| detect(path, b"not magic bytes"));
        let expected = [
            Ok(Some("application/pdf")),
            Ok(Some("image/png")),
            Ok(Some("image/jpeg")),
            Ok(Some("image/jpeg")),
            Ok(Some("image/gif")),
            Ok(Some("image/webp")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_detect_visual_type_ignores_known_text_extensions() {
        let content = format!("// {}%PDF-1.4", " ".repeat(446));
        let fixture = [
            "ipynb", "txt", "md", "rs", "toml", "yaml", "yml", "json", "js", "ts", "py", "sh",
            "tsx", "jsx", "go", "java", "c", "h", "cpp", "html", "css", "sql", "TSX",
        ];
        let actual =
            fixture.map(|extension| detect(&format!("source.{extension}"), content.as_bytes()));
        let expected = fixture.map(|_| Ok(None));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_detect_visual_type_ignores_text_and_archives() {
        let fixture = [("README", "Hello, world!"), ("archive", "PK\x03\x04")];
        let actual = fixture.map(|(path, content)| detect(path, content.as_bytes()));
        let expected = [Ok(None), Ok(None)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_detect_visual_type_rejects_other_images() {
        let actual = detect("/test/old.bmp", b"BM\0\0").unwrap_err().to_string();
        let expected = "Images of type image/bmp are not supported: `/test/old.bmp`. Use a PNG, JPEG, WebP or GIF image or a PDF.";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_detect_visual_type_limits_only_pdfs() {
        let path = Path::new("/test/file");
        let fixture = [
            (b"%PDF-1.4".as_slice(), 100),
            (b"%PDF-1.4".as_slice(), 101),
            (b"\x89PNG\r\n\x1a\n".as_slice(), 101),
        ];
        let actual = fixture.map(|(content, size)| detect_visual_type(path, content, size, 100));
        let expected = [
            Ok(Some("application/pdf")),
            Err(VisualFileError::PdfTooLarge { path: path.to_path_buf(), size: 101, limit: 100 }),
            Ok(Some("image/png")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_size_limits_follow_the_configuration() {
        let fixture =
            [(100, 200), (100, 5_000_000), (6_000_000, 200)].map(|(file, image)| ForgeConfig {
                max_file_size_bytes: file,
                max_image_size_bytes: image,
                ..Default::default()
            });
        let actual = fixture.map(|config| (max_pdf_size(&config), max_loaded_size(&config)));
        let expected = [
            (4_500_000, 4_500_000),
            (5_000_000, 5_000_000),
            (4_500_000, 6_000_000),
        ];
        assert_eq!(actual, expected);
    }
}
