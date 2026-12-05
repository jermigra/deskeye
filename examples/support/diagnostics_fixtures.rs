use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use deskeye::{
    detection::{MotionEvidence, MotionReason},
    domain::{
        MotionDirection, MotionObservation, MotionStatus, TransitionProgress, TransitionReason,
    },
    runtime::{MonitorState, ObservationSample},
};
use deskeye_engine::{MotionSource, TrackRejections};

pub struct DiagnosticsFixture {
    pub name: &'static str,
    pub state: MonitorState,
    pub display_time: Instant,
    pub frozen: bool,
}

pub fn all() -> Vec<DiagnosticsFixture> {
    let now = Instant::now();
    let mut live = state_with_samples(now);
    live.transition_progress = TransitionProgress {
        candidate_direction: Some(MotionDirection::Down),
        motion_elapsed: Duration::from_secs(2),
        stability_elapsed: Duration::ZERO,
        uncertain_elapsed: Duration::from_millis(300),
        last_reason: Some(TransitionReason::DirectionStarted),
    };

    let mut frozen = live.clone();
    frozen.capture.frames_received = frozen.capture.frames_received.saturating_add(3);

    let mut disconnected = live.clone();
    disconnected.camera_connected = false;
    disconnected.warnings.camera = Some("Reconnecting to desk camera".into());

    let empty = MonitorState::default();

    vec![
        DiagnosticsFixture {
            name: "Live · motion sample",
            state: live,
            display_time: now,
            frozen: false,
        },
        DiagnosticsFixture {
            name: "Frozen snapshot",
            state: frozen,
            display_time: now,
            frozen: true,
        },
        DiagnosticsFixture {
            name: "Camera reconnecting",
            state: disconnected,
            display_time: now,
            frozen: false,
        },
        DiagnosticsFixture {
            name: "Waiting for first sample",
            state: empty,
            display_time: now,
            frozen: false,
        },
    ]
}

fn state_with_samples(now: Instant) -> MonitorState {
    let mut state = MonitorState {
        camera_index: Some(0),
        camera_connected: true,
        capture: deskeye::runtime::CaptureDiagnostics {
            configured_fps: 2,
            measured_frame_interval: Some(Duration::from_millis(500)),
            last_frame_received_at: Some(now - Duration::from_millis(400)),
            frame_dimensions: Some((1280, 720)),
            last_read_duration: Some(Duration::from_millis(4)),
            last_analysis_duration: Some(Duration::from_millis(12)),
            frames_received: 145,
            frames_processed: 144,
            dropped_frame_updates: 1,
            reconnects: 1,
            tracking_resets: 1,
            ..deskeye::runtime::CaptureDiagnostics::default()
        },
        ..MonitorState::default()
    };
    let rising = evidence(MotionObservation::Direction(MotionDirection::Down));
    state.latest_motion = Some(rising);
    state.recent_observations = VecDeque::from([
        sample(
            now,
            8,
            evidence(MotionObservation::Stable),
            MotionStatus::Observing,
        ),
        sample(
            now,
            4,
            evidence(MotionObservation::Direction(MotionDirection::Down)),
            MotionStatus::Moving(MotionDirection::Down),
        ),
        sample(
            now,
            2,
            evidence(MotionObservation::Insufficient),
            MotionStatus::InsufficientEvidence,
        ),
        sample(
            now,
            1,
            evidence(MotionObservation::Direction(MotionDirection::Down)),
            MotionStatus::Moving(MotionDirection::Down),
        ),
    ]);
    state
}

fn sample(
    now: Instant,
    age_seconds: u64,
    evidence: MotionEvidence,
    status: MotionStatus,
) -> ObservationSample {
    ObservationSample {
        received_at: now - Duration::from_secs(age_seconds),
        frame_interval: Some(Duration::from_millis(500)),
        evidence,
        status,
        transition: TransitionProgress::default(),
    }
}

fn evidence(observation: MotionObservation) -> MotionEvidence {
    let (reason, source) = match observation {
        MotionObservation::Direction(_) => (
            MotionReason::SupportedDirectionalShift,
            MotionSource::Combined,
        ),
        MotionObservation::Stable => (MotionReason::EngineStationary, MotionSource::SparseFlow),
        MotionObservation::Insufficient => (MotionReason::TooFewTracks, MotionSource::Unavailable),
    };
    let moving = matches!(observation, MotionObservation::Direction(_));
    MotionEvidence {
        observation,
        reason,
        raw_moving: Some(moving),
        source,
        sparse_moving: Some(moving),
        phase_moving: Some(moving),
        vertical_shift: moving.then_some(1.4),
        sparse_vertical_shift: moving.then_some(0.8),
        phase_vertical_shift: moving.then_some(1.2),
        phase_response: Some(0.76),
        phase_frame_span: 3,
        adjacent_duration: Some(Duration::from_millis(250)),
        phase_duration: Some(Duration::from_millis(750)),
        measurement_duration: moving.then_some(Duration::from_millis(750)),
        phase_accumulated_duration: None,
        phase_regions: 6,
        phase_consensus_regions: 5,
        phase_agreement: Some(0.88),
        sparse_moving_fraction: Some(0.82),
        sparse_stationary_fraction: Some(0.08),
        sparse_direction_agreement: Some(0.84),
        valid_tracks: 42,
        supporting_regions: 6,
        spatial_coverage: 0.72,
        rejected: TrackRejections {
            forward_backward: 2,
            track_error: 1,
            round_trip: 1,
            horizontal_displacement: 0,
            vertical_displacement: 1,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::all;

    #[test]
    fn preview_covers_live_frozen_disconnected_and_empty_states() {
        let fixtures = all();
        assert_eq!(fixtures.len(), 4);
        assert!(fixtures.iter().any(|fixture| fixture.frozen));
        assert!(
            fixtures
                .iter()
                .any(|fixture| !fixture.state.camera_connected)
        );
        assert!(
            fixtures
                .iter()
                .any(|fixture| fixture.state.latest_motion.is_none())
        );
    }
}
