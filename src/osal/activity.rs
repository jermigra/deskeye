use std::{io, time::Duration};

#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "windows")]
pub(crate) mod windows;
#[cfg(target_os = "linux")]
pub(crate) mod x11;

pub trait ActivitySource: Send {
    fn idle_duration(&mut self) -> io::Result<Duration>;
}
