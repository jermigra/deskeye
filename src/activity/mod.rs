//! Compatibility facade for the OSAL activity provider.

pub use crate::osal::activity::ActivitySource;
use std::io;

/// Connect to the currently supported desktop activity backend (Linux/X11).
pub fn default_source() -> io::Result<Box<dyn ActivitySource>> {
    crate::osal::activity_source()
}
