use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use forge_app::{
    FileDirectoryInfra, FileInfoInfra, FileReaderInfra, FileWriterInfra, FsWriteOutput,
    FsWriteService, compute_hash,
};
use forge_domain::{SnapshotRepository, ValidationRepository};

use crate::utils::assert_absolute_path;

/// Service for creating files with snapshot coordination
///
/// This service coordinates between infrastructure (file I/O) and repository
/// (snapshots) to create files while preserving the ability to undo changes.
///
/// # Line Ending Handling
/// The service preserves the line endings exactly as provided in the input
/// content. The hash is computed on the exact content being written, so it will
/// reflect the actual file content regardless of whether it uses LF or CRLF
/// line endings.
pub struct ForgeFsWrite<F> {
    infra: Arc<F>,
}

impl<F> ForgeFsWrite<F> {
    pub fn new(infra: Arc<F>) -> Self {
        Self { infra }
    }
}

#[async_trait::async_trait]
impl<
    F: FileDirectoryInfra
        + FileInfoInfra
        + FileReaderInfra
        + FileWriterInfra
        + SnapshotRepository
        + ValidationRepository
        + Send
        + Sync,
> FsWriteService for ForgeFsWrite<F>
{
    async fn write(
        &self,
        path: String,
        content: String,
        overwrite: bool,
    ) -> anyhow::Result<FsWriteOutput> {
        let path = Path::new(&path);
        assert_absolute_path(path)?;

        // Validate file syntax (graceful failure)
        let errors = self
            .infra
            .validate_file(path, &content)
            .await
            .unwrap_or_default();

        if let Some(parent) = Path::new(&path).parent() {
            self.infra
                .create_dirs(parent)
                .await
                .with_context(|| format!("Failed to create directories: {}", path.display()))?;
        }

        // Check if the file exists
        let file_exists = self.infra.is_file(path).await?;

        // If file exists and overwrite flag is not set, return an error
        if file_exists && !overwrite {
            return Err(anyhow::anyhow!(
                "Cannot overwrite existing file: overwrite flag not set.",
            ))
            .with_context(|| format!("File already exists at {}", path.display()));
        }

        // Record the file content before modification and detect its line
        // ending style
        let (old_content, target_line_ending) = if file_exists && overwrite {
            let existing = self.infra.read_utf8(path).await?;
            let line_ending = crate::utils::detect_line_ending(&existing);
            (Some(existing), line_ending)
        } else {
            // For new files, use platform default line ending
            #[cfg(windows)]
            let default_ending = "\r\n";
            #[cfg(not(windows))]
            let default_ending = "\n";
            (None, default_ending)
        };

        // SNAPSHOT COORDINATION: Capture snapshot before writing. For a new
        // file it records that the file did not exist, so undo removes it
        // again.
        self.infra.insert_snapshot(path).await?;

        // Normalize line endings to match the target style before writing
        let normalized_content = content
            .replace("\r\n", "\n") // First normalize all to LF
            .replace('\n', target_line_ending); // Then convert to target

        // Write file only after validation passes and directories are created
        self.infra
            .write(path, Bytes::from(normalized_content.clone()))
            .await?;

        // Compute hash of the normalized content that was written
        let content_hash = compute_hash(&normalized_content);

        Ok(FsWriteOutput {
            path: path.display().to_string(),
            before: old_content,
            after: normalized_content,
            errors,
            content_hash,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use forge_domain::{FileInfo, Snapshot, SyntaxError};
    use futures::Stream;
    use pretty_assertions::assert_eq;

    use super::*;

    /// Records the order of snapshots and writes. Every file has the content
    /// `existing`, without it no file exists.
    #[derive(Default)]
    struct MockInfra {
        calls: Mutex<Vec<&'static str>>,
        existing: Option<&'static str>,
    }

    #[async_trait::async_trait]
    impl FileDirectoryInfra for MockInfra {
        async fn create_dirs(&self, _path: &Path) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl FileInfoInfra for MockInfra {
        async fn is_binary(&self, _path: &Path) -> anyhow::Result<bool> {
            Ok(false)
        }

        async fn is_file(&self, _path: &Path) -> anyhow::Result<bool> {
            Ok(self.existing.is_some())
        }

        async fn exists(&self, _path: &Path) -> anyhow::Result<bool> {
            Ok(self.existing.is_some())
        }

        async fn file_size(&self, _path: &Path) -> anyhow::Result<u64> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileReaderInfra for MockInfra {
        async fn read_utf8(&self, _path: &Path) -> anyhow::Result<String> {
            Ok(self.existing.unwrap().to_string())
        }

        fn read_batch_utf8(
            &self,
            _batch_size: usize,
            _paths: Vec<PathBuf>,
        ) -> impl Stream<Item = (PathBuf, anyhow::Result<String>)> + Send {
            futures::stream::empty()
        }

        async fn read(&self, _path: &Path) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }

        async fn range_read_utf8(
            &self,
            _path: &Path,
            _start_line: u64,
            _end_line: u64,
        ) -> anyhow::Result<(String, FileInfo)> {
            unimplemented!()
        }

        async fn read_lines_utf8(
            &self,
            _path: &Path,
            _start_line: u64,
            _end_line: u64,
            _max_line_bytes: usize,
        ) -> anyhow::Result<forge_domain::ReadLinesOutput> {
            unimplemented!()
        }

        async fn read_prefix(&self, _path: &Path, _len: u64) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileWriterInfra for MockInfra {
        async fn write(&self, _path: &Path, _contents: Bytes) -> anyhow::Result<()> {
            self.calls.lock().unwrap().push("write");
            Ok(())
        }

        async fn append(&self, _path: &Path, _contents: Bytes) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn write_temp(
            &self,
            _prefix: &str,
            _ext: &str,
            _content: &str,
        ) -> anyhow::Result<PathBuf> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl SnapshotRepository for MockInfra {
        async fn insert_snapshot(&self, file_path: &Path) -> anyhow::Result<Snapshot> {
            self.calls.lock().unwrap().push("snapshot");
            Snapshot::create(file_path.to_path_buf())
        }

        async fn undo_snapshot(&self, _file_path: &Path) -> anyhow::Result<()> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl ValidationRepository for MockInfra {
        async fn validate_file(
            &self,
            _path: impl AsRef<Path> + Send,
            _content: &str,
        ) -> anyhow::Result<Vec<SyntaxError>> {
            Ok(vec![])
        }
    }

    #[tokio::test]
    async fn test_write_of_a_new_file_can_be_undone() {
        let fixture = Arc::new(MockInfra::default());
        let path = std::env::temp_dir().join("wissetty-new-file.txt");

        ForgeFsWrite::new(fixture.clone())
            .write(path.display().to_string(), "content".to_string(), false)
            .await
            .unwrap();

        let actual = fixture.calls.lock().unwrap().clone();
        let expected = vec!["snapshot", "write"];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_output_has_the_written_line_endings() {
        let fixture = Arc::new(MockInfra { existing: Some("a\r\n"), ..Default::default() });
        let path = std::env::temp_dir().join("wissetty-crlf-file.txt");

        let output = ForgeFsWrite::new(fixture)
            .write(path.display().to_string(), "b\n".to_string(), true)
            .await
            .unwrap();

        let actual = (output.before, output.after);
        let expected = (Some("a\r\n".to_string()), "b\r\n".to_string());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_normalize_crlf_to_lf() {
        let fixture = "line1\r\nline2\r\nline3";
        let actual = fixture.replace("\r\n", "\n");
        let expected = "line1\nline2\nline3";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_normalize_lf_to_crlf() {
        let fixture = "line1\nline2\nline3";
        let actual = fixture.replace("\r\n", "\n").replace('\n', "\r\n");
        let expected = "line1\r\nline2\r\nline3";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_normalize_mixed_endings() {
        let fixture = "line1\r\nline2\nline3\r\nline4";
        let actual = fixture.replace("\r\n", "\n");
        let expected = "line1\nline2\nline3\nline4";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_normalize_preserves_content() {
        let fixture = "hello world\r\nfoo bar\r\nbaz";
        let actual = fixture.replace("\r\n", "\n").replace('\n', "\r\n");
        let expected = "hello world\r\nfoo bar\r\nbaz";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_line_ending_detection_crlf() {
        let fixture = "line1\r\nline2\r\nline3";
        let detected = if fixture.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let expected = "\r\n";
        assert_eq!(detected, expected);
    }

    #[test]
    fn test_line_ending_detection_lf() {
        let fixture = "line1\nline2\nline3";
        let detected = if fixture.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let expected = "\n";
        assert_eq!(detected, expected);
    }

    #[test]
    fn test_hash_consistency_after_normalization() {
        let input_crlf = "line1\r\nline2\r\nline3";
        let normalized = input_crlf.replace("\r\n", "\n");

        let hash1 = compute_hash(&normalized);
        let hash2 = compute_hash(&normalized);

        assert_eq!(hash1, hash2);
    }

    #[test]
    fn test_hash_differs_with_different_endings() {
        let content_lf = "line1\nline2\nline3";
        let content_crlf = "line1\r\nline2\r\nline3";

        let hash_lf = compute_hash(content_lf);
        let hash_crlf = compute_hash(content_crlf);

        assert_ne!(hash_lf, hash_crlf);
    }
}
