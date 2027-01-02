use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use forge_app::{
    AgentRepository, DirectoryReaderInfra, EnvironmentInfra, FileInfoInfra, FileReaderInfra,
};
use forge_config::ForgeConfig;
use forge_domain::{AgentId, InvalidDefinition, ModelId, ProviderId, Template, ToolName};
use gray_matter::Matter;
use gray_matter::engine::YAML;

use crate::agent_definition::{AgentDefinition, AgentLimits};

/// Name of the definition in the directory of an agent
const AGENT_FILE: &str = "AGENT.md";

/// Infrastructure implementation for loading agent definitions from multiple
/// sources:
/// 1. Built-in agents (embedded in the application)
/// 2. Global custom agents (from the agents/ directory in the base path)
/// 3. Project-local agents (from .wissetty/agents/ and, with lower precedence,
///    .forge/agents/ in current working directory)
///
/// ## Agent Precedence
/// When agents have duplicate IDs across different sources, the precedence
/// order is: **CWD (project-local) > Global custom > Built-in**
///
/// This means project-local agents can override global agents, and both can
/// override built-in agents.
///
/// ## Directory Resolution
/// - **Built-in agents**: Embedded in application binary
/// - **Global agents**: `~/.wissetty/agents/*.md`
/// - **CWD agents**: `./.wissetty/agents/*.md` and `./.forge/agents/*.md`
///   (relative to current working directory)
///
/// Missing directories are handled gracefully and don't prevent loading from
/// other sources.
///
/// ## Invalid files
/// A file that cannot be parsed is left out and reported. Definitions with
/// lower precedence whose ID equals its file name are left out too: falling
/// back to them could give an agent tools that the user has taken away.
///
/// ## Agents with their own directory
/// Each of these directories can also contain `<id>/AGENT.md`, with the skills
/// of this agent beside it. It replaces a file with the same ID in the same
/// directory, and everything of a definition with lower precedence.
pub struct ForgeAgentRepository<I> {
    infra: Arc<I>,
}

impl<I> ForgeAgentRepository<I> {
    pub fn new(infra: Arc<I>) -> Self {
        Self { infra }
    }
}

impl<
    I: FileInfoInfra + FileReaderInfra + EnvironmentInfra<Config = ForgeConfig> + DirectoryReaderInfra,
