use std::path::Path;

use anyhow::{Context, Result};
use bstr::ByteSlice;
use tokio::io::AsyncReadExt;

impl crate::ForgeFS {
    pub async fn read_utf8<T: AsRef<Path>>(path: T) -> Result<String> {
        Self::read(path)
            .await
            .map(|bytes| bytes.to_str_lossy().to_string())
    }

    pub async fn read<T: AsRef<Path>>(path: T) -> Result<Vec<u8>> {
        tokio::fs::read(path.as_ref())
            .await
            .with_context(|| format!("Failed to read file {}", path.as_ref().display()))
    }

    pub async fn read_to_string<T: AsRef<Path>>(path: T) -> Result<String> {
        tokio::fs::read_to_string(path.as_ref())
            .await
            .with_context(|| format!("Failed to read file as string {}", path.as_ref().display()))
    }

    /// Reads at most `len` bytes from the start of a file. The read is
    /// bounded by `len`, whatever the file size is.
    ///
    /// # Arguments
    /// * `path` - Path to the file to read
    /// * `len` - Maximum number of bytes to return
    ///
    /// # Errors
    /// Returns an error if the file cannot be opened or read.
    pub async fn read_prefix<T: AsRef<Path>>(path: T, len: u64) -> Result<Vec<u8>> {
        let path = path.as_ref();
        let file = tokio::fs::File::open(path)
            .await
            .with_context(|| format!("Failed to read file {}", path.display()))?;
        let mut prefix = Vec::new();
        file.take(len)
            .read_to_end(&mut prefix)
            .await
            .with_context(|| format!("Failed to read file {}", path.display()))?;
        Ok(prefix)
    }
}
