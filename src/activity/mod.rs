//! Platform-specific desktop activity providers.

mod x11;

use std::{io, time::Duration};

pub use x11::X11ActivitySource;

pub trait ActivitySource: Send {
    fn idle_duration(&mut self) -> io::Result<Duration>;
}
