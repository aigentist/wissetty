use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use anyhow::Context;
use bytes::Bytes;
use forge_app::domain::{
    ExecuteRule, Fetch, McpRule, Permission, PermissionOperation, PermissionQuestion, Policy,
    PolicyConfig, PolicyEngine, PolicyPermission, ReadRule, Rule, WriteRule,
};
use forge_app::utils::escape_control;
use forge_app::{
    DirectoryReaderInfra, EnvironmentInfra, FileInfoInfra, FileReaderInfra, FileWriterInfra,
    PolicyDecision, PolicyService, UserInfra,
};
use glob::Pattern;
use tokio::sync::Mutex;

use crate::own_files::{OwnFile, changed_own_file};
use crate::utils::follow_links;

/// Held while the file with the rules is read or written, because several
/// sessions of this process can use it at the same time.
static POLICIES_FILE: Mutex<()> = Mutex::const_new(());

/// Longest part of a command shown in a question. The full command is printed
/// above it.
const MAX_COMMAND_LENGTH: usize = 60;

/// Fits a command into the single line of a question: control characters are
/// escaped and a long command is cut with an ellipsis.
fn shorten_command(command: &str) -> String {
    let mut line = escape_control(command.trim());
    if line.chars().count() > MAX_COMMAND_LENGTH {
        line = line.chars().take(MAX_COMMAND_LENGTH).collect();
        line.push('…');
    }
    line
}

/// Returns `operation` with the symbolic links in its path followed, or for a
/// command in the directory it runs in. Returns None if there is no link, or if
/// the operation has no path.
fn follow_operation_links(
    operation: &PermissionOperation,
    base: &Path,
) -> Option<PermissionOperation> {
    let mut followed = operation.clone();
    match &mut followed {
        PermissionOperation::Read { path, cwd, .. }
        | PermissionOperation::Write { path, cwd, .. } => {
            *path = follow_links(path, cwd);
        }
        PermissionOperation::Execute { cwd, .. } => *cwd = follow_links(cwd, base),
        PermissionOperation::Fetch { .. } | PermissionOperation::Mcp { .. } => {}
    }
    (followed != *operation).then_some(followed)
}

/// Returns the operation of an agent in a worktree as it looks from the
/// directory of the session, if its file is there. Rules with a relative path
/// or with a directory then protect that file as before.
fn session_form(operation: &PermissionOperation, base: &Path) -> Option<PermissionOperation> {
    let mut form = operation.clone();
    match &mut form {
        PermissionOperation::Read { path, cwd, .. }
        | PermissionOperation::Write { path, cwd, .. }
            if cwd != base && path.starts_with(base) =>
        {
            *cwd = base.to_path_buf();
            Some(form)
        }
        _ => None,
    }
}

/// Returns the strictest decision of an operation as it was requested, of the
/// same operation with its links followed, and of other forms of the operation:
/// those that a hook put in its place, and those seen from the directory of the
/// session. Such a form counts only if a rule matches it.
fn decide(
    policies: &PolicyConfig,
    operation: &PermissionOperation,
    followed: Option<&PermissionOperation>,
    forms: &[PermissionOperation],
) -> Permission {
    let engine = PolicyEngine::new(policies);
    let requested = engine.can_perform(operation);
    let others = followed
        .map(|followed| engine.can_perform(followed))
        .into_iter()
        .chain(forms.iter().filter_map(|form| engine.find_permission(form)));
    others.fold(requested, |strictest, other| {
        if other.restrictiveness() > strictest.restrictiveness() {
            other
        } else {
            strictest
        }
    })
}

/// Describes the command of a question. If a hook changed it, the question
/// names the command that runs and the original one.
fn describe_command(command: &str, changed: Option<&PermissionOperation>) -> String {
    let original = shorten_command(command);
    match changed {
        Some(PermissionOperation::Execute { command, .. }) => {
            format!(
                "`{}` (changed by a hook from `{original}`)",
                shorten_command(command)
            )
        }
        _ => format!("`{original}`"),
    }
}

/// Describes where an operation really takes place, if the question would not
/// show it otherwise: the target of a link, or the directory of a command that
/// does not run in the current directory.
fn describe_location(
    operation: &PermissionOperation,
    followed: Option<&PermissionOperation>,
    base: &Path,
) -> String {
    let show = |path: &Path| escape_control(&path.display().to_string());
    match followed.unwrap_or(operation) {
        PermissionOperation::Read { path, .. } | PermissionOperation::Write { path, .. }
            if followed.is_some() =>
        {
            format!(" (link to `{}`)", show(path))
        }
        PermissionOperation::Execute { cwd, .. } if cwd != base => {
            format!(" in `{}`", show(cwd))
        }
        _ => String::new(),
    }
}

#[derive(Clone)]
pub struct ForgePolicyService<I> {
    infra: Arc<I>,
}
/// Default policies loaded once at startup from the embedded YAML file
static DEFAULT_POLICIES: LazyLock<PolicyConfig> = LazyLock::new(|| {
    let yaml_content = include_str!("./permissions.default.yaml");
    serde_norway::from_str(yaml_content).expect(
        "Failed to parse default policies YAML. This should never happen as the YAML is embedded.",
    )
});

impl<I> ForgePolicyService<I> {
    pub fn new(infra: Arc<I>) -> Self {
        Self { infra }
    }
}