> ForgeAgentRepository<I>
{
    /// Load all agent definitions from all available sources with conflict
    /// resolution.
    async fn load_agents(&self) -> anyhow::Result<Vec<AgentDefinition>> {
        Ok(self.load_all_agents().await?.0)
    }

    /// Load all agent definitions from all available sources, together with
    /// the files that could not be parsed
    async fn load_all_agents(
        &self,
    ) -> anyhow::Result<(Vec<AgentDefinition>, Vec<InvalidDefinition>)> {
        // Load built-in agents (no path - will display as "BUILT IN")
        let mut agents = self.init_default().await?;

        let mut invalid = Vec::new();

        // Load custom agents from the global directory and then from CWD, the
        // directory from before the rename first so that the current one takes
        // precedence
        let env = self.infra.get_environment();
        for dir in [
            env.agent_path(),
            env.legacy_agent_cwd_path(),
            env.agent_cwd_path(),
        ] {
            // The directories come second, so that they replace single files
            for batch in [
                self.init_agent_dir(&dir).await?,
                self.init_agent_subdirs(&dir).await?,
            ] {
                agents.retain(|agent| !batch.hidden.contains(&agent.id));
                agents.extend(batch.agents);
                invalid.extend(batch.invalid);
            }
        }
        invalid.sort_by(|a, b| a.path.cmp(&b.path));

        // Handle agent ID conflicts by keeping the last occurrence
        // This gives precedence order: CWD > Global Custom > Built-in
        Ok((resolve_agent_conflicts(agents), invalid))
    }

    async fn init_default(&self) -> anyhow::Result<Vec<AgentDefinition>> {
        let config = self.infra.get_config()?;
        let mut agents = parse_agent_iter(
            [
                ("wissetty", include_str!("agents/wissetty.md")),
                ("muse", include_str!("agents/muse.md")),
                ("sage", include_str!("agents/sage.md")),
            ]
            .into_iter()
            .map(|(name, content)| (name.to_string(), content.to_string())),
            &config,
        )?;
        if config.ask_user {
            for tools in agents.iter_mut().filter_map(|agent| agent.tools.as_mut()) {
                tools.push(ToolName::new("ask_user"));
            }
        }
        // The other built-in agents only read and plan
        if config.agent_worktree {
            let agent = agents.iter_mut().find(|a| a.id.as_str() == "wissetty");
            if let Some(tools) = agent.and_then(|agent| agent.tools.as_mut()) {
                tools.push(ToolName::new("worktree"));
            }
        }
        Ok(agents)
    }

    /// Load the agents of one directory, together with the files that could not
    /// be parsed
    async fn init_agent_dir(&self, dir: &Path) -> anyhow::Result<AgentBatch> {
        let config = self.infra.get_config()?;
        if !self.infra.exists(dir).await? {
            return Ok(Default::default());
        }

        // Use DirectoryReaderInfra to read all .md files in parallel
        let files = self
            .infra
            .read_directory_files(dir, Some("*.md"))
            .await
            .with_context(|| format!("Failed to read agents from: {}", dir.display()))?;

        let mut agents = Vec::new();
        let mut invalid = Vec::new();
        for (path, content) in files {
            match parse_definition(&content, &config) {
                Ok(mut agent) => {
                    // Store the file path
                    agent.path = Some(path.display().to_string());
                    agents.push(agent);
                }
                Err(error) => invalid.push(InvalidDefinition::new(path, &error)),
            }
        }

        let hidden = invalid
            .iter()
            .filter_map(InvalidDefinition::name)
            .map(AgentId::new)
            .collect();
        Ok(AgentBatch { agents, invalid, hidden })
    }

    /// Load the agents that have a directory of their own below `dir`, which
    /// needs the experiment `agent_environments`. A directory without
    /// `AGENT.md` is no agent.
    async fn init_agent_subdirs(&self, dir: &Path) -> anyhow::Result<AgentBatch> {
        let mut batch = AgentBatch::default();
        let config = self.infra.get_config()?;
        if !config.agent_environments {
            return Ok(batch);
        }
        for agent_dir in self.infra.list_subdirectories(dir).await? {
            let path = agent_dir.join(AGENT_FILE);
            let Some(name) = agent_dir.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            // A broken link is a definition that cannot be read
            if !self.infra.exists(&path).await? && !path.is_symlink() {
                continue;
            }

            let id = AgentId::new(name);
            match self
                .load_agent_subdir(&agent_dir, &path, &id, &config)
                .await
            {
                Ok(agent) => batch.agents.push(agent),
                Err(error) => {
                    batch.invalid.push(InvalidDefinition::new(path, &error));
                    batch.hidden.push(id);
                }
            }
        }
        Ok(batch)
    }

    /// Load the definition of an agent from its own directory
    async fn load_agent_subdir(
        &self,
        agent_dir: &Path,
        path: &Path,
        id: &AgentId,
        config: &ForgeConfig,
    ) -> anyhow::Result<AgentDefinition> {
        let agent = parse_definition(&self.infra.read_utf8(path).await?, config)?;
        // An invalid file can only be matched by the name of its directory, so
        // a valid one has to use the same name
        anyhow::ensure!(
            &agent.id == id,
            "The id '{}' is not the name of the directory '{id}'",
            agent.id
        );
        Ok(agent
            .path(path.display().to_string())
            .skills_dir(agent_dir.join("skills")))
    }
}

/// The agents of one directory
#[derive(Default)]
struct AgentBatch {
    agents: Vec<AgentDefinition>,
    /// The files that could not be parsed
    invalid: Vec<InvalidDefinition>,
    /// IDs whose definitions with lower precedence are left out
    hidden: Vec<AgentId>,
}

/// Implementation function for resolving agent ID conflicts by keeping the last
/// occurrence. This implements the precedence order: CWD Custom > Global Custom
/// > Built-in
fn resolve_agent_conflicts(agents: Vec<AgentDefinition>) -> Vec<AgentDefinition> {
    use std::collections::HashMap;

    // Use HashMap to deduplicate by agent ID, keeping the last occurrence
    let mut agent_map: HashMap<String, AgentDefinition> = HashMap::new();

    for agent in agents {
        agent_map.insert(agent.id.to_string(), agent);
    }

    // Convert back to vector (order is not guaranteed but doesn't matter for
    // the service)
    agent_map.into_values().collect()
}

