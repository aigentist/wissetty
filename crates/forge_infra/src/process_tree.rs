use std::collections::BTreeMap;
use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::Poll;

use anyhow::Context;
use forge_domain::TimeLimit;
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

        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(pid) {
            kill_tree(nix::unistd::Pid::from_raw(pid));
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

/// Ends a command in the terminal together with all processes it started when
/// it is dropped after the time limit, unless the command has already ended.
/// The command is in the process group of this program, so its processes are
/// found through their parents.
pub(crate) struct TimeLimitGuard {
    pid: Option<u32>,
    time_limit: TimeLimit,
}

impl TimeLimitGuard {
    /// Creates the guard of a command.
    ///
    /// # Arguments
    /// * `pid` - The process id of the command, if it still runs.
    /// * `time_limit` - Tells whether the time limit is over.
    pub(crate) fn new(pid: Option<u32>, time_limit: TimeLimit) -> Self {
        Self { pid, time_limit }
    }

    /// Marks the command as ended, so that nothing is killed any more.
    pub(crate) fn disarm(&mut self) {
        self.pid = None;
    }
}

impl Drop for TimeLimitGuard {
    fn drop(&mut self) {
        let Some(pid) = self.pid.filter(|_| self.time_limit.is_over()) else {
            return;
        };

        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(pid) {
            kill_descendants(nix::unistd::Pid::from_raw(pid));
        }

        #[cfg(windows)]
        drop(ProcessTreeGuard::new(Some(pid)));
    }
}

/// Kills a process and all its descendants. They are stopped first, because the
/// children of a killed process get another parent and could not be found any
/// more. If one of them had the terminal, this program takes it back.
#[cfg(unix)]
fn kill_descendants(root: nix::unistd::Pid) {
    use nix::sys::signal::{Signal, kill};

    let _ = kill(root, Signal::SIGSTOP);
    let mut stopped = std::collections::BTreeSet::from([root]);
    loop {
        let found: Vec<_> = parent_ids()
            .into_iter()
            .filter(|(pid, parent)| stopped.contains(parent) && !stopped.contains(pid))
            .map(|(pid, _)| pid)
            .collect();
        if found.is_empty() {
            break;
        }
        for pid in found {
            let _ = kill(pid, Signal::SIGSTOP);
            stopped.insert(pid);
        }
    }
    let groups: Vec<_> = stopped
        .iter()
        .filter_map(|pid| nix::unistd::getpgid(Some(*pid)).ok())
        .collect();
    for pid in stopped {
        let _ = kill(pid, Signal::SIGKILL);
    }
    crate::terminal_guard::take_terminal_from(&groups);
}

/// Returns the ids of all processes, each with the id of its parent, or nothing
/// if they cannot be read.
#[cfg(unix)]
fn parent_ids() -> Vec<(nix::unistd::Pid, nix::unistd::Pid)> {
    use nix::unistd::Pid;

    if cfg!(target_os = "linux") {
        return process_ids()
            .into_iter()
            .filter_map(|pid| {
                let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
                let stat = bstr::ByteSlice::to_str_lossy(stat.as_slice());
                // The name of the program can contain spaces and parentheses
                let (_, fields) = stat.rsplit_once(')')?;
                let parent = fields.split_whitespace().nth(1)?.parse().ok()?;
                Some((pid, Pid::from_raw(parent)))
            })
            .collect();
    }
    list_processes(&["-o", "pid=", "-o", "ppid="])
        .lines()
        .filter_map(|line| {
            let mut ids = line.split_whitespace().map(|id| id.parse().ok());
            let (pid, parent) = (ids.next()??, ids.next()??);
            Some((Pid::from_raw(pid), Pid::from_raw(parent)))
        })
        .collect()
}

/// Returns the output of `ps` for all processes, or nothing if it fails.
///
/// # Arguments
/// * `columns` - The options that choose the columns.
#[cfg(unix)]
fn list_processes(columns: &[&str]) -> String {
    std::process::Command::new("ps")
        .arg("-A")
        .args(columns)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .unwrap_or_default()
}

/// Kills the process group of a command. If the command leads a session, also
/// kills the other groups in it, such as those that `timeout` creates.
#[cfg(unix)]
fn kill_tree(leader: nix::unistd::Pid) {
    use nix::sys::signal::{Signal, kill, killpg};
    use nix::unistd::getsid;

    let is_session = getsid(Some(leader)) == Ok(leader);
    let _ = killpg(leader, Signal::SIGKILL);
    if !is_session {
        return;
    }
    // Repeated, because a process can start another one before it is killed.
    // The killed ones can stay in the list as zombies.
    let mut killed = std::collections::BTreeSet::new();
    loop {
        let found: Vec<_> = process_ids()
            .into_iter()
            .filter(|pid| !killed.contains(pid) && getsid(Some(*pid)) == Ok(leader))
            .collect();
        if found.is_empty() {
            return;
        }
        for pid in found {
            let _ = kill(pid, Signal::SIGKILL);
            killed.insert(pid);
        }
    }
}

/// Returns the ids of all processes, or nothing if they cannot be read.
#[cfg(unix)]
fn process_ids() -> Vec<nix::unistd::Pid> {
    let names: Vec<String> = if cfg!(target_os = "linux") {
        std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect()
    } else {
        list_processes(&["-o", "pid="])
            .split_whitespace()
            .map(String::from)
            .collect()
    };
    names
        .iter()
        .filter_map(|name| name.parse().ok().map(nix::unistd::Pid::from_raw))
        .collect()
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
    /// Gone when the exit status was read, because the id can then belong to
    /// another command in the list
    pid: Option<u32>,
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

        Ok(Self { pid: Some(pid), child })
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
                && let Some(pid) = self.pid.take()
                && let Some(mut guard) = commands.guards.remove(&pid)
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
        if let Some(pid) = self.pid {
            commands.guards.remove(&pid);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::test_process::{TestProgram, child_pid, command_with_child, ends};

    #[tokio::test]
    async fn test_drop_kills_other_groups_of_the_session() {
        let fixture = tempfile::tempdir().unwrap();
        let pid_file = fixture.path().join("pid");
        let mut command = Command::new("bash");
        // Job control gives the child a process group of its own
        command.args(["-c", &format!("set -m; {}", command_with_child(&pid_file))]);
        let command = DetachedChild::spawn(&mut command).unwrap();
        let child = child_pid(&pid_file).await;
        assert_eq!(nix::unistd::getpgid(Some(child)), Ok(child));

        drop(command);

        assert!(ends(child).await);
    }

    #[tokio::test]
    async fn test_ended_command_leaves_a_later_one_with_its_process_id() {
        let mut fixture = DetachedChild::spawn(&mut Command::new("true")).unwrap();
        let pid = fixture.pid.unwrap();
        fixture.wait().await.unwrap();
        // Stands for a command that got the same id
        detached_commands()
            .guards
            .insert(pid, ProcessTreeGuard::new(None));

        drop(fixture);

        let actual = detached_commands().guards.remove(&pid).is_some();
        assert!(actual);
    }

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
