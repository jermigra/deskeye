use super::phase_correlation::{
    MIN_PHASE_AGREEMENT, MIN_PHASE_REGIONS, MIN_PHASE_STATIONARY_REGIONS,
};
use super::{MIN_REGIONS, MIN_TRACKS, MotionEstimate, MotionSource, PHASE_STATIONARY_THRESHOLD_PX};

pub(super) fn copy_phase_estimate(target: &mut MotionEstimate, phase: MotionEstimate) {
    target.phase_dy = phase.phase_dy;
    target.phase_response = phase.phase_response;
    target.phase_frame_span = phase.phase_frame_span;
    target.phase_duration = phase.phase_duration;
    target.phase_regions = phase.phase_regions;
    target.phase_consensus_regions = phase.phase_consensus_regions;
    target.phase_agreement = phase.phase_agreement;
    target.phase_moving = phase.phase_moving;
}

pub(super) fn prefer_extended_phase(
    adjacent: &MotionEstimate,
    extended: &MotionEstimate,
    repeated_frame: bool,
) -> bool {
    if repeated_frame {
        return false;
    }
    let confident = |estimate: &MotionEstimate| {
        estimate.phase_regions >= MIN_PHASE_REGIONS
            && estimate.phase_consensus_regions >= MIN_PHASE_REGIONS
            && estimate
                .phase_agreement
                .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT)
    };
    if !confident(extended) {
        return false;
    }
    if !confident(adjacent) {
        return true;
    }
    // A stationary phase vote alone is vulnerable to subpixel quantization;
    // require independent sparse-flow confirmation before it blocks a useful
    // extended baseline. This still prevents stale motion from winning on a
    // repeated frame, where both adjacent estimators report stationary.
    if adjacent.phase_moving == Some(false) && adjacent.sparse_moving == Some(false) {
        return false;
    }
    extended.phase_moving == Some(true)
        && adjacent.phase_moving != Some(true)
        && extended.phase_consensus_regions >= MIN_PHASE_STATIONARY_REGIONS
        && extended
            .phase_agreement
            .is_some_and(|agreement| agreement >= 0.75)
}

pub(super) fn select_motion_source(estimate: &mut MotionEstimate) {
    let phase_confident = estimate
        .phase_agreement
        .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT)
        && estimate.phase_consensus_regions >= MIN_PHASE_REGIONS;
    let sparse_confident = match estimate.sparse_moving {
        Some(true) => {
            estimate.valid_tracks >= MIN_TRACKS
                && estimate.supporting_regions >= MIN_REGIONS
                && estimate
                    .sparse_moving_fraction
                    .is_some_and(|fraction| fraction >= 0.60)
                && estimate
                    .sparse_direction_agreement
                    .is_some_and(|agreement| agreement >= 0.60)
        }
        Some(false) => {
            estimate.valid_tracks >= MIN_TRACKS
                && estimate.supporting_regions >= MIN_REGIONS
                && estimate
                    .sparse_stationary_fraction
                    .is_some_and(|fraction| fraction >= 0.75)
                && estimate
                    .sparse_dy
                    .is_some_and(|shift| shift.abs() <= PHASE_STATIONARY_THRESHOLD_PX)
        }
        None => false,
    };
    let phase_vote = if phase_confident {
        estimate.phase_moving
    } else {
        None
    };
    let sparse_vote = if sparse_confident {
        estimate.sparse_moving
    } else {
        None
    };
    let directional_conflict = phase_confident
        && sparse_confident
        && sparse_vote == Some(true)
        && estimate.phase_dy.is_some_and(|phase| {
            phase.abs() > PHASE_STATIONARY_THRESHOLD_PX
                && estimate
                    .sparse_dy
                    .is_some_and(|sparse| phase.is_sign_positive() != sparse.is_sign_positive())
        });

    let selected = if directional_conflict {
        None
    } else {
        match (phase_vote, sparse_vote) {
            (Some(true), Some(false)) | (Some(false), Some(true)) => None,
            (Some(true), Some(true)) => {
                let aligned =
                    estimate
                        .phase_dy
                        .zip(estimate.sparse_dy)
                        .is_some_and(|(phase, sparse)| {
                            phase.is_sign_positive() == sparse.is_sign_positive()
                        });
                aligned.then_some((
                    MotionSource::Combined,
                    true,
                    estimate.phase_dy.or(estimate.sparse_dy),
                ))
            }
            (Some(false), Some(false)) => Some((
                MotionSource::Combined,
                false,
                estimate.phase_dy.or(estimate.sparse_dy),
            )),
            (Some(phase), None) => Some((MotionSource::PhaseCorrelation, phase, estimate.phase_dy)),
            (None, Some(sparse)) => Some((MotionSource::SparseFlow, sparse, estimate.sparse_dy)),
            (None, None) => None,
        }
    };

    if let Some((source, moving, dy)) = selected {
        estimate.source = source;
        estimate.dy = dy;
        estimate.moving = Some(moving);
        estimate.measurement_duration = match source {
            MotionSource::SparseFlow => estimate.adjacent_duration,
            MotionSource::PhaseCorrelation | MotionSource::Combined => estimate.phase_duration,
            MotionSource::Unavailable => None,
        };
    } else {
        estimate.source = MotionSource::Unavailable;
        estimate.dy = None;
        estimate.moving = None;
        estimate.measurement_duration = None;
    }
}

#[cfg(test)]
mod tests {
    use super::super::unavailable;
    use super::*;

    #[test]
    fn repeated_adjacent_frame_blocks_extended_motion_without_sparse_vote() {
        let mut adjacent = unavailable();
        adjacent.phase_regions = 6;
        adjacent.phase_consensus_regions = 6;
        adjacent.phase_agreement = Some(1.0);
        adjacent.phase_moving = Some(false);

        let mut extended = unavailable();
        extended.phase_regions = 6;
        extended.phase_consensus_regions = 6;
        extended.phase_agreement = Some(1.0);
        extended.phase_moving = Some(true);

        assert!(!prefer_extended_phase(&adjacent, &extended, true));
        assert!(prefer_extended_phase(&adjacent, &extended, false));
    }
}
