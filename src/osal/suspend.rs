use std::time::{Duration, Instant, SystemTime};

pub(crate) mod wall_clock;
#[cfg(target_os = "windows")]
pub(crate) mod windows;

pub trait SuspendDetector: Send {
    /// Returns a resume event, including whether this platform's monotonic
    /// clock counted the suspended interval.
    fn observe(&mut self, monotonic: Instant, wall: SystemTime) -> Option<SuspendEvent>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuspendEvent {
    pub duration: Duration,
    pub monotonic_includes_suspend: bool,
}
