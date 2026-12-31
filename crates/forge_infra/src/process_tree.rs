use std::collections::BTreeMap;
use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::Poll;

use anyhow::Context;
use tokio::process::{Child, Command};

/// Ends a command together with all processes it started when it is dropped,
/// unless the command has already ended.
pub(crate) struct ProcessTreeGuard {
    pid: Option<u32>,
}

impl ProcessTreeGuard {
    /// Creates the guard of a command that leads a process group of its own.
    ///
    /// # Arguments
    /// * `pid` - The process id of the command, if it still runs.
    pub(crate) fn new(pid: Option<u32>) -> Self {
        Self { pid }
    }

    /// Marks the command as ended, so that nothing is killed any more.
    pub(crate) fn disarm(&mut self) {
        self.pid = None;
    }
}

impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        let Some(pid) = self.pid else { return };

        // The command leads a process group of its own
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(pid) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }

        // Finds the children through the shell, which therefore must still run
        #[cfg(windows)]
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// The detached commands that run in this process, by process id.
///
/// A command is in the list exactly as long as its process id belongs to it:
/// the system can give the id to another process as soon as the exit status was
/// read. Therefore commands are started, waited for and killed only under the
/// lock of the list.
struct DetachedCommands {
    guards: BTreeMap<u32, ProcessTreeGuard>,
    is_closed: bool,
}

static DETACHED_COMMANDS: Mutex<DetachedCommands> =
    Mutex::new(DetachedCommands { guards: BTreeMap::new(), is_closed: false });

fn detached_commands() -> MutexGuard<'static, DetachedCommands> {
    DETACHED_COMMANDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Kills all commands that run without a terminal, together with the processes
/// they started. No such command can start afterwards, so this is only for the
/// end of the program. Processes in the background of commands that have ended
/// keep running.
pub fn stop_detached_commands() {
    let mut commands = detached_commands();
    commands.is_closed = true;
    commands.guards.clear();
}

/// A running command without a terminal and without input. It is killed
/// together with all processes it started when this value is dropped before the
/// command has ended, and by [`stop_detached_commands`].
pub(crate) struct DetachedChild {
    pid: u32,
    child: Child,
}

impl DetachedChild {
    /// Starts a command in a session of its own.
    ///
    /// # Arguments
    /// * `command` - The command, without settings for its input and session.
    ///
    /// # Errors
    /// Returns an error if the command cannot be started or if
    /// [`stop_detached_commands`] was called.
    pub(crate) fn spawn(command: &mut Command) -> anyhow::Result<Self> {
        command.stdin(Stdio::null());
        // SAFETY: `setsid` may be called between fork and exec
        #[cfg(unix)]
        unsafe {
            command.pre_exec(|| Ok(nix::unistd::setsid().map(drop)?));
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut commands = detached_commands();
        if commands.is_closed {
            anyhow::bail!("The command was not started because the program is ending");
        }
        let child = command.spawn()?;
        let pid = child.id().context("The command has no process id")?;
        commands
            .guards
            .insert(pid, ProcessTreeGuard::new(Some(pid)));

        Ok(Self { pid, child })
    }

    /// Returns the process, for access to its output.
    pub(crate) fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }

    /// Waits until the command ends. Its processes in the background are not
    /// killed after that.
    ///
    /// # Errors
    /// Returns an error if the exit status cannot be read.
    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        let mut wait = pin!(self.child.wait());
        poll_fn(|context| {
            // The poll reads the exit status, which frees the process id
            let mut commands = detached_commands();
            let status = wait.as_mut().poll(context);
            if let Poll::Ready(Ok(_)) = &status
                && let Some(mut guard) = commands.guards.remove(&self.pid)
            {
                guard.disarm();
            }
            status
        })
        .await
    }
}

impl Drop for DetachedChild {
    fn drop(&mut self) {
        let mut commands = detached_commands();
        // Kills the command, while the lock is held, if it is still in the list
        commands.guards.remove(&self.pid);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::test_process::{TestProgram, child_pid, command_with_child, ends};

    #[tokio::test]
    async fn test_stop_kills_all_commands_and_closes_the_list() {
        // The list belongs to the whole process, so this needs one of its own
        let Some(dir) = TestProgram::dir() else {
            let mut fixture = TestProgram::spawn(
                "process_tree::tests::test_stop_kills_all_commands_and_closes_the_list",
            )
            .unwrap();
            let actual = fixture.wait().await.unwrap().code();
            let expected = Some(0);
            assert_eq!(actual, expected);
            return;
        };
        let mut fixture = Vec::new();
        let mut children = Vec::new();
        for name in ["first", "second"] {
            let pid_file = dir.join(name);
            let mut command = Command::new("bash");
            command.args(["-c", &command_with_child(&pid_file)]);
            fixture.push(DetachedChild::spawn(&mut command).unwrap());
            children.push(child_pid(&pid_file).await);
        }

        stop_detached_commands();

        for mut command in fixture {
            assert_eq!(command.wait().await.unwrap().code(), None);
        }
        for child in children {
            assert!(ends(child).await);
        }
        let actual = DetachedChild::spawn(&mut Command::new("true"))
            .err()
            .unwrap()
            .to_string();
        let expected = "The command was not started because the program is ending";
        assert_eq!(actual, expected);
    }
}