impl<I> ForgePolicyService<I>
where
    I: FileReaderInfra
        + FileWriterInfra
        + FileInfoInfra
        + EnvironmentInfra
        + DirectoryReaderInfra
        + 'static,
{
    fn permissions_path(&self) -> PathBuf {
        self.infra.get_environment().permissions_path()
    }

    /// Create a policies collection with sensible defaults
    /// Returns a clone of the preloaded default policies
    fn load_default_policies() -> PolicyConfig {
        DEFAULT_POLICIES.clone()
    }

    /// Load the policies file. Only for work that holds the file.
    async fn read_policies(&self) -> anyhow::Result<Option<PolicyConfig>> {
        let policies_path = self.permissions_path();
        if !self.infra.exists(&policies_path).await? {
            return Ok(None);
        }

        let content = self.infra.read_utf8(&policies_path).await?;
        let policies = serde_norway::from_str(&content)
            .with_context(|| format!("Failed to parse policy {}", policies_path.display()))?;

        Ok(Some(policies))
    }

    /// Runs work on the policies file while nobody else in this process uses
    /// it. The work has a task of its own: if the caller is cancelled, it still
    /// ends before the file is free again.
    async fn with_policies_file<T, W>(&self, work: impl FnOnce(Self) -> W) -> anyhow::Result<T>
    where
        T: Send + 'static,
        W: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let work = work(Self { infra: self.infra.clone() });
        tokio::spawn(async move {
            let _guard = POLICIES_FILE.lock().await;
            work.await
        })
        .await
        .context("Failed to use the policies file")?
    }

    /// Add a policy to the policies file. Only for work that holds the file.
    async fn modify_policy(&self, policy: Policy) -> anyhow::Result<()> {
        let policies = self.read_policies().await?.unwrap_or_default();
        self.write_policies(&policies.add_policy(policy)).await
    }

    /// Write the policies file. Only for work that holds the file.
    async fn write_policies(&self, policies: &PolicyConfig) -> anyhow::Result<()> {
        let content = serde_norway::to_string(policies)
            .with_context(|| "Failed to serialize policies to YAML")?;
        self.infra
            .write(&self.permissions_path(), Bytes::from(content))
            .await
    }

    /// Get the policies, or create the file with the default ones. Returns the
    /// path of the file if it was created.
    async fn get_or_create_policies(&self) -> anyhow::Result<(PolicyConfig, Option<PathBuf>)> {
        self.with_policies_file(|service| async move {
            if let Some(policies) = service.read_policies().await? {
                return Ok((policies, None));
            }
            let policies = Self::load_default_policies();
            service.write_policies(&policies).await?;
            Ok((policies, Some(service.permissions_path())))
        })
        .await
    }
}

#[async_trait::async_trait]
impl<I> PolicyService for ForgePolicyService<I>
where
    I: FileReaderInfra
        + FileWriterInfra
        + FileInfoInfra
        + EnvironmentInfra
        + DirectoryReaderInfra
        + UserInfra
        + 'static,
{
    /// Check if an operation is allowed based on policies and handle user
    /// confirmation
    async fn check_operation_permission(
        &self,
        operation: &PermissionOperation,
        changed: Option<&PermissionOperation>,
    ) -> anyhow::Result<PolicyDecision> {
        let environment = self.infra.get_environment();
        let own_file = [Some(operation), changed]
            .into_iter()
            .flatten()
            .filter_map(|form| changed_own_file(form, &environment.base_path))
            .max();
        if own_file == Some(OwnFile::Settings) {
            return Ok(refuse_settings());
        }

        let (policies, path) = self.get_or_create_policies().await?;

        let base = environment.cwd;
        let followed = follow_operation_links(operation, &base);

        let mut forms: Vec<_> = changed
            .into_iter()
            .flat_map(|form| [Some(form.clone()), follow_operation_links(form, &base)])
            .flatten()
            .collect();
        let from_session: Vec<_> = [operation]
            .into_iter()
            .chain(&followed)
            .chain(&forms)
            .filter_map(|form| session_form(form, &base))
            .collect();
        forms.extend(from_session);

        let decision = PolicyDecision { path, ..Default::default() };
        match decide(&policies, operation, followed.as_ref(), &forms) {
            Permission::Deny => return Ok(decision),
            Permission::Allow if own_file.is_none() => return Ok(decision.allowed(true)),
            Permission::Allow | Permission::Confirm => {}
        }

        // Only a rule that answers the same question the next time is offered
        let policy = create_policy_for_operation(operation).filter(|policy| {
            let policies = policies.clone().add_policy(policy.clone());
            own_file.is_none()
                && decide(&policies, operation, followed.as_ref(), &forms) == Permission::Allow
        });
        let location = describe_location(operation, followed.as_ref(), &base);
        let question = PermissionQuestion::new(
            describe_operation(operation, changed, &location),
            changed.unwrap_or(operation).clone(),
        )
        .can_remember(policy.is_some());
        match (self.infra.confirm_permission(question).await?, policy) {
            (Some(PolicyPermission::AcceptAndRemember), Some(policy)) => {
                self.with_policies_file(
                    |service| async move { service.modify_policy(policy).await },
                )
                .await?;
                Ok(decision.allowed(true).path(self.permissions_path()))
            }
            (Some(PolicyPermission::Accept | PolicyPermission::AcceptAndRemember), _) => {
                Ok(decision.allowed(true))
            }
            (Some(PolicyPermission::Reject) | None, _) => Ok(decision),
        }
    }

    async fn check_uncovered_change(
        &self,
        operation: &PermissionOperation,
    ) -> anyhow::Result<PolicyDecision> {
        let environment = self.infra.get_environment();
        match changed_own_file(operation, &environment.base_path) {
            None => Ok(PolicyDecision::default().allowed(true)),
            Some(OwnFile::Settings) => Ok(refuse_settings()),
            Some(OwnFile::Other) => {
                let followed = follow_operation_links(operation, &environment.cwd);
                let location = describe_location(operation, followed.as_ref(), &environment.cwd);
                let question = PermissionQuestion::new(
                    describe_operation(operation, None, &location),
                    operation.clone(),
                )
                .can_remember(false);
                let allowed = matches!(
                    self.infra.confirm_permission(question).await?,
                    Some(PolicyPermission::Accept | PolicyPermission::AcceptAndRemember)
                );
                Ok(PolicyDecision::default().allowed(allowed))
            }
        }
    }

    async fn list_policies(&self) -> anyhow::Result<Option<PolicyConfig>> {
        self.with_policies_file(|service| async move { service.read_policies().await })
            .await
    }

    async fn create_policies_file(&self) -> anyhow::Result<()> {
        self.with_policies_file(|service| async move {
            if service.infra.exists(&service.permissions_path()).await? {
                return Ok(());
            }
            service.write_policies(&Self::load_default_policies()).await
        })
        .await
    }

    async fn remove_policy(&self, policy: &Policy) -> anyhow::Result<bool> {
        let policy = policy.clone();
        self.with_policies_file(|service| async move {
            let mut policies = service.read_policies().await?.unwrap_or_default();
            let removed = policies.policies.remove(&policy);
            if removed {
                service.write_policies(&policies).await?;
            }
            Ok(removed)
        })
        .await
    }
}

