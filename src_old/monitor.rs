//! Calibration and image-based desk-position estimation.

use std::{
    error::Error,
    fmt, io,
    time::{Duration, SystemTime},
};

use opencv::{core::Mat, prelude::MatTraitConst};

use deskeye_engine::AnalysisConfig;
use deskeye_engine::{Analysis, ImagesLoaded, VerticalPixelDirection};

pub const DEFAULT_MINIMUM_POSITION_CONFIDENCE_PERCENT: f64 = 60.0;
pub const DEFAULT_MINIMUM_REFERENCE_CONFIDENCE_PERCENT: f64 = 70.0;
pub const DEFAULT_MINIMUM_REFERENCE_AGREEMENT_PERCENT: f64 = 90.0;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskPosition {
    Sitting,
    Standing,
}

impl DeskPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sitting => "sitting",
            Self::Standing => "standing",
        }
    }

    fn opposite(self) -> Self {
        match self {
            Self::Sitting => Self::Standing,
            Self::Standing => Self::Sitting,
        }
    }
}

pub struct Calibration {
    position: DeskPosition,
    reference_frames: Vec<Mat>,
    capture_elapsed: Duration,
    width: i32,
    height: i32,
}

impl Calibration {
    fn from_frames(
        position: DeskPosition,
        frames: Vec<Mat>,
        capture_elapsed: Duration,
    ) -> Result<Self, Box<dyn Error>> {
        let first_frame = frames.first().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "camera returned no calibration frames",
            )
        })?;
        if first_frame.empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "calibration contains an empty frame",
            )
            .into());
        }
        let size = first_frame.size()?;
        for frame in &frames {
            if frame.empty() || frame.size()? != size {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "calibration frames must be non-empty and have matching dimensions",
                )
                .into());
            }
        }

        Ok(Self {
            position,
            reference_frames: frames,
            capture_elapsed,
            width: size.width,
            height: size.height,
        })
    }

    fn estimate(
        &self,
        current_frames: &[Mat],
        config: &AnalysisConfig,
    ) -> Result<PositionEstimate, Box<dyn Error>> {
        if current_frames.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "cannot estimate desk position from an empty sample",
            )
            .into());
        }
        estimate_position(self, current_frames, config)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PairMeasurement {
    has_vertical_shift: Option<bool>,
    dy: Option<f64>,
    confidence: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PositionEstimate {
    pub position: Option<DeskPosition>,
    /// Per-reference/current-frame results, in the order they were analyzed.
    pub pair_results: Vec<PairResult>,
    pub sitting_votes: usize,
    pub standing_votes: usize,
    pub unavailable_pairs: usize,
    pub total_pairs: usize,
    pub median_dy: Option<f64>,
    pub median_confidence: Option<f64>,
}

impl PositionEstimate {
    /// Whether the leading position has at least this share of confidence among
    /// pairs that voted for a position (unavailable pairs are excluded).
    pub fn has_confident_position(&self, minimum_percent: f64) -> bool {
        let Some(position) = self.position else {
            return false;
        };
        if !minimum_percent.is_finite() || !(0.0..=100.0).contains(&minimum_percent) {
            return false;
        }

        let (sitting, standing) = self.pair_results.iter().fold((0.0, 0.0), |weights, pair| {
            let weight = confidence_weight(pair.confidence);
            match pair.position {
                Some(DeskPosition::Sitting) => (weights.0 + weight, weights.1),
                Some(DeskPosition::Standing) => (weights.0, weights.1 + weight),
                None => weights,
            }
        });
        let total = sitting + standing;
        if total == 0.0 {
            return false;
        }
        let leading = match position {
            DeskPosition::Sitting => sitting,
            DeskPosition::Standing => standing,
        };
        leading / total * 100.0 >= minimum_percent
    }

    /// Whether enough pairs agree on the leading position and those votes have
    /// sufficiently high median confidence to promote this sample to a reference.
    pub fn qualifies_as_reference(
        &self,
        minimum_confidence_percent: f64,
        minimum_agreement_percent: f64,
    ) -> bool {
        let Some(position) = self.position else {
            return false;
        };
        self.qualifies_for_position(
            position,
            minimum_confidence_percent,
            minimum_agreement_percent,
        )
    }

    fn qualifies_for_position(
        &self,
        position: DeskPosition,
        minimum_confidence_percent: f64,
        minimum_agreement_percent: f64,
    ) -> bool {
        if !minimum_confidence_percent.is_finite()
            || !(0.0..=100.0).contains(&minimum_confidence_percent)
            || !minimum_agreement_percent.is_finite()
            || !(0.0..=100.0).contains(&minimum_agreement_percent)
            || self.total_pairs == 0
        {
            return false;
        }

        if self.agreement_percent_for(position) < minimum_agreement_percent {
            return false;
        }
        let confidence = self.median_confidence_for(position);
        confidence.is_some_and(|value| value * 100.0 >= minimum_confidence_percent)
    }

    fn agreement_percent_for(&self, position: DeskPosition) -> f64 {
        if self.total_pairs == 0 {
            return 0.0;
        }
        self.pair_results
            .iter()
            .filter(|pair| pair.position == Some(position))
            .count() as f64
            / self.total_pairs as f64
            * 100.0
    }

    fn median_confidence_for(&self, position: DeskPosition) -> Option<f64> {
        median(
            &self
                .pair_results
                .iter()
                .filter(|pair| pair.position == Some(position))
                .map(|pair| pair.confidence)
                .collect::<Vec<_>>(),
        )
    }

    fn position_with_agreement(&self, minimum_agreement_percent: f64) -> Option<DeskPosition> {
        let sitting = self.agreement_percent_for(DeskPosition::Sitting);
        let standing = self.agreement_percent_for(DeskPosition::Standing);
        match (
            sitting >= minimum_agreement_percent,
            standing >= minimum_agreement_percent,
        ) {
            (true, false) => Some(DeskPosition::Sitting),
            (false, true) => Some(DeskPosition::Standing),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PairResult {
    /// Position of the reference frame used for this comparison, when known.
    pub reference_position: Option<DeskPosition>,
    /// Zero-based frame index within that position's reference batch.
    pub reference_frame_index: Option<usize>,
    /// Zero-based frame index within the current sample batch.
    pub comparison_frame_index: Option<usize>,
    pub position: Option<DeskPosition>,
    /// Measured vertical displacement in pixels, when available.
    pub dy: Option<f64>,
    pub confidence: f64,
    /// This pair's nonnegative share of total confidence weight across the sample, as a percent.
    /// Unavailable only when the sample has no valid confidence weight.
    pub impact_ratio_percent: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalibrationInfo {
    pub position: DeskPosition,
    pub frame_count: usize,
    pub capture_elapsed: Duration,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MonitorState {
    /// Currently active position reference, corresponding to the last known position.
    pub calibration_position: Option<DeskPosition>,
    /// Wall-clock time when the sitting-position reference was captured.
    pub sitting_reference_captured_at: Option<SystemTime>,
    /// Wall-clock time when the standing-position reference was captured.
    pub standing_reference_captured_at: Option<SystemTime>,
    /// Candidate position being verified across consecutive capture batches.
    pub pending_position_confirmation: Option<DeskPosition>,
    /// Number of consecutive qualifying batches observed for that candidate.
    pub pending_position_confirmation_batches: usize,
    /// Human-readable progress or reason for the most recent reference update.
    pub reference_update_status: Option<String>,
    /// Last conclusive desk position; uncertainty and errors do not clear it.
    pub last_known_position: Option<DeskPosition>,
    /// Wall-clock start of the current position timer, reset when activity resumes.
    pub position_established_at: Option<SystemTime>,
    /// Most recent successful estimate, including an uncertain estimate.
    pub latest_estimate: Option<PositionEstimate>,
    /// Wall-clock time of the most recent successful camera capture.
    pub last_successful_capture_at: Option<SystemTime>,
    /// Most recent camera capture failure. The last known position is retained.
    pub last_capture_error: Option<String>,
    /// Most recent calibration or analysis failure, if any.
    pub last_error: Option<String>,
}

/// Owns the in-memory reference frames and tracks the current inferred desk state.
pub struct Monitor {
    calibrations: [Option<Calibration>; 2],
    last_reference_position: Option<DeskPosition>,
    pending_reference_candidate: Option<Calibration>,
    state: MonitorState,
    position_timer_paused: bool,
    minimum_position_confidence_percent: f64,
    minimum_reference_confidence_percent: f64,
    minimum_reference_agreement_percent: f64,
    analysis_config: AnalysisConfig,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            calibrations: [None, None],
            last_reference_position: None,
            pending_reference_candidate: None,
            state: MonitorState::default(),
            position_timer_paused: false,
            minimum_position_confidence_percent: DEFAULT_MINIMUM_POSITION_CONFIDENCE_PERCENT,
            minimum_reference_confidence_percent: DEFAULT_MINIMUM_REFERENCE_CONFIDENCE_PERCENT,
            minimum_reference_agreement_percent: DEFAULT_MINIMUM_REFERENCE_AGREEMENT_PERCENT,
            analysis_config: AnalysisConfig::default(),
        }
    }
}

impl Monitor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_minimum_position_confidence(minimum_percent: f64) -> Self {
        Self {
            minimum_position_confidence_percent: minimum_percent,
            ..Self::default()
        }
    }

    pub fn set_minimum_position_confidence(&mut self, minimum_percent: f64) {
        self.minimum_position_confidence_percent = minimum_percent;
    }

    pub fn set_reference_thresholds(
        &mut self,
        minimum_confidence_percent: f64,
        minimum_agreement_percent: f64,
    ) {
        self.minimum_reference_confidence_percent = minimum_confidence_percent;
        self.minimum_reference_agreement_percent = minimum_agreement_percent;
    }

    pub fn with_config(minimum_percent: f64, analysis_config: AnalysisConfig) -> Self {
        Self {
            minimum_position_confidence_percent: minimum_percent,
            analysis_config,
            ..Self::default()
        }
    }

    pub fn set_analysis_config(&mut self, analysis_config: AnalysisConfig) {
        self.analysis_config = analysis_config;
    }

    /// Clear camera-derived state after switching to a different camera.
    pub fn clear_calibration(&mut self) {
        self.calibrations = [None, None];
        self.last_reference_position = None;
        self.state.calibration_position = None;
        self.state.sitting_reference_captured_at = None;
        self.state.standing_reference_captured_at = None;
        self.state.last_known_position = None;
        self.state.position_established_at = None;
        self.state.latest_estimate = None;
        self.state.last_error = None;
        self.clear_pending_reference_candidate();
        self.state.reference_update_status = None;
    }

    pub fn state(&self) -> &MonitorState {
        &self.state
    }

    /// Pause and reset the position timer while the user is away. Returning to
    /// active input starts a fresh timer for the currently known position.
    pub fn set_position_timer_active(&mut self, active: bool) {
        if self.position_timer_paused == !active {
            return;
        }
        self.position_timer_paused = !active;
        self.state.position_established_at = if active && self.state.last_known_position.is_some() {
            Some(SystemTime::now())
        } else {
            None
        };
    }

    pub fn calibration_info(&self) -> Option<CalibrationInfo> {
        self.state
            .last_known_position
            .and_then(|position| self.calibration_info_for(position))
            .or_else(|| self.calibration_info_for(DeskPosition::Sitting))
            .or_else(|| self.calibration_info_for(DeskPosition::Standing))
    }

    pub fn calibration_info_for(&self, position: DeskPosition) -> Option<CalibrationInfo> {
        self.calibration_for(position)
            .map(|calibration| CalibrationInfo {
                position: calibration.position,
                frame_count: calibration.reference_frames.len(),
                capture_elapsed: calibration.capture_elapsed,
                width: calibration.width,
                height: calibration.height,
            })
    }

    pub fn has_calibration(&self) -> bool {
        self.calibrations.iter().any(Option::is_some)
    }

    fn calibration_for(&self, position: DeskPosition) -> Option<&Calibration> {
        self.calibrations[position_index(position)].as_ref()
    }

    /// Flip the current position and relabel the existing rolling reference to
    /// match the user's correction. No camera capture is needed.
    pub fn force_opposite_position(&mut self) -> Option<DeskPosition> {
        let current_position = self.state.last_known_position?;
        let position = current_position.opposite();
        if self.calibration_for(position).is_none() {
            let mut calibration = self.calibrations[position_index(current_position)].take()?;
            calibration.position = position;
            self.calibrations[position_index(position)] = Some(calibration);
            let captured_at = match current_position {
                DeskPosition::Sitting => self.state.sitting_reference_captured_at.take(),
                DeskPosition::Standing => self.state.standing_reference_captured_at.take(),
            };
            self.set_reference_captured_at(position, captured_at.unwrap_or_else(SystemTime::now));
        }
        self.state.calibration_position = Some(position);
        self.last_reference_position = Some(position);
        self.state.last_known_position = Some(position);
        self.state.position_established_at = if self.position_timer_paused {
            None
        } else {
            Some(SystemTime::now())
        };
        self.state.latest_estimate = None;
        self.state.last_error = None;
        self.clear_pending_reference_candidate();
        self.state.reference_update_status = None;
        Some(position)
    }

    /// Establish or replace calibration. A failed attempt leaves valid calibration and
    /// the last known position intact, while recording the failure in the state.
    pub fn calibrate(
        &mut self,
        position: DeskPosition,
        reference_frames: Vec<Mat>,
        capture_elapsed: Duration,
    ) -> Result<CalibrationInfo, Box<dyn Error>> {
        let calibration =
            match Calibration::from_frames(position, reference_frames, capture_elapsed) {
                Ok(calibration) => calibration,
                Err(error) => {
                    self.state.last_error = Some(error.to_string());
                    return Err(error);
                }
            };

        let info = CalibrationInfo {
            position: calibration.position,
            frame_count: calibration.reference_frames.len(),
            capture_elapsed: calibration.capture_elapsed,
            width: calibration.width,
            height: calibration.height,
        };
        self.calibrations[position_index(position)] = Some(calibration);
        self.last_reference_position = Some(position);
        self.state.calibration_position = Some(position);
        self.set_reference_captured_at(position, SystemTime::now());
        if !self.position_timer_paused
            && (self.state.last_known_position != Some(position)
                || self.state.position_established_at.is_none())
        {
            self.state.position_established_at = Some(SystemTime::now());
        }
        self.state.last_known_position = Some(position);
        self.clear_pending_reference_candidate();
        self.state.reference_update_status = None;
        self.state.latest_estimate = None;
        self.state.last_error = None;
        Ok(info)
    }

    /// Estimate the current position against stored references immediately. For a
    /// transition, capture a temporary reference candidate and promote the next batch
    /// only when it agrees on position and matches the candidate with high confidence.
    pub fn sample(&mut self, current_frames: &[Mat]) -> Result<PositionEstimate, Box<dyn Error>> {
        self.sample_with_policy(current_frames, true)
    }

    /// Compare a stable endpoint with known references without changing position
    /// state or learning a newly observed position. Used by hybrid tracking so
    /// motion alone can never relabel the desk or promote a reference.
    pub fn observe_endpoint(
        &mut self,
        current_frames: &[Mat],
    ) -> Result<PositionEstimate, Box<dyn Error>> {
        self.sample_with_policy(current_frames, false)
    }

    fn sample_with_policy(
        &mut self,
        current_frames: &[Mat],
        allow_state_updates: bool,
    ) -> Result<PositionEstimate, Box<dyn Error>> {
        if !self.has_calibration() {
            let error: Box<dyn Error> = io::Error::new(
                io::ErrorKind::InvalidInput,
                "desk position must be calibrated before sampling",
            )
            .into();
            self.state.last_error = Some(error.to_string());
            return Err(error);
        };

        let per_reference = self
            .calibrations
            .iter()
            .flatten()
            .map(|calibration| {
                calibration
                    .estimate(current_frames, &self.analysis_config)
                    .map(|estimate| (calibration.position, estimate))
            })
            .collect::<Result<Vec<_>, _>>();
        let per_reference = match per_reference {
            Ok(estimates) => estimates,
            Err(error) => {
                self.state.last_error = Some(error.to_string());
                self.clear_pending_reference_candidate();
                return Err(error);
            }
        };
        let mut position_predictions = per_reference
            .iter()
            .filter_map(|(_, estimate)| estimate.position);
        let first_prediction = position_predictions.next();
        let conflicting_references =
            position_predictions.any(|position| Some(position) != first_prediction);
        let near_zero_matches: Vec<_> = per_reference
            .iter()
            .filter_map(|(reference_position, estimate)| {
                estimate
                    .qualifies_for_position(
                        *reference_position,
                        self.minimum_reference_confidence_percent,
                        self.minimum_reference_agreement_percent,
                    )
                    .then_some(*reference_position)
            })
            .collect();
        let mut estimate = combine_estimates(
            per_reference
                .iter()
                .map(|(_, estimate)| estimate.clone())
                .collect(),
        );
        if conflicting_references || near_zero_matches.len() > 1 {
            estimate.position = None;
        } else if let Some(position) = near_zero_matches.first() {
            estimate.position = Some(*position);
        }
        let agreed_position = (!conflicting_references && near_zero_matches.len() <= 1)
            .then(|| estimate.position_with_agreement(self.minimum_reference_agreement_percent))
            .flatten();
        if let Some(position) = agreed_position {
            estimate.position = Some(position);
        }
        let detected_position = estimate.position;
        self.state.reference_update_status = None;
        if allow_state_updates
            && (estimate.has_confident_position(self.minimum_position_confidence_percent)
                || agreed_position.is_some())
        {
            // Update the detected position immediately; reference promotion is tracked
            // independently below and still requires consecutive qualifying batches.
            self.apply_estimate(estimate.clone());
        } else {
            self.state.latest_estimate = Some(estimate.clone());
            self.state.last_error = None;
        }

        if !allow_state_updates {
            return Ok(estimate);
        }
        if let Some(candidate) = self.pending_reference_candidate.as_ref() {
            let candidate_position = candidate.position;
            let candidate_match = match candidate.estimate(current_frames, &self.analysis_config) {
                Ok(candidate_estimate) => candidate_estimate,
                Err(error) => {
                    self.state.last_error = Some(error.to_string());
                    self.clear_pending_reference_candidate();
                    return Err(error);
                }
            };
            let candidate_agreement = candidate_match.agreement_percent_for(candidate_position);
            let candidate_confidence = candidate_match.median_confidence_for(candidate_position);
            let stable_match = candidate_match.qualifies_for_position(
                candidate_position,
                self.minimum_reference_confidence_percent,
                self.minimum_reference_agreement_percent,
            );
            let position_agreement = estimate.agreement_percent_for(candidate_position);
            if detected_position == Some(candidate_position)
                && position_agreement >= self.minimum_reference_agreement_percent
                && stable_match
            {
                self.replace_reference(candidate_position, current_frames)?;
                self.clear_pending_reference_candidate();
                self.apply_estimate(estimate.clone());
                self.state.reference_update_status = Some(format!(
                    "{} reference promoted after stable confirmation.",
                    candidate_position.as_str()
                ));
            } else if let Some(restart_position) = detected_position.filter(|position| {
                estimate.agreement_percent_for(*position)
                    >= self.minimum_reference_agreement_percent
            }) {
                if self.last_reference_position == Some(restart_position) {
                    self.clear_pending_reference_candidate();
                    self.state.reference_update_status = Some(format!(
                        "{} candidate discarded: the current batch agrees with its stored reference; keeping it.",
                        candidate_position.as_str()
                    ));
                } else {
                    self.start_reference_candidate(restart_position, current_frames)?;
                    self.state.reference_update_status = Some(format!(
                        "{} candidate did not stabilize (old-candidate confidence {}, agreement {:.1}%); restarting with {}.",
                        candidate_position.as_str(),
                        candidate_confidence
                            .map(|confidence| format!("{confidence:.3}"))
                            .unwrap_or_else(|| "n/a".to_owned()),
                        candidate_agreement,
                        restart_position.as_str(),
                    ));
                }
            } else {
                self.clear_pending_reference_candidate();
                self.state.reference_update_status = Some(format!(
                    "{} reference candidate discarded: position agreement {:.1}% (need {:.1}%).",
                    candidate_position.as_str(),
                    position_agreement,
                    self.minimum_reference_agreement_percent,
                ));
            }
        } else if let Some(position) = detected_position {
            if self.last_reference_position != Some(position) {
                let agreement = estimate.agreement_percent_for(position);
                if agreement >= self.minimum_reference_agreement_percent {
                    self.start_reference_candidate(position, current_frames)?;
                    self.state.reference_update_status = Some(format!(
                        "{} reference candidate captured; awaiting stable match (confidence {}, agreement {:.1}%).",
                        position.as_str(),
                        estimate
                            .median_confidence_for(position)
                            .map(|confidence| format!("{confidence:.3}"))
                            .unwrap_or_else(|| "n/a".to_owned()),
                        agreement,
                    ));
                } else {
                    self.state.reference_update_status = Some(format!(
                        "{} detected; reference candidate needs {:.1}% agreement (current {:.1}%).",
                        position.as_str(),
                        self.minimum_reference_agreement_percent,
                        agreement,
                    ));
                }
            } else {
                let matched_reference_estimate = per_reference
                    .iter()
                    .find(|(reference_position, _)| *reference_position == position)
                    .map(|(_, estimate)| estimate)
                    .unwrap_or(&estimate);
                if matched_reference_estimate.qualifies_as_reference(
                    self.minimum_reference_confidence_percent,
                    self.minimum_reference_agreement_percent,
                ) {
                    self.replace_reference(position, current_frames)?;
                    self.state.reference_update_status =
                        Some(format!("{} reference refreshed.", position.as_str()));
                }
            }
        } else {
            self.clear_pending_reference_candidate();
        }
        Ok(estimate)
    }

    fn replace_reference(
        &mut self,
        position: DeskPosition,
        current_frames: &[Mat],
    ) -> Result<(), Box<dyn Error>> {
        let reference_frames = current_frames
            .iter()
            .map(Mat::try_clone)
            .collect::<opencv::Result<Vec<_>>>()?;
        let replacement = Calibration::from_frames(position, reference_frames, Duration::ZERO)?;
        self.calibrations[position_index(position)] = Some(replacement);
        self.last_reference_position = Some(position);
        self.state.calibration_position = Some(position);
        self.set_reference_captured_at(position, SystemTime::now());
        Ok(())
    }

    fn set_reference_captured_at(&mut self, position: DeskPosition, captured_at: SystemTime) {
        match position {
            DeskPosition::Sitting => self.state.sitting_reference_captured_at = Some(captured_at),
            DeskPosition::Standing => self.state.standing_reference_captured_at = Some(captured_at),
        }
    }

    fn start_reference_candidate(
        &mut self,
        position: DeskPosition,
        current_frames: &[Mat],
    ) -> Result<(), Box<dyn Error>> {
        let candidate_frames = current_frames
            .iter()
            .map(Mat::try_clone)
            .collect::<opencv::Result<Vec<_>>>()?;
        self.pending_reference_candidate = Some(Calibration::from_frames(
            position,
            candidate_frames,
            Duration::ZERO,
        )?);
        self.state.pending_position_confirmation = Some(position);
        self.state.pending_position_confirmation_batches = 1;
        Ok(())
    }

    fn clear_pending_reference_candidate(&mut self) {
        self.pending_reference_candidate = None;
        self.state.pending_position_confirmation = None;
        self.state.pending_position_confirmation_batches = 0;
    }

    /// Record a calibration or analysis failure without changing the last known position.
    pub fn record_sampling_failure(&mut self, error: impl fmt::Display) {
        self.state.last_error = Some(error.to_string());
        let candidate = self
            .pending_reference_candidate
            .as_ref()
            .map(|value| value.position);
        self.clear_pending_reference_candidate();
        self.state.reference_update_status = candidate.map(|position| {
            format!(
                "{} reference candidate canceled because sample analysis failed.",
                position.as_str()
            )
        });
    }

    /// Record a successful camera capture and clear any prior capture warning.
    pub fn record_capture_success(&mut self, captured_at: SystemTime) {
        self.state.last_successful_capture_at = Some(captured_at);
        self.state.last_capture_error = None;
    }

    /// Record a camera failure without changing the last known desk state.
    pub fn record_capture_failure(&mut self, error: impl fmt::Display) {
        self.state.last_capture_error = Some(error.to_string());
        let candidate = self
            .pending_reference_candidate
            .as_ref()
            .map(|value| value.position);
        self.clear_pending_reference_candidate();
        self.state.reference_update_status = candidate.map(|position| {
            format!(
                "{} reference candidate canceled because capture failed.",
                position.as_str()
            )
        });
    }

    fn apply_estimate(&mut self, estimate: PositionEstimate) {
        let accepted_position =
            if estimate.has_confident_position(self.minimum_position_confidence_percent) {
                estimate.position
            } else {
                estimate.position_with_agreement(self.minimum_reference_agreement_percent)
            };
        if let Some(position) = accepted_position
            && self.state.last_known_position != Some(position)
        {
            self.state.last_known_position = Some(position);
            self.state.position_established_at = if self.position_timer_paused {
                None
            } else {
                Some(SystemTime::now())
            };
        }
        self.state.latest_estimate = Some(estimate);
        self.state.last_error = None;
    }
}

fn estimate_position(
    calibration: &Calibration,
    current_frames: &[Mat],
    config: &AnalysisConfig,
) -> Result<PositionEstimate, Box<dyn Error>> {
    let expected_direction = match calibration.position {
        DeskPosition::Sitting => VerticalPixelDirection::Down,
        DeskPosition::Standing => VerticalPixelDirection::Up,
    };
    let mut measurements =
        Vec::with_capacity(calibration.reference_frames.len() * current_frames.len());

    for reference in &calibration.reference_frames {
        for current in current_frames {
            let analysis = Analysis::<ImagesLoaded>::from_mats(reference, current)?
                .analyze_with_config(expected_direction, config)?;
            let estimate = analysis.estimate();
            measurements.push(PairMeasurement {
                has_vertical_shift: estimate.has_vertical_shift(),
                dy: estimate.dy,
                confidence: estimate.confidence,
            });
        }
    }

    let mut estimate = aggregate_measurements(calibration.position, &measurements);
    for (pair_index, pair) in estimate.pair_results.iter_mut().enumerate() {
        pair.reference_position = Some(calibration.position);
        pair.reference_frame_index = Some(pair_index / current_frames.len());
        pair.comparison_frame_index = Some(pair_index % current_frames.len());
    }
    Ok(estimate)
}

fn aggregate_measurements(
    calibrated_position: DeskPosition,
    measurements: &[PairMeasurement],
) -> PositionEstimate {
    let pair_results = measurements
        .iter()
        .map(|measurement| {
            let pair_position = match measurement.has_vertical_shift {
                Some(true) => Some(calibrated_position.opposite()),
                Some(false) => Some(calibrated_position),
                None => None,
            };
            PairResult {
                reference_position: None,
                reference_frame_index: None,
                comparison_frame_index: None,
                position: pair_position,
                dy: measurement.dy,
                confidence: measurement.confidence,
                impact_ratio_percent: None,
            }
        })
        .collect();
    aggregate_pair_results(pair_results)
}

fn combine_estimates(estimates: Vec<PositionEstimate>) -> PositionEstimate {
    let mut position_votes = estimates.iter().filter_map(|estimate| estimate.position);
    let first_position = position_votes.next();
    let conflicting_references = position_votes.any(|position| Some(position) != first_position);
    let mut combined = aggregate_pair_results(
        estimates
            .into_iter()
            .flat_map(|estimate| estimate.pair_results)
            .collect(),
    );
    if conflicting_references {
        combined.position = None;
    }
    combined
}

fn aggregate_pair_results(mut pair_results: Vec<PairResult>) -> PositionEstimate {
    let mut sitting_votes = 0;
    let mut standing_votes = 0;
    let mut unavailable_pairs = 0;
    let mut sitting_weight = 0.0;
    let mut standing_weight = 0.0;

    for pair in &pair_results {
        match pair.position {
            Some(DeskPosition::Sitting) => {
                sitting_votes += 1;
                sitting_weight += confidence_weight(pair.confidence);
            }
            Some(DeskPosition::Standing) => {
                standing_votes += 1;
                standing_weight += confidence_weight(pair.confidence);
            }
            None => unavailable_pairs += 1,
        }
    }
    let position = match sitting_weight.total_cmp(&standing_weight) {
        std::cmp::Ordering::Greater => Some(DeskPosition::Sitting),
        std::cmp::Ordering::Less => Some(DeskPosition::Standing),
        std::cmp::Ordering::Equal => None,
    };
    let total_confidence_weight: f64 = pair_results
        .iter()
        .map(|pair| confidence_weight(pair.confidence))
        .sum();
    for pair in &mut pair_results {
        pair.impact_ratio_percent = (total_confidence_weight > 0.0)
            .then(|| confidence_weight(pair.confidence) / total_confidence_weight * 100.0);
    }
    PositionEstimate {
        position,
        median_dy: median(
            &pair_results
                .iter()
                .filter_map(|pair| pair.dy)
                .collect::<Vec<_>>(),
        ),
        median_confidence: median(
            &pair_results
                .iter()
                .map(|pair| pair.confidence)
                .collect::<Vec<_>>(),
        ),
        total_pairs: pair_results.len(),
        pair_results,
        sitting_votes,
        standing_votes,
        unavailable_pairs,
    }
}

fn position_index(position: DeskPosition) -> usize {
    match position {
        DeskPosition::Sitting => 0,
        DeskPosition::Standing => 1,
    }
}

/// Confidence is a [0, 1] score and contributes linearly to vote weight; invalid scores
/// contribute no weight.
fn confidence_weight(confidence: f64) -> f64 {
    if confidence.is_finite() {
        confidence.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn median(values: &[f64]) -> Option<f64> {
    let mut values: Vec<_> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if values.is_empty() {
        return None;
    }

    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 0 {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    })
}

#[cfg(test)]
mod tests {
    use std::{
        error::Error,
        io,
        path::Path,
        time::{Duration, SystemTime},
    };

    use super::{
        AnalysisConfig, Calibration, DeskPosition, Monitor, MonitorState, PairMeasurement,
        PairResult, PositionEstimate, aggregate_measurements, median,
    };
    use opencv::{core::Mat, imgcodecs, prelude::MatTraitConst};

    #[test]
    fn majority_of_pairwise_votes_selects_the_position() {
        let measurements = [
            measurement(Some(false), Some(0.0)),
            measurement(Some(false), Some(0.5)),
            measurement(Some(false), Some(0.8)),
            measurement(Some(true), Some(12.0)),
            measurement(None, None),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
        assert_eq!(estimate.sitting_votes, 3);
        assert_eq!(estimate.standing_votes, 1);
        assert_eq!(estimate.unavailable_pairs, 1);
        assert_eq!(estimate.median_dy, Some(0.65));
        assert_eq!(
            estimate
                .pair_results
                .iter()
                .map(|pair| pair.dy)
                .collect::<Vec<_>>(),
            vec![Some(0.0), Some(0.5), Some(0.8), Some(12.0), None]
        );
    }

    #[test]
    fn meaningful_shift_votes_for_position_opposite_calibration() {
        let measurements = [measurement(Some(true), Some(10.0))];

        let estimate = aggregate_measurements(DeskPosition::Standing, &measurements);

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
    }

    #[test]
    fn tied_pairwise_votes_are_uncertain() {
        let measurements = [
            measurement(Some(false), Some(0.0)),
            measurement(Some(true), Some(10.0)),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.position, None);
    }

    #[test]
    fn confidence_weighted_votes_can_overrule_the_raw_majority() {
        let measurements = [
            measurement_with_confidence(Some(false), 0.2),
            measurement_with_confidence(Some(false), 0.2),
            measurement_with_confidence(Some(false), 0.2),
            measurement_with_confidence(Some(true), 0.9),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
        assert_eq!(estimate.sitting_votes, 3);
        assert_eq!(estimate.standing_votes, 1);
    }

    #[test]
    fn strong_raw_agreement_can_identify_position_when_confidence_weight_is_low() {
        let measurements = (0..9)
            .map(|_| measurement_with_confidence(Some(true), 0.4))
            .chain([measurement_with_confidence(Some(false), 0.99)])
            .collect::<Vec<_>>();
        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert!(!estimate.has_confident_position(80.0));
        assert_eq!(
            estimate.position_with_agreement(90.0),
            Some(DeskPosition::Standing)
        );

        let mut monitor = Monitor::default();
        monitor.set_minimum_position_confidence(80.0);
        monitor.apply_estimate(estimate);
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
    }

    #[test]
    fn conflicting_position_references_make_the_combined_estimate_uncertain() {
        let sitting_reference = aggregate_measurements(
            DeskPosition::Sitting,
            &[measurement_with_confidence(Some(false), 0.9)],
        );
        let standing_reference = aggregate_measurements(
            DeskPosition::Standing,
            &[measurement_with_confidence(Some(false), 0.9)],
        );

        let combined = super::combine_estimates(vec![sitting_reference, standing_reference]);

        assert_eq!(combined.position, None);
    }

    #[test]
    fn confidence_confirmation_uses_linear_confidence_weight() {
        let estimate = |winner, winner_confidence, other_confidence| PositionEstimate {
            position: Some(winner),
            pair_results: vec![
                PairResult {
                    reference_position: None,
                    reference_frame_index: None,
                    comparison_frame_index: None,
                    position: Some(winner),
                    dy: None,
                    confidence: winner_confidence,
                    impact_ratio_percent: None,
                },
                PairResult {
                    reference_position: None,
                    reference_frame_index: None,
                    comparison_frame_index: None,
                    position: Some(winner.opposite()),
                    dy: None,
                    confidence: other_confidence,
                    impact_ratio_percent: None,
                },
            ],
            sitting_votes: 1,
            standing_votes: 1,
            unavailable_pairs: 0,
            total_pairs: 2,
            median_dy: None,
            median_confidence: None,
        };

        assert!(!estimate(DeskPosition::Standing, 0.58, 0.42).has_confident_position(59.0));
        assert!(estimate(DeskPosition::Standing, 0.59, 0.41).has_confident_position(59.0));
        assert!(!estimate(DeskPosition::Standing, 0.5, 0.5).has_confident_position(60.0));
    }

    #[test]
    fn close_estimate_does_not_change_last_known_position_before_confirmation() {
        let established_at = SystemTime::UNIX_EPOCH;
        let mut monitor = Monitor {
            calibrations: [None, None],
            last_reference_position: None,
            pending_reference_candidate: None,
            state: MonitorState {
                last_known_position: Some(DeskPosition::Sitting),
                position_established_at: Some(established_at),
                ..MonitorState::default()
            },
            position_timer_paused: false,
            minimum_position_confidence_percent: 70.0,
            minimum_reference_confidence_percent: 70.0,
            minimum_reference_agreement_percent: 90.0,
            analysis_config: AnalysisConfig::default(),
        };
        let estimate = aggregate_measurements(
            DeskPosition::Sitting,
            &[
                measurement_with_confidence(Some(true), 0.59),
                measurement_with_confidence(Some(false), 0.41),
            ],
        );

        monitor.apply_estimate(estimate.clone());

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Sitting)
        );
        assert_eq!(
            monitor.state().position_established_at,
            Some(established_at)
        );
        assert_eq!(monitor.state().latest_estimate, Some(estimate));
    }

    #[test]
    fn pair_impact_ratios_are_confidence_shares_across_the_sample() {
        let measurements = [
            measurement(Some(false), Some(0.0)),
            measurement(Some(false), Some(0.0)),
            measurement(Some(true), Some(10.0)),
            measurement(None, None),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
        for pair in &estimate.pair_results {
            assert_eq!(pair.impact_ratio_percent, Some(25.0));
        }
    }

    #[test]
    fn higher_confidence_pair_gets_a_larger_impact_share() {
        let measurements = [
            measurement_with_confidence(Some(false), 0.25),
            measurement_with_confidence(Some(true), 0.75),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.pair_results[0].impact_ratio_percent, Some(25.0));
        assert_eq!(estimate.pair_results[1].impact_ratio_percent, Some(75.0));
    }

    #[test]
    fn linear_confidence_preserves_more_low_confidence_standing_impact() {
        let sitting = [
            0.804, 0.799, 0.795, 0.784, 0.778, 0.775, 0.774, 0.761, 0.754, 0.746, 0.642,
        ];
        let standing = [
            0.319, 0.300, 0.292, 0.290, 0.285, 0.278, 0.276, 0.274, 0.270, 0.268, 0.267, 0.267,
            0.262, 0.262,
        ];
        let measurements: Vec<_> = sitting
            .into_iter()
            .map(|confidence| measurement_with_confidence(Some(false), confidence))
            .chain(
                standing
                    .into_iter()
                    .map(|confidence| measurement_with_confidence(Some(true), confidence)),
            )
            .collect();

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);
        let sitting_impact: f64 = estimate.pair_results[..sitting.len()]
            .iter()
            .map(|pair| pair.impact_ratio_percent.unwrap())
            .sum();
        let standing_impact: f64 = estimate.pair_results[sitting.len()..]
            .iter()
            .map(|pair| pair.impact_ratio_percent.unwrap())
            .sum();

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
        assert!(!estimate.has_confident_position(70.0));
        assert!((sitting_impact + standing_impact - 100.0).abs() < 0.1);
        assert!(standing_impact > 14.5);
    }

    #[test]
    fn reference_promotion_requires_high_confidence_and_ninety_percent_agreement() {
        let measurements = [
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(None, 0.99),
        ];
        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert!(estimate.qualifies_as_reference(70.0, 90.0));
    }

    #[test]
    fn reference_promotion_rejects_low_confidence_or_insufficient_agreement() {
        let low_confidence = aggregate_measurements(
            DeskPosition::Sitting,
            &[
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(Some(false), 0.69),
                measurement_with_confidence(None, 0.99),
            ],
        );
        assert!(!low_confidence.qualifies_as_reference(70.0, 90.0));

        let disagreement = aggregate_measurements(
            DeskPosition::Sitting,
            &[
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(false), 0.9),
                measurement_with_confidence(Some(true), 0.9),
                measurement_with_confidence(Some(true), 0.9),
            ],
        );
        assert!(!disagreement.qualifies_as_reference(70.0, 90.0));
    }

    #[test]
    fn equal_confidence_weighted_votes_are_uncertain() {
        let measurements = [
            measurement_with_confidence(Some(false), 0.7),
            measurement_with_confidence(Some(true), 0.7),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.position, None);
    }

    #[test]
    fn invalid_confidence_contributes_no_vote_weight() {
        let measurements = [
            measurement_with_confidence(Some(false), f64::NAN),
            measurement_with_confidence(Some(true), 0.4),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
    }

    #[test]
    fn median_ignores_non_finite_values() {
        assert_eq!(median(&[f64::NAN, 3.0, 1.0]), Some(2.0));
        assert_eq!(median(&[f64::NAN]), None);
    }

    #[test]
    fn sitting_calibration_detects_standing_fixture() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let calibration = calibration(DeskPosition::Sitting, sitting)?;

        let estimate = calibration.estimate(&[standing], &AnalysisConfig::default())?;

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
        Ok(())
    }

    #[test]
    fn endpoint_observation_does_not_change_position_or_learn_reference()
    -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;

        let estimate = monitor.observe_endpoint(&[standing])?;

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Sitting)
        );
        assert!(
            monitor
                .calibration_info_for(DeskPosition::Standing)
                .is_none()
        );
        assert!(monitor.state().pending_position_confirmation.is_none());
        Ok(())
    }

    #[test]
    fn standing_calibration_detects_sitting_fixture() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let calibration = calibration(DeskPosition::Standing, standing)?;

        let estimate = calibration.estimate(&[sitting], &AnalysisConfig::default())?;

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
        Ok(())
    }

    #[test]
    fn monitor_requires_two_batches_before_adding_the_second_reference()
    -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let mut monitor = Monitor::new();

        let info = monitor.calibrate(
            DeskPosition::Sitting,
            vec![sitting.try_clone()?],
            Duration::from_secs(2),
        )?;

        assert_eq!(info.position, DeskPosition::Sitting);
        assert_eq!(info.frame_count, 1);
        assert_eq!(
            monitor.state().calibration_position,
            Some(DeskPosition::Sitting)
        );
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Sitting)
        );
        assert!(monitor.state().position_established_at.is_some());
        let sitting_established_at = monitor.state().position_established_at;

        let estimate = monitor.sample(&[standing.try_clone()?])?;

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
        assert_ne!(
            monitor.state().position_established_at,
            sitting_established_at
        );
        assert_eq!(
            monitor.state().calibration_position,
            Some(DeskPosition::Sitting)
        );
        assert_eq!(
            monitor.calibration_info().unwrap().position,
            DeskPosition::Sitting
        );
        assert_eq!(
            monitor.state().pending_position_confirmation,
            Some(DeskPosition::Standing)
        );
        assert_eq!(monitor.state().pending_position_confirmation_batches, 1);
        assert!(
            monitor
                .state()
                .reference_update_status
                .as_deref()
                .unwrap()
                .contains("awaiting stable match")
        );
        assert!(
            monitor
                .calibration_info_for(DeskPosition::Standing)
                .is_none()
        );
        let next_estimate = monitor.sample(&[standing.try_clone()?])?;
        assert_eq!(next_estimate.position, Some(DeskPosition::Standing));
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
        assert!(
            monitor
                .calibration_info_for(DeskPosition::Standing)
                .is_some()
        );
        assert_eq!(monitor.state().pending_position_confirmation, None);
        Ok(())
    }

    #[test]
    fn monitor_keeps_and_uses_references_for_both_positions() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(
            DeskPosition::Sitting,
            vec![sitting.try_clone()?],
            Duration::ZERO,
        )?;
        monitor.calibrate(
            DeskPosition::Standing,
            vec![standing.try_clone()?],
            Duration::ZERO,
        )?;

        let estimate = monitor.sample(&[standing.try_clone()?, standing])?;

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
        assert_eq!(
            estimate
                .pair_results
                .iter()
                .map(|pair| pair.reference_position)
                .collect::<Vec<_>>(),
            vec![
                Some(DeskPosition::Sitting),
                Some(DeskPosition::Sitting),
                Some(DeskPosition::Standing),
                Some(DeskPosition::Standing)
            ]
        );
        assert_eq!(
            estimate
                .pair_results
                .iter()
                .map(|pair| (pair.reference_frame_index, pair.comparison_frame_index))
                .collect::<Vec<_>>(),
            vec![
                (Some(0), Some(0)),
                (Some(0), Some(1)),
                (Some(0), Some(0)),
                (Some(0), Some(1))
            ]
        );
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
        assert!(
            monitor
                .calibration_info_for(DeskPosition::Sitting)
                .is_some()
        );
        assert!(
            monitor
                .calibration_info_for(DeskPosition::Standing)
                .is_some()
        );
        assert!(monitor.state().sitting_reference_captured_at.is_some());
        assert!(monitor.state().standing_reference_captured_at.is_some());
        Ok(())
    }

    #[test]
    fn unstable_transition_candidate_is_discarded_when_position_returns_to_stored_reference()
    -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(
            DeskPosition::Sitting,
            vec![sitting.try_clone()?],
            Duration::ZERO,
        )?;
        let sitting_reference_captured_at = monitor.state().sitting_reference_captured_at;

        monitor.sample(&[standing])?;
        assert_eq!(
            monitor.state().pending_position_confirmation,
            Some(DeskPosition::Standing)
        );
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );

        monitor.sample(&[sitting])?;

        assert_eq!(monitor.state().pending_position_confirmation, None);
        assert!(
            monitor
                .calibration_info_for(DeskPosition::Standing)
                .is_none()
        );
        assert_eq!(
            monitor.state().sitting_reference_captured_at,
            sitting_reference_captured_at
        );
        assert!(
            monitor
                .state()
                .reference_update_status
                .as_deref()
                .unwrap()
                .contains("keeping it")
        );
        Ok(())
    }

    #[test]
    fn confident_sample_refreshes_only_its_matching_position_reference()
    -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(
            DeskPosition::Sitting,
            vec![sitting.try_clone()?],
            Duration::ZERO,
        )?;
        monitor.calibrate(DeskPosition::Standing, vec![standing], Duration::ZERO)?;
        let standing_reference_captured_at =
            monitor.state().standing_reference_captured_at.unwrap();
        let sitting_reference_captured_at = monitor.state().sitting_reference_captured_at.unwrap();

        monitor.sample(&[sitting.try_clone()?])?;
        monitor.sample(&[sitting])?;

        assert_eq!(
            monitor.state().standing_reference_captured_at,
            Some(standing_reference_captured_at)
        );
        assert!(
            monitor.state().sitting_reference_captured_at.unwrap() > sitting_reference_captured_at
        );
        Ok(())
    }

    #[test]
    fn forcing_position_flips_state_and_reference_without_capturing() -> Result<(), Box<dyn Error>>
    {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;

        assert_eq!(
            monitor.force_opposite_position(),
            Some(DeskPosition::Standing)
        );
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
        assert_eq!(
            monitor.state().calibration_position,
            Some(DeskPosition::Standing)
        );
        assert_eq!(
            monitor.calibration_info().unwrap().position,
            DeskPosition::Standing
        );
        assert!(monitor.state().position_established_at.is_some());
        assert_eq!(
            monitor.force_opposite_position(),
            Some(DeskPosition::Sitting)
        );
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Sitting)
        );
        Ok(())
    }

    #[test]
    fn clearing_calibration_removes_camera_derived_state() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;
        monitor.clear_calibration();

        assert!(monitor.calibration_info().is_none());
        assert_eq!(monitor.state().calibration_position, None);
        assert_eq!(monitor.state().last_known_position, None);
        assert_eq!(monitor.state().position_established_at, None);
        assert_eq!(monitor.state().latest_estimate, None);
        Ok(())
    }

    #[test]
    fn forcing_position_respects_paused_timer() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;
        monitor.set_position_timer_active(false);

        assert_eq!(
            monitor.force_opposite_position(),
            Some(DeskPosition::Standing)
        );
        assert_eq!(monitor.state().position_established_at, None);
        Ok(())
    }

    #[test]
    fn uncertain_estimate_does_not_clear_last_known_position() {
        let mut state = MonitorState {
            last_known_position: Some(DeskPosition::Standing),
            ..MonitorState::default()
        };
        let established_at = std::time::SystemTime::now();
        state.position_established_at = Some(established_at);
        let mut monitor = Monitor {
            calibrations: [None, None],
            last_reference_position: None,
            pending_reference_candidate: None,
            state,
            position_timer_paused: false,
            minimum_position_confidence_percent: 60.0,
            minimum_reference_confidence_percent: 70.0,
            minimum_reference_agreement_percent: 90.0,
            analysis_config: AnalysisConfig::default(),
        };

        monitor.apply_estimate(estimate(None));

        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
        assert_eq!(
            monitor.state().position_established_at,
            Some(established_at)
        );
        assert_eq!(
            monitor.state().latest_estimate.as_ref().unwrap().position,
            None
        );
        assert_eq!(monitor.state().last_error, None);
        assert_eq!(monitor.state().last_capture_error, None);
    }

    #[test]
    fn inactivity_resets_timer_and_activity_restarts_it() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;

        monitor.set_position_timer_active(false);
        assert_eq!(monitor.state().position_established_at, None);
        monitor.set_position_timer_active(true);
        assert!(monitor.state().position_established_at.is_some());
        Ok(())
    }

    #[test]
    fn position_changes_while_timer_is_paused_do_not_restart_it() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;
        monitor.set_position_timer_active(false);

        monitor.sample(&[standing.try_clone()?])?;
        monitor.sample(&[standing])?;

        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
        assert_eq!(monitor.state().position_established_at, None);
        monitor.set_position_timer_active(true);
        assert!(monitor.state().position_established_at.is_some());
        Ok(())
    }

    #[test]
    fn capture_failure_preserves_last_known_position_and_estimate() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;
        monitor.sample(&[standing.try_clone()?])?;
        monitor.sample(&[standing])?;
        let last_estimate = monitor.state().latest_estimate.clone();

        monitor.record_capture_failure("camera unavailable");

        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
        assert_eq!(monitor.state().latest_estimate, last_estimate);
        assert_eq!(
            monitor.state().last_capture_error.as_deref(),
            Some("camera unavailable")
        );
        Ok(())
    }

    #[test]
    fn capture_failure_preserves_state_and_success_timestamp() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;
        let successful_capture_at = SystemTime::now();
        monitor.record_capture_success(successful_capture_at);
        let established_at = monitor.state().position_established_at;
        let latest_estimate = monitor.state().latest_estimate.clone();

        monitor.record_capture_failure("camera unavailable");

        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Sitting)
        );
        assert_eq!(monitor.state().position_established_at, established_at);
        assert_eq!(monitor.state().latest_estimate, latest_estimate);
        assert_eq!(
            monitor.state().last_successful_capture_at,
            Some(successful_capture_at)
        );
        assert_eq!(
            monitor.state().last_capture_error.as_deref(),
            Some("camera unavailable")
        );
        Ok(())
    }

    #[test]
    fn successful_capture_clears_previous_capture_failure() {
        let mut monitor = Monitor::new();
        monitor.record_capture_failure("camera unavailable");
        let captured_at = SystemTime::now();

        monitor.record_capture_success(captured_at);

        assert_eq!(
            monitor.state().last_successful_capture_at,
            Some(captured_at)
        );
        assert_eq!(monitor.state().last_capture_error, None);
    }

    #[test]
    fn failed_sample_analysis_preserves_last_known_position_and_estimate()
    -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;
        monitor.sample(&[standing.try_clone()?])?;
        monitor.sample(&[standing])?;
        let last_estimate = monitor.state().latest_estimate.clone();

        assert!(monitor.sample(&[]).is_err());

        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Standing)
        );
        assert_eq!(monitor.state().latest_estimate, last_estimate);
        assert!(monitor.state().last_error.is_some());
        Ok(())
    }

    #[test]
    fn failed_recalibration_preserves_previous_calibration_and_position()
    -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let mut monitor = Monitor::new();
        monitor.calibrate(DeskPosition::Sitting, vec![sitting], Duration::ZERO)?;

        assert!(
            monitor
                .calibrate(DeskPosition::Standing, vec![], Duration::ZERO)
                .is_err()
        );

        assert_eq!(
            monitor.calibration_info().unwrap().position,
            DeskPosition::Sitting
        );
        assert_eq!(
            monitor.state().calibration_position,
            Some(DeskPosition::Sitting)
        );
        assert_eq!(
            monitor.state().last_known_position,
            Some(DeskPosition::Sitting)
        );
        assert!(monitor.state().last_error.is_some());
        Ok(())
    }

    fn load_fixture(name: &str) -> Result<Mat, Box<dyn Error>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/public")
            .join(name);
        let image = imgcodecs::imread(&path.to_string_lossy(), imgcodecs::IMREAD_COLOR)?;
        if image.empty() {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "fixture image is empty").into(),
            );
        }
        Ok(image)
    }

    fn calibration(position: DeskPosition, frame: Mat) -> Result<Calibration, Box<dyn Error>> {
        Calibration::from_frames(position, vec![frame], Duration::ZERO)
    }

    fn measurement(has_vertical_shift: Option<bool>, dy: Option<f64>) -> PairMeasurement {
        measurement_with_confidence_and_dy(has_vertical_shift, dy, 0.75)
    }

    fn measurement_with_confidence(
        has_vertical_shift: Option<bool>,
        confidence: f64,
    ) -> PairMeasurement {
        measurement_with_confidence_and_dy(has_vertical_shift, None, confidence)
    }

    fn measurement_with_confidence_and_dy(
        has_vertical_shift: Option<bool>,
        dy: Option<f64>,
        confidence: f64,
    ) -> PairMeasurement {
        PairMeasurement {
            has_vertical_shift,
            dy,
            confidence,
        }
    }

    fn estimate(position: Option<DeskPosition>) -> PositionEstimate {
        PositionEstimate {
            position,
            pair_results: Vec::new(),
            sitting_votes: 0,
            standing_votes: 0,
            unavailable_pairs: 0,
            total_pairs: 0,
            median_dy: None,
            median_confidence: None,
        }
    }
}
