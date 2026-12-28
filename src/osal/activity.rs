use std::{io, time::Duration};

#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "windows")]
pub(crate) mod windows;
#[cfg(target_os = "linux")]
use std::{env, ffi::OsStr};
#[cfg(target_os = "linux")]
pub(crate) mod mutter;
#[cfg(target_os = "linux")]
pub(crate) mod wayland;
#[cfg(target_os = "linux")]
pub(crate) mod x11;

pub trait ActivitySource: Send {
    fn idle_duration(&mut self) -> io::Result<Duration>;
}

#[cfg(target_os = "linux")]
pub(crate) fn connect() -> io::Result<Box<dyn ActivitySource>> {
    match activity_session(
        env::var("XDG_SESSION_TYPE").ok().as_deref(),
        env::var_os("WAYLAND_DISPLAY").as_deref(),
        env::var_os("DISPLAY").as_deref(),
    ) {
        ActivitySession::Wayland => wayland_activity_source(),
        ActivitySession::X11 => x11::X11ActivitySource::connect()
            .map(|source| Box::new(source) as Box<dyn ActivitySource>),
        ActivitySession::Unknown => Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "could not detect an X11 or Wayland session for activity detection",
        )),
    }
}

#[cfg(target_os = "linux")]
fn wayland_activity_source() -> io::Result<Box<dyn ActivitySource>> {
    match mutter::MutterActivitySource::connect() {
        Ok(source) => Ok(Box::new(source)),
        Err(mutter_error) => wayland::WaylandActivitySource::connect()
            .map(|source| Box::new(source) as Box<dyn ActivitySource>)
            .map_err(|wayland_error| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!(
                        "Wayland idle detection is unavailable (Mutter D-Bus: {mutter_error}; ext-idle-notify-v1: {wayland_error})"
                    ),
                )
            }),
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum ActivitySession {
    Wayland,
    X11,
    Unknown,
}

#[cfg(target_os = "linux")]
fn activity_session(
    session_type: Option<&str>,
    wayland_display: Option<&OsStr>,
    x11_display: Option<&OsStr>,
) -> ActivitySession {
    match session_type {
        Some("wayland") => return ActivitySession::Wayland,
        Some("x11") => return ActivitySession::X11,
        _ => {}
    }
    if wayland_display.is_some() {
        ActivitySession::Wayland
    } else if x11_display.is_some() {
        ActivitySession::X11
    } else {
        ActivitySession::Unknown
    }
}

#[cfg(all(test, target_os = "linux"))]
mod activity_session_tests {
    use super::{ActivitySession, activity_session};
    use std::ffi::OsStr;

    #[test]
    fn explicit_session_type_takes_precedence_over_display_variables() {
        assert_eq!(
            activity_session(Some("wayland"), None, Some(OsStr::new(":0"))),
            ActivitySession::Wayland
        );
        assert_eq!(
            activity_session(Some("x11"), Some(OsStr::new("wayland-0")), None),
            ActivitySession::X11
        );
    }

    #[test]
    fn display_variables_identify_sessions_when_session_type_is_missing() {
        assert_eq!(
            activity_session(None, Some(OsStr::new("wayland-0")), Some(OsStr::new(":0"))),
            ActivitySession::Wayland
        );
        assert_eq!(
            activity_session(None, None, Some(OsStr::new(":0"))),
            ActivitySession::X11
        );
        assert_eq!(activity_session(None, None, None), ActivitySession::Unknown);
    }
}
