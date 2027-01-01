use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

/// A skill that is embedded in the application
pub(crate) struct BuiltinSkill {
    /// Name of the skill, equal to the name in its front matter
    pub(crate) name: &'static str,
    /// Content of SKILL.md
    pub(crate) content: &'static str,
    /// Additional files: path relative to the skill directory, with `/` as the
    /// separator, and contents
    pub(crate) files: &'static [(&'static str, &'static [u8])],
}

impl BuiltinSkill {
    /// All skills that are embedded in the application
    pub(crate) const ALL: &'static [BuiltinSkill] = &[
        BuiltinSkill {
            name: "create-agent",
            content: include_str!("skills/create-agent/SKILL.md"),
            files: &[],
        },
        BuiltinSkill {
            name: "create-command",
            content: include_str!("skills/create-command/SKILL.md"),
            files: &[],
        },
        BuiltinSkill {
            name: "create-plan",
            content: include_str!("skills/create-plan/SKILL.md"),
            files: &[
                (
                    "references/2025-01-15-example-feature-v1.md",
                    include_bytes!(
                        "skills/create-plan/references/2025-01-15-example-feature-v1.md"
                    ),
                ),
                (
                    "scripts/validate-plan.sh",
                    include_bytes!("skills/create-plan/scripts/validate-plan.sh"),
                ),
            ],
        },
        BuiltinSkill {
            name: "create-skill",
            content: include_str!("skills/create-skill/SKILL.md"),
            files: &[],
        },
        BuiltinSkill {
            name: "customize-prompt",
            content: include_str!("skills/customize-prompt/SKILL.md"),
            files: &[],
        },
        BuiltinSkill {
            name: "execute-plan",
            content: include_str!("skills/execute-plan/SKILL.md"),
            files: &[],
        },
    ];

    /// Finds an embedded skill by its name
    pub(crate) fn find(name: &str) -> Option<&'static BuiltinSkill> {
        Self::ALL.iter().find(|skill| skill.name == name)
    }

    /// Path shown for the skill, which does not exist on the disk
    pub(crate) fn display_path(&self) -> String {
        format!("forge://skills/{}/SKILL.md", self.name)
    }

    /// Name of the directory with the files of this version of the skill
    fn dir_name(&self) -> String {
        let mut hasher = DefaultHasher::new();
        self.files.hash(&mut hasher);
        format!("{}-{:016x}", self.name, hasher.finish())
    }

    /// Writes the additional files to the disk and returns their absolute paths
    ///
    /// Every file is written again on each call, so a changed or missing file
    /// is always restored. Nothing that is in the way is repaired or deleted.
    ///
    /// # Arguments
    /// * `root` - Directory for the files of all built-in skills. Its parent is
    ///   the data directory of the application.
    ///
    /// # Errors
    /// Returns an error if a directory can be changed by other users, if
    /// something else is in its place, or if a file cannot be written
    pub(crate) fn write_files(&self, root: &Path) -> anyhow::Result<Vec<PathBuf>> {
        let root = std::path::absolute(root)
            .with_context(|| format!("Failed to resolve {}", root.display()))?;
        if root.to_str().is_none() {
            bail!("The path {} is not valid UTF-8", root.display());
        }

        let data_dir = root
            .parent()
            .with_context(|| format!("{} has no parent directory", root.display()))?;
        prepare_data_dir(data_dir)?;
        create_private_dir(&root)?;
        let skill_dir = root.join(self.dir_name());
        create_private_dir(&skill_dir)?;

        self.files
            .iter()
            .map(|(name, contents)| write_file(&skill_dir, name, contents))
            .collect()
    }
}

/// Writes one file below a skill directory and returns its path
fn write_file(skill_dir: &Path, name: &str, contents: &[u8]) -> anyhow::Result<PathBuf> {
    let mut path = skill_dir.to_path_buf();
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() {
            create_private_dir(&path)?;
        }
    }

    let dir = path.parent().unwrap_or(skill_dir);
    let mut file = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("Failed to create a file in {}", dir.display()))?;
    file.write_all(contents)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    file.persist(&path)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    Ok(path)
}

