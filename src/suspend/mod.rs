//! Compatibility facade for the OSAL suspend detector.

pub use crate::osal::suspend::SuspendDetector;

pub fn default_detector() -> Box<dyn SuspendDetector> {
    crate::osal::suspend_detector()
}
