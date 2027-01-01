use std::io::IsTerminal;

/// Returns whether the user can read and write in the terminal of this program.
pub fn is_terminal() -> bool {
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
}

/// Forgets the keys that the user pressed and nothing has read yet.
pub fn discard_typed_keys() {
    #[cfg(unix)]
    {
        use nix::sys::termios::{FlushArg, tcflush};
        if let Err(error) = tcflush(std::io::stdin(), FlushArg::TCIFLUSH) {
            tracing::debug!(%error, "Typed keys are not discarded");
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            FlushConsoleInputBuffer, GetStdHandle, STD_INPUT_HANDLE,
        };
        // SAFETY: both functions accept every value of the handle
        unsafe { FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE)) };
    }
}
