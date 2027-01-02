use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use forge_app::domain::Skill;
use forge_app::{
    DirectoryReaderInfra, EnvironmentInfra, FileInfoInfra, FileReaderInfra, Walker, WalkerInfra,
};
use forge_domain::SkillRepository;
use futures::future::join_all;
use gray_matter::Matter;
use gray_matter::engine::YAML;
use serde::Deserialize;

use crate::builtin_skills::BuiltinSkill;

/// Repository implementation for loading skills from multiple sources. When a
/// name occurs more than once, the last source wins:
/// 1. Built-in skills (embedded in the application)
/// 2. Global custom skills (`skills/` in the data directory)
/// 3. Agents skills (`~/.agents/skills/`)
/// 4. Project skills in `.agents/skills/`
/// 5. Project skills in `.forge/skills/`
/// 6. Project skills in `.wissetty/skills/`
///
/// Every skill is a directory with a `SKILL.md`. Project directories are looked
/// up in the current working directory. Missing directories are handled
/// gracefully and don't prevent loading from other sources.
pub struct ForgeSkillRepository<I> {
    infra: Arc<I>,
}

impl<I> ForgeSkillRepository<I> {
    pub fn new(infra: Arc<I>) -> Self {
        Self { infra }
    }

    /// Loads built-in skills that are embedded in the application
    ///
    /// Their additional files are not listed here, because they do not exist
    /// on the disk before the skill is prepared.
    fn load_builtin_skills(&self) -> Vec<Skill> {
        BuiltinSkill::ALL
            .iter()
            .filter_map(|skill| extract_skill(&skill.display_path(), skill.content))
            .map(|skill| skill.builtin(true))
            .collect()
    }
}

#[async_trait::async_trait]
impl<I: DirectoryReaderInfra + FileInfoInfra + EnvironmentInfra + FileReaderInfra + WalkerInfra>
    SkillRepository for ForgeSkillRepository<I>
{
    /// Loads all available skills from the skills directory
    ///
    /// # Errors
    /// Returns an error if skill loading fails
    async fn load_skills(&self) -> anyhow::Result<Vec<Skill>> {
        let env = self.infra.get_environment();
        let local_dir = env.local_skills_path();
        let render = |skills: Vec<Skill>, local_dir: &Path| {
            skills
                .into_iter()
                .map(|skill| render_skill(skill, &env, local_dir))
                .collect::<Vec<_>>()
        };

        let mut skills = render(self.load_builtin_skills(), &local_dir);

        // Load skills that are shared by all projects
        for dir in [Some(env.global_skills_path()), env.agents_skills_path()]
            .into_iter()
            .flatten()
        {
            skills.extend(render(self.load_skills_from_dir(&dir).await?, &local_dir));
        }

        // Load project-local skills. They refer to their own files through the
        // local path, so it has to match the directory they are loaded from.
        for dir in [
            env.local_agents_skills_path(),
            env.legacy_local_skills_path(),
            env.local_skills_path(),
        ] {
            skills.extend(render(self.load_skills_from_dir(&dir).await?, &dir));
        }

        // Resolve conflicts by keeping the last occurrence
        Ok(sort_skills(resolve_skill_conflicts(skills)))
    }

    async fn load_skills_of_directory(&self, directory: &Path) -> anyhow::Result<Vec<Skill>> {
        let env = self.infra.get_environment();
        let subdirs = self
            .infra
            .list_subdirectories(directory)
            .await
            .with_context(|| format!("Failed to list directory: {}", directory.display()))?;
        let skills = self
            .read_skills(subdirs, true)
            .await
            .into_iter()
            .map(|skill| render_skill(skill, &env, directory))
            .collect();

        Ok(sort_skills(resolve_skill_conflicts(skills)))
    }

    async fn prepare_skill(&self, skill: Skill) -> anyhow::Result<Skill> {
        if !skill.builtin {
            return Ok(skill);
        }
        let Some(builtin) = BuiltinSkill::find(&skill.name).filter(|s| !s.files.is_empty()) else {
            return Ok(skill);
        };

        let root = self.infra.get_environment().builtin_skills_path();
        match tokio::task::spawn_blocking(move || builtin.write_files(&root)).await? {
            Ok(mut resources) => {
                sort_paths(&mut resources);
                Ok(skill.resources(resources))
            }
            Err(error) => {
                tracing::warn!(
                    skill = %skill.name,
                    "The files of a built-in skill are not available: {error:#}"
                );
                Ok(skill.resources(Vec::<PathBuf>::new()))
            }
        }
    }
}

