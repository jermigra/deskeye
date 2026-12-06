use std::{io, time::Duration};

use x11rb::{
    connection::Connection, protocol::screensaver::ConnectionExt as _,
    rust_connection::RustConnection,
};

use super::ActivitySource;

pub(crate) struct X11ActivitySource {
    connection: RustConnection,
    root: u32,
}

impl X11ActivitySource {
    pub(crate) fn connect() -> io::Result<Self> {
        let (connection, screen_num) = x11rb::connect(None).map_err(|error| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                format!("could not connect to the X11 display: {error}"),
            )
        })?;
        let root = connection
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| io::Error::other("X11 display has no default screen"))?
            .root;
        connection
            .screensaver_query_version(1, 1)
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("X11 Screen Saver extension is unavailable: {error}"),
                )
            })?
            .reply()
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("X11 Screen Saver extension is unavailable: {error}"),
                )
            })?;
        Ok(Self { connection, root })
    }
}

impl ActivitySource for X11ActivitySource {
    fn idle_duration(&mut self) -> io::Result<Duration> {
        let info = self
            .connection
            .screensaver_query_info(self.root)
            .map_err(|error| {
                io::Error::other(format!("could not query X11 input idle time: {error}"))
            })?
            .reply()
            .map_err(|error| {
                io::Error::other(format!("could not query X11 input idle time: {error}"))
            })?;
        Ok(Duration::from_millis(u64::from(info.ms_since_user_input)))
    }
}
