//! Native Windows suspend detection from unbiased and biased interrupt clocks.

use std::time::{Duration, Instant, SystemTime};

use super::{SuspendDetector, SuspendEvent};
use windows::Win32::System::WindowsProgramming::{
    QueryInterruptTimePrecise, QueryUnbiasedInterruptTimePrecise,
};

/// Allow for the small skew between the two consecutive native clock reads.
const MIN_SUSPEND_GAP_100NS: u64 = 10_000_000; // 1 second.

#[derive(Default)]
pub(crate) struct WindowsSuspendDetector {
    previous: Option<(u64, u64)>,
}

impl SuspendDetector for WindowsSuspendDetector {
    fn observe(&mut self, _monotonic: Instant, _wall: SystemTime) -> Option<SuspendEvent> {
        self.observe_ticks(unsafe { QueryInterruptTimePrecise() }, unsafe {
            QueryUnbiasedInterruptTimePrecise()
        })
    }
}

impl WindowsSuspendDetector {
    fn observe_ticks(&mut self, interrupt: u64, unbiased: u64) -> Option<SuspendEvent> {
        let previous = self.previous.replace((interrupt, unbiased));
        let (old_interrupt, old_unbiased) = previous?;
        let interrupt_delta = interrupt.checked_sub(old_interrupt)?;
        let unbiased_delta = unbiased.checked_sub(old_unbiased)?;
        let sleep_delta = interrupt_delta.checked_sub(unbiased_delta)?;
        (sleep_delta > MIN_SUSPEND_GAP_100NS).then(|| SuspendEvent {
            duration: Duration::from_nanos(sleep_delta.saturating_mul(100)),
            monotonic_includes_suspend: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_sleep_once_and_ignores_normal_progress() {
        let mut detector = WindowsSuspendDetector::default();
        assert_eq!(detector.observe_ticks(100, 100), None);
        assert_eq!(detector.observe_ticks(10_000_100, 10_000_100), None);
        assert_eq!(
            detector.observe_ticks(50_010_000, 10_010_000),
            Some(SuspendEvent {
                duration: Duration::from_secs(4),
                monotonic_includes_suspend: true,
            })
        );
        assert_eq!(detector.observe_ticks(60_010_000, 20_010_000), None);
    }

    #[test]
    fn ignores_small_skew_and_resets_after_anomalous_samples() {
        let mut detector = WindowsSuspendDetector::default();
        assert_eq!(detector.observe_ticks(100, 100), None);
        assert_eq!(detector.observe_ticks(10_000_100, 10_000_000), None);
        assert_eq!(detector.observe_ticks(9_000_000, 11_000_000), None);
        assert_eq!(detector.observe_ticks(19_000_000, 21_000_000), None);
    }
}
