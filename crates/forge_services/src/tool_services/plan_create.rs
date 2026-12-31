use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, bail};
use bytes::Bytes;
use chrono::Local;
use forge_app::{
    EnvironmentInfra, FileDirectoryInfra, FileInfoInfra, FileWriterInfra, PlanCreateOutput,
    PlanCreateService,
};

/// Creates a new plan file with the specified name, version, and content. Use
/// this tool to create structured project plans, task breakdowns, or
/// implementation strategies that can be tracked and referenced throughout
/// development sessions.
pub struct ForgePlanCreate<F>(Arc<F>);

impl<F> ForgePlanCreate<F> {
    pub fn new(infra: Arc<F>) -> Self {
        Self(infra)
    }
}

/// Checks the parts of the file name that come from the caller, so that the
/// plan always lands directly in the plans directory and under a name that the
/// `create-plan` skill accepts
///
/// # Errors
/// Returns an error that says how the name or the version has to look
fn check_file_name_parts(plan_name: &str, version: &str) -> anyhow::Result<()> {
    let is_allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if !plan_name.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !plan_name.chars().all(is_allowed)
    {
        bail!(
            "Invalid plan name '{plan_name}'. Use only ASCII letters, digits, '-' and '_', and start with a letter or digit."
        );
    }

    let is_number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    if !version.strip_prefix('v').is_some_and(is_number) {
        bail!("Invalid plan version '{version}'. Use 'v' and a number, for example 'v1'.");
    }

    Ok(())
}

#[async_trait::async_trait]
impl<F: FileDirectoryInfra + FileInfoInfra + FileWriterInfra + EnvironmentInfra + Send + Sync>
    PlanCreateService for ForgePlanCreate<F>
{
    async fn create_plan(
        &self,
        plan_name: String,
        version: String,
        content: String,
        plans_dir: PathBuf,
    ) -> anyhow::Result<PlanCreateOutput> {
        check_file_name_parts(&plan_name, &version)?;

        // Generate the filename with current date
        let current_date = Local::now().format("%Y-%m-%d");
        let filename = format!("{current_date}-{plan_name}-{version}.md");

        let file_path = plans_dir.join(&filename);

        // Validate the path is reasonable (even though it won't be absolute)
        // Create plans directory if it doesn't exist
        self.0
            .create_dirs(plans_dir.as_path())
            .await
            .with_context(|| {
                format!("Failed to create plans directory: {}", plans_dir.display())
            })?;

        // Check if the file exists
        let file_exists = self.0.is_file(&file_path).await?;

        // If file exists, return an error - we don't allow overwriting plans
        if file_exists {
            return Err(anyhow::anyhow!(
                "Plan file already exists at {}. Use a different plan name or version to avoid conflicts.",
                file_path.display()
            ));
        }

        // Write the plan file
        self.0
            .write(&file_path, Bytes::from(content))
            .await
            .with_context(|| format!("Failed to write plan file: {}", file_path.display()))?;

        Ok(PlanCreateOutput { path: file_path, before: None })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use forge_app::domain::Environment;
    use forge_domain::ConfigOperation;
    use pretty_assertions::assert_eq;

    use super::*;

    /// Fails the test as soon as anything is looked up, created or written
    struct UntouchedInfra;

    #[async_trait::async_trait]
    impl FileDirectoryInfra for UntouchedInfra {
        async fn create_dirs(&self, _path: &Path) -> anyhow::Result<()> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileInfoInfra for UntouchedInfra {
        async fn is_binary(&self, _path: &Path) -> anyhow::Result<bool> {
            unimplemented!()
        }

        async fn is_file(&self, _path: &Path) -> anyhow::Result<bool> {
            unimplemented!()
        }

        async fn exists(&self, _path: &Path) -> anyhow::Result<bool> {
            unimplemented!()
        }

        async fn file_size(&self, _path: &Path) -> anyhow::Result<u64> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileWriterInfra for UntouchedInfra {
        async fn write(&self, _path: &Path, _contents: Bytes) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn append(&self, _path: &Path, _contents: Bytes) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn write_temp(&self, _: &str, _: &str, _: &str) -> anyhow::Result<PathBuf> {
            unimplemented!()
        }
    }

    impl EnvironmentInfra for UntouchedInfra {
        type Config = forge_config::ForgeConfig;

        fn get_env_var(&self, _key: &str) -> Option<String> {
            unimplemented!()
        }

        fn get_env_vars(&self) -> BTreeMap<String, String> {
            unimplemented!()
        }

        fn get_environment(&self) -> Environment {
            unimplemented!()
        }

        fn get_config(&self) -> anyhow::Result<forge_config::ForgeConfig> {
            unimplemented!()
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            unimplemented!()
        }
    }

    #[tokio::test]
    async fn test_create_plan_rejects_invalid_parts_before_touching_files() {
        let fixture = ForgePlanCreate::new(Arc::new(UntouchedInfra));

        let mut actual = vec![];
        for (name, version) in [("../a", "v1"), ("plan", "1.0")] {
            let result = fixture
                .create_plan(
                    name.to_string(),
                    version.to_string(),
                    "text".to_string(),
                    PathBuf::from("plans"),
                )
                .await;
            actual.push(result.err().unwrap().to_string());
        }

        let expected = vec![
            "Invalid plan name '../a'. Use only ASCII letters, digits, '-' and '_', and start with a letter or digit.",
            "Invalid plan version '1.0'. Use 'v' and a number, for example 'v1'.",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_check_file_name_parts_accepts_valid_parts() {
        // The validator of the `create-plan` skill is tested with the same
        // names
        let fixture = [("login-limit", "v1"), ("2nd_try", "v12"), ("A", "v0")];

        let actual = fixture.map(|(name, version)| check_file_name_parts(name, version).is_ok());

        assert_eq!(actual, [true; 3]);
    }

    #[test]
    fn test_check_file_name_parts_rejects_invalid_names() {
        let fixture = [
            "",
            "-a",
            "_a",
            "a b",
            "a/b",
            "..",
            "../a",
            "a.b",
            "a\\b",
            "zażółć",
        ];

        let actual = fixture.map(|name| check_file_name_parts(name, "v1").is_err());

        assert_eq!(actual, [true; 10]);
    }

    #[test]
    fn test_check_file_name_parts_rejects_invalid_versions() {
        let fixture = ["", "v", "1", "1.0", "v1.0", "V1", "v1/a", "v 1", "vv1"];

        let actual = fixture.map(|version| check_file_name_parts("plan", version).is_err());

        assert_eq!(actual, [true; 9]);
    }
}
