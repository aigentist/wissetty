use std::time::Duration;

use bstr::ByteSlice;

/// Asks tmux about the pane of this process and the terminals that show its
/// session.
///
/// Returns the expanded format in the first line and then the name of each
/// terminal in a line of its own.
///
/// # Arguments
///
/// * `format` - What to ask about the pane, in the format language of tmux
///
/// # Errors
///
/// Returns an error if the process does not run in tmux, or if tmux fails or
/// does not answer in time.
pub async fn ask_tmux(format: &str) -> anyhow::Result<String> {
    let pane = std::env::var("TMUX_PANE")?;
    let output = tokio::process::Command::new("tmux")
        .args(["display-message", "-p", "-t", &pane, format])
        .args([";", "list-clients", "-t", &pane, "-F", "#{client_termtype}"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_millis(500), output).await??;
    anyhow::ensure!(output.status.success(), "tmux ended with {}", output.status);
    Ok(output.stdout.to_str_lossy().into_owned())
}
