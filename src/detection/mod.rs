//! Adapter between engine-level optical flow and application transition rules.

use std::time::{Duration, Instant};

use deskeye_engine::{MotionEstimate, MotionSource, SparseMotionTracker, TrackRejections};
use opencv::{core::Mat, prelude::MatTraitConst};

use crate::domain::{
    DeskPosition, MAX_INTER_FRAME_GAP, MotionDirection, MotionObservation, MotionStatus,
    Transition, TransitionDetector, TransitionProgress,
};

const MIN_DIRECTIONAL_TRACKS: usize = 8;
const MIN_DIRECTIONAL_REGIONS: usize = 3;
const MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX: f64 = 0.30;
const MIN_DIRECTIONAL_SPEED_PX_PER_SEC: f64 = 0.45;
const STATIONARY_SPEED_THRESHOLD_PX_PER_SEC: f64 = 0.20;
const MIN_DIRECTIONAL_PHASE_AGREEMENT: f64 = 2.0 / 3.0;

/// Stateful motion and transition pipeline shared by live capture and video replay.
pub struct DetectionSession {
    tracker: SparseMotionTracker,
    transition: TransitionDetector,
    last_processed_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionObservation {
    pub frame_dimensions: (i32, i32),
    pub evidence: MotionEvidence,
    pub status: MotionStatus,
    pub progress: TransitionProgress,
    pub transition: Option<Transition>,
}

impl DetectionSession {
    pub fn new(minimum_motion: Duration, stability: Duration) -> Self {
        Self {
            tracker: SparseMotionTracker::default(),
            transition: TransitionDetector::new(minimum_motion, stability),
            last_processed_at: None,
        }
    }

    pub fn reset(&mut self) {
        self.tracker.reset();
        self.transition.reset();
        self.last_processed_at = None;
    }

    /// Replaces transition rules without discarding the optical-flow baseline.
    pub fn set_transition_settings(&mut self, minimum_motion: Duration, stability: Duration) {
        self.transition = TransitionDetector::new(minimum_motion, stability);
    }

