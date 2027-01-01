use anyhow::{Result, bail};
use forge_api::end_on_signals;
use forge_config::{ConfigReader, ForgeConfig};
use forge_domain::Experiment;

use crate::clean_up_terminal;

/// Works as an agent for the editor on stdin and stdout, until it closes stdin.
/// Nothing else may write to stdout during this time.
///
/// # Arguments
/// * `config` - The configuration in effect
///
/// # Errors
/// Returns an error if the experiment is off or the connection fails.
pub async fn run_acp(config: ForgeConfig) -> Result<()> {
    if !config.is_experiment_on(Experiment::Acp) {
        bail!(
            "The agent for editors is an experiment and is off. Turn it on with \
             `:experiments`, with `acp = true` in {}, or for one start with the \
             environment variable WISSETTY_ACP=true",
            ConfigReader::config_path().display()
        );
    }
    let _guard = forge_tracker::init_tracing(ConfigReader::base_path().join("logs"))?;
    // The commands of the agent have no terminal that would stop them
    end_on_signals(true, clean_up_terminal);
    forge_acp::serve(env!("CARGO_PKG_VERSION").to_string()).await
}
