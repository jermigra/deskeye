//! macOS keyboard and pointer idle time from the window server.

use std::{io, time::Duration};

use super::ActivitySource;

/// `kCGEventSourceStateCombinedSessionState`: input from every source in the
/// login session, like the X11 Screen Saver extension's idle counter.
const COMBINED_SESSION_STATE: i32 = 0;
/// `kCGAnyInputEventType`.
const ANY_INPUT_EVENT: u32 = !0;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(source_state: i32, event_type: u32) -> f64;
}

/// Needs no connection or privacy permission, so it never fails to start.
pub(crate) struct MacActivitySource;

impl ActivitySource for MacActivitySource {
    fn idle_duration(&mut self) -> io::Result<Duration> {
        // SAFETY: a pure query with constant, valid arguments.
        let seconds = unsafe {
            CGEventSourceSecondsSinceLastEventType(COMBINED_SESSION_STATE, ANY_INPUT_EVENT)
        };
        idle_from_seconds(seconds)
    }
}

fn idle_from_seconds(seconds: f64) -> io::Result<Duration> {
    // Not `f64::max`, which would turn NaN into zero instead of an error.
    let seconds = if seconds < 0.0 { 0.0 } else { seconds };
    Duration::try_from_secs_f64(seconds)
        .map_err(|error| io::Error::other(format!("could not read macOS input idle time: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_seconds_are_clamped_and_validated() {
        assert_eq!(idle_from_seconds(1.5).unwrap(), Duration::from_millis(1500));
        assert_eq!(idle_from_seconds(-3.0).unwrap(), Duration::ZERO);
        assert!(idle_from_seconds(f64::NAN).is_err());
    }

    #[test]
    fn window_server_reports_an_idle_time() {
        assert!(MacActivitySource.idle_duration().is_ok());
    }
}