/// Creates the data directory if it is missing and checks that not everyone
/// can write to it
///
/// The directory may be a link, and members of its group may write to it.
fn prepare_data_dir(dir: &Path) -> anyhow::Result<()> {
    private_dir_builder()
        .recursive(true)
        .create(dir)
        .with_context(|| format!("Failed to create {}", dir.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir)
            .with_context(|| format!("Failed to read {}", dir.display()))?
            .permissions()
            .mode();
        if mode & 0o002 != 0 {
            bail!("Every user can write to {}", dir.display());
        }
    }

    Ok(())
}

/// Creates a directory for the current user only, or checks that an existing
/// one is a real directory without access for other users
fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
    match private_dir_builder().create(dir) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(error).with_context(|| format!("Failed to create {}", dir.display()));
        }
    }

    let metadata =
        fs::symlink_metadata(dir).with_context(|| format!("Failed to read {}", dir.display()))?;
    if !metadata.is_dir() {
        bail!(
            "{} is not a directory. It may be deleted; it is created again when needed",
            dir.display()
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            bail!(
                "Other users have access to {}. It may be deleted; it is created again when needed",
                dir.display()
            );
        }
    }

    Ok(())
}

/// Builder for directories that only the current user can access. Windows has
/// no such mode, so there the directory inherits the access of its parent.
fn private_dir_builder() -> fs::DirBuilder {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn fixture_skill() -> &'static BuiltinSkill {
        BuiltinSkill::find("create-plan").unwrap()
    }

    /// Root for the files below a data directory that does not exist yet
    fn fixture_root(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("data").join("builtin_skills")
    }

    fn contents(paths: &[PathBuf]) -> Vec<Vec<u8>> {
        paths.iter().map(|path| fs::read(path).unwrap()).collect()
    }

    fn expected_contents() -> Vec<Vec<u8>> {
        fixture_skill()
            .files
            .iter()
            .map(|(_, contents)| contents.to_vec())
            .collect()
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// All paths below a directory, to compare what was there before and after
    fn list(dir: &Path) -> Vec<PathBuf> {
        let mut paths = vec![];
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                paths.extend(list(&entry.path()));
            }
            paths.push(entry.path());
        }
        paths.sort();
        paths
    }

    #[test]
    fn test_builtin_skill_names_match_front_matter() {
        for skill in BuiltinSkill::ALL {
            let expected = format!("name: {}", skill.name);
            let actual = skill.content.lines().find(|line| line.starts_with("name:"));
            assert_eq!(actual, Some(expected.as_str()));
        }
    }

    #[test]
    fn test_builtin_skill_files_have_unix_line_endings() {
        for skill in BuiltinSkill::ALL {
            assert!(!skill.content.contains('\r'), "{}", skill.name);
            for (name, contents) in skill.files {
                assert!(!contents.contains(&b'\r'), "{name}");
            }
        }
    }

    #[test]
    fn test_builtin_skill_write_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);

        let actual = fixture_skill().write_files(&root).unwrap();

        let skill_dir = root.join(fixture_skill().dir_name());
        let expected = vec![
            skill_dir
                .join("references")
                .join("2025-01-15-example-feature-v1.md"),
            skill_dir.join("scripts").join("validate-plan.sh"),
        ];
        assert_eq!(actual, expected);
        assert_eq!(contents(&actual), expected_contents());
    }

    #[test]
    fn test_builtin_skill_changed_and_missing_files_are_restored() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let paths = fixture_skill().write_files(&root).unwrap();
        fs::write(&paths[0], "changed").unwrap();
        fs::remove_file(&paths[1]).unwrap();

        let actual = fixture_skill().write_files(&root).unwrap();

        assert_eq!(actual, paths);
        assert_eq!(contents(&actual), expected_contents());
    }

    #[test]
    fn test_builtin_skill_hard_link_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let paths = fixture_skill().write_files(&root).unwrap();
        let other = dir.path().join("other");
        fs::write(&other, "other").unwrap();
        fs::remove_file(&paths[0]).unwrap();
        fs::hard_link(&other, &paths[0]).unwrap();

        let actual = fixture_skill().write_files(&root).unwrap();

        assert_eq!(contents(&actual), expected_contents());
        assert_eq!(fs::read_to_string(&other).unwrap(), "other");
    }

    #[test]
    fn test_builtin_skill_file_in_place_of_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        fs::write(&root, "in the way").unwrap();

        let actual = fixture_skill().write_files(&root).unwrap_err().to_string();

        assert!(actual.contains(root.to_str().unwrap()), "{actual}");
        assert_eq!(fs::read_to_string(&root).unwrap(), "in the way");
    }

    #[test]
    fn test_builtin_skill_directory_in_place_of_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let paths = fixture_skill().write_files(&root).unwrap();
        fs::remove_file(&paths[1]).unwrap();
        fs::create_dir(&paths[1]).unwrap();
        fs::write(paths[1].join("file"), "kept").unwrap();

        let actual = fixture_skill().write_files(&root);

        assert!(actual.is_err());
        assert_eq!(fs::read_to_string(paths[1].join("file")).unwrap(), "kept");
    }

    #[test]
    fn test_builtin_skill_relative_root_gives_absolute_paths() {
        // The working directory of a test is the directory of the crate, so the
        // relative path has to lead from there to a temporary directory
        let cwd = std::env::current_dir().unwrap();
        let dir = tempfile::tempdir_in(&cwd).unwrap();
        let relative = dir.path().strip_prefix(&cwd).unwrap().join("data/root");

        let actual = fixture_skill().write_files(&relative).unwrap();

        assert!(actual.iter().all(|p| p.is_absolute() && p.is_file()));
    }

    #[cfg(unix)]
    #[test]
    fn test_builtin_skill_directories_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);

        let paths = fixture_skill().write_files(&root).unwrap();

        let actual = [
            root.parent().unwrap(),
            root.as_path(),
            paths[0].parent().unwrap().parent().unwrap(),
            paths[0].parent().unwrap(),
            paths[0].as_path(),
        ]
        .map(mode);
        assert_eq!(actual, [0o700, 0o700, 0o700, 0o700, 0o600]);
    }

    #[cfg(unix)]
    #[test]
    fn test_builtin_skill_data_directory_access() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let data_dir = root.parent().unwrap();
        fs::create_dir(data_dir).unwrap();

        set_mode(data_dir, 0o777);
        let writable_by_all = fixture_skill().write_files(&root);
        let created = root.exists();
        set_mode(data_dir, 0o775);
        let writable_by_group = fixture_skill().write_files(&root);

        let error = writable_by_all.unwrap_err().to_string();
        assert!(error.contains(data_dir.to_str().unwrap()), "{error}");
        assert!(!created);
        assert!(writable_by_group.is_ok());
        assert_eq!((mode(data_dir), mode(&root)), (0o775, 0o700));
    }

    #[cfg(unix)]
    #[test]
    fn test_builtin_skill_shared_directory_is_an_error_and_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let paths = fixture_skill().write_files(&root).unwrap();
        let other_version = root.join("create-plan-0000000000000000");
        fs::create_dir(&other_version).unwrap();
        fs::write(other_version.join("file"), "kept").unwrap();

        for shared in [root.as_path(), paths[0].parent().unwrap()] {
            set_mode(shared, 0o777);
            let before = list(&root);

            let actual = fixture_skill().write_files(&root).unwrap_err().to_string();

            assert!(actual.contains(shared.to_str().unwrap()), "{actual}");
            assert_eq!(mode(shared), 0o777);
            assert_eq!(list(&root), before);
            set_mode(shared, 0o700);
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_builtin_skill_linked_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let paths = fixture_skill().write_files(&root).unwrap();
        let target = dir.path().join("target");
        fs::write(&target, "target").unwrap();
        fs::remove_file(&paths[1]).unwrap();
        std::os::unix::fs::symlink(&target, &paths[1]).unwrap();

        let actual = fixture_skill().write_files(&root).unwrap();

        assert_eq!(contents(&actual), expected_contents());
        assert!(!fs::symlink_metadata(&paths[1]).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "target");
    }

    #[cfg(unix)]
    #[test]
    fn test_builtin_skill_linked_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        set_mode(&target, 0o700);
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        set_mode(root.parent().unwrap(), 0o700);

        std::os::unix::fs::symlink(&target, &root).unwrap();
        let linked_root = fixture_skill().write_files(&root);
        fs::remove_file(&root).unwrap();
        fs::create_dir(&root).unwrap();
        set_mode(&root, 0o700);
        std::os::unix::fs::symlink(&target, root.join(fixture_skill().dir_name())).unwrap();
        let linked_skill = fixture_skill().write_files(&root);

        assert!(linked_root.is_err());
        assert!(linked_skill.is_err());
        assert_eq!(list(&target), Vec::<PathBuf>::new());
    }

    #[cfg(unix)]
    #[test]
    fn test_builtin_skill_linked_data_directory_works() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        set_mode(&target, 0o700);
        std::os::unix::fs::symlink(&target, root.parent().unwrap()).unwrap();

        let actual = fixture_skill().write_files(&root).unwrap();

        assert_eq!(contents(&actual), expected_contents());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_builtin_skill_non_utf8_path_is_an_error() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join(std::ffi::OsStr::from_bytes(b"data-\xff"));

        let actual = fixture_skill().write_files(&data_dir.join("builtin_skills"));

        assert!(actual.is_err());
        assert!(!data_dir.exists());
    }

    #[cfg(windows)]
    #[test]
    fn test_builtin_skill_junction_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = fixture_root(&dir);
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        // The path comes from `join` with `/`, which `mklink` reads as an
        // option
        let link = root.to_str().unwrap().replace('/', "\\");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &link])
            .arg(&target)
            .status()
            .unwrap();
        assert!(status.success());

        let actual = fixture_skill().write_files(&root);

        assert!(actual.is_err());
        assert_eq!(list(&target), Vec::<PathBuf>::new());
    }
}

