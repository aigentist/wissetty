use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, anyhow};
use forge_app::SkillFetchService;
use forge_domain::{Agent, Skill};
use tokio::sync::{Mutex, OnceCell};

/// Loads specialized skills for specific task types. ALWAYS check the
/// available_skills list when a user request matches a skill's description or
/// trigger conditions. Skills provide domain-specific workflows and must be
/// invoked BEFORE attempting the task directly. Only invoke skills listed in
/// available_skills. Do not invoke a skill that is already active.
pub struct ForgeSkillFetch<R> {
    repository: Arc<R>,
    cache: OnceCell<Vec<Skill>>,
    /// The own skills of agents by their directory
    own: Mutex<HashMap<PathBuf, Vec<Skill>>>,
}

impl<R> ForgeSkillFetch<R> {
    /// Creates a new skill fetch tool
    pub fn new(repository: Arc<R>) -> Self {
        Self { repository, cache: OnceCell::new(), own: Mutex::default() }
    }
}

#[async_trait::async_trait]
impl<R: forge_domain::SkillRepository> SkillFetchService for ForgeSkillFetch<R> {
    async fn fetch_skill(&self, agent: &Agent, skill_name: String) -> anyhow::Result<Skill> {
        let skill = self
            .list_skills(agent)
            .await?
            .into_iter()
            .find(|skill| skill.name == skill_name)
            .ok_or_else(|| {
                anyhow!("Skill '{skill_name}' not found. Please check the available skills list.")
            })?;

        // Done on every fetch and not cached, so that files which were changed
        // or deleted during the session are written again
        self.repository.prepare_skill(skill).await
    }

    async fn list_skills(&self, agent: &Agent) -> anyhow::Result<Vec<Skill>> {
        let shared = self.get_or_load_skills().await?.clone();
        let own = self.own_skills(agent).await?;
        Ok(agent.available_skills(shared, own))
    }
}

impl<R: forge_domain::SkillRepository> ForgeSkillFetch<R> {
    /// Gets skills from cache or loads them from repository if not cached
    async fn get_or_load_skills(&self) -> anyhow::Result<&Vec<Skill>> {
        self.cache
            .get_or_try_init(|| async {
                self.repository
                    .load_skills()
                    .await
                    .context("Failed to load skills")
            })
            .await
    }

