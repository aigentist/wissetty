/// The query needs a Unix terminal, so there are never reports on this system.
#[derive(Default)]
pub struct StatusSupport;

impl StatusSupport {
    /// Does nothing, because the terminal cannot be asked.
    pub async fn ask(&mut self, _is_interrupt_handled: bool) {}
}

/// Does nothing, because there are no reports.
pub fn close_status(_is_failed: bool) {}
