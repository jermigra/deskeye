//! Platform-specific desktop activity providers.

mod x11;

use std::{io, time::Duration};

pub use x11::X11ActivitySource;

pub trait ActivitySource: Send {
    fn idle_duration(&mut self) -> io::Result<Duration>;
}

/// Connect to the currently supported desktop activity backend (Linux/X11).
pub fn default_source() -> io::Result<Box<dyn ActivitySource>> {
    X11ActivitySource::connect().map(|source| Box::new(source) as Box<dyn ActivitySource>)
}
