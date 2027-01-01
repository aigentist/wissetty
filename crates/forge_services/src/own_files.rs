use std::path::{Path, PathBuf};

use forge_app::domain::PermissionOperation;

use crate::utils::real_path;

/// Files in the data directory that decide what an agent may do, or that
/// contain secrets.
const SETTINGS: [&str; 11] = [
    "permissions.yaml",
    ".wissetty.toml",
    ".forge.toml",
    ".config.json",
    "provider.json",
    "hooks.json",
    ".hook_trust.json",
    ".mcp.json",
    ".mcp_trust.json",
    ".credentials.json",
    ".mcp-credentials.json",
];

/// A file in the data directory of Wissetty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OwnFile {
    /// Anything that is not in [`SETTINGS`], such as skills and agents
    Other,
    /// One of the [`SETTINGS`]
    Settings,
}

/// Returns which file of Wissetty an operation changes, also when its path
/// leads there through a link, or when the file of Wissetty is a link itself.
/// Returns None for every other file, and if the operation changes no file.
///
/// # Arguments
/// * `operation` - The operation with an absolute path
/// * `data_dir` - The data directory
pub fn changed_own_file(operation: &PermissionOperation, data_dir: &Path) -> Option<OwnFile> {
    let PermissionOperation::Write { path, .. } = operation else {
        return None;
    };
    let paths = spellings(path);
    let is_settings = SETTINGS.iter().any(|name| {
        let files = spellings(&data_dir.join(name));
        paths.iter().any(|path| files.contains(path))
    });
    if is_settings {
        return Some(OwnFile::Settings);
    }
    let directories = spellings(data_dir);
    paths
        .iter()
        .any(|path| directories.iter().any(|dir| path.starts_with(dir)))
        .then_some(OwnFile::Other)
}

/// Returns a path as it was given and with its links followed, both in a form
/// that can be compared.
fn spellings(path: &Path) -> [PathBuf; 2] {
    [path.to_path_buf(), real_path(path)].map(|path| {
        // File names usually ignore the case there
        if cfg!(any(windows, target_os = "macos")) {
            PathBuf::from(path.to_string_lossy().to_lowercase())
        } else {
            path
        }
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::utils::TempDir;

    fn write_fixture(path: PathBuf) -> PermissionOperation {
        PermissionOperation::Write {
            path,
            cwd: PathBuf::from("/test/cwd"),
            message: "Modify file".to_string(),
        }
    }

    #[test]
    fn test_changed_own_file() {
        let fixture = TempDir::new().unwrap();
        let data = fixture.path().join("data");
        let paths = [
            "data/permissions.yaml",
            "data/.credentials.json",
            "data/skills/new/SKILL.md",
            "data/skills/hooks.json",
            "data-other/permissions.yaml",
            "project/permissions.yaml",
        ];

        let actual =
            paths.map(|path| changed_own_file(&write_fixture(fixture.path().join(path)), &data));

        let expected = [
            Some(OwnFile::Settings),
            Some(OwnFile::Settings),
            Some(OwnFile::Other),
            Some(OwnFile::Other),
            None,
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_reading_changes_no_own_file() {
        let fixture = PermissionOperation::Read {
            path: PathBuf::from("/data/permissions.yaml"),
            cwd: PathBuf::from("/test/cwd"),
            message: "Read file".to_string(),
        };
        let actual = changed_own_file(&fixture, Path::new("/data"));
        let expected = None;
        assert_eq!(actual, expected);
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn test_changed_own_file_ignores_the_case() {
        let fixture = TempDir::new().unwrap();
        let data = fixture.path().join("data");
        let operation = write_fixture(fixture.path().join("Data/Permissions.YAML"));
        let actual = changed_own_file(&operation, &data);
        let expected = Some(OwnFile::Settings);
        assert_eq!(actual, expected);
    }

    #[test]
    #[cfg(unix)]
    fn test_changed_own_file_follows_links() {
        use std::os::unix::fs::symlink;

        let fixture = TempDir::new().unwrap();
        let root = fixture.path();
        let data = root.join("data");
        for directory in ["data", "dotfiles", "project"] {
            std::fs::create_dir(root.join(directory)).unwrap();
        }
        for (target, link) in [
            ("data", "project/link"),
            ("data/permissions.yaml", "project/notes.yaml"),
            ("dotfiles/wissetty.toml", "data/.wissetty.toml"),
        ] {
            symlink(root.join(target), root.join(link)).unwrap();
        }
        let paths = [
            "project/link/hooks.json",
            "project/link/AGENTS.md",
            "project/notes.yaml",
            "dotfiles/wissetty.toml",
            "dotfiles/other.toml",
        ];

        let actual = paths.map(|path| changed_own_file(&write_fixture(root.join(path)), &data));

        let expected = [
            Some(OwnFile::Settings),
            Some(OwnFile::Other),
            Some(OwnFile::Settings),
            Some(OwnFile::Settings),
            None,
        ];
        assert_eq!(actual, expected);
    }
}
