//! Saves the image of the clipboard to a file, so that a message can attach it.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::Context;

use crate::clipboard::read_image;

/// Age after which a saved image is deleted
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Saves the image of the clipboard and returns the `@[path]` that attaches it.
///
/// # Arguments
/// * `dir` - Directory for the images, created if it is missing
///
/// # Errors
///
/// Returns an error if the clipboard has no image or cannot be read, or if the
/// file cannot be written. Its text is meant for the user.
pub fn paste_image(dir: &Path) -> anyhow::Result<String> {
    delete_old_images(dir, SystemTime::now());
    save(dir, &read_image()?)
}

/// Writes an image to a new file that only the user can read.
fn save(dir: &Path, png: &[u8]) -> anyhow::Result<String> {
    let context = || format!("The image cannot be saved in {}", dir.display());
    create_private_dir(dir).with_context(context)?;
    // A temporary file is readable only by the user from the start
    let mut file = tempfile::Builder::new()
        .prefix(&chrono::Local::now().format("%Y%m%d-%H%M%S-").to_string())
        .suffix(".png")
        .tempfile_in(dir)
        .with_context(context)?;
    file.write_all(png).with_context(context)?;
    let (_, path) = file.keep().with_context(context)?;
    Ok(format!("@[{}]", path.display()))
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Deletes the images that are older than 7 days. A failure is only logged.
///
/// # Arguments
/// * `dir` - Directory of the images, which may be missing
/// * `now` - Time from which the age is counted
pub fn delete_old_images(dir: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let is_old = entry
            .metadata()
            .ok()
            .filter(|metadata| metadata.is_file())
            .and_then(|metadata| now.duration_since(metadata.modified().ok()?).ok())
            .is_some_and(|age| age > MAX_AGE);
        if is_old && let Err(error) = fs::remove_file(entry.path()) {
            tracing::warn!(error = ?error, "Failed to delete an old pasted image");
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_save_returns_a_reference_to_the_file() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path().join("data/pasted-images");

        let reference = save(&dir, b"image").unwrap();

        let path = reference
            .strip_prefix("@[")
            .and_then(|text| text.strip_suffix(".png]"))
            .map(|path| format!("{path}.png"))
            .expect("The reference should name a PNG file");
        let actual = (
            Path::new(&path).parent().unwrap().to_path_buf(),
            fs::read(&path).unwrap(),
        );
        let expected = (dir, b"image".to_vec());
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[test]
    fn test_save_gives_access_only_to_the_user() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path().join("pasted-images");
        save(&dir, b"image").unwrap();
        let file = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();

        let actual =
            [dir, file].map(|path| fs::metadata(path).unwrap().permissions().mode() & 0o777);

        let expected = [0o700, 0o600];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_only_images_older_than_seven_days_are_deleted() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("image.png");
        fs::write(&path, "image").unwrap();
        let saved = fs::metadata(&path).unwrap().modified().unwrap();

        let actual = [MAX_AGE, MAX_AGE + Duration::from_secs(1)].map(|age| {
            delete_old_images(fixture.path(), saved + age);
            path.exists()
        });

        let expected = [true, false];
        assert_eq!(actual, expected);
    }
}
