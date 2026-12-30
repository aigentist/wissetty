use std::sync::atomic::{AtomicBool, Ordering};

/// [`end_on_signals`] was called. Signal handlers belong to the whole process.
static STARTED: AtomicBool = AtomicBool::new(false);

/// Stops the commands without a terminal when a signal ends this program, which
/// is needed because the terminal does not send them its signals. Handles
/// SIGTERM, SIGHUP and SIGQUIT: calls
/// [`stop_detached_commands`](crate::stop_detached_commands) and `clean_up`,
/// then ends the program with the same signal, so its exit status is the one of
/// a program without this function. A signal that is ignored, for example
/// because of `nohup`, stays ignored.
///
/// The signals are handled when this function returns, until the program ends.
/// Only the first call has an effect. Does nothing on Windows.
///
/// # Arguments
/// * `is_interrupt_handled` - Whether SIGINT ends the program in the same way.
///   Must be false if other code reacts to Ctrl+C.
/// * `clean_up` - Restores the terminal. Runs on a thread of its own and must
///   not wait for the async runtime.
pub fn end_on_signals(is_interrupt_handled: bool, clean_up: fn()) {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }

    #[cfg(unix)]
    if let Err(error) = unix::start(is_interrupt_handled, clean_up) {
        tracing::error!(error = ?error, "Signals end the program without a clean-up");
    }
    #[cfg(not(unix))]
    let _ = (is_interrupt_handled, clean_up);
}

#[cfg(unix)]
mod unix {
    use std::mem::MaybeUninit;
    use std::sync::mpsc;

    use anyhow::Context;
    use futures::future::select_all;
    use nix::libc;
    use nix::sys::signal::{SigHandler, Signal, raise, signal};
    use tokio::signal::unix::SignalKind;

    /// Starts the thread that waits for the signals, and returns when it does.
    ///
    /// This is a thread with a small runtime of its own instead of a task of
    /// the main runtime. A task would not run while all workers are blocked,
    /// and it would be gone when the main runtime shuts down. The shutdown
    /// waits for a question in `spawn_blocking`, and as the handlers stay
    /// installed, no signal could end the program then.
    pub fn start(is_interrupt_handled: bool, clean_up: fn()) -> anyhow::Result<()> {
        let mut signals = vec![Signal::SIGTERM, Signal::SIGHUP, Signal::SIGQUIT];
        if is_interrupt_handled {
            signals.push(Signal::SIGINT);
        }
        signals.retain(|signal| !is_ignored(*signal));
        if signals.is_empty() {
            return Ok(());
        }

        let (ready, is_ready) = mpsc::channel();
        std::thread::Builder::new()
            .name("end-signals".to_string())
            .spawn(move || {
                let result = wait_for(&signals, || {
                    let _ = ready.send(Ok(()));
                });
                match result {
                    Ok(signal) => {
                        crate::stop_detached_commands();
                        clean_up();
                        end_with(signal);
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                }
            })?;
        is_ready.recv().context("The signal thread has ended")?
    }

    /// Waits for the first of the signals.
    ///
    /// # Arguments
    /// * `on_ready` - Called when the signals are handled.
    fn wait_for(signals: &[Signal], on_ready: impl FnOnce()) -> anyhow::Result<Signal> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()?;
        runtime.block_on(async {
            let mut streams = Vec::new();
            for signal in signals {
                let kind = SignalKind::from_raw(*signal as libc::c_int);
                streams.push((*signal, tokio::signal::unix::signal(kind)?));
            }
            on_ready();

            let received = streams.iter_mut().map(|(signal, stream)| {
                Box::pin(async move {
                    stream.recv().await;
                    *signal
                })
            });
            Ok(select_all(received).await.0)
        })
    }

    fn is_ignored(signal: Signal) -> bool {
        let mut action = MaybeUninit::<libc::sigaction>::zeroed();
        // SAFETY: Only reads the current action. All bytes zero is a valid
        // value of the structure.
        unsafe {
            libc::sigaction(signal as libc::c_int, std::ptr::null(), action.as_mut_ptr()) == 0
                && action.assume_init().sa_sigaction == libc::SIG_IGN
        }
    }