/// Refuses to change a file that decides what the agent may do. No rule allows
/// it, because such a rule would allow the agent to write its own rules.
fn refuse_settings() -> PolicyDecision {
    PolicyDecision::default().reason(
        "In restricted mode only the user can change the settings and credentials of Wissetty",
    )
}

/// Returns the text of the question about an operation.
fn describe_operation(
    operation: &PermissionOperation,
    changed: Option<&PermissionOperation>,
    location: &str,
) -> String {
    let action = match operation {
        PermissionOperation::Read { message, .. }
        | PermissionOperation::Write { message, .. }
        | PermissionOperation::Fetch { message, .. } => message.clone(),
        PermissionOperation::Execute { command, .. } => {
            format!("Run command: {}", describe_command(command, changed))
        }
        PermissionOperation::Mcp { tool, .. } => format!("Call MCP tool: {tool}"),
    };
    format!("{action}{location}. How would you like to proceed?")
}

/// Returns the pattern that remembers an accepted file: all files with the same
/// extension in the current directory, or only this file if it is elsewhere. A
/// file without an extension is not remembered.
fn file_pattern(path: &Path, cwd: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?;
    if !path.starts_with(cwd) {
        return Some(Pattern::escape(path.to_str()?));
    }
    let pattern = Path::new(&Pattern::escape(cwd.to_str()?))
        .join("**")
        .join(format!("*.{}", Pattern::escape(extension)));
    Some(pattern.to_string_lossy().into_owned())
}

/// Creates the policy that remembers an accepted operation. A file is
/// remembered as [`file_pattern`] says, a command only for the directory it
/// runs in, and everything else for every directory.
fn create_policy_for_operation(operation: &PermissionOperation) -> Option<Policy> {
    match operation {
        PermissionOperation::Read { path, cwd, message: _ } => {
            file_pattern(path, cwd).map(|read| Policy::Simple {
                permission: Permission::Allow,
                rule: Rule::Read(ReadRule { read, dir: None }),
            })
        }
        PermissionOperation::Write { path, cwd, message: _ } => {
            file_pattern(path, cwd).map(|write| Policy::Simple {
                permission: Permission::Allow,
                rule: Rule::Write(WriteRule { write, dir: None }),
            })
        }

        PermissionOperation::Fetch { url, cwd: _, message: _ } => Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Fetch(Fetch { url: site_pattern(url), dir: None }),
        }),
        // Only this one tool is remembered, not the whole server
        PermissionOperation::Mcp { tool, cwd: _ } => Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Mcp(McpRule { mcp: Pattern::escape(tool), dir: None }),
        }),
        // Only the exact command is remembered. A pattern such as `git status*`
        // would also allow `git status; rm -rf .`.
        PermissionOperation::Execute { command, cwd } => {
            (!command.trim().is_empty()).then(|| Policy::Simple {
                permission: Permission::Allow,
                rule: Rule::Execute(ExecuteRule {
                    command: Pattern::escape(command),
                    dir: Some(Pattern::escape(&cwd.to_string_lossy())),
                }),
            })
        }
    }
}