    pub fn process(
        &mut self,
        frame: &Mat,
        at: Instant,
        current_position: DeskPosition,
    ) -> opencv::Result<SessionObservation> {
        let size = frame.size()?;
        let gap_requires_reset = self.last_processed_at.is_some_and(|previous| {
            at < previous || at.saturating_duration_since(previous) > MAX_INTER_FRAME_GAP
        });
        if gap_requires_reset {
            self.tracker.reset();
            self.transition.reset();
        }
        let evidence = MotionEvidence::from(self.tracker.update(frame, at)?);
        self.last_processed_at = Some(at);
        let transition = self
            .transition
            .observe(evidence.observation, at, current_position);
        let status = match evidence.observation {
            MotionObservation::Direction(direction) => MotionStatus::Moving(direction),
            MotionObservation::Stable => self.transition.status(at),
            MotionObservation::Insufficient => MotionStatus::InsufficientEvidence,
        };
        Ok(SessionObservation {
            frame_dimensions: (size.width, size.height),
            evidence,
            status,
            progress: self.transition.progress(at),
            transition,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionEvidence {
    pub observation: MotionObservation,
    pub reason: MotionReason,
    pub raw_moving: Option<bool>,
    pub source: MotionSource,
    pub sparse_moving: Option<bool>,
    pub phase_moving: Option<bool>,
    pub vertical_shift: Option<f64>,
    pub sparse_vertical_shift: Option<f64>,
    pub phase_vertical_shift: Option<f64>,
    pub phase_response: Option<f64>,
    pub phase_frame_span: usize,
    pub adjacent_duration: Option<Duration>,
    pub phase_duration: Option<Duration>,
    pub measurement_duration: Option<Duration>,
    pub phase_accumulated_duration: Option<Duration>,
    pub phase_regions: usize,
    pub phase_consensus_regions: usize,
    pub phase_agreement: Option<f64>,
    pub sparse_moving_fraction: Option<f64>,
    pub sparse_stationary_fraction: Option<f64>,
    pub sparse_direction_agreement: Option<f64>,
    pub valid_tracks: usize,
    pub supporting_regions: usize,
    pub spatial_coverage: f64,
    pub rejected: TrackRejections,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionReason {
    EngineMoving,
    SupportedDirectionalShift,
    EngineStationary,
    TooFewTracks,
    TooFewRegions,
    AmbiguousFlow,
    PhaseCorrelation,
}

impl From<MotionEstimate> for MotionEvidence {
    fn from(estimate: MotionEstimate) -> Self {
        let phase_supported = matches!(
            estimate.source,
            MotionSource::PhaseCorrelation | MotionSource::Combined
        ) && estimate.phase_consensus_regions >= MIN_DIRECTIONAL_REGIONS
            && estimate
                .phase_agreement
                .is_some_and(|agreement| agreement >= MIN_DIRECTIONAL_PHASE_AGREEMENT);
        let sparse_supported = matches!(
            estimate.source,
            MotionSource::SparseFlow | MotionSource::Combined
        ) && estimate.valid_tracks >= MIN_DIRECTIONAL_TRACKS
            && estimate.supporting_regions >= MIN_DIRECTIONAL_REGIONS
            && estimate
                .sparse_direction_agreement
                .is_some_and(|agreement| agreement >= 0.60);
        let temporally_confirmed_shift = estimate
            .phase_accumulated_dy
            .zip(estimate.phase_accumulated_duration)
            .filter(|(dy, duration)| {
                dy.is_finite()
                    && dy.abs()
                        >= MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX
                            .max(MIN_DIRECTIONAL_SPEED_PX_PER_SEC * duration.as_secs_f64())
            })
            .map(|(dy, _)| dy);
        let current_shift = estimate
            .dy
            .filter(|dy| dy.is_finite() && dy.abs() >= MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX);
        let direction = if estimate.moving == Some(true) {
            current_shift
                .or_else(|| {
                    sparse_supported
                        .then_some(estimate.sparse_dy)
                        .flatten()
                        .filter(|dy| {
                            dy.is_finite() && dy.abs() >= MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX
                        })
                })
                .or_else(|| {
                    phase_supported
                        .then_some(temporally_confirmed_shift)
                        .flatten()
                })
        } else {
            None
        };
        let (observation, reason) = match (direction, estimate.moving, estimate.source) {
            (Some(dy), _, MotionSource::PhaseCorrelation) => {
                (direction_observation(dy), MotionReason::PhaseCorrelation)
            }
            (Some(dy), _, MotionSource::SparseFlow) => {
                (direction_observation(dy), MotionReason::EngineMoving)
            }
            (Some(dy), _, MotionSource::Combined) => (
                direction_observation(dy),
                MotionReason::SupportedDirectionalShift,
            ),
            (Some(_), _, MotionSource::Unavailable) => {
                (MotionObservation::Insufficient, MotionReason::AmbiguousFlow)
            }
            (None, Some(false), source)
                if source != MotionSource::Unavailable
                    && estimate.dy.is_none_or(|dy| {
                        dy.abs() <= stationary_displacement_threshold(estimate.measurement_duration)
                    }) =>
            {
                (MotionObservation::Stable, MotionReason::EngineStationary)
            }
            (None, Some(false), _) => {
                (MotionObservation::Insufficient, MotionReason::AmbiguousFlow)
            }
            (None, _, _)
                if estimate.valid_tracks < MIN_DIRECTIONAL_TRACKS
                    && estimate.phase_consensus_regions < MIN_DIRECTIONAL_REGIONS =>
            {
                (MotionObservation::Insufficient, MotionReason::TooFewTracks)
            }
            (None, _, _)
                if estimate.supporting_regions < MIN_DIRECTIONAL_REGIONS
                    && estimate.phase_consensus_regions < MIN_DIRECTIONAL_REGIONS =>
            {
                (MotionObservation::Insufficient, MotionReason::TooFewRegions)
            }
            (None, _, _) => (MotionObservation::Insufficient, MotionReason::AmbiguousFlow),
        };
        Self {
            observation,
            reason,
            raw_moving: estimate.moving,
            source: estimate.source,
            sparse_moving: estimate.sparse_moving,
            phase_moving: estimate.phase_moving,
            vertical_shift: estimate.dy,
            sparse_vertical_shift: estimate.sparse_dy,
            phase_vertical_shift: estimate.phase_dy,
            phase_response: estimate.phase_response,
            phase_frame_span: estimate.phase_frame_span,
            adjacent_duration: estimate.adjacent_duration,
            phase_duration: estimate.phase_duration,
            measurement_duration: estimate.measurement_duration,
            phase_accumulated_duration: estimate.phase_accumulated_duration,
            phase_regions: estimate.phase_regions,
            phase_consensus_regions: estimate.phase_consensus_regions,
            phase_agreement: estimate.phase_agreement,
            sparse_moving_fraction: estimate.sparse_moving_fraction,
            sparse_stationary_fraction: estimate.sparse_stationary_fraction,
            sparse_direction_agreement: estimate.sparse_direction_agreement,
            valid_tracks: estimate.valid_tracks,
            supporting_regions: estimate.supporting_regions,
            spatial_coverage: estimate.spatial_coverage,
            rejected: estimate.rejected,
        }
    }
}

fn stationary_displacement_threshold(duration: Option<Duration>) -> f64 {
    MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX.max(
        STATIONARY_SPEED_THRESHOLD_PX_PER_SEC
            * duration.unwrap_or(Duration::from_secs(1)).as_secs_f64(),
    )
}

fn direction_observation(dy: f64) -> MotionObservation {
    if dy.is_sign_positive() {
        MotionObservation::Direction(MotionDirection::Down)
    } else {
        MotionObservation::Direction(MotionDirection::Up)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskeye_engine::SparseMotionTracker;
    use opencv::{
        core::{self, Mat, Scalar},
        imgproc,
        prelude::{MatTrait, MatTraitConst},
    };

    fn session_at(offset: Duration) -> Instant {
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + offset
    }

    fn textured_frame() -> opencv::Result<Mat> {
        let mut frame = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut random = 0x5eed_u32;
        for y in 0..frame.rows() {
            for x in 0..frame.cols() {
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                *frame.at_2d_mut::<u8>(y, x)? = (random >> 24) as u8;
            }
        }
        Ok(frame)
    }

    fn shifted_frame(frame: &Mat, dy: f64) -> opencv::Result<Mat> {
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, dy]])?;
        let mut shifted = Mat::default();
        imgproc::warp_affine(
            frame,
            &mut shifted,
            &transform,
            frame.size()?,
            imgproc::INTER_LINEAR,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;
        Ok(shifted)
    }

    fn estimate(moving: Option<bool>, dy: Option<f64>) -> MotionEstimate {
        MotionEstimate {
            dy,
            sparse_dy: dy,
            phase_dy: None,
            phase_response: None,
            phase_frame_span: 0,
            adjacent_duration: Some(Duration::from_millis(250)),
            phase_duration: Some(Duration::from_millis(250)),
            measurement_duration: Some(Duration::from_millis(250)),
            phase_accumulated_duration: None,
            phase_accumulated_dy: None,
            phase_regions: 0,
            phase_consensus_regions: 0,
            phase_agreement: None,
            phase_moving: None,
            sparse_moving: moving,
            sparse_moving_fraction: Some(0.8),
            sparse_stationary_fraction: None,
            sparse_direction_agreement: Some(0.8),
            source: if moving.is_some() {
                MotionSource::SparseFlow
            } else {
                MotionSource::Unavailable
            },
            valid_tracks: 12,
            supporting_regions: 4,
            spatial_coverage: 0.75,
            moving,
            rejected: TrackRejections::default(),
        }
    }

    #[test]
    fn classifies_vertical_motion_by_image_direction() {
        assert_eq!(
            MotionEvidence::from(estimate(Some(true), Some(1.2))).observation,
            MotionObservation::Direction(MotionDirection::Down)
        );
        assert_eq!(
            MotionEvidence::from(estimate(Some(true), Some(-0.8))).observation,
            MotionObservation::Direction(MotionDirection::Up)
        );
    }

    #[test]
    fn only_confidently_stationary_observations_count_as_stable() {
        assert_eq!(
            MotionEvidence::from(estimate(Some(false), Some(0.0))).observation,
            MotionObservation::Stable
        );
        assert_eq!(
            MotionEvidence::from(estimate(None, None)).observation,
            MotionObservation::Insufficient
        );
        assert_eq!(
            MotionEvidence::from(estimate(Some(true), None)).observation,
            MotionObservation::Insufficient
        );
    }

    #[test]
    fn adapter_preserves_engine_confidence_above_the_noise_floor() {
        assert_eq!(
            MotionEvidence::from(estimate(None, Some(0.35))).observation,
            MotionObservation::Insufficient
        );
        assert_eq!(
            MotionEvidence::from(estimate(Some(false), Some(0.35))).observation,
            MotionObservation::Insufficient
        );
        assert_eq!(
            MotionEvidence::from(estimate(Some(true), Some(0.35))).observation,
            MotionObservation::Direction(MotionDirection::Down)
        );
    }

    #[test]
    fn small_displacement_without_spatial_support_is_not_directional_evidence() {
        let mut weak = estimate(None, Some(0.3));
        weak.valid_tracks = MIN_DIRECTIONAL_TRACKS - 1;
        assert_eq!(
            MotionEvidence::from(weak).observation,
            MotionObservation::Insufficient
        );
    }

    #[test]
    fn large_ambiguous_shift_is_not_promoted_to_direction() {
        assert_eq!(
            MotionEvidence::from(estimate(None, Some(2.1))).observation,
            MotionObservation::Insufficient
        );
        assert_eq!(
            MotionEvidence::from(estimate(Some(false), Some(1.2))).observation,
            MotionObservation::Insufficient
        );
    }

    #[test]
    fn phase_region_consensus_can_classify_direction_without_sparse_tracks() {
        let mut estimate = estimate(None, Some(10.0));
        estimate.valid_tracks = 0;
        estimate.supporting_regions = 0;
        estimate.sparse_dy = None;
        estimate.phase_dy = Some(10.0);
        estimate.phase_regions = MIN_DIRECTIONAL_REGIONS;
        estimate.phase_consensus_regions = MIN_DIRECTIONAL_REGIONS;
        estimate.phase_agreement = Some(1.0);
        estimate.phase_moving = Some(true);
        estimate.moving = Some(true);
        estimate.source = MotionSource::PhaseCorrelation;
        let evidence = MotionEvidence::from(estimate);
        assert_eq!(
            evidence.observation,
            MotionObservation::Direction(MotionDirection::Down)
        );
        assert_eq!(evidence.reason, MotionReason::PhaseCorrelation);
    }

    #[test]
    fn tracker_keeps_direction_for_slow_subpixel_scene_motion() -> opencv::Result<()> {
        let mut first = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut random = 0x5eed_u32;
        for y in 0..first.rows() {
            for x in 0..first.cols() {
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                *first.at_2d_mut::<u8>(y, x)? = (random >> 24) as u8;
            }
        }
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, 0.6]])?;
        let mut second = Mat::default();
        imgproc::warp_affine(
            &first,
            &mut second,
            &transform,
            first.size()?,
            imgproc::INTER_LINEAR,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;

        let mut tracker = SparseMotionTracker::default();
        let _ = tracker.update(&first, Instant::now())?;
        let evidence = MotionEvidence::from(tracker.update(&second, Instant::now())?);
        assert_eq!(
            evidence.observation,
            MotionObservation::Direction(MotionDirection::Down),
            "motion evidence: {evidence:?}"
        );
        Ok(())
    }

    #[test]
    fn only_gaps_over_two_seconds_reset_the_session_flow_baseline() -> opencv::Result<()> {
        let first = textured_frame()?;
        let moved = shifted_frame(&first, 10.0)?;

        for (gap, expected) in [
            (
                Duration::from_millis(1999),
                MotionObservation::Direction(MotionDirection::Down),
            ),
            (
                Duration::from_secs(2),
                MotionObservation::Direction(MotionDirection::Down),
            ),
            (Duration::from_millis(2001), MotionObservation::Insufficient),
        ] {
            let mut session = DetectionSession::new(Duration::from_secs(4), Duration::from_secs(3));
            let baseline =
                session.process(&first, session_at(Duration::ZERO), DeskPosition::Sitting)?;
            assert_eq!(
                baseline.evidence.observation,
                MotionObservation::Insufficient
            );
            let observation = session.process(&moved, session_at(gap), DeskPosition::Sitting)?;
            assert_eq!(
                observation.evidence.observation, expected,
                "gap {gap:?}: {:?}",
                observation.evidence
            );
            if gap > MAX_INTER_FRAME_GAP {
                assert_eq!(observation.evidence.phase_frame_span, 0);
                assert_eq!(observation.progress.candidate_direction, None);
            }
        }
        Ok(())
    }

    #[test]
    fn long_gap_near_confirmation_discards_candidate_and_reseeds_flow() -> opencv::Result<()> {
        let first = textured_frame()?;
        let frames = (0..=5)
            .map(|shift| shifted_frame(&first, f64::from(shift) * 10.0))
            .collect::<opencv::Result<Vec<_>>>()?;
        let mut session = DetectionSession::new(Duration::from_secs(2), Duration::from_secs(1));

        session.process(
            &frames[0],
            session_at(Duration::ZERO),
            DeskPosition::Sitting,
        )?;
        for (second, frame) in frames.iter().enumerate().take(4).skip(1) {
            let observation = session.process(
                frame,
                session_at(Duration::from_secs(second as u64)),
                DeskPosition::Sitting,
            )?;
            assert_eq!(
                observation.evidence.observation,
                MotionObservation::Direction(MotionDirection::Down),
                "frame {second}: {:?}",
                observation.evidence
            );
        }
        assert_eq!(
            session
                .transition
                .progress(session_at(Duration::from_secs(3)))
                .motion_elapsed,
            Duration::from_secs(2)
        );

        let after_gap = session.process(
            &frames[4],
            session_at(Duration::from_millis(5001)),
            DeskPosition::Sitting,
        )?;
        assert_eq!(
            after_gap.evidence.observation,
            MotionObservation::Insufficient
        );
        assert_eq!(after_gap.transition, None);
        assert_eq!(after_gap.progress.candidate_direction, None);

        let fresh_pair = session.process(
            &frames[5],
            session_at(Duration::from_millis(5100)),
            DeskPosition::Sitting,
        )?;
        assert_eq!(
            fresh_pair.evidence.observation,
            MotionObservation::Direction(MotionDirection::Down),
            "fresh post-gap pair: {:?}",
            fresh_pair.evidence
        );
        assert_eq!(fresh_pair.progress.motion_elapsed, Duration::ZERO);
        Ok(())
    }

    #[test]
    fn out_of_order_frame_reseeds_flow_without_reusing_candidate() -> opencv::Result<()> {
        let first = textured_frame()?;
        let moved = shifted_frame(&first, 10.0)?;
        let more_moved = shifted_frame(&first, 20.0)?;
        let mut session = DetectionSession::new(Duration::from_secs(4), Duration::from_secs(3));

        session.process(
            &first,
            session_at(Duration::from_secs(2)),
            DeskPosition::Sitting,
        )?;
        let directional = session.process(
            &moved,
            session_at(Duration::from_secs(3)),
            DeskPosition::Sitting,
        )?;
        assert_eq!(
            directional.evidence.observation,
            MotionObservation::Direction(MotionDirection::Down)
        );

        let out_of_order = session.process(
            &more_moved,
            session_at(Duration::from_millis(2500)),
            DeskPosition::Sitting,
        )?;
        assert_eq!(
            out_of_order.evidence.observation,
            MotionObservation::Insufficient
        );
        assert_eq!(out_of_order.progress.candidate_direction, None);
        Ok(())
    }

    #[test]
    fn preserves_quality_fields_for_status_and_diagnostics() {
        let evidence = MotionEvidence::from(estimate(Some(true), Some(0.9)));
        assert_eq!(evidence.valid_tracks, 12);
        assert_eq!(evidence.supporting_regions, 4);
        assert_eq!(evidence.spatial_coverage, 0.75);
    }
}