/// Runs the validator of the `create-plan` skill the way the skill describes it
#[cfg(all(test, unix))]
mod validator_tests {
    use std::process::Command;
    use std::sync::Arc;

    use fake::{Fake, Faker};
    use forge_app::CommandInfra;
    use forge_domain::Environment;
    use forge_infra::{ForgeCommandExecutorService, StdConsoleWriter};
    use pretty_assertions::assert_eq;

    use super::*;

    const EXAMPLE: &str = "2025-01-15-example-feature-v1.md";

    /// A project with plans next to the written files of the skill, all below a
    /// directory with a space in its name
    struct Fixture {
        project: PathBuf,
        script: PathBuf,
        example: String,
        _dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path().join("a user");
            let project = base.join("project");
            fs::create_dir_all(project.join("plans")).unwrap();
            let paths = BuiltinSkill::find("create-plan")
                .unwrap()
                .write_files(&base.join("data/builtin_skills"))
                .unwrap();
            let example = fs::read_to_string(&paths[0]).unwrap();
            Self { project, script: paths[1].clone(), example, _dir: dir }
        }

        fn plan(self, name: &str, content: &str) -> Self {
            fs::write(self.project.join("plans").join(name), content).unwrap();
            self
        }

        /// Exit code and output for the given files in `plans/`. The path puts
        /// the tools of the system first, on macOS Bash 3.2 and BSD awk.
        fn validate(&self, names: &[&str]) -> (Option<i32>, String) {
            let output = Command::new("/bin/bash")
                .arg(&self.script)
                .args(names.iter().map(|name| format!("plans/{name}")))
                .current_dir(&self.project)
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
            let stdout = String::from_utf8(output.stdout).unwrap();
            (output.status.code(), stdout)
        }

