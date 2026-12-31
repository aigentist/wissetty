use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use anyhow::Context;
use bytes::Bytes;
use forge_app::domain::{
    ExecuteRule, Fetch, McpRule, Permission, PermissionOperation, Policy, PolicyConfig,
    PolicyEngine, ReadRule, Rule, WriteRule,
};
use forge_app::utils::escape_control;
use forge_app::{
    DirectoryReaderInfra, EnvironmentInfra, FileInfoInfra, FileReaderInfra, FileWriterInfra,
    PolicyDecision, PolicyService, UserInfra,
};
use glob::Pattern;
use strum_macros::{Display, EnumIter};

use crate::utils::follow_links;

/// User response for permission confirmation requests
#[derive(Debug, Clone, PartialEq, Eq, Display, EnumIter, strum_macros::EnumString)]
pub enum PolicyPermission {
    /// Accept the operation
    #[strum(to_string = "Accept")]
    Accept,
    /// Reject the operation
    #[strum(to_string = "Reject")]
    Reject,
    /// Accept the operation and remember this choice for similar operations
    #[strum(to_string = "Accept and Remember")]
    AcceptAndRemember,
}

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

impl<I> ForgePolicyService<I>
where
    I: FileReaderInfra + FileWriterInfra + FileInfoInfra + EnvironmentInfra + DirectoryReaderInfra,
{
    pub fn new(infra: Arc<I>) -> Self {
        Self { infra }
    }

    fn permissions_path(&self) -> PathBuf {
        self.infra.get_environment().permissions_path()
    }

    /// Create a policies collection with sensible defaults
    /// Returns a clone of the preloaded default policies
    fn load_default_policies() -> PolicyConfig {
        DEFAULT_POLICIES.clone()
    }

    /// Add a policy for a specific operation type
    async fn add_policy_for_operation(
        &self,
        operation: &PermissionOperation,
    ) -> anyhow::Result<Option<PathBuf>>
    where
        I: UserInfra,
    {
        if let Some(new_policy) = create_policy_for_operation(operation) {
            // TODO: Can return a diff later
            self.modify_policy(new_policy).await?;
            Ok(Some(self.permissions_path()))
        } else {
            Ok(None)
        }
    }

    /// Load all policy definitions from the forge/policies directory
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

    /// Add or modify a policy in the policies file
    async fn modify_policy(&self, policy: Policy) -> anyhow::Result<()> {
        let policies_path = self.permissions_path();
        let mut policies = self.read_policies().await?.unwrap_or_default();

        // Add the new policy to the collection
        policies = policies.add_policy(policy);

        // Serialize the updated policies to YAML
        let new_content = serde_norway::to_string(&policies)
            .with_context(|| "Failed to serialize policies to YAML")?;

        // Write the updated content
        self.infra
            .write(&policies_path, Bytes::from(new_content.to_owned()))
            .await?;

        Ok(())
    }

    /// Create a default policies file if it does not exist
    async fn init_policies(&self) -> anyhow::Result<()> {
        let policies_path = self.permissions_path();

        // Check if the file already exists
        if self.infra.exists(&policies_path).await? {
            return Ok(());
        }

        // Get the default policies content
        let default_policies = Self::load_default_policies();
        let content = serde_norway::to_string(&default_policies)
            .with_context(|| "Failed to serialize default policies to YAML")?;

        // Write the default policies to the file
        self.infra
            .write(&policies_path, Bytes::from(content))
            .await?;

        Ok(())
    }

    /// Get or create policies, prompting user if needed
    #[async_recursion::async_recursion]
    async fn get_or_create_policies(&self) -> anyhow::Result<(PolicyConfig, Option<PathBuf>)>
    where
        I: UserInfra,
    {
        if let Some(policies) = self.read_policies().await? {
            Ok((policies, None))
        } else {
            self.init_policies().await?;
            let (policies, _) = self.get_or_create_policies().await?;
            Ok((policies, Some(self.permissions_path())))
        }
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
        + UserInfra,
{
    /// Check if an operation is allowed based on policies and handle user
    /// confirmation
    async fn check_operation_permission(
        &self,
        operation: &PermissionOperation,
        changed: Option<&PermissionOperation>,
    ) -> anyhow::Result<PolicyDecision> {
        let (policies, path) = self.get_or_create_policies().await?;

        let base = self.infra.get_environment().cwd;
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

        match decide(&policies, operation, followed.as_ref(), &forms) {
            Permission::Deny => Ok(PolicyDecision { allowed: false, path }),
            Permission::Allow => Ok(PolicyDecision { allowed: true, path }),
            Permission::Confirm => {
                // Request user confirmation using UserInfra
                let location = describe_location(operation, followed.as_ref(), &base);
                let confirmation_msg = match operation {
                    PermissionOperation::Read { message, .. } => {
                        format!("{message}{location}. How would you like to proceed?")
                    }
                    PermissionOperation::Write { message, .. } => {
                        format!("{message}{location}. How would you like to proceed?")
                    }
                    PermissionOperation::Execute { command, .. } => {
                        format!(
                            "Run command: {}{location}. How would you like to proceed?",
                            describe_command(command, changed)
                        )
                    }
                    PermissionOperation::Fetch { message, .. } => {
                        format!("{message}{location}. How would you like to proceed?")
                    }
                    PermissionOperation::Mcp { tool, .. } => {
                        format!("Call MCP tool: {tool}. How would you like to proceed?")
                    }
                };

                match self
                    .infra
                    .select_one_enum::<PolicyPermission>(&confirmation_msg)
                    .await?
                {
                    Some(PolicyPermission::Accept) => Ok(PolicyDecision { allowed: true, path }),
                    Some(PolicyPermission::AcceptAndRemember) => {
                        let update_path = self.add_policy_for_operation(operation).await?;
                        Ok(PolicyDecision { allowed: true, path: update_path.or(path) })
                    }
                    Some(PolicyPermission::Reject) | None => {
                        Ok(PolicyDecision { allowed: false, path })
                    }
                }
            }
        }
    }
}

/// Creates the policy that remembers an accepted operation. A command is
/// remembered only for the directory it runs in, everything else for every
/// directory.
fn create_policy_for_operation(operation: &PermissionOperation) -> Option<Policy> {
    fn create_file_policy(
        path: &std::path::Path,
        rule_constructor: fn(String) -> Rule,
    ) -> Option<Policy> {
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|extension| Policy::Simple {
                permission: Permission::Allow,
                rule: rule_constructor(format!("*.{extension}")),
            })
    }

    match operation {
        PermissionOperation::Read { path, cwd: _, message: _ } => {
            create_file_policy(path, |pattern| {
                Rule::Read(ReadRule { read: pattern, dir: None })
            })
        }
        PermissionOperation::Write { path, cwd: _, message: _ } => {
            create_file_policy(path, |pattern| {
                Rule::Write(WriteRule { write: pattern, dir: None })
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
    use pretty_assertions::assert_eq;

    use super::*;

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
            rule: Rule::Read(ReadRule { read: "*.rs".to_string(), dir: None }),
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
            rule: Rule::Write(WriteRule { write: "*.json".to_string(), dir: None }),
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
            rule: Rule::Write(WriteRule { write: "*.toml".to_string(), dir: None }),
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
