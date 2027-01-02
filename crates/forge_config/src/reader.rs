use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use config::ConfigBuilder;
use config::builder::DefaultState;
use forge_domain::{Experiment, env_var, prefer_existing};

use crate::legacy::LegacyConfig;
use crate::{ForgeConfig, dotenv};

/// Name of the TOML config file inside the base directory.
const CONFIG_FILE: &str = ".wissetty.toml";

/// Name of the TOML config file from before the rename.
const LEGACY_CONFIG_FILE: &str = ".forge.toml";

/// Files that identify `~/forge` as a base directory rather than a directory
/// that happens to have the same name.
const LEGACY_DATA_FILES: [&str; 4] = [
    LEGACY_CONFIG_FILE,
    ".forge.db",
    ".config.json",
    ".credentials.json",
];

/// Settings read directly from the environment, without a config field.
const ENV_ONLY_SETTINGS: [&str; 4] = ["CONFIG", "EDITOR", "BANNER", "LOG"];

/// Loads all `.env` files found while walking up from the current working
/// directory to the root, with priority given to closer (lower) directories.
/// Executed at most once per process.
static LOAD_DOT_ENV: LazyLock<DotEnv> = LazyLock::new(|| {
    let is_restricted_set = ConfigReader::find_env_var("restricted").is_some();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut paths = vec![];
    let mut current = PathBuf::new();

    for component in cwd.components() {
        current.push(component);
        paths.push(current.clone());
    }

    paths.reverse();

    let mut ignored = BTreeSet::new();
    for path in paths {
        let env_file = path.join(".env");
        if env_file.is_file() {
            ignored.extend(dotenv::load(&env_file));
        }
    }
    DotEnv { ignored: ignored.into_iter().collect(), is_restricted_set }
});

/// What is known after the `.env` files were loaded.
struct DotEnv {
    /// Variables that were left out because a file is not allowed to set them
    ignored: Vec<String>,
    /// Whether `restricted` was set in the environment before
    is_restricted_set: bool,
}

/// Restricted mode as the user switched it in this process.
static RESTRICTED_CHOICE: Mutex<Option<bool>> = Mutex::new(None);

/// Caches base-path resolution for the process lifetime.
static BASE_PATH: LazyLock<PathBuf> = LazyLock::new(|| {
    let home = dirs::home_dir().unwrap_or(PathBuf::from("."));
    ConfigReader::resolve_base_path(&home)
});

/// Merges [`ForgeConfig`] from layered sources using a builder pattern.
#[derive(Default)]
pub struct ConfigReader {
    builder: ConfigBuilder<DefaultState>,
}

impl ConfigReader {
    /// Returns the path to the legacy JSON config file (`.config.json` in the
    /// base directory).
    pub fn config_legacy_path() -> PathBuf {
        Self::base_path().join(".config.json")
    }

    /// Returns the path to the primary TOML config file (`.wissetty.toml` in
    /// the base directory, or `.forge.toml` when only that file exists).
    pub fn config_path() -> PathBuf {
        prefer_existing(&Self::base_path(), CONFIG_FILE, LEGACY_CONFIG_FILE)
    }

    /// Returns the base directory for all Wissetty config files.
    ///
    /// Resolution order:
    /// 1. `WISSETTY_CONFIG` environment variable, then `FORGE_CONFIG`.
    /// 2. `~/.wissetty`, if that directory exists.
    /// 3. A directory from before the rename (see
    ///    [`ConfigReader::legacy_base_path`]), used in place until the user
    ///    runs `wissetty config migrate`.
    /// 4. `~/.wissetty` as the default path.
    pub fn base_path() -> PathBuf {
        BASE_PATH.clone()
    }

    /// Returns the default base directory inside `home` (`~/.wissetty`).
    ///
    /// # Arguments
    /// * `home` - The user's home directory
    pub fn default_base_path(home: &Path) -> PathBuf {
        home.join(".wissetty")
    }

    /// Returns the base directory left in `home` by a version from before the
    /// rename: `~/forge` or `~/.forge`, in the order those versions used.
    ///
    /// `~/forge` only counts when it holds application data, because it can
    /// just as well be a source checkout.
    ///
    /// # Arguments
    /// * `home` - The user's home directory
    pub fn legacy_base_path(home: &Path) -> Option<PathBuf> {
        let visible = home.join("forge");
        if LEGACY_DATA_FILES
            .iter()
            .any(|name| visible.join(name).is_file())
        {
            return Some(visible);
        }

        Some(home.join(".forge")).filter(|path| path.is_dir())
    }