        /// Diagnostics for the example after one change
        fn validate_change(from: &str, to: &str) -> (Option<i32>, String) {
            let fixture = Self::new();
            assert!(fixture.example.contains(from), "{from}");
            let content = fixture.example.replacen(from, to, 1);
            fixture.plan(EXAMPLE, &content).validate(&[EXAMPLE])
        }
    }

    /// The example with every task in the given state
    fn with_tasks(example: &str, marker: &str) -> String {
        ["- [ ]", "- [~]", "- [x]", "- [!]"]
            .iter()
            .fold(example.to_string(), |text, old| text.replace(old, marker))
    }

    #[test]
    fn test_validate_plan_accepts_example_in_every_state() {
        for marker in ["- [ ]", "- [~]", "- [x]", "- [!]"] {
            let fixture = Fixture::new();
            let content = with_tasks(&fixture.example, marker);

            let actual = fixture.plan(EXAMPLE, &content).validate(&[EXAMPLE]);

            assert_eq!(actual, (Some(0), format!("plans/{EXAMPLE}: valid\n")));
        }
    }

    #[test]
    fn test_validate_plan_accepts_windows_line_endings() {
        let fixture = Fixture::new();
        let content = fixture.example.replace('\n', "\r\n");

        let actual = fixture.plan(EXAMPLE, &content).validate(&[EXAMPLE]);

        assert_eq!(actual, (Some(0), format!("plans/{EXAMPLE}: valid\n")));
    }

    #[test]
    fn test_validate_plan_accepts_names_of_the_plan_tool() {
        // The `plan` tool in `forge_services` is tested with the same names
        let names =
            ["login-limit-v1", "2nd_try-v12", "A-v0"].map(|name| format!("2025-01-15-{name}.md"));
        let fixture = Fixture::new();
        let content = fixture.example.clone();
        let fixture = names
            .iter()
            .fold(fixture, |fixture, name| fixture.plan(name, &content));

        let actual = fixture.validate(&names.each_ref().map(|name| name.as_str()));

        let expected = names.map(|name| format!("plans/{name}: valid\n")).concat();
        assert_eq!(actual, (Some(0), expected));
    }

    #[test]
    fn test_validate_plan_reports_each_broken_rule() {
        let fixture = [
            ("# ", "", "expected exactly one title"),
            (
                "## Objective",
                "# Second\n\n## Objective",
                "expected exactly one title",
            ),
            ("## Objective", "## Goal", "\"## Objective\" is missing"),
            ("## Status", "## State", "\"## Status\" is missing"),
            (
                "## Implementation Plan",
                "## Tasks",
                "\"## Implementation Plan\" is missing",
            ),
            (
                "## Verification Criteria",
                "## Checks",
                "\"## Verification Criteria\" is missing",
            ),
            (
                "## Potential Risks and Mitigations",
                "## Risks",
                "\"## Potential Risks and Mitigations\" is missing",
            ),
            (
                "## Verification Criteria",
                "## Verification Criteria\n\n## Notes",
                "\"## Verification Criteria\" is empty",
            ),
            (
                "## Implementation Plan",
                "## Implementation Plan\n\n- Task without a marker",
                "start the task with",
            ),
            (
                "## Implementation Plan",
                "## Implementation Plan\n\nNo tasks\n\n## Other",
                "has no task",
            ),
            (
                "## Objective",
                "## Objective\n\n[Describe the goal]",
                "replace the placeholder with text",
            ),
            (
                "## Objective",
                "## Objective\n\n```\ncode\n```",
                "code blocks are not allowed",
            ),
        ];

        for (from, to, expected) in fixture {
            let (code, actual) = Fixture::validate_change(from, to);

            assert_eq!(code, Some(1), "{to}: {actual}");
            assert!(actual.contains(expected), "{to}: {actual}");
        }
    }

    #[test]
    fn test_validate_plan_checks_all_files_before_it_ends() {
        let fixture = Fixture::new();
        let content = fixture.example.clone();
        let fixture = fixture.plan("notes.md", &content).plan(EXAMPLE, &content);

        let actual = fixture.validate(&["notes.md", "2025-01-15-gone-v1.md", EXAMPLE]);

        let expected = [
            "plans/notes.md: the file name must be YYYY-MM-DD-name-vN.md\n",
            "plans/2025-01-15-gone-v1.md: the file does not exist or cannot be read\n",
            "plans/2025-01-15-example-feature-v1.md: valid\n",
        ]
        .concat();
        assert_eq!(actual, (Some(1), expected));
    }

    #[tokio::test]
    async fn test_validate_plan_runs_through_the_shell_tool() {
        let fixture = Fixture::new();
        let content = fixture.example.clone();
        let fixture = fixture.plan(EXAMPLE, &content);
        let env: Environment = Faker.fake();
        let env = env
            .shell("/bin/sh".to_string())
            .cwd(fixture.project.clone());
        let executor = ForgeCommandExecutorService::new(env, Arc::new(StdConsoleWriter::default()));
        let command = format!("bash \"{}\" plans/{EXAMPLE}", fixture.script.display());

        let actual = executor
            .execute_command(
                command,
                fixture.project.clone(),
                forge_domain::OutputDisplay::Silent,
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(
            (actual.exit_code, actual.stdout),
            (Some(0), format!("plans/{EXAMPLE}: valid\n"))
        );
    }
}
