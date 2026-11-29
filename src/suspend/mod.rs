//! Suspend-gap detection, separate from history's policy for handling a gap.

mod linux;

use std::time::{Instant, SystemTime};

pub trait SuspendDetector: Send {
    /// Observe a clock pair and report whether a suspend gap was detected.
    fn observe(&mut self, monotonic: Instant, wall: SystemTime) -> bool;
}

pub fn default_detector() -> Box<dyn SuspendDetector> {
    Box::new(linux::LinuxSuspendDetector::default())
}
