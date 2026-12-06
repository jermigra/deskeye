use std::time::{Instant, SystemTime};

pub(crate) mod linux;

pub trait SuspendDetector: Send {
    fn observe(&mut self, monotonic: Instant, wall: SystemTime) -> bool;
}
