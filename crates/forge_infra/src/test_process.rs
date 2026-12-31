//! Processes for tests: children of commands, and copies of the test program
//! for tests that need a terminal or change the state of their whole process.

use std::fs::File;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bstr::ByteSlice;
use nix::libc;
use nix::pty::openpty;
use nix::sys::signal::{SigHandler, Signal, signal};
use nix::unistd::Pid;

/// Set in the copy of the test program that runs in a terminal
const IN_TERMINAL: &str = "WISSETTY_TEST_IN_TERMINAL";

/// Set in the copy of the test program that [`TestProgram`] starts
const PROGRAM_DIR: &str = "WISSETTY_TEST_PROGRAM_DIR";

/// Whether this is the copy that [`run_in_terminal`] started
pub fn is_in_terminal() -> bool {
    std::env::var_os(IN_TERMINAL).is_some()
}

/// Runs one test as the job of an interactive shell in a new terminal. Returns
/// the exit code that the shell reports, which is above 128 for a suspended
/// job.
///
/// # Arguments
/// * `test` - The name of the test with its modules
pub fn run_in_terminal(test: &str) -> anyhow::Result<String> {
    let pty = openpty(None, None)?;
    let mut command = Command::new("bash");
    command
        .args(["--norc", "-ic", r#""$0" --exact "$1"; echo "status=$?.""#])
        .arg(std::env::current_exe()?)
        .arg(test)
        .env(IN_TERMINAL, "1")
        .stdin(pty.slave.try_clone()?)
        .stdout(pty.slave.try_clone()?)
        .stderr(Stdio::from(pty.slave));
    // SAFETY: These functions may be called between fork and exec
    unsafe {
        command.pre_exec(|| {
            nix::unistd::setsid()?;
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop(command);

    let (sender, receiver) = mpsc::channel();
    let mut master = File::from(pty.master);
    std::thread::spawn(move || {
        let mut output = String::new();
        let mut buffer = [0; 4096];
        while let Ok(length @ 1..) = master.read(&mut buffer) {
            output.push_str(&buffer.get(..length).unwrap_or(&[]).to_str_lossy());
            let status = output
                .split_once("status=")
                .and_then(|(_, rest)| rest.split_once('.'));
            if let Some((status, _)) = status {
                let _ = sender.send(status.to_string());
                return;
            }
        }
    });
    let status = receiver.recv_timeout(Duration::from_secs(20));
    let _ = child.kill();
    child.wait()?;
    Ok(status?)
}

/// Copy of the test program that runs one test in a process of its own. It is
/// killed when this value is dropped.
pub struct TestProgram {
    child: Child,
    dir: tempfile::TempDir,
}

impl TestProgram {
    /// Returns the directory shared with the test that started this copy.
    /// Returns nothing if this is not a copy.
    pub fn dir() -> Option<PathBuf> {
        std::env::var_os(PROGRAM_DIR).map(PathBuf::from)
    }

    /// Starts a copy that runs only the given test.
    ///
    /// # Arguments
    /// * `test` - The name of the test with its modules
    pub fn spawn(test: &str) -> anyhow::Result<Self> {
        Self::spawn_ignoring(test, None)
    }

    /// Starts a copy that ignores a signal from the start, as `nohup` does.
    ///
    /// # Arguments
    /// * `test` - The name of the test with its modules
    /// * `ignored` - The signal
    pub fn spawn_ignoring(test: &str, ignored: Option<Signal>) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--exact", test])
            .env(PROGRAM_DIR, dir.path())
            .stdin(Stdio::null());
        // SAFETY: These functions may be called between fork and exec
        unsafe {
            command.pre_exec(move || {
                // The shell that runs the tests may ignore some of them
                for ending in [
                    Signal::SIGTERM,
                    Signal::SIGHUP,
                    Signal::SIGQUIT,
                    Signal::SIGINT,
                ] {
                    let handler = if ignored == Some(ending) {
                        SigHandler::SigIgn
                    } else {
                        SigHandler::SigDfl
                    };
                    signal(ending, handler)?;
                }
                // SIGQUIT writes no core dump. Zero would not prevent it if the
                // system passes core dumps to a program.
                let limit = libc::rlimit { rlim_cur: 1, rlim_max: 1 };
                if libc::setrlimit(libc::RLIMIT_CORE, &limit) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Self { child: command.spawn()?, dir })
    }

    /// Returns the directory shared with the copy.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Returns the process id of the copy.
    pub fn pid(&self) -> Pid {
        Pid::from_raw(self.child.id().cast_signed())
    }

    /// Waits a few seconds for the end of the copy.
    ///
    /// # Errors
    /// Returns an error if the copy does not end.
    pub async fn wait(&mut self) -> anyhow::Result<ExitStatus> {
        for _ in 0..1000 {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::bail!("The copy of the test program does not end")
    }
}

impl Drop for TestProgram {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Command that writes the id of a child process to a file and waits for it
pub fn command_with_child(pid_file: &Path) -> String {
    format!("sleep 60 & echo $! > '{}'; wait", pid_file.display())
}

/// Waits until the child process has written its id
pub async fn child_pid(pid_file: &Path) -> Pid {
    for _ in 0..1000 {
        let pid = std::fs::read_to_string(pid_file).unwrap_or_default();
        if let Ok(pid) = pid.trim().parse() {
            return Pid::from_raw(pid);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("The command did not write the id of its child process");
}

/// Whether a process runs. A killed process can stay as a zombie until it is
/// reaped, which does not count.
pub fn is_running(pid: Pid) -> bool {
    let state = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = state.stdout.to_str_lossy().trim().to_string();
    !state.is_empty() && !state.starts_with('Z')
}

/// Whether a process ends within a few seconds
pub async fn ends(pid: Pid) -> bool {
    let start = Instant::now();
    while is_running(pid) {
        if start.elapsed() > Duration::from_secs(3) {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    true
}
