use std::time::Duration;

use deskeye_engine::{MotionEstimate, MotionSource};

use crate::domain::{MotionDirection, MotionObservation};

use super::{MotionEvidence, MotionReason};

pub(super) const MIN_DIRECTIONAL_TRACKS: usize = 8;
pub(super) const MIN_DIRECTIONAL_REGIONS: usize = 3;

const MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX: f64 = 0.30;
const MIN_DIRECTIONAL_SPEED_PX_PER_SEC: f64 = 0.45;
const STATIONARY_SPEED_THRESHOLD_PX_PER_SEC: f64 = 0.20;
const MIN_DIRECTIONAL_PHASE_AGREEMENT: f64 = 2.0 / 3.0;

struct EvidenceClassification {
    observation: MotionObservation,
    reason: MotionReason,
}

impl From<MotionEstimate> for MotionEvidence {
    fn from(estimate: MotionEstimate) -> Self {
        let classification = classify(&estimate);
        Self {
            observation: classification.observation,
            reason: classification.reason,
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

fn classify(estimate: &MotionEstimate) -> EvidenceClassification {
    let sparse_supported = sparse_support_is_sufficient(estimate);
    let phase_supported = phase_support_is_sufficient(estimate);
    let direction = directional_shift(estimate, sparse_supported, phase_supported);
    let (observation, reason) = classify_observation(estimate, direction);
    EvidenceClassification {
        observation,
        reason,
    }
}

fn sparse_support_is_sufficient(estimate: &MotionEstimate) -> bool {
    matches!(
        estimate.source,
        MotionSource::SparseFlow | MotionSource::Combined
    ) && estimate.valid_tracks >= MIN_DIRECTIONAL_TRACKS
        && estimate.supporting_regions >= MIN_DIRECTIONAL_REGIONS
        && estimate
            .sparse_direction_agreement
            .is_some_and(|agreement| agreement >= 0.60)
}

fn phase_support_is_sufficient(estimate: &MotionEstimate) -> bool {
    matches!(
        estimate.source,
        MotionSource::PhaseCorrelation | MotionSource::Combined
    ) && estimate.phase_consensus_regions >= MIN_DIRECTIONAL_REGIONS
        && estimate
            .phase_agreement
            .is_some_and(|agreement| agreement >= MIN_DIRECTIONAL_PHASE_AGREEMENT)
}

fn directional_shift(
    estimate: &MotionEstimate,
    sparse_supported: bool,
    phase_supported: bool,
) -> Option<f64> {
    if estimate.moving != Some(true) {
        return None;
    }
    current_directional_shift(estimate)
        .or_else(|| sparse_directional_shift(estimate, sparse_supported))
        .or_else(|| phase_directional_shift(estimate, phase_supported))
}

fn current_directional_shift(estimate: &MotionEstimate) -> Option<f64> {
    estimate
        .dy
        .filter(|dy| dy.is_finite() && dy.abs() >= MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX)
}

fn sparse_directional_shift(estimate: &MotionEstimate, supported: bool) -> Option<f64> {
    supported
        .then_some(estimate.sparse_dy)
        .flatten()
        .filter(|dy| dy.is_finite() && dy.abs() >= MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX)
}

fn phase_directional_shift(estimate: &MotionEstimate, supported: bool) -> Option<f64> {
    if !supported {
        return None;
    }
    estimate
        .phase_accumulated_dy
        .zip(estimate.phase_accumulated_duration)
        .filter(|(dy, duration)| {
            dy.is_finite()
                && dy.abs()
                    >= MIN_MEASURABLE_DIRECTIONAL_SHIFT_PX
                        .max(MIN_DIRECTIONAL_SPEED_PX_PER_SEC * duration.as_secs_f64())
        })
        .map(|(dy, _)| dy)
}

fn classify_observation(
    estimate: &MotionEstimate,
    direction: Option<f64>,
) -> (MotionObservation, MotionReason) {
    match (direction, estimate.moving, estimate.source) {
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
        (None, Some(false), _) => (MotionObservation::Insufficient, MotionReason::AmbiguousFlow),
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
