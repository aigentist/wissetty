use anyhow::{Result, bail};
use forge_api::end_on_signals;
use forge_config::{ConfigReader, ForgeConfig};
use forge_domain::Experiment;

use crate::clean_up_terminal;

/// Checks that the agent for editors is turned on.
///
/// # Arguments
/// * `config` - The configuration in effect
///
/// # Errors
/// Returns an error that says how to turn the experiment on if it is off.
pub fn ensure_acp_is_on(config: &ForgeConfig) -> Result<()> {
    if !config.is_experiment_on(Experiment::Acp) {
        bail!(
            "The agent for editors is an experiment and is off. Turn it on with \
             `:experiments`, with `acp = true` in {}, or for one start with the \
             environment variable WISSETTY_ACP=true",
            ConfigReader::config_path().display()
        );
    }
    Ok(())
}

/// Works as an agent for the editor on stdin and stdout, until it closes stdin.
/// Nothing else may write to stdout during this time.
///
/// # Errors
/// Returns an error if the connection fails.
pub async fn run_acp() -> Result<()> {
    let _guard = forge_tracker::init_tracing(ConfigReader::base_path().join("logs"))?;
    // The commands of the agent have no terminal that would stop them
    end_on_signals(true, clean_up_terminal);
    forge_acp::serve(env!("CARGO_PKG_VERSION").to_string()).await
}
