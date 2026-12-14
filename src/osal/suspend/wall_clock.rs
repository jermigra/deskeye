use std::time::{Duration, Instant, SystemTime};

use super::{SuspendDetector, SuspendEvent};

/// Wall-clock heuristic for Linux and macOS. `Instant` excludes suspend time
/// on those platforms. A positive wall-clock adjustment can also look like
/// suspend; Windows uses its native interrupt-time clocks instead.
#[derive(Default)]
pub(crate) struct WallClockSuspendDetector {
    previous: Option<(Instant, SystemTime)>,
}

impl SuspendDetector for WallClockSuspendDetector {
    fn observe(&mut self, monotonic: Instant, wall: SystemTime) -> Option<SuspendEvent> {
        let previous = self.previous.replace((monotonic, wall));
        if let Some((previous_mono, previous_wall)) = previous
            && let (Some(mono_delta), Ok(wall_delta)) = (
                monotonic.checked_duration_since(previous_mono),
                wall.duration_since(previous_wall),
            )
        {
            wall_delta
                .checked_sub(mono_delta)
                .filter(|gap| *gap > Duration::from_secs(10))
                .map(|duration| SuspendEvent {
                    duration,
                    monotonic_includes_suspend: false,
                })
        } else {
            None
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
        assert_eq!(detector.observe(mono, UNIX_EPOCH), None);
        assert_eq!(
            detector.observe(
                mono + Duration::from_secs(5),
                UNIX_EPOCH + Duration::from_secs(5)
            ),
            None
        );
    }

    #[test]
    fn gap_must_exceed_ten_seconds_and_samples_advance() {
        for (wall_elapsed, expected) in
            [(10, None), (11, None), (12, Some(Duration::from_secs(11)))]
        {
            let mut detector = WallClockSuspendDetector::default();
            let mono = Instant::now();
            let wall = UNIX_EPOCH;
            assert_eq!(detector.observe(mono, wall), None);
            let mono = mono + Duration::from_secs(1);
            let wall = wall + Duration::from_secs(wall_elapsed);
            assert_eq!(
                detector.observe(mono, wall).map(|event| event.duration),
                expected
            );
            assert_eq!(
                detector.observe(mono + Duration::from_secs(1), wall + Duration::from_secs(1)),
                None
            );
        }
    }

    #[test]
    fn backwards_wall_or_monotonic_samples_do_not_report_suspend() {
        let mono = Instant::now();
        let wall = UNIX_EPOCH + Duration::from_secs(100);
        let mut detector = WallClockSuspendDetector::default();
        assert_eq!(detector.observe(mono + Duration::from_secs(2), wall), None);
        assert_eq!(
            detector.observe(mono + Duration::from_secs(3), wall - Duration::from_secs(1)),
            None
        );
        assert_eq!(
            detector.observe(
                mono + Duration::from_secs(1),
                wall + Duration::from_secs(100)
            ),
            None
        );
        // Even invalid comparisons establish the next baseline, as before.
        assert_eq!(
            detector.observe(
                mono + Duration::from_secs(2),
                wall + Duration::from_secs(101)
            ),
            None
        );
    }
}