impl<I: FileInfoInfra + EnvironmentInfra + FileReaderInfra + WalkerInfra> ForgeSkillRepository<I> {
    /// Loads skills from the subdirectories of a directory that Git does not
    /// ignore
    async fn load_skills_from_dir(&self, dir: &std::path::Path) -> anyhow::Result<Vec<Skill>> {
        if !self.infra.exists(dir).await? {
            return Ok(vec![]);
        }

        let walker = Walker::unlimited()
            .cwd(dir.to_path_buf())
            .max_depth(1_usize)
            .max_breadth(usize::MAX); // Override breadth limit to see all skill directories
        let entries = self
            .infra
            .walk(walker)
            .await
            .with_context(|| format!("Failed to list directory: {}", dir.display()))?;

        // Filter for directories only (entries that end with '/')
        let mut subdirs: Vec<_> = entries
            .into_iter()
            .filter_map(|walked| {
                if walked.is_dir() && !walked.path.is_empty() {
                    // Construct the full path
                    Some(dir.join(&walked.path))
                } else {
                    None
                }
            })
            .collect();
        sort_paths(&mut subdirs);

        Ok(self.read_skills(subdirs, false).await)
    }

    /// Reads SKILL.md from each of the given directories if it exists. The
    /// resources contain files that Git ignores only with `include_ignored`.
    async fn read_skills(&self, subdirs: Vec<PathBuf>, include_ignored: bool) -> Vec<Skill> {
        // Read all directories in parallel
        let futures = subdirs.into_iter().map(|subdir| {
            let infra = Arc::clone(&self.infra);
            async move {
                let skill_path = subdir.join("SKILL.md");

                // Check if SKILL.md exists in this subdirectory
                if infra.exists(&skill_path).await? {
                    // Read the file content
                    match infra.read_utf8(&skill_path).await {
                        Ok(content) => {
                            let path_str = skill_path.display().to_string();
                            let skill_name = subdir
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("unknown")
                                .to_string();

                            // Get all resource files in the skill directory
                            // recursively
                            let walker = Walker::unlimited()
                                .cwd(subdir.clone())
                                .include_ignored(include_ignored);
                            let mut resources = infra
                                .walk(walker)
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .filter_map(|walked| {
                                    // Only include files (not directories) and
                                    // exclude SKILL.md
                                    if !walked.is_dir() {
                                        let full_path = subdir.join(&walked.path);
                                        if full_path.file_name() != skill_path.file_name() {
                                            Some(full_path)
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    }
                                })
                                .collect::<Vec<_>>();
                            sort_paths(&mut resources);

                            // Try to extract skill from front matter, otherwise
                            // create with directory
                            // name
                            if let Some(skill) = extract_skill(&path_str, &content) {
                                Ok(Some(skill.resources(resources)))
                            } else {
                                // Fallback: create skill with directory name if
                                // front matter is
                                // missing
                                Ok(Some(
                                    Skill::new(skill_name, content, String::new())
                                        .path(path_str)
                                        .resources(resources),
                                ))
                            }
                        }
                        Err(e) => {
                            // Log warning but continue processing other skills
                            tracing::warn!(
                                "Failed to read skill file {}: {}",
                                skill_path.display(),
                                e
                            );
                            Ok(None)
                        }
                    }
                } else {
                    Ok(None)
                }
            }
        });

        // Execute all futures in parallel and collect results
        let results = join_all(futures).await;
        results
            .into_iter()
            .filter_map(|result: anyhow::Result<Option<Skill>>| result.ok().flatten())
            .collect()
    }
}

/// Renders a skill's command field with environment context
///
/// # Arguments
/// * `skill` - The skill to render
/// * `env` - The environment containing path informations
/// * `local_dir` - The project directory the skill refers to
fn render_skill(skill: Skill, env: &forge_domain::Environment, local_dir: &Path) -> Skill {
    let agents = env.agents_skills_path().unwrap_or_default();
    let rendered = [
        ("{{global_skills_path}}", env.global_skills_path()),
        ("{{agents_skills_path}}", agents),
        ("{{local_skills_path}}", local_dir.to_path_buf()),
        ("{{global_agents_path}}", env.agent_path()),
        ("{{global_commands_path}}", env.command_path()),
    ]
    .into_iter()
    .fold(skill.command.clone(), |command, (placeholder, path)| {
        command.replace(placeholder, &path.display().to_string())
    });

    skill.command(rendered)
}

/// Private type for parsing skill YAML front matter
#[derive(Debug, Deserialize)]
struct SkillMetadata {
    /// Optional name of the skill (overrides filename if present)
    name: Option<String>,
    /// Optional description of the skill
    description: Option<String>,
}

/// Extracts metadata from the skill markdown content using YAML front matter
///
/// Parses YAML front matter from the markdown content and extracts skill
/// metadata. Expected format:
/// ```markdown
/// ---
/// name: "skill-name"
/// description: "Your description here"
/// ---
/// # Skill content...
/// ```
///
/// Returns a tuple of (name, description) where both are Option<String>.
fn extract_skill(path: &str, content: &str) -> Option<Skill> {
    let matter = Matter::<YAML>::new();
    let result = matter.parse::<SkillMetadata>(content);
    result.ok().and_then(|parsed| {
        let command = parsed.content;
        parsed
            .data
            .and_then(|data| data.name.zip(data.description))
            .map(|(name, description)| Skill::new(name, command, description).path(path))
    })
}

/// Resolves skill conflicts by keeping the last occurrence of each skill name
///
/// This gives precedence to later sources
fn resolve_skill_conflicts(skills: Vec<Skill>) -> Vec<Skill> {
    let mut seen = std::collections::HashMap::new();
    let mut result = Vec::new();

    for skill in skills {
        if let Some(idx) = seen.get(&skill.name) {
            // Replace the earlier skill with the same name
            if let Some(existing) = result.get_mut(*idx) {
                *existing = skill.clone();
            }
        } else {
            // First occurrence of this skill name
            seen.insert(skill.name.clone(), result.len());
            result.push(skill);
        }
    }

    result
}

fn sort_skills(mut skills: Vec<Skill>) -> Vec<Skill> {
    for skill in &mut skills {
        sort_paths(&mut skill.resources);
    }

    skills.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| path_sort_key(a.path.as_deref()).cmp(&path_sort_key(b.path.as_deref())))
            .then_with(|| a.description.cmp(&b.description))
    });

    skills
}

