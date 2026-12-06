//! Public motion measurement types and the unavailable estimate baseline.

use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionSource {
    SparseFlow,
    PhaseCorrelation,
    Combined,
    #[default]
    Unavailable,
}

/// Sparse-flow and phase-correlation motion summary for one frame comparison.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionEstimate {
    /// Median vertical displacement at the reduced analysis resolution.
    pub dy: Option<f64>,
    /// Sparse-flow estimate before coarse phase-correlation refinement.
    pub sparse_dy: Option<f64>,
    /// Median displacement across supported coarse image regions.
    pub phase_dy: Option<f64>,
    pub phase_response: Option<f64>,
    /// Frame intervals covered by the selected phase measurement.
    pub phase_frame_span: usize,
    /// Elapsed time covered by the adjacent-frame sparse-flow comparison.
    pub adjacent_duration: Option<Duration>,
    /// Elapsed time covered by the selected phase-correlation comparison.
    pub phase_duration: Option<Duration>,
    /// Elapsed time covered by the selected `dy` measurement.
    pub measurement_duration: Option<Duration>,
    /// Signed displacement accumulated across consecutive subthreshold phase
    /// measurements that jointly confirmed motion.
    pub phase_accumulated_dy: Option<f64>,
    /// Elapsed time covered by the accumulated phase displacement.
    pub phase_accumulated_duration: Option<Duration>,
    /// Number of regions with a usable local phase-correlation measurement.
    pub phase_regions: usize,
    /// Number of regions agreeing with the robust phase displacement.
    pub phase_consensus_regions: usize,
    pub phase_agreement: Option<f64>,
    pub phase_moving: Option<bool>,
    pub sparse_moving: Option<bool>,
    pub sparse_moving_fraction: Option<f64>,
    pub sparse_stationary_fraction: Option<f64>,
    pub sparse_direction_agreement: Option<f64>,
    /// Estimator selected for `dy` and `moving`.
    pub source: MotionSource,
    pub valid_tracks: usize,
    /// Number of grid cells contributing at least one valid track.
    pub supporting_regions: usize,
    /// Fraction of the grid with valid tracks.
    pub spatial_coverage: f64,
    /// Whether measurable vertical motion is present; unavailable when tracking
    /// texture or spatial coverage is insufficient.
    pub moving: Option<bool>,
    /// Number of candidate tracks discarded at each validation stage.
    pub rejected: TrackRejections,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackRejections {
    pub forward_backward: usize,
    pub track_error: usize,
    pub round_trip: usize,
    pub horizontal_displacement: usize,
    pub vertical_displacement: usize,
}

pub(super) fn unavailable() -> MotionEstimate {
    MotionEstimate {
        dy: None,
        sparse_dy: None,
        phase_dy: None,
        phase_response: None,
        phase_frame_span: 0,
        adjacent_duration: None,
        phase_duration: None,
        measurement_duration: None,
        phase_accumulated_dy: None,
        phase_accumulated_duration: None,
        phase_regions: 0,
        phase_consensus_regions: 0,
        phase_agreement: None,
        phase_moving: None,
        sparse_moving: None,
        sparse_moving_fraction: None,
        sparse_stationary_fraction: None,
        sparse_direction_agreement: None,
        source: MotionSource::Unavailable,
        valid_tracks: 0,
        supporting_regions: 0,
        spatial_coverage: 0.0,
        moving: None,
        rejected: TrackRejections::default(),
    }
}