    fn resolve_base_path(home: &Path) -> PathBuf {
        if let Some(path) = env_var("WISSETTY_CONFIG") {
            return PathBuf::from(path);
        }

        let default = Self::default_base_path(home);
        if default.is_dir() {
            return default;
        }

        Self::legacy_base_path(home).unwrap_or(default)
    }

    /// Returns the environment variables that are set under their name from
    /// before the rename and take effect, because the current name is not set.
    ///
    /// Only names the application reads are reported, so unrelated variables
    /// starting with `FORGE_` are left out.
    pub fn deprecated_env_vars() -> Vec<String> {
        LazyLock::force(&LOAD_DOT_ENV);
        let names = std::env::vars_os()
            .filter_map(|(name, _)| name.into_string().ok())
            .collect();
        Self::deprecated_names(names)
    }

    /// Loads the `.env` files into the environment, unless that has already
    /// happened.
    ///
    /// Call it before any other thread starts, because setting a variable is
    /// not safe while another thread reads the environment.
    pub fn load_dotenv() {
        LazyLock::force(&LOAD_DOT_ENV);
    }

    /// Returns the names of the variables found in `.env` files that were not
    /// set, because they could run code or weaken the user's own protection.
    pub fn ignored_dotenv_vars() -> &'static [String] {
        &LOAD_DOT_ENV.ignored
    }

    /// Returns the name of the environment variable that sets an experiment, as
    /// it is written in the environment or in a `.env` file. The value in the
    /// configuration file has no effect then.
    ///
    /// # Arguments
    /// * `experiment` - The experiment to look up
    pub fn experiment_env_var(experiment: Experiment) -> Option<String> {
        Self::setting_env_var(experiment.setting())
    }

    /// Returns the name of the environment variable that sets a top-level
    /// setting, as it is written in the environment or in a `.env` file.
    ///
    /// # Arguments
    /// * `setting` - The name of the setting in the configuration file
    pub fn setting_env_var(setting: &str) -> Option<String> {
        LazyLock::force(&LOAD_DOT_ENV);
        Self::find_env_var(setting)
    }

    /// Returns whether the user has set `restricted`, in the global config
    /// file or in the environment. The embedded defaults and `.env` files,
    /// which belong to a project, do not count.
    ///
    /// # Errors
    ///
    /// Returns an error if the config file cannot be read.
    pub fn is_restricted_set() -> crate::Result<bool> {
        Ok(LOAD_DOT_ENV.is_restricted_set || Self::default().read_global().has_restricted()?)
    }

    fn has_restricted(self) -> crate::Result<bool> {
        let config = self.builder.build()?;
        Ok(config.get::<config::Value>("restricted").is_ok())
    }

    /// Does not load the `.env` files, because loading them calls this.
    fn find_env_var(setting: &str) -> Option<String> {
        // The order and the comparison are those of `read_env`
        ["WISSETTY", "FORGE"].iter().find_map(|prefix| {
            let expected = format!("{prefix}_{setting}");
            std::env::vars_os()
                .filter_map(|(name, _)| name.into_string().ok())
                .find(|name| name.eq_ignore_ascii_case(&expected))
        })
    }

    fn deprecated_names(names: BTreeSet<String>) -> Vec<String> {
        let schema = schemars::schema_for!(ForgeConfig);
        let fields = schema.get("properties").and_then(|value| value.as_object());

        names
            .iter()
            .filter(|name| {
                let Some(key) = name.strip_prefix("FORGE_") else {
                    return false;
                };
                let field = key.split("__").next().unwrap_or(key).to_lowercase();
                let known = ENV_ONLY_SETTINGS.contains(&key)
                    || fields.is_some_and(|fields| fields.contains_key(&field));
                known && !names.contains(&format!("WISSETTY_{key}"))
            })
            .cloned()
            .collect()
    }

    /// Adds the provided TOML string as a config source without touching the
    /// filesystem.
    pub fn read_toml(mut self, contents: &str) -> Self {
        self.builder = self
            .builder
            .add_source(config::File::from_str(contents, config::FileFormat::Toml));

        self
    }

    /// Adds the embedded default config (`../.wissetty.toml`) as a source.
    pub fn read_defaults(self) -> Self {
        let defaults = include_str!("../.wissetty.toml");

        self.read_toml(defaults)
    }

    /// Adds environment variables as config sources: `WISSETTY_`-prefixed ones
    /// and, with lower priority, those with the old `FORGE_` prefix.
    pub fn read_env(mut self) -> Self {
        for prefix in ["FORGE", "WISSETTY"] {
            self.builder = self.builder.add_source(
                config::Environment::with_prefix(prefix)
                    .prefix_separator("_")
                    .separator("__")
                    .try_parsing(true)
                    .list_separator(",")
                    .with_list_parse_key("retry.status_codes")
                    .with_list_parse_key("http.root_cert_paths"),
            );
        }

        self
    }

    /// Switches restricted mode for the rest of this process, whatever the
    /// environment variables and `.env` files say. It is not saved.
    ///
    /// # Arguments
    /// * `on` - The new state
    pub fn choose_restricted(on: bool) {
        *Self::restricted_choice() = Some(on);
    }

    fn restricted_choice() -> MutexGuard<'static, Option<bool>> {
        RESTRICTED_CHOICE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds the state of [`ConfigReader::choose_restricted`] as a config
    /// source, if the user switched restricted mode in this process.
    pub fn read_choice(self) -> Self {
        let choice = *Self::restricted_choice();
        match choice {
            Some(on) => self.read_toml(&format!("restricted = {on}")),
            None => self,
        }
    }

    /// Builds and deserializes all accumulated sources into a [`ForgeConfig`].
    ///
    /// Triggers `.env` file loading (at most once per process) by walking up
    /// the directory tree from the current working directory, with closer
    /// directories taking priority.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration cannot be built or deserialized.
    pub fn build(self) -> crate::Result<ForgeConfig> {
        LazyLock::force(&LOAD_DOT_ENV);
        let config = self.builder.build()?;
        Ok(config.try_deserialize::<ForgeConfig>()?)
    }

    /// Adds the global config file as a config source, silently skipping if
    /// absent.
    pub fn read_global(mut self) -> Self {
        let path = Self::config_path();
        self.builder = self
            .builder
            .add_source(config::File::from(path).required(false));
        self
    }

    /// Reads the legacy JSON config file and adds it as a source, silently
    /// skipping errors.
    pub fn read_legacy(self) -> Self {
        let content = LegacyConfig::read(&Self::config_legacy_path());
        if let Ok(content) = content {
            self.read_toml(&content)
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::ModelConfig;

    /// Serializes tests that mutate environment variables to prevent races.
    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    /// Holds env vars set for a test's duration and removes them on drop, while
    /// holding [`ENV_MUTEX`].
    struct EnvGuard {
        keys: Vec<&'static str>,
        _lock: MutexGuard<'static, ()>,
    }

    impl EnvGuard {
        /// Acquires [`ENV_MUTEX`], sets each `(key, value)` pair in the
        /// environment, and removes each key in `remove` if present. All
        /// set keys are cleaned up on drop.
        #[must_use]
        fn set(pairs: &[(&'static str, &str)]) -> Self {
            Self::set_and_remove(pairs, &[])
        }

        /// Like [`set`] but also removes the listed keys before the test runs.
        #[must_use]
        fn set_and_remove(pairs: &[(&'static str, &str)], remove: &[&'static str]) -> Self {
            let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
            let keys = pairs.iter().map(|(k, _)| *k).collect();
            for key in remove {
                unsafe { std::env::remove_var(key) };
            }
            for (key, value) in pairs {
                unsafe { std::env::set_var(key, value) };
            }
            Self { keys, _lock: lock }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for key in &self.keys {
                unsafe { std::env::remove_var(key) };
            }
        }
    }

    const CONFIG_VARS: [&str; 2] = ["WISSETTY_CONFIG", "FORGE_CONFIG"];

    #[test]
    fn test_base_path_uses_config_env_var() {
        let _guard = EnvGuard::set_and_remove(
            &[
                ("WISSETTY_CONFIG", "/custom/dir"),
                ("FORGE_CONFIG", "/old/dir"),
            ],
            &[],
        );
        let actual = ConfigReader::resolve_base_path(Path::new("/home/user"));
        let expected = PathBuf::from("/custom/dir");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_base_path_falls_back_to_old_config_env_var() {
        let _guard =
            EnvGuard::set_and_remove(&[("FORGE_CONFIG", "/old/dir")], &["WISSETTY_CONFIG"]);
        let actual = ConfigReader::resolve_base_path(Path::new("/home/user"));
        let expected = PathBuf::from("/old/dir");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_base_path_defaults_to_new_directory() {
        let _guard = EnvGuard::set_and_remove(&[], &CONFIG_VARS);
        let fixture = tempfile::tempdir().unwrap();
        let actual = ConfigReader::resolve_base_path(fixture.path());
        let expected = fixture.path().join(".wissetty");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_base_path_uses_old_directory_until_new_one_exists() {
        let _guard = EnvGuard::set_and_remove(&[], &CONFIG_VARS);
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();

        std::fs::create_dir(home.join(".forge")).unwrap();
        let hidden = ConfigReader::resolve_base_path(home);
        std::fs::create_dir(home.join("forge")).unwrap();
        std::fs::write(home.join("forge/.forge.toml"), "").unwrap();
        let visible = ConfigReader::resolve_base_path(home);
        std::fs::create_dir(home.join(".wissetty")).unwrap();
        let new = ConfigReader::resolve_base_path(home);

        let actual = [hidden, visible, new];
        let expected = [
            home.join(".forge"),
            home.join("forge"),
            home.join(".wissetty"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_base_path_ignores_unrelated_forge_directory() {
        let _guard = EnvGuard::set_and_remove(&[], &CONFIG_VARS);
        let fixture = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(fixture.path().join("forge/src")).unwrap();

        let actual = ConfigReader::resolve_base_path(fixture.path());

        let expected = fixture.path().join(".wissetty");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_deprecated_names_reports_only_effective_settings() {
        let fixture = [
            "FORGE_EDITOR",
            "FORGE_SESSION__MODEL_ID",
            "FORGE_LOG",
            "WISSETTY_LOG",
            "FORGE_BIN",
            "FORGE_SHORTCUTS_LOADED",
            "PATH",
        ];

        let actual = ConfigReader::deprecated_names(fixture.map(String::from).into());

        let expected = vec![
            "FORGE_EDITOR".to_string(),
            "FORGE_SESSION__MODEL_ID".to_string(),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_restricted_is_found_in_a_file_with_any_value() {
        let fixture = ["", "restricted = false", "restricted = true"];
        let actual = fixture.map(|toml| {
            ConfigReader::default()
                .read_toml(toml)
                .has_restricted()
                .unwrap()
        });
        let expected = [false, true, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_restricted_is_found_in_the_environment_with_both_prefixes() {
        let names = ["WISSETTY_RESTRICTED", "FORGE_RESTRICTED"];
        let find = |pairs: &[(&'static str, &str)]| {
            let _guard = EnvGuard::set_and_remove(pairs, &names);
            ConfigReader::find_env_var("restricted")
        };

        let actual = [
            find(&[]),
            find(&[("WISSETTY_RESTRICTED", "false")]),
            find(&[("FORGE_RESTRICTED", "true")]),
        ];

        let expected = [None, Some(names[0].to_string()), Some(names[1].to_string())];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_read_parses_without_error() {
        let actual = ConfigReader::default().read_defaults().build();
        assert!(actual.is_ok(), "read() failed: {:?}", actual.err());
    }

    #[test]
    fn test_legacy_layer_does_not_overwrite_defaults() {
        // Simulate what `read_legacy` does: serialize a ForgeConfig that only
        // carries session/commit/suggest (all other fields are None) and layer
        // it on top of the embedded defaults. The default values must survive.
        let legacy = ForgeConfig {
            session: Some(ModelConfig {
                provider_id: "anthropic".to_string(),
                model_id: "claude-3".to_string(),
            }),
            ..Default::default()
        };
        let legacy_toml = toml_edit::ser::to_string_pretty(&legacy).unwrap();

        let actual = ConfigReader::default()
            // Read legacy first and then defaults
            .read_toml(&legacy_toml)
            .read_defaults()
            .build()
            .unwrap();

        // Session should come from the legacy layer
        assert_eq!(
            actual.session,
            Some(ModelConfig {
                provider_id: "anthropic".to_string(),
                model_id: "claude-3".to_string(),
            })
        );

        // Default values from .wissetty.toml must be retained, not reset to
        // zero
        assert_eq!(actual.max_parallel_file_reads, 64);
        assert_eq!(actual.max_read_lines, 2000);
        assert_eq!(actual.tool_timeout_secs, 300);
        assert_eq!(actual.max_search_lines, 1000);
        assert_eq!(actual.tool_supported, true);
    }

    #[test]
    fn test_read_session_from_env_vars() {
        let _guard = EnvGuard::set(&[
            ("FORGE_SESSION__MODEL_ID", "old-model"),
            ("WISSETTY_SESSION__PROVIDER_ID", "fake-provider"),
            ("WISSETTY_SESSION__MODEL_ID", "fake-model"),
        ]);

        let actual = ConfigReader::default()
            .read_defaults()
            .read_env()
            .build()
            .unwrap();

        let expected = Some(ModelConfig {
            provider_id: "fake-provider".to_string(),
            model_id: "fake-model".to_string(),
        });
        assert_eq!(actual.session, expected);
    }

    #[test]
    fn test_read_session_from_old_env_vars() {
        let _guard = EnvGuard::set(&[
            ("FORGE_SESSION__PROVIDER_ID", "fake-provider"),
            ("FORGE_SESSION__MODEL_ID", "fake-model"),
        ]);

        let actual = ConfigReader::default()
            .read_defaults()
            .read_env()
            .build()
            .unwrap();

        let expected = Some(ModelConfig {
            provider_id: "fake-provider".to_string(),
            model_id: "fake-model".to_string(),
        });
        assert_eq!(actual.session, expected);
    }

    #[test]
    fn test_use_forge_committer_defaults_to_true() {
        let actual = ConfigReader::default().read_defaults().build().unwrap();

        assert_eq!(actual.use_forge_committer, true);
    }

    #[test]
    fn test_use_forge_committer_can_be_disabled() {
        let toml = "use_forge_committer = false\n";

        let actual = ConfigReader::default()
            .read_defaults()
            .read_toml(toml)
            .build()
            .unwrap();

        assert_eq!(actual.use_forge_committer, false);
    }

    #[test]
    fn test_notifications_are_on_until_the_variable_turns_them_off() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .notifications
        };
        let default = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_NOTIFICATIONS"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_NOTIFICATIONS", "false")]);

        let actual = (default, read());

        let expected = (true, false);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_ask_user_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .ask_user
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_ASK_USER"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_ASK_USER", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_message_while_working_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .message_while_working
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_MESSAGE_WHILE_WORKING"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_MESSAGE_WHILE_WORKING", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_message_during_command_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .message_during_command
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_MESSAGE_DURING_COMMAND"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_MESSAGE_DURING_COMMAND", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_agent_view_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .agent_view
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_AGENT_VIEW"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_AGENT_VIEW", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_follow_up_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .follow_up
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_FOLLOW_UP"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_FOLLOW_UP", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_model_summary_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .model_summary
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_MODEL_SUMMARY"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_MODEL_SUMMARY", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_agent_environments_are_off_until_the_variable_turns_them_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .agent_environments
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_AGENT_ENVIRONMENTS"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_AGENT_ENVIRONMENTS", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_acp_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .acp
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_ACP"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_ACP", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_tool_layout_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .tool_layout
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_TOOL_LAYOUT"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_TOOL_LAYOUT", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_paste_image_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .paste_image
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_PASTE_IMAGE"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_PASTE_IMAGE", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_experiment_env_var_is_the_one_that_takes_effect() {
        let read = || {
            let config = ConfigReader::default().read_defaults().read_env().build();
            (
                ConfigReader::experiment_env_var(Experiment::AskUser),
                config.unwrap().ask_user,
            )
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_ASK_USER", "FORGE_ASK_USER"]);
            read()
        };
        let old_name = {
            let _guard = EnvGuard::set(&[("FORGE_ASK_USER", "true")]);
            read()
        };
        let _guard = EnvGuard::set(&[("FORGE_ASK_USER", "true"), ("wissetty_ask_user", "false")]);

        let actual = [without, old_name, read()];

        let expected = [
            (None, false),
            (Some("FORGE_ASK_USER".to_string()), true),
            (Some("wissetty_ask_user".to_string()), false),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_choice_of_the_process_wins_over_the_variable() {
        let _guard = EnvGuard::set(&[("WISSETTY_RESTRICTED", "true")]);
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .read_choice()
                .build()
                .unwrap()
                .restricted
        };

        let without = read();
        ConfigReader::choose_restricted(false);
        let off = read();
        ConfigReader::choose_restricted(true);
        let actual = (
            ConfigReader::setting_env_var("restricted"),
            [without, off, read()],
        );
        *ConfigReader::restricted_choice() = None;

        let expected = (Some("WISSETTY_RESTRICTED".to_string()), [true, false, true]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_fork_subagent_is_off_until_the_variable_turns_it_on() {
        let read = || {
            ConfigReader::default()
                .read_defaults()
                .read_env()
                .build()
                .unwrap()
                .fork_subagent
        };
        let without = {
            let _guard = EnvGuard::set_and_remove(&[], &["WISSETTY_FORK_SUBAGENT"]);
            read()
        };
        let _guard = EnvGuard::set(&[("WISSETTY_FORK_SUBAGENT", "true")]);

        let actual = [without, read()];

        let expected = [false, true];
        assert_eq!(actual, expected);
    }
}