fn sort_paths(paths: &mut [PathBuf]) {
    paths.sort_by_key(|a| path_sort_key(Some(a.as_path())));
}

fn path_sort_key(path: Option<&Path>) -> String {
    path.map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use fake::{Fake, Faker};
    use forge_app::WalkedFile;
    use forge_config::ForgeConfig;
    use forge_domain::{ConfigOperation, Environment, FileInfo, ReadLinesOutput};
    use forge_infra::ForgeInfra;
    use pretty_assertions::assert_eq;

    use super::*;

    fn fixture_skill_repo() -> (ForgeSkillRepository<ForgeInfra>, std::path::PathBuf) {
        let skill_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/fixtures/skills_with_resources");
        let config = ForgeConfig::read().unwrap_or_default();
        let infra = Arc::new(ForgeInfra::new(std::env::current_dir().unwrap(), config));
        let repo = ForgeSkillRepository::new(infra);
        (repo, skill_dir)
    }

    #[test]
    fn test_resolve_skill_conflicts() {
        // Fixture
        let skills = vec![
            Skill::new("skill1", "global prompt", "global desc").path("/global/skill1.md"),
            Skill::new("skill2", "prompt2", "desc2").path("/global/skill2.md"),
            Skill::new("skill1", "cwd prompt", "cwd desc").path("/cwd/skill1.md"),
        ];

        // Act
        let actual = resolve_skill_conflicts(skills);

        // Assert
        assert_eq!(actual.len(), 2);
        assert_eq!(actual[0].name, "skill1");
        assert_eq!(
            actual[0].path,
            Some(std::path::Path::new("/cwd/skill1.md").to_path_buf())
        );
        assert_eq!(actual[0].command, "cwd prompt");
        assert_eq!(actual[1].name, "skill2");
    }

    #[test]
    fn test_sort_skills_orders_names_and_resources() {
        // Fixture
        let fixture = vec![
            Skill::new("zeta", "prompt", "desc")
                .path("/tmp/zeta/SKILL.md")
                .resources(vec![
                    PathBuf::from("/tmp/zeta/b.txt"),
                    PathBuf::from("/tmp/zeta/a.txt"),
                ]),
            Skill::new("alpha", "prompt", "desc").path("/tmp/alpha/SKILL.md"),
        ];

        // Act
        let actual = sort_skills(fixture);

        // Assert
        let expected = vec![
            Skill::new("alpha", "prompt", "desc").path("/tmp/alpha/SKILL.md"),
            Skill::new("zeta", "prompt", "desc")
                .path("/tmp/zeta/SKILL.md")
                .resources(vec![
                    PathBuf::from("/tmp/zeta/a.txt"),
                    PathBuf::from("/tmp/zeta/b.txt"),
                ]),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_load_builtin_skills() {
        // Fixture
        let repo = ForgeSkillRepository { infra: Arc::new(()) };

        // Act
        let skills = repo.load_builtin_skills();
        let actual: Vec<_> = skills
            .iter()
            .map(|s| {
                (
                    s.name.as_str(),
                    s.path.clone(),
                    s.builtin,
                    s.resources.len(),
                )
            })
            .collect();

        // Assert
        let expected: Vec<_> = [
            "create-agent",
            "create-command",
            "create-plan",
            "create-skill",
            "customize-prompt",
            "execute-plan",
        ]
        .into_iter()
        .map(|name| {
            let path = PathBuf::from(format!("forge://skills/{name}/SKILL.md"));
            (name, Some(path), true, 0)
        })
        .collect();
        assert_eq!(actual, expected);
        for (name, description, command) in [
            (
                "create-skill",
                "Guide for creating effective",
                "Skill Creator",
            ),
            ("create-plan", "plan", "validate-plan.sh"),
            (
                "customize-prompt",
                "status",
                "wait for a clear yes before you edit them",
            ),
            (
                "execute-plan",
                "Execute structured task plans",
                "Execute Plan",
            ),
        ] {
            let skill = skills.iter().find(|s| s.name == name).unwrap();
            assert!(!skill.description.is_empty());
            assert!(skill.description.contains(description), "{name}");
            assert!(skill.command.contains(command), "{name}");
        }
    }

    #[tokio::test]
    async fn test_extract_skill_with_valid_metadata() {
        // Fixture
        let path = "fixtures/skills/with_name_and_description.md";
        let content =
            forge_test_kit::fixture!("/src/fixtures/skills/with_name_and_description.md").await;

        // Act
        let actual = extract_skill(path, &content);

        // Assert
        let expected = Some(
            Skill::new(
                "pdf-handler",
                "# PDF Handler\n\nContent here...",
                "This is a skill for handling PDF files",
            )
            .path(path),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_extract_skill_with_incomplete_metadata() {
        // Fixture
        let content = forge_test_kit::fixture!("/src/fixtures/skills/with_name_only.md").await;

        // Act
        let actual = extract_skill("test.md", &content);

        // Assert - Returns None because metadata is incomplete
        assert_eq!(actual, None);
    }

    #[tokio::test]
    async fn test_load_skills_from_dir() {
        // Fixture
        let (repo, skill_dir) = fixture_skill_repo();

        // Act
        let actual = repo.load_skills_from_dir(&skill_dir).await.unwrap();

        // Assert - should load all skills
        assert_eq!(actual.len(), 2); // minimal-skill, test-skill
        assert_eq!(
            actual
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["minimal-skill", "test-skill"]
        );

        // Verify skill with no resources
        let minimal_skill = actual.iter().find(|s| s.name == "minimal-skill").unwrap();
        assert_eq!(minimal_skill.resources.len(), 0);

        // Verify skill with nested resources
        let test_skill = actual.iter().find(|s| s.name == "test-skill").unwrap();
        assert_eq!(test_skill.description, "A test skill with resources");
        assert_eq!(test_skill.resources.len(), 3); // file_1.txt, foo/file_2.txt, foo/bar/file_3.txt
        assert_eq!(
            test_skill.resources,
            [
                "test-skill/file_1.txt",
                "test-skill/foo/bar/file_3.txt",
                "test-skill/foo/file_2.txt",
            ]
            .map(|path| skill_dir.join(path))
        );

        // Ensure SKILL.md is never included in resources
        assert!(actual.iter().all(|s| {
            !s.resources
                .iter()
                .any(|p| p.file_name().unwrap() == "SKILL.md")
        }));
    }

    /// Reads real files, but takes all paths from the given environment, so
    /// that no test depends on the home directory of the user
    struct TestInfra {
        files: ForgeInfra,
        env: Environment,
    }

    impl EnvironmentInfra for TestInfra {
        type Config = ForgeConfig;

        fn get_env_var(&self, _key: &str) -> Option<String> {
            None
        }

        fn get_env_vars(&self) -> BTreeMap<String, String> {
            BTreeMap::new()
        }

        fn get_environment(&self) -> Environment {
            self.env.clone()
        }

        fn get_config(&self) -> anyhow::Result<ForgeConfig> {
            Ok(ForgeConfig::default())
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            anyhow::bail!("Not used by skills")
        }
    }

    #[async_trait::async_trait]
    impl FileInfoInfra for TestInfra {
        async fn is_binary(&self, path: &Path) -> anyhow::Result<bool> {
            self.files.is_binary(path).await
        }

        async fn is_file(&self, path: &Path) -> anyhow::Result<bool> {
            self.files.is_file(path).await
        }

        async fn exists(&self, path: &Path) -> anyhow::Result<bool> {
            self.files.exists(path).await
        }

        async fn file_size(&self, path: &Path) -> anyhow::Result<u64> {
            self.files.file_size(path).await
        }
    }

    #[async_trait::async_trait]
    impl FileReaderInfra for TestInfra {
        async fn read_utf8(&self, path: &Path) -> anyhow::Result<String> {
            self.files.read_utf8(path).await
        }

        fn read_batch_utf8(
            &self,
            batch_size: usize,
            paths: Vec<PathBuf>,
        ) -> impl futures::Stream<Item = (PathBuf, anyhow::Result<String>)> + Send {
            self.files.read_batch_utf8(batch_size, paths)
        }

        async fn read(&self, path: &Path) -> anyhow::Result<Vec<u8>> {
            self.files.read(path).await
        }

        async fn range_read_utf8(
            &self,
            path: &Path,
            start_line: u64,
            end_line: u64,
        ) -> anyhow::Result<(String, FileInfo)> {
            self.files.range_read_utf8(path, start_line, end_line).await
        }

        async fn read_lines_utf8(
            &self,
            path: &Path,
            start_line: u64,
            end_line: u64,
            max_line_bytes: usize,
        ) -> anyhow::Result<ReadLinesOutput> {
            self.files
                .read_lines_utf8(path, start_line, end_line, max_line_bytes)
                .await
        }

        async fn read_prefix(&self, path: &Path, len: u64) -> anyhow::Result<Vec<u8>> {
            self.files.read_prefix(path, len).await
        }
    }

    #[async_trait::async_trait]
    impl WalkerInfra for TestInfra {
        async fn walk(&self, config: Walker) -> anyhow::Result<Vec<WalkedFile>> {
            self.files.walk(config).await
        }
    }

    #[async_trait::async_trait]
    impl DirectoryReaderInfra for TestInfra {
        async fn list_directory_entries(
            &self,
            directory: &Path,
        ) -> anyhow::Result<Vec<(PathBuf, bool)>> {
            self.files.list_directory_entries(directory).await
        }

        async fn list_subdirectories(&self, directory: &Path) -> anyhow::Result<Vec<PathBuf>> {
            self.files.list_subdirectories(directory).await
        }

        async fn read_directory_files(
            &self,
            directory: &Path,
            pattern: Option<&str>,
        ) -> anyhow::Result<Vec<(PathBuf, String)>> {
            self.files.read_directory_files(directory, pattern).await
        }
    }

    /// Environment with a home, data and project directory below `root`. The
    /// data directory does not exist yet.
    fn fixture_env(root: &Path) -> Environment {
        let env: Environment = Faker.fake();
        let env = env
            .home(root.join("home"))
            .base_path(root.join("home/data"))
            .cwd(root.join("project"));
        for dir in [root.join("home"), env.cwd.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        env
    }

    fn fixture_repo(env: &Environment) -> ForgeSkillRepository<TestInfra> {
        ForgeSkillRepository::new(Arc::new(TestInfra {
            files: ForgeInfra::new(env.cwd.clone(), ForgeConfig::default()),
            env: env.clone(),
        }))
    }

    /// Writes a skill whose prompt is the given text
    fn write_skill(dir: &Path, name: &str, prompt: &str) {
        let dir = dir.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let content = format!("---\nname: {name}\ndescription: test\n---\n{prompt}");
        std::fs::write(dir.join("SKILL.md"), content).unwrap();
    }

    async fn load(env: &Environment, name: &str) -> Skill {
        fixture_repo(env)
            .load_skills()
            .await
            .unwrap()
            .into_iter()
            .find(|skill| skill.name == name)
            .unwrap()
    }

    #[tokio::test]
    async fn test_skills_of_a_directory_are_loaded_although_git_ignores_them() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        std::fs::create_dir(env.cwd.join(".git")).unwrap();
        std::fs::write(env.cwd.join(".gitignore"), "*").unwrap();
        let dir = env.cwd.join("agents/review/skills");
        write_skill(&dir, "security", "{{local_skills_path}}");
        std::fs::write(dir.join("security/check.sh"), "exit 0").unwrap();
        // The skill can still leave out files itself
        std::fs::write(dir.join("security/.gitignore"), "node_modules").unwrap();
        std::fs::create_dir(dir.join("security/node_modules")).unwrap();
        std::fs::write(dir.join("security/node_modules/index.js"), "").unwrap();
        std::fs::create_dir(dir.join("no-skill")).unwrap();

        let repo = fixture_repo(&env);
        let actual = [
            repo.load_skills_of_directory(&dir).await.unwrap(),
            repo.load_skills_of_directory(&dir.join("missing"))
                .await
                .unwrap(),
        ];

        let expected = [
            vec![
                Skill::new("security", dir.display().to_string(), "test")
                    .path(dir.join("security/SKILL.md").display().to_string())
                    .resources(vec![dir.join("security/check.sh")]),
            ],
            vec![],
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_load_skills_precedence_and_local_path() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        let sources = [
            env.global_skills_path(),
            env.agents_skills_path().unwrap(),
            env.local_agents_skills_path(),
            env.legacy_local_skills_path(),
            env.local_skills_path(),
        ];

        // Every source replaces the skill of the one before it
        let mut actual = vec![];
        for source in &sources {
            write_skill(source, "same", "{{local_skills_path}}");
            let skill = load(&env, "same").await;
            actual.push((skill.path.unwrap(), skill.command));
        }

        // Only a skill from a project directory refers to that directory
        let local = [
            env.local_skills_path(),
            env.local_skills_path(),
            env.local_agents_skills_path(),
            env.legacy_local_skills_path(),
            env.local_skills_path(),
        ];
        let expected: Vec<_> = sources
            .iter()
            .zip(local)
            .map(|(source, local)| (source.join("same/SKILL.md"), local.display().to_string()))
            .collect();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_load_skills_home_is_project_directory() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        let env = env.clone().home(env.cwd.clone());
        write_skill(
            &env.local_agents_skills_path(),
            "same",
            "{{local_skills_path}}",
        );

        let actual = load(&env, "same").await.command;

        let expected = env.local_agents_skills_path().display().to_string();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_load_skills_from_project_agents_directory_with_files() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        let dir = env.local_agents_skills_path().join("installed");
        write_skill(&env.local_agents_skills_path(), "installed", "prompt");
        for file in ["scripts/run.sh", "references/guide.md"] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "content").unwrap();
        }

        let actual = load(&env, "installed").await;

        let expected = Skill::new("installed", "prompt", "test")
            .path(dir.join("SKILL.md"))
            .resources(vec![
                dir.join("references").join("guide.md"),
                dir.join("scripts").join("run.sh"),
            ]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_render_skill_replaces_global_paths() {
        let env = fixture_env(tempfile::tempdir().unwrap().path());
        let fixture = Skill::new(
            "paths",
            "{{global_skills_path}} {{agents_skills_path}} {{global_agents_path}} {{global_commands_path}}",
            "test",
        );

        let actual = render_skill(fixture, &env, &env.local_skills_path()).command;

        let expected = [
            env.global_skills_path(),
            env.agents_skills_path().unwrap(),
            env.agent_path(),
            env.command_path(),
        ]
        .map(|path| path.display().to_string())
        .join(" ");
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_load_skills_front_matter_cannot_set_builtin() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        let dir = env.global_skills_path().join("mine");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: mine\ndescription: test\nbuiltin: true\n---\nprompt",
        )
        .unwrap();

        let actual = load(&env, "mine").await;

        let expected = Skill::new("mine", "prompt", "test").path(dir.join("SKILL.md"));
        assert_eq!(actual, expected);
    }

    /// The path of this skill contains the prefix of the built-in ones
    #[cfg(unix)]
    #[tokio::test]
    async fn test_load_skills_path_does_not_make_a_skill_builtin() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        let env = env.base_path(root.path().join("forge:/"));
        write_skill(&env.global_skills_path(), "create-plan", "mine");

        let actual = load(&env, "create-plan").await;

        assert!(!actual.builtin);
        assert_eq!(actual.command, "mine");
    }

    #[tokio::test]
    async fn test_builtin_skill_files_are_written_only_when_prepared() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());

        let loaded = load(&env, "create-plan").await;
        let exists_after_load = env.base_path.exists();
        let actual = fixture_repo(&env)
            .prepare_skill(loaded.clone())
            .await
            .unwrap();

        assert!(!exists_after_load);
        assert_eq!(actual.resources.len(), 2);
        assert!(actual.resources.iter().all(|path| {
            path.is_absolute() && path.is_file() && path.starts_with(env.builtin_skills_path())
        }));
        assert_eq!(actual.clone().resources(vec![]), loaded);
    }

    #[tokio::test]
    async fn test_prepare_skill_without_files_writes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        let fixture = load(&env, "create-agent").await;

        let actual = fixture_repo(&env)
            .prepare_skill(fixture.clone())
            .await
            .unwrap();

        assert_eq!(actual, fixture);
        assert!(!env.base_path.exists());
    }

    #[tokio::test]
    async fn test_prepare_skill_leaves_a_replaced_builtin_skill_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        write_skill(&env.local_skills_path(), "create-plan", "mine");
        let fixture = load(&env, "create-plan").await;

        let actual = fixture_repo(&env)
            .prepare_skill(fixture.clone())
            .await
            .unwrap();

        assert_eq!(actual, fixture);
        assert_eq!(actual.command, "mine");
        assert!(!env.base_path.exists());
    }

    #[tokio::test]
    async fn test_prepare_skill_without_a_place_for_files_still_works() {
        let root = tempfile::tempdir().unwrap();
        let env = fixture_env(root.path());
        std::fs::create_dir_all(&env.base_path).unwrap();
        std::fs::write(env.builtin_skills_path(), "in the way").unwrap();
        let fixture = load(&env, "create-plan").await;
        let repo = fixture_repo(&env);

        let blocked = repo.prepare_skill(fixture.clone()).await.unwrap();
        std::fs::remove_file(env.builtin_skills_path()).unwrap();
        let actual = repo.prepare_skill(fixture.clone()).await.unwrap();

        assert_eq!(blocked, fixture);
        assert_eq!(actual.resources.len(), 2);
    }
}