    /// Ends this program with the default action of a signal.
    fn end_with(ending: Signal) {
        // SAFETY: The default action is no handler, so there is nothing that
        // could be called at a wrong time
        let _ = unsafe { signal(ending, SigHandler::SigDfl) };
        let _ = raise(ending);
        // Reached only as the first process of a container, which the system
        // does not end with a default action
        std::process::exit(128 + ending as i32);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::Write;
    use std::os::unix::process::ExitStatusExt;
    use std::time::Duration;

    use nix::sys::signal::{Signal, kill};
    use pretty_assertions::assert_eq;
    use tokio::process::Command;

    use super::*;
    use crate::process_tree::DetachedChild;
    use crate::test_process::{TestProgram, child_pid, command_with_child, ends};

    fn write_clean_up(name: &str) {
        let path = TestProgram::dir().unwrap().join("clean_up");
        let mut file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(name.as_bytes()).unwrap();
    }

    fn first_clean_up() {
        write_clean_up("first");
    }

    fn second_clean_up() {
        write_clean_up("second");
    }

    /// Calls the function twice, starts a command and blocks the only thread of
    /// the runtime
    async fn run_program(is_interrupt_handled: bool) {
        let pid_file = TestProgram::dir().unwrap().join("pid");
        end_on_signals(is_interrupt_handled, first_clean_up);
        end_on_signals(true, second_clean_up);
        let mut command = Command::new("bash");
        command.args(["-c", &command_with_child(&pid_file)]);
        let _command = DetachedChild::spawn(&mut command).unwrap();

        std::thread::sleep(Duration::from_secs(30));
    }

    /// Returns the signal that ended the program, the clean-up that ran, and
    /// whether the processes of the command have ended
    async fn end_program(
        mut program: TestProgram,
        signal: Signal,
    ) -> (Option<Signal>, String, bool) {
        let child = child_pid(&program.path().join("pid")).await;
        kill(program.pid(), signal).unwrap();
        let status = program.wait().await.unwrap();
        let ended_by = status
            .signal()
            .and_then(|signal| Signal::try_from(signal).ok());
        let clean_up = std::fs::read_to_string(program.path().join("clean_up")).unwrap_or_default();
        let has_ended = ends(child).await;
        if !has_ended {
            let _ = kill(child, Signal::SIGKILL);
        }
        (ended_by, clean_up, has_ended)
    }

    #[tokio::test]
    async fn test_signals_stop_commands_and_keep_the_exit_status() {
        if TestProgram::dir().is_some() {
            return run_program(true).await;
        }
        let fixture = [
            Signal::SIGTERM,
            Signal::SIGHUP,
            Signal::SIGQUIT,
            Signal::SIGINT,
        ];

        let mut actual = Vec::new();
        for signal in fixture {
            let program = TestProgram::spawn(
                "end_signals::tests::test_signals_stop_commands_and_keep_the_exit_status",
            )
            .unwrap();
            actual.push(end_program(program, signal).await);
        }

        let expected = fixture
            .map(|signal| (Some(signal), "first".to_string(), true))
            .to_vec();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_interrupt_is_left_to_other_code() {
        if TestProgram::dir().is_some() {
            return run_program(false).await;
        }
        let fixture =
            TestProgram::spawn("end_signals::tests::test_interrupt_is_left_to_other_code").unwrap();

        let actual = end_program(fixture, Signal::SIGINT).await;

        // Nothing stops the command here, only the default action runs
        let expected = (Some(Signal::SIGINT), String::new(), false);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_ignored_signal_stays_ignored() {
        if TestProgram::dir().is_some() {
            return run_program(true).await;
        }
        let fixture = TestProgram::spawn_ignoring(
            "end_signals::tests::test_ignored_signal_stays_ignored",
            Some(Signal::SIGHUP),
        )
        .unwrap();
        child_pid(&fixture.path().join("pid")).await;

        kill(fixture.pid(), Signal::SIGHUP).unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;

        assert!(!fixture.path().join("clean_up").exists());
        let actual = end_program(fixture, Signal::SIGTERM).await;
        let expected = (Some(Signal::SIGTERM), "first".to_string(), true);
        assert_eq!(actual, expected);
    }
}
