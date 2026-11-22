//! Desktop-wide user activity detection.
//!
//! The provider boundary keeps platform-specific idle detection out of the
//! monitor and runtime. The current implementation uses XScreenSaver on X11;
//! a Wayland provider can be added without changing those consumers.

use std::{io, time::Duration};

use x11rb::{
    connection::Connection, protocol::screensaver::ConnectionExt as _,
    rust_connection::RustConnection,
};

pub trait ActivitySource: Send {
    /// Return the time since the last keyboard or pointer input.
    fn idle_duration(&mut self) -> io::Result<Duration>;
}

pub struct X11ActivitySource {
    connection: RustConnection,
    root: u32,
}

impl X11ActivitySource {
    pub fn connect() -> io::Result<Self> {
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
        let version = connection
            .screensaver_query_version(1, 1)
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("X11 Screen Saver extension is unavailable: {error}"),
                )
            })?;
        version.reply().map_err(|error| {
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
            })?;
        let idle_ms = info
            .reply()
            .map_err(|error| {
                io::Error::other(format!("could not query X11 input idle time: {error}"))
            })?
            .ms_since_user_input;
        Ok(Duration::from_millis(u64::from(idle_ms)))
    }
}