    /// Gets the skills from the directory of an agent, from the cache when they
    /// were loaded before
    async fn own_skills(&self, agent: &Agent) -> anyhow::Result<Vec<Skill>> {
        let Some(directory) = &agent.skills_dir else {
            return Ok(vec![]);
        };
        let mut own = self.own.lock().await;
        if let Some(skills) = own.get(directory) {
            return Ok(skills.clone());
        }
        let skills = self
            .repository
            .load_skills_of_directory(directory)
            .await
            .with_context(|| format!("Failed to load the skills of agent '{}'", agent.id))?;
        own.insert(directory.clone(), skills.clone());
        Ok(skills)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use forge_domain::{ModelId, ProviderId};
    use pretty_assertions::assert_eq;

    use super::*;

    struct MockSkillRepository {
        skills: Vec<Skill>,
        prepared: AtomicUsize,
    }

    impl MockSkillRepository {
        fn new(skills: Vec<Skill>) -> Self {
            Self { skills, prepared: AtomicUsize::new(0) }
        }
    }

    #[async_trait::async_trait]
    impl forge_domain::SkillRepository for MockSkillRepository {
        async fn load_skills(&self) -> anyhow::Result<Vec<Skill>> {
            Ok(self.skills.clone())
        }

        async fn load_skills_of_directory(&self, directory: &Path) -> anyhow::Result<Vec<Skill>> {
            let name = directory.display().to_string();
            Ok(vec![Skill::new(name, "Own prompt", "Own skill")])
        }

        async fn prepare_skill(&self, skill: Skill) -> anyhow::Result<Skill> {
            let count = self.prepared.fetch_add(1, Ordering::Relaxed) + 1;
            Ok(skill.resources(vec![PathBuf::from(format!("/prepared/{count}"))]))
        }
    }

    fn agent() -> Agent {
        Agent::new("test", ProviderId::OPENAI, ModelId::new("model"))
    }

    #[tokio::test]
    async fn test_agents_use_only_their_skills() {
        let shared = ["pdf", "xlsx"].map(|name| Skill::new(name, "Prompt", "Skill"));
        let fixture = ForgeSkillFetch::new(Arc::new(MockSkillRepository::new(shared.to_vec())));
        let agents = [
            agent(),
            agent().skills(Vec::<String>::new()),
            agent().skills(vec!["xlsx".to_string(), "unknown".to_string()]),
            agent()
                .skills(Vec::<String>::new())
                .skills_dir(PathBuf::from("own")),
            agent().skills_dir(PathBuf::from("pdf")),
        ];

        // The skills in the list have to be the ones that can be loaded
        let mut actual = vec![];
        for agent in &agents {
            let listed = fixture.list_skills(agent).await.unwrap();
            let listed: Vec<_> = listed.into_iter().map(|s| (s.name, s.command)).collect();
            let mut fetched = vec![];
            for name in ["own", "pdf", "xlsx"] {
                if let Ok(skill) = fixture.fetch_skill(agent, name.to_string()).await {
                    fetched.push((skill.name, skill.command));
                }
            }
            assert_eq!(fetched, listed);
            actual.push(listed);
        }

        let skill = |name: &str, prompt: &str| (name.to_string(), prompt.to_string());
        let expected = vec![
            vec![skill("pdf", "Prompt"), skill("xlsx", "Prompt")],
            vec![],
            vec![skill("xlsx", "Prompt")],
            vec![skill("own", "Own prompt")],
            vec![skill("pdf", "Own prompt"), skill("xlsx", "Prompt")],
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fetch_skill_found() {
        // Fixture
        let skills = vec![
            Skill::new("pdf", "Handle PDF files", "PDF handling skill").path("/skills/pdf.md"),
            Skill::new("xlsx", "Handle Excel files", "Excel handling skill")
                .path("/skills/xlsx.md"),
        ];
        let repo = MockSkillRepository::new(skills);
        let fetch_service = ForgeSkillFetch::new(Arc::new(repo));

        // Act
        let actual = [
            fetch_service
                .fetch_skill(&agent(), "pdf".to_string())
                .await
                .unwrap(),
            fetch_service
                .fetch_skill(&agent(), "pdf".to_string())
                .await
                .unwrap(),
        ];

        // Assert - the skill is prepared again on every fetch
        let expected = ["/prepared/1", "/prepared/2"].map(|resource| {
            Skill::new("pdf", "Handle PDF files", "PDF handling skill")
                .path("/skills/pdf.md")
                .resources(vec![PathBuf::from(resource)])
        });
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_fetch_skill_not_found() {
        // Fixture
        let skills = vec![
            Skill::new("pdf", "Handle PDF files", "PDF handling skill").path("/skills/pdf.md"),
        ];
        let repo = MockSkillRepository::new(skills);
        let fetch_service = ForgeSkillFetch::new(Arc::new(repo));

        // Act
        let actual = fetch_service
            .fetch_skill(&agent(), "unknown".to_string())
            .await;

        // Assert
        assert!(actual.is_err());
        let error = actual.unwrap_err().to_string();
        assert!(error.contains("Skill 'unknown' not found"));
    }

    #[tokio::test]
    async fn test_list_skills() {
        // Fixture
        let expected = vec![
            Skill::new("pdf", "Handle PDF files", "PDF handling skill").path("/skills/pdf.md"),
            Skill::new("xlsx", "Handle Excel files", "Excel handling skill")
                .path("/skills/xlsx.md"),
        ];
        let repo = MockSkillRepository::new(expected.clone());
        let fetch_service = ForgeSkillFetch::new(Arc::new(repo));

        // Act
        let actual = fetch_service.list_skills(&agent()).await.unwrap();

        // Assert
        assert_eq!(actual, expected);
    }
}
