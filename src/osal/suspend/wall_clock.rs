use std::time::{Duration, Instant, SystemTime};

use super::SuspendDetector;

/// `Instant` excludes suspend time on both supported platforms (Linux
/// CLOCK_MONOTONIC, macOS CLOCK_UPTIME_RAW). A wall-clock jump can also
/// trigger this heuristic; it is not a native suspend/resume event source.
#[derive(Default)]
pub(crate) struct WallClockSuspendDetector {
    previous: Option<(Instant, SystemTime)>,
}

impl SuspendDetector for WallClockSuspendDetector {
    fn observe(&mut self, monotonic: Instant, wall: SystemTime) -> bool {
        let previous = self.previous.replace((monotonic, wall));
        if let Some((previous_mono, previous_wall)) = previous
            && let (Some(mono_delta), Ok(wall_delta)) = (
                monotonic.checked_duration_since(previous_mono),
                wall.duration_since(previous_wall),
            )
        {
            wall_delta > mono_delta + Duration::from_secs(10)
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    #[test]
    fn first_and_normal_samples_do_not_report_suspend() {
        let mut detector = WallClockSuspendDetector::default();
        let mono = Instant::now();
        assert!(!detector.observe(mono, UNIX_EPOCH));
        assert!(!detector.observe(
            mono + Duration::from_secs(5),
            UNIX_EPOCH + Duration::from_secs(5)
        ));
    }

    #[test]
    fn gap_must_exceed_ten_seconds_and_samples_advance() {
        for (wall_elapsed, expected) in [(10, false), (11, false), (12, true)] {
            let mut detector = WallClockSuspendDetector::default();
            let mono = Instant::now();
            let wall = UNIX_EPOCH;
            assert!(!detector.observe(mono, wall));
            let mono = mono + Duration::from_secs(1);
            let wall = wall + Duration::from_secs(wall_elapsed);
            assert_eq!(detector.observe(mono, wall), expected);
            assert!(
                !detector.observe(mono + Duration::from_secs(1), wall + Duration::from_secs(1))
            );
        }
    }

    #[test]
    fn backwards_wall_or_monotonic_samples_do_not_report_suspend() {
        let mono = Instant::now();
        let wall = UNIX_EPOCH + Duration::from_secs(100);
        let mut detector = WallClockSuspendDetector::default();
        assert!(!detector.observe(mono + Duration::from_secs(2), wall));
        assert!(!detector.observe(mono + Duration::from_secs(3), wall - Duration::from_secs(1)));
        assert!(!detector.observe(
            mono + Duration::from_secs(1),
            wall + Duration::from_secs(100)
        ));
        // Even invalid comparisons establish the next baseline, as before.
        assert!(!detector.observe(
            mono + Duration::from_secs(2),
            wall + Duration::from_secs(101)
        ));
    }
}
