use std::time::{Duration, Instant};

use super::DeskPosition;

const UNCERTAIN_GRACE_PERIOD: Duration = Duration::from_secs(2);
pub(crate) const MAX_INTER_FRAME_GAP: Duration = Duration::from_secs(2);
const DIRECTION_REVERSAL_CONFIRMATION: Duration = Duration::from_secs(2);

/// Direction of scene motion in image coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionDirection {
    Up,
    Down,
}

impl MotionDirection {
    /// Convert vertical image motion into a desk position for an upright camera.
    /// In this coordinate system image y increases downward.
    pub fn resulting_position(self) -> DeskPosition {
        match self {
            Self::Down => DeskPosition::Standing,
            Self::Up => DeskPosition::Sitting,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionObservation {
    Direction(MotionDirection),
    Stable,
    Insufficient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionStatus {
    Observing,
    Moving(MotionDirection),
    WaitingForStability(MotionDirection),
    InsufficientEvidence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    pub from: DeskPosition,
    pub to: DeskPosition,
    pub direction: MotionDirection,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransitionProgress {
    pub candidate_direction: Option<MotionDirection>,
    pub motion_elapsed: Duration,
    pub stability_elapsed: Duration,
    pub uncertain_elapsed: Duration,
    pub last_reason: Option<TransitionReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionReason {
    DirectionStarted,
    DirectionReversed,
    StabilityStarted,
    UncertainEvidence,
    UncertainGapReset,
    MotionTooShort,
    Confirmed,
    PositionUnchanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EvidenceKind {
    Direction,
    OppositeDirection,
    Stable,
    Insufficient,
}

#[derive(Clone, Copy)]
struct ObservationContext {
    previous_evidence: Option<EvidenceKind>,
    elapsed: Duration,
    uncertain_started_at: Option<Instant>,
    uncertain_duration: Option<Duration>,
}

/// Requires sustained directional motion followed by further confirmation.
/// Confirmation can come from continued motion in the same direction or from
/// stability. Instants are injected so the state machine is deterministic in tests.
#[derive(Debug)]
pub struct TransitionDetector {
    minimum_motion: Duration,
    stability_duration: Duration,
    direction: Option<MotionDirection>,
    opposite_direction: Option<MotionDirection>,
    opposite_elapsed: Duration,
    stability_started_at: Option<Instant>,
    last_stable_at: Option<Instant>,
    uncertain_started_at: Option<Instant>,
    last_observation_at: Option<Instant>,
    last_evidence: Option<EvidenceKind>,
    motion_elapsed: Duration,
    stability_elapsed: Duration,
    stable_elapsed: Duration,
    last_reason: Option<TransitionReason>,
}

impl TransitionDetector {
    pub fn new(minimum_motion: Duration, stability_duration: Duration) -> Self {
        Self {
            minimum_motion,
            stability_duration,
            direction: None,
            opposite_direction: None,
            opposite_elapsed: Duration::ZERO,
            stability_started_at: None,
            last_stable_at: None,
            uncertain_started_at: None,
            last_observation_at: None,
            last_evidence: None,
            motion_elapsed: Duration::ZERO,
            stability_elapsed: Duration::ZERO,
            stable_elapsed: Duration::ZERO,
            last_reason: None,
        }
    }

    pub fn reset(&mut self) {
        self.direction = None;
        self.opposite_direction = None;
        self.opposite_elapsed = Duration::ZERO;
        self.stability_started_at = None;
        self.last_stable_at = None;
        self.uncertain_started_at = None;
        self.last_observation_at = None;
        self.last_evidence = None;
        self.motion_elapsed = Duration::ZERO;
        self.stability_elapsed = Duration::ZERO;
        self.stable_elapsed = Duration::ZERO;
        self.last_reason = None;
    }

    pub fn status(&self, _at: Instant) -> MotionStatus {
        match (self.direction, self.stability_started_at) {
            (Some(direction), Some(_)) => MotionStatus::WaitingForStability(direction),
            (Some(direction), None) if self.motion_elapsed >= self.minimum_motion => {
                MotionStatus::Moving(direction)
            }
            (Some(_), None) => MotionStatus::Observing,
            (None, _) => MotionStatus::Observing,
        }
    }

    pub fn progress(&self, at: Instant) -> TransitionProgress {
        TransitionProgress {
            candidate_direction: self.direction,
            motion_elapsed: self.motion_elapsed,
            stability_elapsed: self.stability_elapsed,
            uncertain_elapsed: self
                .uncertain_started_at
                .map(|started| at.saturating_duration_since(started))
                .unwrap_or_default(),
            last_reason: self.last_reason,
        }
    }

    pub fn observe(
        &mut self,
        observation: MotionObservation,
        at: Instant,
        current: DeskPosition,
    ) -> Option<Transition> {
        if self.last_observation_at.is_some_and(|previous| {
            at < previous || at.saturating_duration_since(previous) > MAX_INTER_FRAME_GAP
        }) {
            self.reset();
        }
        let previous_at = self.last_observation_at;
        let elapsed = previous_at
            .map(|previous| at.saturating_duration_since(previous))
            .unwrap_or_default();
        let uncertain_started_at = self.uncertain_started_at;
        let uncertain_duration =
            uncertain_started_at.map(|started| at.saturating_duration_since(started));
        let mut context = ObservationContext {
            previous_evidence: self.last_evidence,
            elapsed,
            uncertain_started_at,
            uncertain_duration,
        };
        self.last_reason = None;
        // Opposing direction must persist in real time before it reverses the
        // candidate. Uncertain or same-direction evidence cancels that timer.
        if self.opposite_direction.is_some()
            && !matches!(observation, MotionObservation::Direction(_))
        {
            self.opposite_direction = None;
            self.opposite_elapsed = Duration::ZERO;
            context.previous_evidence = Some(EvidenceKind::Insufficient);
        }
        match observation {
            MotionObservation::Direction(direction) => {
                self.observe_direction(direction, at, current, context)
            }
            MotionObservation::Stable => self.observe_stable(at, current, context),
            MotionObservation::Insufficient => self.observe_insufficient(at),
        }
    }

    fn observe_direction(
        &mut self,
        direction: MotionDirection,
        at: Instant,
        current: DeskPosition,
        mut context: ObservationContext,
    ) -> Option<Transition> {
        if self
            .uncertain_started_at
            .is_some_and(|started| at.saturating_duration_since(started) > UNCERTAIN_GRACE_PERIOD)
        {
            self.reset();
            self.last_reason = Some(TransitionReason::UncertainGapReset);
        }
        self.uncertain_started_at = None;

        if self.direction == Some(direction) && self.opposite_direction.is_some() {
            self.opposite_direction = None;
            self.opposite_elapsed = Duration::ZERO;
            context.previous_evidence = Some(EvidenceKind::Insufficient);
        } else if self.direction.is_some_and(|current| current != direction) {
            if self.opposite_direction == Some(direction) {
                if context.previous_evidence == Some(EvidenceKind::OppositeDirection) {
                    self.opposite_elapsed = self.opposite_elapsed.saturating_add(context.elapsed);
                }
                if self.opposite_elapsed >= DIRECTION_REVERSAL_CONFIRMATION {
                    self.last_reason = Some(TransitionReason::DirectionReversed);
                    self.direction = Some(direction);
                    self.opposite_direction = None;
                    self.opposite_elapsed = Duration::ZERO;
                    self.motion_elapsed = Duration::ZERO;
                    self.stability_elapsed = Duration::ZERO;
                    self.stable_elapsed = Duration::ZERO;
                    self.last_stable_at = None;
                    context.previous_evidence = Some(EvidenceKind::Insufficient);
                } else {
                    self.last_observation_at = Some(at);
                    self.last_evidence = Some(EvidenceKind::OppositeDirection);
                    return None;
                }
            } else {
                self.opposite_direction = Some(direction);
                self.opposite_elapsed = Duration::ZERO;
                self.last_observation_at = Some(at);
                self.last_evidence = Some(EvidenceKind::OppositeDirection);
                return None;
            }
        } else if self.direction.is_none() {
            self.last_reason = Some(TransitionReason::DirectionStarted);
            self.direction = Some(direction);
        }

        self.account_previous_evidence(context.previous_evidence, context.elapsed);
        self.stability_started_at = None;
        self.last_stable_at = None;
        self.stable_elapsed = Duration::ZERO;
        if self.stability_elapsed > Duration::ZERO {
            self.stability_started_at = Some(at);
        }
        self.last_observation_at = Some(at);
        self.last_evidence = Some(EvidenceKind::Direction);
        self.confirm_if_ready(direction, at, current)
    }

    fn observe_stable(
        &mut self,
        at: Instant,
        current: DeskPosition,
        context: ObservationContext,
    ) -> Option<Transition> {
        let Some(direction) = self.direction else {
            self.last_observation_at = Some(at);
            self.last_evidence = Some(EvidenceKind::Stable);
            return None;
        };
        self.uncertain_started_at = None;
        match context.previous_evidence {
            Some(EvidenceKind::Direction) => self.add_directional_time(context.elapsed),
            Some(EvidenceKind::Stable) => {
                self.stable_elapsed = self.stable_elapsed.saturating_add(context.elapsed);
                self.add_confirmation_time(context.elapsed);
            }
            Some(EvidenceKind::Insufficient)
                if context
                    .uncertain_duration
                    .is_some_and(|duration| duration <= UNCERTAIN_GRACE_PERIOD) =>
            {
                // Brief weak frames are common at low frame rates. Bridge only
                // the stable evidence on either side; the gap itself earns none.
                if let (Some(last_stable_at), Some(uncertain_started_at)) =
                    (self.last_stable_at, context.uncertain_started_at)
                {
                    let bridged = uncertain_started_at.saturating_duration_since(last_stable_at);
                    self.stable_elapsed = self.stable_elapsed.saturating_add(bridged);
                    self.add_confirmation_time(bridged);
                }
            }
            Some(EvidenceKind::Insufficient) | Some(EvidenceKind::OppositeDirection) | None => {}
        }
        if self.stability_started_at.is_none() {
            self.stability_started_at = Some(at);
            self.last_reason = Some(TransitionReason::StabilityStarted);
        }
        self.last_stable_at = Some(at);
        self.last_observation_at = Some(at);
        self.last_evidence = Some(EvidenceKind::Stable);
        if self.stable_elapsed >= self.stability_duration
            && self.motion_elapsed < self.minimum_motion
        {
            self.reset();
            self.last_reason = Some(TransitionReason::MotionTooShort);
            return None;
        }
        self.confirm_if_ready(direction, at, current)
    }

    fn observe_insufficient(&mut self, at: Instant) -> Option<Transition> {
        // Weak evidence neither advances motion nor stability. Retain a
        // candidate across short gaps, then discard it after the grace period.
        if self.direction.is_some() {
            let started = *self.uncertain_started_at.get_or_insert(at);
            self.last_reason = Some(TransitionReason::UncertainEvidence);
            if at.saturating_duration_since(started) > UNCERTAIN_GRACE_PERIOD {
                self.reset();
                self.last_reason = Some(TransitionReason::UncertainGapReset);
            }
        }
        self.last_observation_at = Some(at);
        self.last_evidence = Some(EvidenceKind::Insufficient);
        None
    }

    fn account_previous_evidence(
        &mut self,
        previous_evidence: Option<EvidenceKind>,
        elapsed: Duration,
    ) {
        match previous_evidence {
            Some(EvidenceKind::Direction) => self.add_directional_time(elapsed),
            Some(EvidenceKind::Stable) => self.add_confirmation_time(elapsed),
            _ => {}
        }
    }

    fn add_confirmation_time(&mut self, elapsed: Duration) {
        if self.motion_elapsed >= self.minimum_motion {
            self.stability_elapsed = self.stability_elapsed.saturating_add(elapsed);
        }
    }

    fn add_directional_time(&mut self, elapsed: Duration) {
        let motion_needed = self.minimum_motion.saturating_sub(self.motion_elapsed);
        let motion_added = elapsed.min(motion_needed);
        self.motion_elapsed = self.motion_elapsed.saturating_add(motion_added);
        if self.motion_elapsed >= self.minimum_motion {
            self.stability_elapsed = self
                .stability_elapsed
                .saturating_add(elapsed.saturating_sub(motion_added));
        }
    }

    fn confirm_if_ready(
        &mut self,
        direction: MotionDirection,
        _at: Instant,
        current: DeskPosition,
    ) -> Option<Transition> {
        if self.motion_elapsed < self.minimum_motion
            || self.stability_elapsed < self.stability_duration
        {
            return None;
        }
        let to = direction.resulting_position();
        self.reset();
        self.last_reason = Some(if to == current {
            TransitionReason::PositionUnchanged
        } else {
            TransitionReason::Confirmed
        });
        (to != current).then_some(Transition {
            from: current,
            to,
            direction,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> Instant {
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_secs(seconds)
    }

    fn at_duration(elapsed: Duration) -> Instant {
        at(0) + elapsed
    }

    fn detector() -> TransitionDetector {
        TransitionDetector::new(Duration::from_secs(4), Duration::from_secs(3))
    }

    #[test]
    fn sustained_rise_then_stability_confirms_standing() {
        let mut detector = detector();
        let current = DeskPosition::Sitting;
        for seconds in [0, 2] {
            assert_eq!(
                detector.observe(
                    MotionObservation::Direction(MotionDirection::Down),
                    at(seconds),
                    current
                ),
                None
            );
        }
        assert_eq!(detector.status(at(2)), MotionStatus::Observing);
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(4),
            current,
        );
        assert_eq!(
            detector.status(at(4)),
            MotionStatus::Moving(MotionDirection::Down)
        );
        assert_eq!(
            detector.observe(MotionObservation::Stable, at(5), current),
            None
        );
        detector.observe(MotionObservation::Stable, at(6), current);
        assert_eq!(
            detector.observe(MotionObservation::Stable, at(8), current),
            Some(Transition {
                from: DeskPosition::Sitting,
                to: DeskPosition::Standing,
                direction: MotionDirection::Down,
            })
        );
    }

    #[test]
    fn short_adjustment_does_not_confirm() {
        let mut detector = detector();
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(0),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(2),
            DeskPosition::Sitting,
        );
        assert_eq!(
            detector.observe(MotionObservation::Stable, at(3), DeskPosition::Sitting),
            None
        );
        assert_eq!(
            detector.status(at(3)),
            MotionStatus::WaitingForStability(MotionDirection::Down)
        );
        assert_eq!(
            detector.observe(MotionObservation::Stable, at(6), DeskPosition::Sitting),
            None
        );
        assert_eq!(detector.status(at(6)), MotionStatus::Observing);
    }

    #[test]
    fn reversal_restarts_motion_duration_and_gap_resets_candidate() {
        let mut detector = detector();
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(0),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(2),
            DeskPosition::Sitting,
        );
        assert_eq!(detector.status(at(2)), MotionStatus::Observing);
        detector.observe(
            MotionObservation::Insufficient,
            at(5),
            DeskPosition::Sitting,
        );
        assert_eq!(detector.status(at(5)), MotionStatus::Observing);
    }

    #[test]
    fn intermittent_still_and_uncertain_frames_do_not_erase_long_movement() {
        let mut detector = detector();
        for (seconds, observation) in [
            (0, MotionObservation::Direction(MotionDirection::Down)),
            (1, MotionObservation::Stable),
            (2, MotionObservation::Direction(MotionDirection::Down)),
            (3, MotionObservation::Insufficient),
            (4, MotionObservation::Direction(MotionDirection::Down)),
            (6, MotionObservation::Direction(MotionDirection::Down)),
            (7, MotionObservation::Direction(MotionDirection::Down)),
        ] {
            assert_eq!(
                detector.observe(observation, at(seconds), DeskPosition::Sitting),
                None
            );
        }
        assert_eq!(
            detector.observe(MotionObservation::Stable, at(8), DeskPosition::Sitting),
            None
        );
        detector.observe(MotionObservation::Stable, at(9), DeskPosition::Sitting);
        assert_eq!(
            detector.observe(MotionObservation::Stable, at(11), DeskPosition::Sitting),
            Some(Transition {
                from: DeskPosition::Sitting,
                to: DeskPosition::Standing,
                direction: MotionDirection::Down,
            })
        );
    }

    #[test]
    fn long_evidence_gap_discards_pending_transition() {
        let mut detector = detector();
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(0),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Insufficient,
            at(1),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Insufficient,
            at(4),
            DeskPosition::Sitting,
        );
        assert_eq!(detector.status(at(4)), MotionStatus::Observing);
    }

    #[test]
    fn uncertain_intervals_do_not_advance_motion_or_confirmation_before_minimum() {
        let mut detector = TransitionDetector::new(Duration::from_secs(4), Duration::from_secs(10));
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(0),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(1),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Insufficient,
            at(2),
            DeskPosition::Sitting,
        );
        assert_eq!(
            detector.progress(at(2)).last_reason,
            Some(TransitionReason::UncertainEvidence)
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(3),
            DeskPosition::Sitting,
        );
        assert_eq!(
            detector.progress(at(3)).motion_elapsed,
            Duration::from_secs(1)
        );
        detector.observe(MotionObservation::Stable, at(4), DeskPosition::Sitting);
        detector.observe(
            MotionObservation::Insufficient,
            at(5),
            DeskPosition::Sitting,
        );
        detector.observe(MotionObservation::Stable, at(6), DeskPosition::Sitting);
        assert_eq!(detector.progress(at(6)).stability_elapsed, Duration::ZERO);
        detector.observe(MotionObservation::Stable, at(7), DeskPosition::Sitting);
        assert_eq!(detector.progress(at(7)).stability_elapsed, Duration::ZERO);
    }

    #[test]
    fn brief_uncertain_gaps_bridge_stability_instead_of_restarting_it() {
        let mut detector = detector();
        let current = DeskPosition::Sitting;
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(0),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(2),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(4),
            current,
        );
        detector.observe(MotionObservation::Stable, at(5), current);
        detector.observe(MotionObservation::Insufficient, at(6), current);
        assert_eq!(
            detector.observe(MotionObservation::Stable, at(7), current),
            None
        );
        detector.observe(MotionObservation::Insufficient, at(8), current);
        assert_eq!(
            detector.observe(MotionObservation::Stable, at(9), current),
            Some(Transition {
                from: DeskPosition::Sitting,
                to: DeskPosition::Standing,
                direction: MotionDirection::Down,
            })
        );
    }

    #[test]
    fn a_direction_observed_after_a_long_gap_does_not_count_the_gap() {
        let mut detector = detector();
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(0),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Insufficient,
            at(3),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(3),
            DeskPosition::Sitting,
        );
        assert_eq!(detector.progress(at(3)).motion_elapsed, Duration::ZERO);
        assert_eq!(
            detector.progress(at(3)).last_reason,
            Some(TransitionReason::DirectionStarted)
        );
    }

    #[test]
    fn only_gaps_strictly_over_two_seconds_reset_motion_evidence() {
        for (gap, expected_motion) in [
            (Duration::from_millis(1999), Duration::from_millis(1999)),
            (Duration::from_secs(2), Duration::from_secs(2)),
            (Duration::from_millis(2001), Duration::ZERO),
        ] {
            let mut detector = detector();
            detector.observe(
                MotionObservation::Direction(MotionDirection::Down),
                at_duration(Duration::ZERO),
                DeskPosition::Sitting,
            );
            detector.observe(
                MotionObservation::Direction(MotionDirection::Down),
                at_duration(gap),
                DeskPosition::Sitting,
            );
            assert_eq!(
                detector.progress(at_duration(gap)).motion_elapsed,
                expected_motion,
                "gap {gap:?}"
            );
        }
    }

    #[test]
    fn a_long_gap_cannot_confirm_a_candidate_near_completion() {
        let mut detector = TransitionDetector::new(Duration::from_secs(2), Duration::from_secs(1));
        let current = DeskPosition::Sitting;
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at_duration(Duration::ZERO),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at_duration(Duration::from_secs(2)),
            current,
        );
        assert_eq!(
            detector
                .progress(at_duration(Duration::from_secs(2)))
                .motion_elapsed,
            Duration::from_secs(2)
        );

        assert_eq!(
            detector.observe(
                MotionObservation::Direction(MotionDirection::Down),
                at_duration(Duration::from_millis(4001)),
                current,
            ),
            None
        );
        assert_eq!(
            detector.progress(at_duration(Duration::from_millis(4001))),
            TransitionProgress {
                candidate_direction: Some(MotionDirection::Down),
                motion_elapsed: Duration::ZERO,
                stability_elapsed: Duration::ZERO,
                uncertain_elapsed: Duration::ZERO,
                last_reason: Some(TransitionReason::DirectionStarted),
            }
        );
    }

    #[test]
    fn out_of_order_observation_resets_pending_motion() {
        let mut detector = detector();
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(2),
            DeskPosition::Sitting,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(1),
            DeskPosition::Sitting,
        );
        assert_eq!(detector.progress(at(1)).motion_elapsed, Duration::ZERO);
        assert_eq!(
            detector.progress(at(1)).candidate_direction,
            Some(MotionDirection::Down)
        );
    }

    #[test]
    fn continued_same_direction_counts_toward_confirmation() {
        let mut detector = detector();
        let current = DeskPosition::Sitting;
        for seconds in [0, 2, 4, 6] {
            assert_eq!(
                detector.observe(
                    MotionObservation::Direction(MotionDirection::Down),
                    at(seconds),
                    current,
                ),
                None
            );
        }
        assert_eq!(
            detector.progress(at(6)).stability_elapsed,
            Duration::from_secs(2)
        );
        assert_eq!(
            detector.observe(
                MotionObservation::Direction(MotionDirection::Down),
                at(7),
                current,
            ),
            Some(Transition {
                from: DeskPosition::Sitting,
                to: DeskPosition::Standing,
                direction: MotionDirection::Down,
            })
        );
    }

    #[test]
    fn one_opposite_observation_pauses_but_preserves_candidate_evidence() {
        let mut detector = detector();
        let current = DeskPosition::Sitting;
        for (seconds, direction) in [
            (0, MotionDirection::Down),
            (2, MotionDirection::Down),
            (4, MotionDirection::Down),
        ] {
            detector.observe(
                MotionObservation::Direction(direction),
                at(seconds),
                current,
            );
        }
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(5),
            current,
        );
        assert_eq!(
            detector.progress(at(5)).motion_elapsed,
            Duration::from_secs(4)
        );
        assert_eq!(detector.progress(at(5)).stability_elapsed, Duration::ZERO);
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(6),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(8),
            current,
        );
        assert_eq!(
            detector.observe(
                MotionObservation::Direction(MotionDirection::Down),
                at(9),
                current,
            ),
            Some(Transition {
                from: DeskPosition::Sitting,
                to: DeskPosition::Standing,
                direction: MotionDirection::Down,
            })
        );
    }

    #[test]
    fn sustained_opposite_observations_switch_direction_and_reset_credit() {
        let mut detector = detector();
        let current = DeskPosition::Sitting;
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(0),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(2),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(4),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(5),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(6),
            current,
        );
        assert_eq!(
            detector.progress(at(6)).candidate_direction,
            Some(MotionDirection::Down)
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(8),
            current,
        );
        assert_eq!(
            detector.progress(at(8)).candidate_direction,
            Some(MotionDirection::Up)
        );
        assert_eq!(detector.progress(at(8)).motion_elapsed, Duration::ZERO);
        assert_eq!(detector.progress(at(8)).stability_elapsed, Duration::ZERO);
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(10),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(12),
            current,
        );
        assert_eq!(
            detector.progress(at(12)).motion_elapsed,
            Duration::from_secs(4)
        );
    }

    #[test]
    fn reversal_requires_two_seconds_of_opposing_evidence_not_two_samples() {
        let mut detector = detector();
        let current = DeskPosition::Sitting;
        detector.observe(
            MotionObservation::Direction(MotionDirection::Down),
            at(0),
            current,
        );
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(1),
            current,
        );

        for milliseconds in [1250, 1500, 1750, 2000, 2250, 2500, 2750] {
            detector.observe(
                MotionObservation::Direction(MotionDirection::Up),
                at_duration(Duration::from_millis(milliseconds)),
                current,
            );
            assert_eq!(
                detector
                    .progress(at_duration(Duration::from_millis(milliseconds)))
                    .candidate_direction,
                Some(MotionDirection::Down),
                "reversal was accepted too early at {milliseconds}ms"
            );
        }
        detector.observe(
            MotionObservation::Direction(MotionDirection::Up),
            at(3),
            current,
        );
        assert_eq!(
            detector.progress(at(3)).candidate_direction,
            Some(MotionDirection::Up)
        );
        assert_eq!(detector.progress(at(3)).motion_elapsed, Duration::ZERO);
        assert_eq!(
            detector.progress(at(3)).last_reason,
            Some(TransitionReason::DirectionReversed)
        );
    }
}
