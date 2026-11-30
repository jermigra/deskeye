use std::{io, time::Duration};

pub(crate) mod x11;

pub trait ActivitySource: Send {
    fn idle_duration(&mut self) -> io::Result<Duration>;
}