fn parse_agent_iter<I, Path: AsRef<str>, Content: AsRef<str>>(
    contents: I,
    config: &ForgeConfig,
) -> anyhow::Result<Vec<AgentDefinition>>
where
    I: Iterator<Item = (Path, Content)>,
{
    let mut agents = vec![];

    for (name, content) in contents {
        let agent = parse_definition(content.as_ref(), config)
            .with_context(|| format!("Failed to parse agent: {}", name.as_ref()))?;

        agents.push(agent);
    }

    Ok(agents)
}

fn apply_subagent_tool_config(
    mut agent: AgentDefinition,
    config: &ForgeConfig,
) -> Result<AgentDefinition> {
    if agent.id != AgentId::WISSETTY {
        return Ok(agent);
    }

    let Some(tools) = agent.tools.as_mut() else {
        return Ok(agent);
    };

    tools.retain(|tool| !matches!(tool.as_str(), "task" | "sage"));

    if config.subagents {
        let insert_index = tools
            .iter()
            .position(|tool| tool.as_str() == "mcp_*")
            .unwrap_or(tools.len());
        tools.insert(insert_index, ToolName::new("task"));
    }

    Ok(agent)
}

/// Parse the definition of an agent and apply the configuration to it
fn parse_definition(content: &str, config: &ForgeConfig) -> Result<AgentDefinition> {
    let mut agent = parse_agent_file(content)?;
    if config.agent_environments {
        let limits = Matter::<YAML>::new()
            .parse::<AgentLimits>(content)?
            .data
            .unwrap_or_default();
        agent.skills = limits.skills;
        agent.agents = limits.agents;
    }
    apply_subagent_tool_config(agent, config)
}

/// Parse raw content into an AgentDefinition with YAML frontmatter
fn parse_agent_file(content: &str) -> Result<AgentDefinition> {
    // Parse the frontmatter using gray_matter with type-safe deserialization
    let gray_matter = Matter::<YAML>::new();
    let result = gray_matter.parse::<AgentDefinition>(content)?;

    // Extract the frontmatter
    let agent = result
        .data
        .context("No front matter found")?
        .system_prompt(Template::new(result.content))
        .source(content);

    Ok(agent)
}

#[async_trait::async_trait]
impl<
    F: FileInfoInfra + FileReaderInfra + EnvironmentInfra<Config = ForgeConfig> + DirectoryReaderInfra,
> AgentRepository for ForgeAgentRepository<F>
{
    async fn get_agents(&self) -> anyhow::Result<Vec<forge_domain::Agent>> {
        let config = self.infra.get_config()?;
        let agent_defs = self.load_agents().await?;

        let session = config
            .session
            .clone()
            .ok_or(forge_domain::Error::NoDefaultSession)?;

        Ok(agent_defs
            .into_iter()
            .map(|def| {
                def.into_agent(
                    ProviderId::from(session.provider_id.clone()),
                    ModelId::from(session.model_id.clone()),
                )
            })
            .collect())
    }

    async fn get_agent_infos(&self) -> anyhow::Result<Vec<forge_domain::AgentInfo>> {
        let agent_defs = self.load_agents().await?;
        Ok(agent_defs
            .into_iter()
            .map(|def| forge_domain::AgentInfo {
                id: def.id,
                title: def.title,
                description: def.description,
            })
            .collect())
    }

    async fn get_invalid_agents(&self) -> anyhow::Result<Vec<InvalidDefinition>> {
        Ok(self.load_all_agents().await?.1)
    }

    async fn get_agent_source(
        &self,
        agent_id: &AgentId,
        builtin: bool,
    ) -> anyhow::Result<Option<String>> {
        let agents = if builtin {
            self.init_default().await?
        } else {
            self.load_agents().await?
        };
        Ok(agents
            .into_iter()
            .find(|agent| &agent.id == agent_id)
            .map(|agent| agent.source))
    }
}

#[cfg(test)]
mod tests {
    use forge_domain::{AgentId, Compact};
    use insta::{assert_snapshot, assert_yaml_snapshot};
    use pretty_assertions::assert_eq;

    use super::*;