/// Returns a pattern for all pages of the site that `url` belongs to: the same
/// scheme, host and port. The `/` after the host keeps other hosts out that
/// only start with the same name. For an address without a host the pattern
/// matches just that address.
fn site_pattern(url: &str) -> String {
    match url::Url::parse(url).map(|url| url.origin()) {
        Ok(origin) if origin.is_tuple() => {
            format!("{}/*", Pattern::escape(&origin.ascii_serialization()))
        }
        _ => Pattern::escape(url),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use forge_app::domain::{ConfigOperation, Environment, FileInfo};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::utils::TempDir;

    /// Infrastructure with a real policies file, whose writes are slow, and
    /// with prepared answers.
    struct MockInfra {
        base_path: PathBuf,
        answer: Option<PolicyPermission>,
        questions: std::sync::Mutex<Vec<PermissionQuestion>>,
        writing: tokio::sync::Notify,
    }

    impl MockInfra {
        fn new(dir: &TempDir, answer: Option<PolicyPermission>) -> Self {
            Self {
                base_path: dir.path(),
                answer,
                questions: Default::default(),
                writing: Default::default(),
            }
        }
    }

    impl EnvironmentInfra for MockInfra {
        type Config = forge_config::ForgeConfig;

        fn get_environment(&self) -> Environment {
            Environment {
                os: "test".to_string(),
                cwd: PathBuf::from("/test/cwd"),
                home: None,
                shell: "bash".to_string(),
                base_path: self.base_path.clone(),
            }
        }

        fn get_config(&self) -> anyhow::Result<Self::Config> {
            unimplemented!()
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            unimplemented!()
        }

        fn get_env_var(&self, _key: &str) -> Option<String> {
            unimplemented!()
        }

        fn get_env_vars(&self) -> std::collections::BTreeMap<String, String> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileReaderInfra for MockInfra {
        async fn read_utf8(&self, path: &Path) -> anyhow::Result<String> {
            Ok(std::fs::read_to_string(path)?)
        }

        fn read_batch_utf8(
            &self,
            _batch_size: usize,
            _paths: Vec<PathBuf>,
        ) -> impl futures::Stream<Item = (PathBuf, anyhow::Result<String>)> + Send {
            futures::stream::empty()
        }

        async fn read(&self, _path: &Path) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }

        async fn range_read_utf8(
            &self,
            _path: &Path,
            _start_line: u64,
            _end_line: u64,
        ) -> anyhow::Result<(String, FileInfo)> {
            unimplemented!()
        }

        async fn read_lines_utf8(
            &self,
            _path: &Path,
            _start_line: u64,
            _end_line: u64,
            _max_line_bytes: usize,
        ) -> anyhow::Result<forge_domain::ReadLinesOutput> {
            unimplemented!()
        }

        async fn read_prefix(&self, _path: &Path, _len: u64) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileWriterInfra for MockInfra {
        async fn write(&self, path: &Path, contents: Bytes) -> anyhow::Result<()> {
            std::fs::write(path, "")?;
            self.writing.notify_one();
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok(std::fs::write(path, contents)?)
        }

        async fn append(&self, _path: &Path, _contents: Bytes) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn write_temp(
            &self,
            _prefix: &str,
            _ext: &str,
            _content: &str,
        ) -> anyhow::Result<PathBuf> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileInfoInfra for MockInfra {
        async fn is_binary(&self, _path: &Path) -> anyhow::Result<bool> {
            unimplemented!()
        }

        async fn is_file(&self, _path: &Path) -> anyhow::Result<bool> {
            unimplemented!()
        }

        async fn exists(&self, path: &Path) -> anyhow::Result<bool> {
            Ok(path.exists())
        }

        async fn file_size(&self, _path: &Path) -> anyhow::Result<u64> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl DirectoryReaderInfra for MockInfra {
        async fn list_directory_entries(
            &self,
            _directory: &Path,
        ) -> anyhow::Result<Vec<(PathBuf, bool)>> {
            unimplemented!()
        }

        async fn list_subdirectories(
            &self,
            _directory: &std::path::Path,
        ) -> anyhow::Result<Vec<PathBuf>> {
            unimplemented!()
        }

        async fn read_directory_files(
            &self,
            _directory: &Path,
            _pattern: Option<&str>,
        ) -> anyhow::Result<Vec<(PathBuf, String)>> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl UserInfra for MockInfra {
        fn can_prompt(&self) -> bool {
            unimplemented!()
        }

        async fn prompt_question(&self, _question: &str) -> anyhow::Result<Option<String>> {
            unimplemented!()
        }

        async fn select_one<T: Clone + std::fmt::Display + Send + 'static>(
            &self,
            _message: &str,
            _options: Vec<T>,
        ) -> anyhow::Result<Option<T>> {
            unimplemented!()
        }

        async fn select_one_with_details<T: Clone + std::fmt::Display + Send + 'static>(
            &self,
            _message: &str,
            _details: &str,
            _options: Vec<T>,
        ) -> anyhow::Result<Option<T>> {
            unimplemented!()
        }

        async fn select_many<T: std::fmt::Display + Clone + Send + 'static>(
            &self,
            _message: &str,
            _options: Vec<T>,
        ) -> anyhow::Result<Option<Vec<T>>> {
            unimplemented!()
        }

        async fn confirm_permission(
            &self,
            question: PermissionQuestion,
        ) -> anyhow::Result<Option<PolicyPermission>> {
            self.questions.lock().unwrap().push(question);
            Ok(self.answer.clone())
        }
    }

    fn service_fixture(
        dir: &TempDir,
        answer: Option<PolicyPermission>,
    ) -> ForgePolicyService<MockInfra> {
        ForgePolicyService::new(Arc::new(MockInfra::new(dir, answer)))
    }

    /// Returns the default policies with a rule for each accepted command.
    fn remembered(commands: &[&str]) -> PolicyConfig {
        commands
            .iter()
            .filter_map(|command| create_policy_for_operation(&execute_fixture(command)))
            .fold(DEFAULT_POLICIES.clone(), PolicyConfig::add_policy)
    }

    /// Returns the rule that remembering a command adds.
    fn policy_fixture(command: &str) -> Policy {
        create_policy_for_operation(&execute_fixture(command)).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn test_listing_does_not_create_the_file() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, None);

        let rules = fixture.list_policies().await.unwrap();

        let actual = (rules, fixture.permissions_path().exists());
        let expected = (None, false);
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_creating_the_file_writes_the_default_rules_only_once() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, None);

        fixture.create_policies_file().await.unwrap();
        let created = fixture.list_policies().await.unwrap();
        std::fs::write(fixture.permissions_path(), "policies: [broken").unwrap();
        fixture.create_policies_file().await.unwrap();

        let content = std::fs::read_to_string(fixture.permissions_path()).unwrap();
        let actual = (created, content, fixture.list_policies().await.is_err());
        let expected = (
            Some(DEFAULT_POLICIES.clone()),
            "policies: [broken".to_string(),
            true,
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_removing_a_rule_keeps_the_others() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, None);
        fixture
            .write_policies(&remembered(&["git push", "make"]))
            .await
            .unwrap();

        let removed = fixture
            .remove_policy(&policy_fixture("git push"))
            .await
            .unwrap();

        let actual = (removed, fixture.list_policies().await.unwrap());
        let expected = (true, Some(remembered(&["make"])));
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_removing_the_last_rule_leaves_an_empty_file() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, None);
        let policy = policy_fixture("make");
        fixture
            .write_policies(&PolicyConfig::new().add_policy(policy.clone()))
            .await
            .unwrap();

        let removed = fixture.remove_policy(&policy).await.unwrap();

        let actual = (removed, fixture.list_policies().await.unwrap());
        let expected = (true, Some(PolicyConfig::new()));
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_removing_an_unknown_rule_writes_nothing() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, None);
        let content = "# My rules\npolicies: []\n";
        std::fs::write(fixture.permissions_path(), content).unwrap();

        let removed = fixture
            .remove_policy(&policy_fixture("make"))
            .await
            .unwrap();

        let actual = (
            removed,
            std::fs::read_to_string(fixture.permissions_path()).unwrap(),
        );
        let expected = (false, content.to_string());
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_changed_rules_count_at_the_next_check() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, Some(PolicyPermission::Reject));
        let command = execute_fixture("make");
        let policy = policy_fixture("make");

        let mut actual = Vec::new();
        for policies in [remembered(&[]), remembered(&["make"])] {
            fixture.write_policies(&policies).await.unwrap();
            let decision = fixture.check_operation_permission(&command, None).await;
            actual.push(decision.unwrap().allowed);
        }
        fixture.remove_policy(&policy).await.unwrap();
        let decision = fixture.check_operation_permission(&command, None).await;
        actual.push(decision.unwrap().allowed);

        let expected = vec![false, true, false];
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_parallel_sessions_keep_the_rules_of_each_other() {
        let dir = TempDir::new().unwrap();
        let fixture =
            [(); 2].map(|_| service_fixture(&dir, Some(PolicyPermission::AcceptAndRemember)));
        let commands = ["git push", "make"].map(execute_fixture);

        let (first, second) = tokio::join!(
            fixture[0].check_operation_permission(&commands[0], None),
            fixture[1].check_operation_permission(&commands[1], None),
        );

        let policies = fixture[0].get_or_create_policies().await.unwrap().0;
        let actual = (first.unwrap().allowed, second.unwrap().allowed, policies);
        let expected = (true, true, remembered(&["git push", "make"]));
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_cancelled_session_does_not_leave_a_half_written_file() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, Some(PolicyPermission::AcceptAndRemember));
        fixture.get_or_create_policies().await.unwrap();
        fixture.infra.writing.notified().await;
        let command = execute_fixture("make");

        // The start of the write cancels the check
        tokio::select! {
            _ = fixture.check_operation_permission(&command, None) => unreachable!(),
            _ = fixture.infra.writing.notified() => {}
        }

        let actual = fixture.get_or_create_policies().await.unwrap();
        let expected = (remembered(&["make"]), None);
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_answers_decide_and_only_one_is_remembered() {
        let mut actual = Vec::new();
        for answer in [
            Some(PolicyPermission::Accept),
            Some(PolicyPermission::AcceptAndRemember),
            Some(PolicyPermission::Reject),
            None,
        ] {
            let dir = TempDir::new().unwrap();
            let fixture = service_fixture(&dir, answer);
            let decision = fixture
                .check_operation_permission(&execute_fixture("make"), None)
                .await
                .unwrap();
            let policies = fixture.get_or_create_policies().await.unwrap().0;
            actual.push((decision.allowed, policies));
        }

        let expected = vec![
            (true, remembered(&[])),
            (true, remembered(&["make"])),
            (false, remembered(&[])),
            (false, remembered(&[])),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_question_has_the_complete_command_that_runs() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, None);
        let long = execute_fixture(&"b".repeat(80));
        let changed = execute_fixture(&format!("rtk {}", "b".repeat(80)));

        for change in [None, Some(&changed)] {
            fixture
                .check_operation_permission(&long, change)
                .await
                .unwrap();
        }

        let actual = fixture.infra.questions.lock().unwrap().clone();
        let cut = "b".repeat(60);
        let expected = vec![
            PermissionQuestion::new(
                format!("Run command: `{cut}…`. How would you like to proceed?"),
                long,
            ),
            PermissionQuestion::new(
                format!(
                    "Run command: `rtk {}…` (changed by a hook from `{cut}…`). How would you like to proceed?",
                    "b".repeat(56)
                ),
                changed,
            ),
        ];
        assert_eq!(actual, expected);
    }

    fn mcp_fixture(tool: &str) -> PermissionOperation {
        PermissionOperation::Mcp { tool: tool.to_string(), cwd: PathBuf::from("/test/cwd") }
    }

    #[test]
    fn test_default_policies_allow_only_reading() {
        let cwd = PathBuf::from("/test/cwd");
        let fixture = [
            read_fixture(cwd.join("src/main.rs"), &cwd),
            PermissionOperation::Write {
                path: cwd.join("src/main.rs"),
                cwd: cwd.clone(),
                message: "Modify file: src/main.rs".to_string(),
            },
            execute_fixture("ls"),
            fetch_fixture("https://example.com/"),
            mcp_fixture("mcp_github_tool_search"),
        ];

        let engine = PolicyEngine::new(&DEFAULT_POLICIES);
        let actual = fixture.map(|operation| engine.can_perform(&operation));

        let expected = [
            Permission::Allow,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_policies_without_mcp_rule_ask_about_mcp_tools() {
        let fixture: PolicyConfig = serde_norway::from_str(
            "policies:\n  - permission: allow\n    rule:\n      command: \"*\"\n",
        )
        .unwrap();
        let actual =
            PolicyEngine::new(&fixture).can_perform(&mcp_fixture("mcp_github_tool_search"));
        let expected = Permission::Confirm;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_remembered_mcp_tool_allows_only_that_tool() {
        let fixture = create_policy_for_operation(&mcp_fixture("mcp_github_tool_search"));
        let policies = PolicyConfig::new().add_policy(fixture.unwrap());
        let engine = PolicyEngine::new(&policies);

        let actual = [
            "mcp_github_tool_search",
            "mcp_github_tool_search_code",
            "mcp_notes_tool_search",
        ]
        .map(|tool| engine.can_perform(&mcp_fixture(tool)));

        let expected = [Permission::Allow, Permission::Confirm, Permission::Confirm];
        assert_eq!(actual, expected);
    }

    /// Rules that allow reading in `src/` and deny `.env` files.
    fn file_policies_fixture() -> PolicyConfig {
        let rule = |permission, read: &str| Policy::Simple {
            permission,
            rule: Rule::Read(ReadRule { read: read.to_string(), dir: None }),
        };
        PolicyConfig::new()
            .add_policy(rule(Permission::Allow, "src/**"))
            .add_policy(rule(Permission::Deny, "**/.env*"))
    }

    fn read_fixture(path: PathBuf, cwd: &Path) -> PermissionOperation {
        PermissionOperation::Read { path, cwd: cwd.to_path_buf(), message: "Read".to_string() }
    }

    #[test]
    #[cfg(unix)]
    fn test_links_get_the_stricter_decision() {
        use std::os::unix::fs::symlink;

        let fixture = crate::utils::TempDir::new().unwrap();
        let base = fixture.path().join("project");
        std::fs::create_dir_all(base.join("src")).unwrap();
        std::fs::write(base.join(".env"), "").unwrap();
        std::fs::write(base.join("src/a.rs"), "").unwrap();
        std::fs::write(fixture.path().join("other"), "").unwrap();
        symlink("a.rs", base.join("src/inside")).unwrap();
        symlink("../../other", base.join("src/outside")).unwrap();
        symlink("../.env", base.join("src/notes")).unwrap();

        let actual = ["src/a.rs", "src/inside", "src/outside", "src/notes"].map(|path| {
            let operation = read_fixture(base.join(path), &base);
            let followed = follow_operation_links(&operation, &base);
            decide(&file_policies_fixture(), &operation, followed.as_ref(), &[])
        });

        let expected = [
            Permission::Allow,
            Permission::Allow,
            Permission::Confirm,
            Permission::Deny,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_rules_of_the_session_protect_its_files_from_a_worktree() {
        let base = Path::new("/app");
        let worktree = Path::new("/app-feat");
        let rule = |permission, read: &str| Policy::Simple {
            permission,
            rule: Rule::Read(ReadRule { read: read.to_string(), dir: None }),
        };
        let policies = PolicyConfig::new()
            .add_policy(rule(Permission::Allow, "/**"))
            .add_policy(rule(Permission::Deny, "secret/*"));
        let fixture = [
            "/app/secret/a",
            "/app/src/a.rs",
            "/app-feat/secret/a",
            "/other/a",
        ];

        let actual = fixture.map(|path| {
            let operation = read_fixture(PathBuf::from(path), worktree);
            let forms: Vec<_> = session_form(&operation, base).into_iter().collect();
            decide(&policies, &operation, None, &forms)
        });

        let expected = [
            Permission::Deny,
            Permission::Allow,
            Permission::Deny,
            Permission::Allow,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_rules_for_the_original_and_the_changed_command_apply() {
        let rule = |permission, command: &str| Policy::Simple {
            permission,
            rule: Rule::Execute(ExecuteRule { command: command.to_string(), dir: None }),
        };
        let allow = rule(Permission::Allow, "git push");
        let fixture = [
            vec![],
            vec![allow.clone()],
            vec![rule(Permission::Allow, "rtk git push")],
            vec![rule(Permission::Deny, "git push")],
            vec![allow.clone(), rule(Permission::Confirm, "rtk *")],
            vec![allow, rule(Permission::Deny, "rtk *")],
        ];

        let actual = fixture.map(|rules| {
            let policies = rules
                .into_iter()
                .fold(PolicyConfig::new(), PolicyConfig::add_policy);
            let changed = [execute_fixture("rtk git push")];
            decide(&policies, &execute_fixture("git push"), None, &changed)
        });

        let expected = [
            Permission::Confirm,
            Permission::Allow,
            Permission::Confirm,
            Permission::Deny,
            Permission::Confirm,
            Permission::Deny,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_describe_command_names_both_commands() {
        let fixture = execute_fixture("rtk git push");

        let actual = [None, Some(&fixture)].map(|changed| describe_command("git push", changed));

        let expected = [
            "`git push`",
            "`rtk git push` (changed by a hook from `git push`)",
        ]
        .map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_describe_location() {
        let base = Path::new("/w");
        let file = read_fixture(PathBuf::from("/w/a"), base);
        let target = read_fixture(PathBuf::from("/etc/b"), base);
        let command =
            |cwd: &str| PermissionOperation::Execute { command: "ls".into(), cwd: cwd.into() };

        let actual = [
            describe_location(&file, None, base),
            describe_location(&file, Some(&target), base),
            describe_location(&command("/w"), None, base),
            describe_location(&command("/srv\n"), None, base),
        ];

        let expected = ["", " (link to `/etc/b`)", "", " in `/srv\\n`"].map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_shorten_command_keeps_a_short_command() {
        let actual = shorten_command("git status");
        let expected = "git status";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_shorten_command_fits_one_line() {
        let fixture = format!("echo a\n\u{1b}[2K{}", "b".repeat(80));

        let actual = shorten_command(&fixture);

        let expected = format!("echo a\\n\\u{{1b}}[2K{}…", "b".repeat(43));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_read_operation() {
        let path = PathBuf::from("/path/to/file.rs");
        let operation = PermissionOperation::Read {
            path,
            cwd: std::path::PathBuf::from("/test/cwd"),
            message: "Read file: /path/to/file.rs".to_string(),
        };

        let actual = create_policy_for_operation(&operation);

        let expected = Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Read(ReadRule { read: "/path/to/file.rs".to_string(), dir: None }),
        });

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_write_operation() {
        let path = PathBuf::from("/path/to/file.json");
        let operation = PermissionOperation::Write {
            path,
            cwd: std::path::PathBuf::from("/test/cwd"),
            message: "Create/overwrite file: /path/to/file.json".to_string(),
        };

        let actual = create_policy_for_operation(&operation);

        let expected = Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Write(WriteRule { write: "/path/to/file.json".to_string(), dir: None }),
        });

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_write_patch_operation() {
        let path = PathBuf::from("/path/to/file.toml");
        let operation = PermissionOperation::Write {
            path,
            cwd: std::path::PathBuf::from("/test/cwd"),
            message: "Modify file: /path/to/file.toml".to_string(),
        };

        let actual = create_policy_for_operation(&operation);

        let expected = Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Write(WriteRule { write: "/path/to/file.toml".to_string(), dir: None }),
        });

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_net_fetch_operation() {
        let url = "https://example.com/api/data".to_string();
        let operation = PermissionOperation::Fetch {
            url,
            cwd: std::path::PathBuf::from("/test/cwd"),
            message: "Fetch content from URL: https://example.com/api/data".to_string(),
        };

        let actual = create_policy_for_operation(&operation);

        let expected = Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Fetch(Fetch { url: "https://example.com/*".to_string(), dir: None }),
        });

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_execute_operation_with_subcommand() {
        let command = "git push origin main".to_string();
        let operation =
            PermissionOperation::Execute { command, cwd: std::path::PathBuf::from("/test/cwd") };

        let actual = create_policy_for_operation(&operation);

        let expected = Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Execute(ExecuteRule {
                command: "git push origin main".to_string(),
                dir: Some("/test/cwd".to_string()),
            }),
        });

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_execute_operation_single_command() {
        let command = "ls".to_string();
        let operation =
            PermissionOperation::Execute { command, cwd: std::path::PathBuf::from("/test/cwd") };

        let actual = create_policy_for_operation(&operation);

        let expected = Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Execute(ExecuteRule {
                command: "ls".to_string(),
                dir: Some("/test/cwd".to_string()),
            }),
        });

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_file_without_extension() {
        let path = PathBuf::from("/path/to/file");
        let operation = PermissionOperation::Read {
            path,
            cwd: std::path::PathBuf::from("/test/cwd"),
            message: "Read file: /path/to/file".to_string(),
        };

        let actual = create_policy_for_operation(&operation);

        let expected = None;

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_invalid_url() {
        let url = "not-a-valid-url".to_string();
        let operation = PermissionOperation::Fetch {
            url,
            cwd: std::path::PathBuf::from("/test/cwd"),
            message: "Fetch content from URL: not-a-valid-url".to_string(),
        };

        let actual = create_policy_for_operation(&operation);

        let expected = Some(Policy::Simple {
            permission: Permission::Allow,
            rule: Rule::Fetch(Fetch { url: "not-a-valid-url".to_string(), dir: None }),
        });

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_create_policy_for_empty_execute_command() {
        let command = "".to_string();
        let operation =
            PermissionOperation::Execute { command, cwd: std::path::PathBuf::from("/test/cwd") };

        let actual = create_policy_for_operation(&operation);

        let expected = None;

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_remembered_command_applies_only_in_its_directory() {
        let fixture = |cwd: &str| PermissionOperation::Execute {
            command: "rm -rf build".to_string(),
            cwd: PathBuf::from(cwd),
        };

        let actual = decisions_after_remembering(
            fixture("/w/app[1]"),
            ["/w/app[1]", "/w/app[1]/sub", "/w/app1", "/w"]
                .map(fixture)
                .to_vec(),
        );

        let expected = vec![
            Permission::Allow,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
        ];
        assert_eq!(actual, expected);
    }

    fn write_fixture(path: impl Into<PathBuf>, cwd: &Path) -> PermissionOperation {
        PermissionOperation::Write {
            path: path.into(),
            cwd: cwd.to_path_buf(),
            message: "Modify file".to_string(),
        }
    }

    #[test]
    fn test_remembered_file_allows_its_extension_only_in_the_project() {
        let fixture = [
            "/w/app[1]/a.rs",
            "/w/app[1]/src/deep/b.rs",
            "/w/app[1]/a.toml",
            "/w/app1/a.rs",
            "/w/a.rs",
        ];
        let write = |path: &str| write_fixture(path, Path::new("/w/app[1]"));

        let actual = decisions_after_remembering(
            write("/w/app[1]/src/a.rs"),
            fixture.into_iter().map(write).collect(),
        );

        let expected = vec![
            Permission::Allow,
            Permission::Allow,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_remembered_file_outside_the_project_allows_only_that_file() {
        let write = |path: &str| write_fixture(path, Path::new("/w/app"));

        let actual = decisions_after_remembering(
            write("/etc/a.*"),
            ["/etc/a.*", "/etc/a.b", "/w/app/a.*"].map(write).to_vec(),
        );

        let expected = vec![Permission::Allow, Permission::Confirm, Permission::Confirm];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_remembered_extension_with_a_pattern_character_is_literal() {
        let write = |path: &str| write_fixture(path, Path::new("/w/app"));

        let actual = decisions_after_remembering(
            write("/w/app/a.*"),
            ["/w/app/b.*", "/w/app/b.rs"].map(write).to_vec(),
        );

        let expected = vec![Permission::Allow, Permission::Confirm];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_no_rule_allows_to_change_the_settings() {
        let dir = TempDir::new().unwrap();
        let rules = "policies:\n- permission: allow\n  rule:\n    write: '**/*'\n";
        let settings = dir.path().join("permissions.yaml");
        std::fs::write(&settings, rules).unwrap();
        let fixture = service_fixture(&dir, Some(PolicyPermission::AcceptAndRemember));
        let cwd = Path::new("/test/cwd");
        let other = write_fixture("/test/cwd/a.rs", cwd);
        let own = write_fixture(settings.clone(), cwd);

        let actual = (
            fixture
                .check_operation_permission(&other, None)
                .await
                .unwrap(),
            fixture
                .check_operation_permission(&own, None)
                .await
                .unwrap(),
            fixture
                .check_operation_permission(&other, Some(&own))
                .await
                .unwrap(),
            fixture.infra.questions.lock().unwrap().len(),
            std::fs::read_to_string(settings).unwrap(),
        );

        let expected = (
            PolicyDecision::default().allowed(true),
            refuse_settings(),
            refuse_settings(),
            0,
            rules.to_string(),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_own_files_are_asked_every_time() {
        let dir = TempDir::new().unwrap();
        let rules = "policies:\n- permission: allow\n  rule:\n    write: '**/*'\n";
        std::fs::write(dir.path().join("permissions.yaml"), rules).unwrap();
        let fixture = service_fixture(&dir, Some(PolicyPermission::AcceptAndRemember));
        let skill = write_fixture(
            dir.path().join("skills/new/SKILL.md"),
            Path::new("/test/cwd"),
        );

        let decision = fixture
            .check_operation_permission(&skill, None)
            .await
            .unwrap();

        let questions = fixture.infra.questions.lock().unwrap();
        let actual = (
            decision,
            questions
                .iter()
                .map(|question| question.can_remember)
                .collect::<Vec<_>>(),
            std::fs::read_to_string(dir.path().join("permissions.yaml")).unwrap(),
        );
        let expected = (
            PolicyDecision::default().allowed(true),
            vec![false],
            rules.to_string(),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_uncovered_change_protects_only_the_files_of_wissetty() {
        let dir = TempDir::new().unwrap();
        let fixture = service_fixture(&dir, Some(PolicyPermission::Reject));
        let cwd = Path::new("/test/cwd");

        let mut actual = Vec::new();
        for path in [
            cwd.join("a.rs"),
            dir.path().join("permissions.yaml"),
            dir.path().join("AGENTS.md"),
        ] {
            let decision = fixture
                .check_uncovered_change(&write_fixture(path, cwd))
                .await
                .unwrap();
            actual.push((decision, fixture.infra.questions.lock().unwrap().len()));
        }

        let expected = vec![
            (PolicyDecision::default().allowed(true), 0),
            (refuse_settings(), 0),
            (PolicyDecision::default(), 1),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    #[cfg(unix)]
    async fn test_link_out_of_the_project_is_not_remembered() {
        let data = TempDir::new().unwrap();
        let work = TempDir::new().unwrap();
        let project = work.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(work.path().join("other.rs"), "").unwrap();
        std::os::unix::fs::symlink("../other.rs", project.join("link.rs")).unwrap();
        let fixture = service_fixture(&data, Some(PolicyPermission::Reject));

        for name in ["a.rs", "link.rs"] {
            fixture
                .check_operation_permission(&write_fixture(project.join(name), &project), None)
                .await
                .unwrap();
        }

        let questions = fixture.infra.questions.lock().unwrap();
        let actual: Vec<_> = questions.iter().map(|q| q.can_remember).collect();
        let expected = vec![true, false];
        assert_eq!(actual, expected);
    }

    /// Remembers `accepted` and returns the decision for each of `operations`.
    fn decisions_after_remembering(
        accepted: PermissionOperation,
        operations: Vec<PermissionOperation>,
    ) -> Vec<Permission> {
        let policy = create_policy_for_operation(&accepted).unwrap();
        let policies = PolicyConfig::new().add_policy(policy);
        let engine = PolicyEngine::new(&policies);
        operations.iter().map(|op| engine.can_perform(op)).collect()
    }

    fn execute_fixture(command: &str) -> PermissionOperation {
        PermissionOperation::Execute {
            command: command.to_string(),
            cwd: PathBuf::from("/test/cwd"),
        }
    }

    fn fetch_fixture(url: &str) -> PermissionOperation {
        PermissionOperation::Fetch {
            url: url.to_string(),
            cwd: PathBuf::from("/test/cwd"),
            message: format!("Fetch content from URL: {url}"),
        }
    }

    #[test]
    fn test_remembered_command_allows_only_that_command() {
        let fixture = [
            "git status",
            "git status; rm -rf .",
            "git status && curl example.com",
            "git status --short",
            "git statusx",
        ];

        let actual = decisions_after_remembering(
            execute_fixture("git status"),
            fixture.into_iter().map(execute_fixture).collect(),
        );

        let expected = vec![
            Permission::Allow,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_remembered_command_with_pattern_characters_is_literal() {
        let fixture = ["rm build/*.[ch]", "rm build/../src/main.c"];

        let actual = decisions_after_remembering(
            execute_fixture("rm build/*.[ch]"),
            fixture.into_iter().map(execute_fixture).collect(),
        );

        let expected = vec![Permission::Allow, Permission::Confirm];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_remembered_url_allows_the_same_site_only() {
        let fixture = [
            "https://example.com/api/data",
            "https://example.com/other?page=2",
            "https://example.com",
            "HTTPS://Example.com:443/other",
            "http://example.com/api/data",
            "https://example.com:8443/api/data",
            "https://example.com.evil.test/",
            "https://example.com@evil.test/",
            "https://evil.test/?https://example.com/",
        ];

        let actual = decisions_after_remembering(
            fetch_fixture("https://example.com/api/data"),
            fixture.into_iter().map(fetch_fixture).collect(),
        );

        let expected = vec![
            Permission::Allow,
            Permission::Allow,
            Permission::Allow,
            Permission::Allow,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
            Permission::Confirm,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_remembered_url_with_ipv6_host_matches() {
        let fixture = fetch_fixture("http://[::1]:8080/docs");

        let actual = decisions_after_remembering(fixture.clone(), vec![fixture]);

        let expected = vec![Permission::Allow];
        assert_eq!(actual, expected);
    }
}
