use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use crate::{
    detection::MotionEvidence,
    domain::{DeskPosition, MotionStatus, TransitionProgress},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityStatus {
    Active,
    Inactive,
    Unavailable(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarningCategory {
    Camera,
    CameraMissedMovement,
    Activity,
    History,
    Motion,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubsystemWarnings {
    pub camera: Option<String>,
    pub camera_missed_movement: bool,
    pub activity: Option<String>,
    pub history: Option<String>,
    pub motion: Option<String>,
}

impl SubsystemWarnings {
    pub fn get(&self, category: WarningCategory) -> Option<&str> {
        match category {
            WarningCategory::Camera => self.camera.as_deref(),
            WarningCategory::CameraMissedMovement => self
                .camera_missed_movement
                .then_some(CAMERA_MISSED_MOVEMENT_MESSAGE),
            WarningCategory::Activity => self.activity.as_deref(),
            WarningCategory::History => self.history.as_deref(),
            WarningCategory::Motion => self.motion.as_deref(),
        }
    }

    pub fn set(&mut self, category: WarningCategory, message: Option<String>) {
        match category {
            WarningCategory::Camera => self.camera = message,
            WarningCategory::CameraMissedMovement => {
                self.camera_missed_movement = message.is_some();
            }
            WarningCategory::Activity => self.activity = message,
            WarningCategory::History => self.history = message,
            WarningCategory::Motion => self.motion = message,
        }
    }

    pub fn entries(&self) -> Vec<(&'static str, String)> {
        let mut entries = Vec::new();
        if let Some(message) = &self.camera {
            entries.push(("Camera", message.clone()));
        }
        if self.camera_missed_movement {
            entries.push(("Camera", CAMERA_MISSED_MOVEMENT_MESSAGE.into()));
        }
        if let Some(message) = &self.activity {
            entries.push(("Activity", message.clone()));
        }
        if let Some(message) = &self.history {
            entries.push(("History", message.clone()));
        }
        if let Some(message) = &self.motion {
            entries.push(("Motion", message.clone()));
        }
        entries
    }
}

pub(super) const CAMERA_MISSED_MOVEMENT_MESSAGE: &str =
    "Camera recovered; movement may have been missed. Press f if position is wrong.";

#[derive(Clone, Debug)]
pub struct MonitorState {
    pub camera_index: Option<i32>,
    pub camera_connected: bool,
    pub position: Option<DeskPosition>,
    pub position_since: Option<Instant>,
    /// Position time frozen by an activity-provider or camera outage;
    /// confirmed inactivity keeps its reset-to-zero behavior.
    pub paused_position_elapsed: Option<Duration>,
    pub timer_paused: bool,
    pub sitting_reminder_active: bool,
    pub sitting_reminder_id: u64,
    pub activity: ActivityStatus,
    pub motion_status: MotionStatus,
    pub latest_motion: Option<MotionEvidence>,
    pub capture: CaptureDiagnostics,
    pub transition_progress: TransitionProgress,
    pub recent_observations: VecDeque<ObservationSample>,
    pub warnings: SubsystemWarnings,
}

#[derive(Clone, Debug)]
pub struct CaptureDiagnostics {
    pub configured_fps: u32,
    /// Interval between frames received by DeskEye, not sensor exposure times.
    pub measured_frame_interval: Option<Duration>,
    pub last_frame_received_at: Option<Instant>,
    pub frame_dimensions: Option<(i32, i32)>,
    pub last_read_duration: Option<Duration>,
    pub last_analysis_duration: Option<Duration>,
    pub frames_received: u64,
    pub frames_processed: u64,
    pub dropped_frame_updates: u64,
    pub dropped_state_snapshots: u64,
    pub reconnects: u64,
    pub tracking_resets: u64,
}

impl Default for CaptureDiagnostics {
    fn default() -> Self {
        Self {
            configured_fps: 2,
            measured_frame_interval: None,
            last_frame_received_at: None,
            frame_dimensions: None,
            last_read_duration: None,
            last_analysis_duration: None,
            frames_received: 0,
            frames_processed: 0,
            dropped_frame_updates: 0,
            dropped_state_snapshots: 0,
            reconnects: 0,
            tracking_resets: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ObservationSample {
    /// Local frame receipt time, not camera exposure time.
    pub received_at: Instant,
    pub frame_interval: Option<Duration>,
    pub evidence: MotionEvidence,
    pub status: MotionStatus,
    pub transition: TransitionProgress,
}

pub const OBSERVATION_HISTORY_LIMIT: usize = 300;
pub const OBSERVATION_HISTORY_WINDOW: Duration = Duration::from_secs(30);

pub(crate) fn append_observation(
    history: &mut VecDeque<ObservationSample>,
    sample: ObservationSample,
) {
    while history.front().is_some_and(|oldest| {
        sample
            .received_at
            .saturating_duration_since(oldest.received_at)
            > OBSERVATION_HISTORY_WINDOW
    }) {
        history.pop_front();
    }
    history.push_back(sample);
    while history.len() > OBSERVATION_HISTORY_LIMIT {
        history.pop_front();
    }
}

impl Default for MonitorState {
    fn default() -> Self {
        Self {
            camera_index: None,
            camera_connected: false,
            position: None,
            position_since: None,
            paused_position_elapsed: None,
            timer_paused: false,
            sitting_reminder_active: false,
            sitting_reminder_id: 0,
            activity: ActivityStatus::Active,
            motion_status: MotionStatus::Observing,
            latest_motion: None,
            capture: CaptureDiagnostics::default(),
            transition_progress: TransitionProgress::default(),
            recent_observations: VecDeque::with_capacity(OBSERVATION_HISTORY_LIMIT),
            warnings: SubsystemWarnings::default(),
        }
    }
}

impl MonitorState {
    pub fn position_elapsed(&self, now: Instant) -> Option<Duration> {
        if self.timer_paused {
            return Some(self.paused_position_elapsed.unwrap_or_default());
        }
        self.position_since
            .map(|since| now.saturating_duration_since(since))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{MotionObservation, MotionStatus};

    fn sample(index: u64) -> ObservationSample {
        ObservationSample {
            received_at: Instant::now(),
            frame_interval: Some(Duration::from_nanos(index)),
            evidence: MotionEvidence {
                observation: MotionObservation::Insufficient,
                reason: crate::detection::MotionReason::TooFewTracks,
                raw_moving: None,
                source: deskeye_engine::MotionSource::Unavailable,
                sparse_moving: None,
                phase_moving: None,
                vertical_shift: None,
                sparse_vertical_shift: None,
                phase_vertical_shift: None,
                phase_response: None,
                phase_frame_span: 0,
                adjacent_duration: None,
                phase_duration: None,
                measurement_duration: None,
                phase_accumulated_duration: None,
                phase_regions: 0,
                phase_consensus_regions: 0,
                phase_agreement: None,
                sparse_moving_fraction: None,
                sparse_stationary_fraction: None,
                sparse_direction_agreement: None,
                valid_tracks: 0,
                supporting_regions: 0,
                spatial_coverage: 0.0,
                rejected: deskeye_engine::TrackRejections::default(),
            },
            status: MotionStatus::Observing,
            transition: TransitionProgress::default(),
        }
    }

    #[test]
    fn diagnostic_history_discards_oldest_samples_at_its_limit() {
        let mut history = VecDeque::with_capacity(OBSERVATION_HISTORY_LIMIT);
        for index in 0..=OBSERVATION_HISTORY_LIMIT {
            append_observation(&mut history, sample(index as u64));
        }
        assert_eq!(history.len(), OBSERVATION_HISTORY_LIMIT);
        assert_eq!(
            history.front().unwrap().frame_interval,
            Some(Duration::from_nanos(1))
        );
        assert_eq!(
            history.back().unwrap().frame_interval,
            Some(Duration::from_nanos(300))
        );
    }

    #[test]
    fn diagnostic_history_expires_samples_older_than_thirty_seconds() {
        let base = Instant::now();
        let mut history = VecDeque::new();
        for seconds in [0, 10, 20, 30, 31] {
            let mut next = sample(seconds);
            next.received_at = base + Duration::from_secs(seconds);
            append_observation(&mut history, next);
        }
        let ages = history
            .iter()
            .map(|sample| sample.received_at.duration_since(base).as_secs())
            .collect::<Vec<_>>();
        assert_eq!(ages, [10, 20, 30, 31]);
    }
}
