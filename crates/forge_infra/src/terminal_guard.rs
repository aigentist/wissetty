use std::fs::File;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nix::errno::Errno;
use nix::sys::signal::{
    SaFlags, SigAction, SigHandler, SigSet, SigmaskHow, Signal, killpg, sigaction,
};
use nix::unistd::{Pid, getpgrp, tcgetpgrp, tcsetpgrp};
use tokio::task::JoinHandle;

/// How long stopped shells wait before they may try again.
const RESUME_INTERVAL: Duration = Duration::from_millis(50);

/// A guard exists. The signal handler belongs to the whole process.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// A process of the group asked for the terminal while another one had it.
static STOPPED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stopped(_: nix::libc::c_int) {
    STOPPED.store(true, Ordering::Relaxed);
}

/// Prevents that a command suspends this program, as long as it exists.
///
/// An interactive shell makes itself the foreground job of the terminal.
/// Another one that starts at that moment stops its process group with
/// `SIGTTIN`, and this program is in the same group. The guard handles the
/// signal here and lets the stopped processes try again, until the terminal is
/// free. Commands keep the terminal, so `sudo` and `ssh` can ask for a password
/// and Ctrl+C reaches them.
pub struct TerminalGuard {
    terminal: File,
    previous: SigAction,
    resume: JoinHandle<()>,
}

impl TerminalGuard {
    /// Creates the guard. Returns nothing if this program is not the foreground
    /// job of a terminal, or if a guard exists already.
    ///
    /// # Panics
    ///
    /// Panics outside of a Tokio runtime
    pub fn new() -> Option<Self> {
        let terminal = File::options()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .ok()?;
        if tcgetpgrp(&terminal).ok()? != getpgrp() || ACTIVE.swap(true, Ordering::AcqRel) {
            return None;
        }

        STOPPED.store(false, Ordering::Relaxed);
        let action = SigAction::new(
            SigHandler::Handler(on_stopped),
            SaFlags::SA_RESTART,
            SigSet::empty(),
        );
        // SAFETY: The handler only stores a value in an atomic variable. A
        // command does not inherit it, because `exec` resets handlers.
        let previous = match unsafe { sigaction(Signal::SIGTTIN, &action) } {
            Ok(previous) => previous,
            Err(_) => {
                ACTIVE.store(false, Ordering::Release);
                return None;
            }
        };

        let resume = tokio::spawn(async {
            loop {
                tokio::time::sleep(RESUME_INTERVAL).await;
                resume_stopped();
            }
        });

        Some(Self { terminal, previous, resume })
    }

    /// Takes the terminal back if the job that had it last does not exist any
    /// more. A job that still runs, such as the user's shell, keeps it.
    fn reclaim(&self) {
        let Ok(owner) = tcgetpgrp(&self.terminal) else {
            return;
        };
        if killpg(owner, None) != Err(Errno::ESRCH) {
            return;
        }
        take_terminal(&self.terminal);
    }
}

/// Makes this program the foreground job of the terminal.
fn take_terminal(terminal: &File) {
    // The system would stop a background job that does this
    let blocked = SigSet::from(Signal::SIGTTOU);
    if let Ok(mask) = blocked.thread_swap_mask(SigmaskHow::SIG_BLOCK) {
        let _ = tcsetpgrp(terminal, getpgrp());
        let _ = mask.thread_set_mask();
    }
}

/// Takes the terminal back if one of the given process groups has it. Killed
/// processes still count as existing until they are reaped, so
/// [`TerminalGuard`] alone would leave them the terminal.
///
/// # Arguments
/// * `groups` - The process groups of killed processes
pub(crate) fn take_terminal_from(groups: &[Pid]) {
    let Ok(terminal) = File::open("/dev/tty") else {
        return;
    };
    if tcgetpgrp(&terminal).is_ok_and(|owner| owner != getpgrp() && groups.contains(&owner)) {
        take_terminal(&terminal);
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.resume.abort();
        self.reclaim();
        resume_stopped();
        // SAFETY: This is the action that was set before
        let _ = unsafe { sigaction(Signal::SIGTTIN, &self.previous) };
        ACTIVE.store(false, Ordering::Release);
    }
}

/// Continues the processes of this group if one of them stopped it.
fn resume_stopped() {
    if STOPPED.swap(false, Ordering::Relaxed) {
        let _ = killpg(getpgrp(), Signal::SIGCONT);
    }
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use pretty_assertions::assert_eq;

    use super::*;
    use crate::test_process::{is_in_terminal, run_in_terminal};

    /// Runs a command as the executor does and tells whether this program is
    /// the foreground job afterwards.
    async fn run_guarded(command: &str) -> bool {
        let guard = TerminalGuard::new();
        assert!(guard.is_some());
        tokio::process::Command::new("bash")
            .args(["-c", command])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .unwrap();
        drop(guard);

        let terminal = File::open("/dev/tty").unwrap();
        tcgetpgrp(&terminal).unwrap() == getpgrp()
    }

    #[tokio::test]
    async fn test_parallel_interactive_shells_do_not_suspend() {
        if is_in_terminal() {
            // Each shell keeps the terminal for a moment, so the others need it
            // too
            let shell = "bash --norc -ic 'sleep 0.1; true' &";
            assert!(run_guarded(&format!("{shell} {shell} {shell} wait")).await);
            return;
        }

        let actual = run_in_terminal(
            "terminal_guard::tests::test_parallel_interactive_shells_do_not_suspend",
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_terminal_is_taken_back_from_a_killed_shell() {
        if is_in_terminal() {
            assert!(run_guarded("bash --norc -ic 'kill -9 $$'").await);
            return;
        }

        let actual = run_in_terminal(
            "terminal_guard::tests::test_terminal_is_taken_back_from_a_killed_shell",
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }
}
