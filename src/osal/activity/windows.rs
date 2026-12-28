//! Windows keyboard and pointer inactivity for the current login session.

use std::time::Duration;

use super::ActivitySource;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

pub(crate) struct WindowsActivitySource;

impl ActivitySource for WindowsActivitySource {
    fn idle_duration(&mut self) -> std::io::Result<Duration> {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..LASTINPUTINFO::default()
        };
        // SAFETY: `info` points to a writable LASTINPUTINFO with its size set.
        if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
            return Err(std::io::Error::last_os_error());
        }
        // Extend LASTINPUTINFO's wrapping 32-bit tick into the uptime epoch.
        let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        Ok(idle_from_ticks(now, info.dwTime))
    }
}

fn idle_from_ticks(now: u64, last_input: u32) -> Duration {
    const TICK_RANGE: u64 = 1_u64 << 32;
    const MAX_SMALL_FUTURE_SKEW: u64 = 1_000;
    let epoch = now & !(TICK_RANGE - 1);
    let mut last_input = (now & !(TICK_RANGE - 1)) | u64::from(last_input);
    if last_input > now {
        let ahead = last_input - now;
        if epoch == 0 || ahead <= MAX_SMALL_FUTURE_SKEW {
            return Duration::ZERO;
        }
        // After uptime wraps, a larger forward-looking low word is more
        // plausibly the last input from the preceding tick epoch.
        last_input = last_input.saturating_sub(TICK_RANGE);
    }
    Duration::from_millis(now.saturating_sub(last_input))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_current_session_idle_time() {
        assert_eq!(
            idle_from_ticks(20_000, 18_500),
            Duration::from_millis(1_500)
        );
        assert_eq!(idle_from_ticks(42, 42), Duration::ZERO);
    }

    #[test]
    fn handles_tick_count_wraparound() {
        assert_eq!(
            idle_from_ticks((1_u64 << 32) + 10, u32::MAX - 9),
            Duration::from_millis(20)
        );
    }

    #[test]
    fn clamps_anomalous_future_input_time() {
        assert_eq!(idle_from_ticks(1_000, 2_000), Duration::ZERO);
        assert_eq!(
            idle_from_ticks((1_u64 << 32) + 1_000, 2_000),
            Duration::ZERO
        );
    }

    #[test]
    fn represents_long_idle_intervals_across_uptime_wraps() {
        let thirty_days = 30 * 24 * 60 * 60 * 1000_u64;
        let now = (1_u64 << 32) + 10_000;
        let last = (now - thirty_days) as u32;
        assert_eq!(
            idle_from_ticks(now, last),
            Duration::from_millis(thirty_days)
        );
    }
}
