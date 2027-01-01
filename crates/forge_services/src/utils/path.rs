use std::path::{Component, Path, PathBuf};

use anyhow::bail;

/// Ensures that the given path is absolute
///
/// # Arguments
/// * `path` - The path to validate
///
/// # Returns
/// * `Ok(())` if the path is absolute
/// * `Err(String)` with an error message if the path is relative
pub fn assert_absolute_path(path: &Path) -> anyhow::Result<()> {
    if !path.is_absolute() {
        bail!("Path must be absolute. Please provide an absolute path starting with '/' (Unix) or 'C:\\' (Windows)".to_string())
    } else {
        Ok(())
    }
}

/// Most links followed for a path whose target does not exist, so that links
/// that point to each other end.
const MAX_LINKS: usize = 40;

/// Returns the location that `path` leads to after all symbolic links are
/// followed. Parts that do not exist yet are kept as they are, so this also
/// works for a file that is about to be created.
///
/// A location inside `base` is returned below `base` as it was given, even if
/// `base` itself contains a link.
///
/// # Arguments
/// * `path` - An absolute path
/// * `base` - The current directory
pub fn follow_links(path: &Path, base: &Path) -> PathBuf {
    let real = real_path(path);
    match real.strip_prefix(real_path(base)) {
        Ok(relative) if relative.as_os_str().is_empty() => base.to_path_buf(),
        Ok(relative) => base.join(relative),
        Err(_) => real,
    }
}

/// Returns the location that `path` leads to after all symbolic links are
/// followed. Parts that do not exist yet are kept as they are.
///
/// # Arguments
/// * `path` - An absolute path
pub fn real_path(path: &Path) -> PathBuf {
    resolve(path, MAX_LINKS)
}

fn resolve(path: &Path, links: usize) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return without_verbatim_prefix(real);
    }
    let Some(parent) = path.parent() else {
        return path.to_path_buf();
    };
    // Writing to a link without a target creates the target
    if links > 0
        && let Ok(target) = path.read_link()
    {
        return resolve(&parent.join(target), links - 1);
    }
    let mut real = resolve(parent, links);
    match path.components().next_back() {
        Some(Component::ParentDir) => {
            real.pop();
        }
        Some(component) => real.push(component),
        None => {}
    }
    real
}

/// Turns `\\?\C:\dir`, the form Windows returns for a resolved path, into
/// `C:\dir`, the form used in rules.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    match path.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        Some(rest) if rest.chars().nth(1) == Some(':') => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::utils::TempDir;

    #[test]
    #[cfg(unix)]
    fn test_follow_links() {
        use std::os::unix::fs::symlink;

        let fixture = TempDir::new().unwrap();
        let root = fixture.path();
        let base = root.join("project");
        std::fs::create_dir_all(base.join("src")).unwrap();
        std::fs::create_dir(root.join("outside")).unwrap();
        std::fs::write(base.join(".env"), "").unwrap();
        symlink(root.join("outside"), base.join("src/out")).unwrap();
        symlink("../.env", base.join("src/notes.txt")).unwrap();
        symlink(root.join("outside/new"), base.join("src/dangling")).unwrap();
        symlink("loop", base.join("src/loop")).unwrap();
        symlink(&base, root.join("alias")).unwrap();

        let actual = [
            base.join("src/new/file.rs"),
            base.join("src/out/new.txt"),
            base.join("src/notes.txt"),
            base.join("src/dangling"),
            base.join("src/loop"),
            root.join("alias/.env"),
            base.clone(),
        ]
        .map(|path| follow_links(&path, &base));

        let expected = [
            base.join("src/new/file.rs"),
            root.join("outside/new.txt"),
            base.join(".env"),
            root.join("outside/new"),
            base.join("src/loop"),
            base.join(".env"),
            base.clone(),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    #[cfg(unix)]
    fn test_follow_links_keeps_the_given_base() {
        let fixture = TempDir::new().unwrap();
        let root = fixture.path();
        std::fs::create_dir(root.join("project")).unwrap();
        let base = root.join("alias");
        std::os::unix::fs::symlink(root.join("project"), &base).unwrap();

        let actual = follow_links(&base.join("a.rs"), &base);

        let expected = base.join("a.rs");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_unix_absolute_path() {
        let path = Path::new("/absolute/path");
        assert!(assert_absolute_path(path).is_ok());
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn test_windows_absolute_path() {
        let path = Path::new("C:\\Windows\\Path");
        assert!(assert_absolute_path(path).is_ok());
    }

    #[test]
    fn test_basic_relative_path() {
        let path = Path::new("relative/path");
        assert!(assert_absolute_path(path).is_err());
    }

    #[test]
    fn test_current_dir_relative_path() {
        let path = Path::new("./current/path");
        assert!(assert_absolute_path(path).is_err());
    }

    #[test]
    fn test_parent_dir_relative_path() {
        let path = Path::new("../parent/path");
        assert!(assert_absolute_path(path).is_err());
    }
}