    #[tokio::test]
    async fn test_parse_basic_agent() {
        let content = forge_test_kit::fixture!("/src/fixtures/agents/basic.md").await;

        let actual = parse_agent_file(&content).unwrap();

        assert_eq!(actual.id.as_str(), "test-basic");
        assert_eq!(actual.title.as_ref().unwrap(), "Basic Test Agent");
        assert_eq!(
            actual.description.as_ref().unwrap(),
            "A simple test agent for basic functionality"
        );
        assert_eq!(
            actual.system_prompt.as_ref().unwrap().template,
            "This is a basic test agent used for testing fundamental functionality."
        );
    }

    #[tokio::test]
    async fn test_parse_advanced_agent() {
        let content = forge_test_kit::fixture!("/src/fixtures/agents/advanced.md").await;

        let actual = parse_agent_file(&content).unwrap();

        assert_eq!(actual.id.as_str(), "test-advanced");
        assert_eq!(actual.title.as_ref().unwrap(), "Advanced Test Agent");
        assert_eq!(
            actual.description.as_ref().unwrap(),
            "An advanced test agent with full configuration"
        );
    }

    #[test]
    fn test_custom_agent_with_legacy_id_overrides_default_agent() {
        let builtin = parse_agent_file(include_str!("agents/wissetty.md")).unwrap();
        let custom = parse_agent_file("---\nid: \"forge\"\ntitle: \"Mine\"\n---\nBody").unwrap();
        let fixture = vec![builtin, custom];

        let actual = resolve_agent_conflicts(fixture)
            .into_iter()
            .map(|agent| (agent.id, agent.title))
            .collect::<Vec<_>>();

        let expected = vec![(AgentId::WISSETTY, Some("Mine".to_string()))];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_agent_file_renders_conditional_frontmatter_when_subagents_enabled() {
        let fixture = r#"---
id: "wissetty"
tools:
  - read
  - task
  - sage
  - mcp_*
---
Body keeps {{tool_names.read}} untouched.
"#;
        let config = ForgeConfig { subagents: true, ..Default::default() };

        let actual =
            apply_subagent_tool_config(parse_agent_file(fixture).unwrap(), &config).unwrap();

        assert_eq!(actual.id, AgentId::new("wissetty"));
        assert_eq!(
            actual.system_prompt.unwrap().template,
            "Body keeps {{tool_names.read}} untouched."
        );
        assert_yaml_snapshot!("parse_agent_file_subagents_enabled_tools", actual.tools);
    }

    #[test]
    fn test_parse_agent_file_renders_conditional_frontmatter_when_subagents_disabled() {
        let fixture = r#"---
id: "wissetty"
tools:
  - read
  - task
  - sage
  - mcp_*
---
Body keeps {{tool_names.read}} untouched.
"#;
        let config = ForgeConfig { subagents: false, ..Default::default() };

        let actual =
            apply_subagent_tool_config(parse_agent_file(fixture).unwrap(), &config).unwrap();

        assert_eq!(actual.id, AgentId::new("wissetty"));
        assert_snapshot!(
            "parse_agent_file_subagents_disabled_prompt",
            actual.system_prompt.unwrap().template
        );
        assert_yaml_snapshot!("parse_agent_file_subagents_disabled_tools", actual.tools);
    }

    #[test]
    fn test_parse_agent_file_preserves_runtime_user_prompt_variables() {
        let fixture = r#"---
id: "wissetty"
tools:
  - read
  - task
  - sage
  - mcp_*
user_prompt: |-
  <{{event.name}}>{{event.value}}</{{event.name}}>
  <system_date>{{current_date}}</system_date>
---
Body keeps {{tool_names.read}} untouched.
"#;

        let actual = parse_agent_file(fixture).unwrap();
        let actual_user_prompt = actual.user_prompt.clone().unwrap().template;

        assert_eq!(actual.id, AgentId::new("wissetty"));
        assert_snapshot!(
            "parse_agent_file_preserves_runtime_user_prompt_variables",
            actual_user_prompt
        );
        assert_yaml_snapshot!(
            "parse_agent_file_preserves_runtime_user_prompt_variables_tools",
            apply_subagent_tool_config(
                actual,
                &ForgeConfig { subagents: true, ..Default::default() }
            )
            .unwrap()
            .tools
        );
    }

    #[tokio::test]
    async fn test_load_agents_reads_both_project_directories() {
        let cwd = tempfile::tempdir().unwrap();
        for (dir, id) in [
            (".forge/agents", "b4-old"),
            (".forge/agents", "b4-both"),
            (".wissetty/agents", "b4-both"),
        ] {
            let path = cwd.path().join(dir);
            std::fs::create_dir_all(&path).unwrap();
            let content = format!("---\nid: {id}\ntitle: {dir}\n---\nPrompt");
            std::fs::write(path.join(format!("{id}.md")), content).unwrap();
        }
        let infra = Arc::new(forge_infra::ForgeInfra::new(
            cwd.path().to_path_buf(),
            ForgeConfig::read().unwrap_or_default(),
        ));

        let mut actual: Vec<(String, Option<String>)> = ForgeAgentRepository::new(infra)
            .load_agents()
            .await
            .unwrap()
            .into_iter()
            .map(|agent| (agent.id.to_string(), agent.title))
            .filter(|(id, _)| id.starts_with("b4-"))
            .collect();
        actual.sort();

        let expected = vec![
            ("b4-both".to_string(), Some(".wissetty/agents".to_string())),
            ("b4-old".to_string(), Some(".forge/agents".to_string())),
        ];
        assert_eq!(actual, expected);
    }

    /// Writes the files into a project and returns, limited to `names`, the
    /// loaded agents with their titles, and the names of all invalid files of
    /// the project.
    async fn load_project(
        files: &[(&str, &str)],
        names: &[&str],
    ) -> (Vec<(String, Option<String>)>, Vec<String>) {
        let cwd = tempfile::tempdir().unwrap();
        for (file, content) in files {
            let path = cwd.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let infra = Arc::new(forge_infra::ForgeInfra::new(
            cwd.path().to_path_buf(),
            ForgeConfig::read().unwrap_or_default(),
        ));

        let (agents, invalid) = ForgeAgentRepository::new(infra)
            .load_all_agents()
            .await
            .unwrap();
        let mut agents: Vec<_> = agents
            .into_iter()
            .map(|agent| (agent.id.to_string(), agent.title))
            .filter(|(id, _)| names.contains(&id.as_str()))
            .collect();
        agents.sort();
        let invalid = invalid
            .into_iter()
            .filter(|file| file.path.starts_with(cwd.path()))
            .filter_map(|file| file.name().map(str::to_string))
            .collect();
        (agents, invalid)
    }

    #[tokio::test]
    async fn test_builtin_agents_can_ask_only_when_it_is_turned_on() {
        let mut actual = Vec::new();
        for ask_user in [false, true] {
            let infra = Arc::new(forge_infra::ForgeInfra::new(
                std::env::temp_dir(),
                ForgeConfig { ask_user, ..config() },
            ));
            let agents = ForgeAgentRepository::new(infra)
                .init_default()
                .await
                .unwrap();
            actual.push(
                agents
                    .into_iter()
                    .filter(|agent| {
                        let tools = agent.tools.iter().flatten();
                        tools.into_iter().any(|tool| tool.as_str() == "ask_user")
                    })
                    .map(|agent| agent.id.to_string())
                    .collect::<Vec<_>>(),
            );
        }

        let expected = vec![vec![], vec!["wissetty", "muse", "sage"]];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_only_the_main_builtin_agent_gets_the_worktree_when_it_is_turned_on() {
        let mut actual = Vec::new();
        for agent_worktree in [false, true] {
            let infra = Arc::new(forge_infra::ForgeInfra::new(
                std::env::temp_dir(),
                ForgeConfig { agent_worktree, ..config() },
            ));
            let agents = ForgeAgentRepository::new(infra)
                .init_default()
                .await
                .unwrap();
            actual.push(
                agents
                    .into_iter()
                    .filter(|agent| {
                        let mut tools = agent.tools.iter().flatten();
                        tools.any(|tool| tool.as_str() == "worktree")
                    })
                    .map(|agent| agent.id.to_string())
                    .collect::<Vec<_>>(),
            );
        }

        let expected = vec![vec![], vec!["wissetty"]];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_removed_compact_options_keep_the_other_values() {
        let cwd = tempfile::tempdir().unwrap();
        let path = cwd.path().join(".wissetty/agents");
        std::fs::create_dir_all(&path).unwrap();
        let content = "---\nid: b7-old\ncompact:\n  max_tokens: 2000\n  model: some-model\n  \
                       retention_window: 9\n  token_threshold: 50000\n---\nPrompt";
        std::fs::write(path.join("b7-old.md"), content).unwrap();
        let fixture = Arc::new(forge_infra::ForgeInfra::new(
            cwd.path().to_path_buf(),
            config(),
        ));

        let actual = ForgeAgentRepository::new(fixture)
            .load_agents()
            .await
            .unwrap()
            .into_iter()
            .find(|agent| agent.id.as_str() == "b7-old")
            .and_then(|agent| agent.compact);

        let expected = Some(
            Compact::new()
                .retention_window(9_usize)
                .token_threshold(50000_usize),
        );
        assert_eq!(actual, expected);
    }

    const BROKEN: &str = "---\nid: [\n---\nPrompt";

    #[tokio::test]
    async fn test_invalid_agent_file_does_not_stop_valid_ones() {
        let fixture = [
            (".wissetty/agents/b5-bad.md", BROKEN),
            (
                ".wissetty/agents/b5-good.md",
                "---\nid: b5-good\ntitle: Good\n---\nPrompt",
            ),
        ];

        let actual = load_project(&fixture, &["b5-bad", "b5-good"]).await;

        let expected = (
            vec![("b5-good".to_string(), Some("Good".to_string()))],
            vec!["b5-bad".to_string()],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_invalid_agent_file_hides_built_in_agent() {
        let fixture = [(".wissetty/agents/sage.md", BROKEN)];

        let actual = load_project(&fixture, &["sage"]).await;

        let expected = (vec![], vec!["sage".to_string()]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_invalid_agent_file_with_legacy_name_hides_wissetty() {
        let fixture = [(".wissetty/agents/forge.md", BROKEN)];

        let actual = load_project(&fixture, &["wissetty"]).await;

        let expected = (vec![], vec!["forge".to_string()]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_invalid_agent_file_keeps_agent_with_higher_precedence() {
        let fixture = [
            (".forge/agents/b5-both.md", BROKEN),
            (
                ".wissetty/agents/b5-both.md",
                "---\nid: b5-both\ntitle: Current\n---\nPrompt",
            ),
        ];

        let actual = load_project(&fixture, &["b5-both"]).await;

        let expected = (
            vec![("b5-both".to_string(), Some("Current".to_string()))],
            vec!["b5-both".to_string()],
        );
        assert_eq!(actual, expected);
    }

    /// Writes the files into a project that Git ignores as a whole. Returns the
    /// project, its agents whose ID starts with `c1-`, sorted by ID, and the
    /// paths of its invalid files.
    async fn load_directories(
        files: &[(&str, &str)],
        config: ForgeConfig,
    ) -> (tempfile::TempDir, Vec<AgentDefinition>, Vec<String>) {
        let cwd = tempfile::tempdir().unwrap();
        std::fs::create_dir(cwd.path().join(".git")).unwrap();
        std::fs::write(cwd.path().join(".gitignore"), "*").unwrap();
        for (file, content) in files {
            let path = cwd.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let infra = Arc::new(forge_infra::ForgeInfra::new(
            cwd.path().to_path_buf(),
            config,
        ));

        let (mut agents, invalid) = ForgeAgentRepository::new(infra)
            .load_all_agents()
            .await
            .unwrap();
        agents.retain(|agent| agent.id.as_str().starts_with("c1-"));
        agents.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        let invalid = invalid
            .iter()
            .filter_map(|file| file.path.strip_prefix(cwd.path()).ok())
            .map(|path| path.display().to_string())
            .collect();
        (cwd, agents, invalid)
    }

    fn config_with_environments() -> ForgeConfig {
        ForgeConfig { agent_environments: true, ..config() }
    }

    /// The ID of an agent, its title and whether it has a directory for skills
    type Loaded<'a> = (&'a str, Option<&'a str>, bool);

    fn summary(agents: &[AgentDefinition]) -> Vec<Loaded<'_>> {
        agents
            .iter()
            .map(|agent| {
                (
                    agent.id.as_str(),
                    agent.title.as_deref(),
                    agent.skills_dir.is_some(),
                )
            })
            .collect()
    }

    const OTHER: &str = "---\nid: c1-b\n---\nPrompt";

    #[tokio::test]
    async fn test_agent_directory_has_its_own_skills() {
        let files = [
            (
                ".wissetty/agents/c1-a/AGENT.md",
                "---\nid: c1-a\nskills: [shared]\nagents: []\n---\nPrompt",
            ),
            // All agents are on one level
            (".wissetty/agents/c1-a/agents/c1-b.md", OTHER),
            (".wissetty/agents/c1-no-agent/README.md", "Text"),
        ];
        let (cwd, agents, invalid) = load_directories(&files, config_with_environments()).await;

        let session = (ProviderId::OPENAI, ModelId::new("model"));
        let actual: Vec<_> = agents
            .into_iter()
            .map(|agent| agent.into_agent(session.0.clone(), session.1.clone()))
            .collect();

        let dir = cwd.path().join(".wissetty/agents/c1-a");
        let fixture = |id: &str, file: &str| {
            forge_domain::Agent::new(id, session.0.clone(), session.1.clone())
                .system_prompt(Template::new("Prompt"))
                .path(dir.join(file).display().to_string())
        };
        let expected = vec![
            fixture("c1-a", "AGENT.md")
                .skills(vec!["shared".to_string()])
                .agents(Vec::<AgentId>::new())
                .skills_dir(dir.join("skills")),
        ];
        assert_eq!((actual, invalid), (expected, vec![]));
    }

    #[tokio::test]
    async fn test_agent_with_higher_precedence_replaces_the_other_as_a_whole() {
        let fixture = [
            (
                ".forge/agents/c1-a/AGENT.md",
                "---\nid: c1-a\ntitle: Low\n---\nPrompt",
            ),
            (".wissetty/agents/c1-a.md", "---\nid: c1-a\n---\nPrompt"),
            (
                ".forge/agents/c1-b.md",
                "---\nid: c1-b\ntitle: Low\n---\nPrompt",
            ),
            (
                ".wissetty/agents/c1-b/AGENT.md",
                "---\nid: c1-b\n---\nPrompt",
            ),
            (
                ".wissetty/agents/c1-c.md",
                "---\nid: c1-c\ntitle: File\n---\nPrompt",
            ),
            (
                ".wissetty/agents/c1-c/AGENT.md",
                "---\nid: c1-c\ntitle: Directory\n---\nPrompt",
            ),
        ];

        let (_cwd, agents, invalid) = load_directories(&fixture, config_with_environments()).await;
        let actual = (summary(&agents), invalid);

        let expected = (
            vec![
                ("c1-a", None, false),
                ("c1-b", None, true),
                ("c1-c", Some("Directory"), true),
            ],
            vec![],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_invalid_agent_directory_does_not_bring_back_another_definition() {
        let fixture = [
            (".forge/agents/c1-a.md", "---\nid: c1-a\n---\nPrompt"),
            (".wissetty/agents/c1-a.md", "---\nid: c1-a\n---\nPrompt"),
            (".wissetty/agents/c1-a/AGENT.md", BROKEN),
            (".forge/agents/c1-b.md", "---\nid: c1-b\n---\nPrompt"),
            (
                ".wissetty/agents/c1-b/AGENT.md",
                "---\nid: c1-other\n---\nPrompt",
            ),
        ];

        let (_cwd, agents, invalid) = load_directories(&fixture, config_with_environments()).await;
        let actual = (summary(&agents), invalid);

        let expected = (
            vec![],
            vec![
                ".wissetty/agents/c1-a/AGENT.md".to_string(),
                ".wissetty/agents/c1-b/AGENT.md".to_string(),
            ],
        );
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_broken_link_to_agent_file_does_not_bring_back_another_definition() {
        let fixture = tempfile::tempdir().unwrap();
        let agents = fixture.path().join(".wissetty/agents");
        std::fs::create_dir_all(agents.join("sage")).unwrap();
        std::os::unix::fs::symlink("missing.md", agents.join("sage/AGENT.md")).unwrap();
        let infra = Arc::new(forge_infra::ForgeInfra::new(
            fixture.path().to_path_buf(),
            config_with_environments(),
        ));

        let (loaded, invalid) = ForgeAgentRepository::new(infra)
            .load_all_agents()
            .await
            .unwrap();
        let actual = (
            loaded.iter().any(|agent| agent.id.as_str() == "sage"),
            invalid
                .into_iter()
                .map(|file| file.path)
                .filter(|path| path.starts_with(fixture.path()))
                .collect::<Vec<_>>(),
        );

        let expected = (false, vec![agents.join("sage/AGENT.md")]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_without_the_experiment_directories_and_limits_are_ignored() {
        let fixture = [
            (
                ".wissetty/agents/c1-a.md",
                "---\nid: c1-a\nskills: []\nagents: []\n---\nPrompt",
            ),
            (
                ".wissetty/agents/c1-a/AGENT.md",
                "---\nid: c1-a\ntitle: Directory\n---\nPrompt",
            ),
            // Values that the experiment would refuse
            (
                ".wissetty/agents/c1-b.md",
                "---\nid: c1-b\nskills: lint\nagents: 3\n---\nPrompt",
            ),
            (".wissetty/agents/c1-c/AGENT.md", BROKEN),
        ];

        let off = ForgeConfig { agent_environments: false, ..config() };
        let (_cwd, agents, invalid) = load_directories(&fixture, off).await;
        let limits = agents
            .iter()
            .map(|agent| (agent.skills.clone(), agent.agents.clone()))
            .collect::<Vec<_>>();
        let actual = (summary(&agents), limits, invalid);

        let expected = (
            vec![("c1-a", None, false), ("c1-b", None, false)],
            vec![(None, None), (None, None)],
            vec![],
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_allowed_skills_and_agents() {
        let fixture = [
            "",
            "skills: []\nagents: []\n",
            "skills: [a]\nagents: [b]\n",
            "skills: a\n",
        ];

        let actual = fixture.map(|fields| {
            let content = format!("---\nid: test\n{fields}---\nPrompt");
            parse_definition(&content, &config_with_environments())
                .ok()
                .map(|agent| (agent.skills, agent.agents))
        });

        let expected = [
            Some((None, None)),
            Some((Some(vec![]), Some(vec![]))),
            Some((Some(vec!["a".to_string()]), Some(vec![AgentId::new("b")]))),
            None,
        ];
        assert_eq!(actual, expected);
    }

    const SAGE: &str = include_str!("agents/sage.md");
    const WISSETTY: &str = include_str!("agents/wissetty.md");

    /// The defaults of the application. `ForgeConfig::default()` allows no
    /// parallel reads, so that reading a directory never ends.
    fn config() -> ForgeConfig {
        ForgeConfig::read().unwrap_or_default()
    }

    /// Writes the files into a project and returns the source of an agent
    async fn load_source(
        files: &[(&str, &str)],
        config: ForgeConfig,
        id: &str,
        builtin: bool,
    ) -> Option<String> {
        let cwd = tempfile::tempdir().unwrap();
        for (file, content) in files {
            let path = cwd.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let infra = Arc::new(forge_infra::ForgeInfra::new(
            cwd.path().to_path_buf(),
            config,
        ));
        ForgeAgentRepository::new(infra)
            .get_agent_source(&AgentId::new(id), builtin)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn test_agent_source_is_the_unchanged_file() {
        let fixture = "---\r\nid: b6-mine\r\n# comment\r\n---\r\n\r\nPrompt {{x}}  ";
        let files = [(".wissetty/agents/b6-mine.md", fixture)];

        let actual = load_source(&files, config(), "b6-mine", false).await;

        let expected = Some(fixture.to_string());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_agent_source_of_replaced_built_in_agent() {
        let fixture = "---\nid: sage\n---\nMine";
        let files = [(".wissetty/agents/sage.md", fixture)];

        let actual = (
            load_source(&files, config(), "sage", false).await,
            load_source(&files, config(), "sage", true).await,
        );

        let expected = (Some(fixture.to_string()), Some(SAGE.to_string()));
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_agent_source_of_built_in_agent_hidden_by_invalid_file() {
        let files = [(".wissetty/agents/sage.md", BROKEN)];

        let actual = (
            load_source(&files, config(), "sage", false).await,
            load_source(&files, config(), "sage", true).await,
        );

        let expected = (None, Some(SAGE.to_string()));
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_agent_source_accepts_legacy_id_and_ignores_config() {
        let fixture = ForgeConfig { subagents: false, ..config() };

        let actual = load_source(&[], fixture, "forge", true).await;

        let expected = Some(WISSETTY.to_string());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_agent_source_of_unknown_agent() {
        let actual = (
            load_source(&[], config(), "b6-none", false).await,
            load_source(&[], config(), "b6-none", true).await,
        );

        let expected = (None, None);
        assert_eq!(actual, expected);
    }
}
