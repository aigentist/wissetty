use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Tells a running command whether its call is dropped because the time limit
/// is over, and not for another reason such as Ctrl+C. All clones share the
/// state.
#[derive(Clone, Debug, Default)]
pub struct TimeLimit(Arc<AtomicBool>);

impl TimeLimit {
    /// Marks the time limit as over.
    pub fn end(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Whether the time limit is over.
    pub fn is_over(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
