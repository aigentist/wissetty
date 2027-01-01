use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Copies a file next to itself under a name that is not in use yet, and
/// returns the path of the copy.
///
/// # Arguments
///
/// * `path` - The file to copy
///
/// # Errors
///
/// Returns error if the copy cannot be created
pub fn create_backup(path: &Path) -> Result<PathBuf> {
    let timestamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("file to back up has no valid filename")?;

    let mut backup = path.with_file_name(format!("{filename}.bak.{timestamp}"));
    let mut number = 1;
    // Creating the file first reserves the name, so that an older backup is
    // never overwritten
    while let Err(error) = fs::File::create_new(&backup) {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(error).context(format!("Failed to create backup at {}", backup.display()));
        }
        backup = path.with_file_name(format!("{filename}.bak.{timestamp}-{number}"));
        number += 1;
    }

    fs::copy(path, &backup).context(format!("Failed to create backup at {}", backup.display()))?;
    Ok(backup)
}
