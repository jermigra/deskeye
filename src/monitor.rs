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
}

#[derive(Clone, Debug, PartialEq)]
pub struct PairResult {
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
    /// Position used to interpret all estimates from the current reference frames.
    pub calibration_position: Option<DeskPosition>,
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
    calibration: Option<Calibration>,
    state: MonitorState,
    position_timer_paused: bool,
    minimum_position_confidence_percent: f64,
    analysis_config: AnalysisConfig,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            calibration: None,
            state: MonitorState::default(),
            position_timer_paused: false,
            minimum_position_confidence_percent: DEFAULT_MINIMUM_POSITION_CONFIDENCE_PERCENT,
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
        self.calibration = None;
        self.state.calibration_position = None;
        self.state.last_known_position = None;
        self.state.position_established_at = None;
        self.state.latest_estimate = None;
        self.state.last_error = None;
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
        self.calibration
            .as_ref()
            .map(|calibration| CalibrationInfo {
                position: calibration.position,
                frame_count: calibration.reference_frames.len(),
                capture_elapsed: calibration.capture_elapsed,
                width: calibration.width,
                height: calibration.height,
            })
    }

    /// Flip the current position and relabel the existing rolling reference to
    /// match the user's correction. No camera capture is needed.
    pub fn force_opposite_position(&mut self) -> Option<DeskPosition> {
        let calibration = self.calibration.as_mut()?;
        let position = calibration.position.opposite();
        calibration.position = position;
        self.state.calibration_position = Some(position);
        self.state.last_known_position = Some(position);
        self.state.position_established_at = if self.position_timer_paused {
            None
        } else {
            Some(SystemTime::now())
        };
        self.state.latest_estimate = None;
        self.state.last_error = None;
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
        self.calibration = Some(calibration);
        self.state.calibration_position = Some(position);
        if !self.position_timer_paused
            && (self.state.last_known_position != Some(position)
                || self.state.position_established_at.is_none())
        {
            self.state.position_established_at = Some(SystemTime::now());
        }
        self.state.last_known_position = Some(position);
        self.state.latest_estimate = None;
        self.state.last_error = None;
        Ok(info)
    }

    /// Estimate from a newly captured batch and promote it to the rolling reference
    /// only when the leading position reaches the configured confidence threshold.
    pub fn sample(&mut self, current_frames: &[Mat]) -> Result<PositionEstimate, Box<dyn Error>> {
        let Some(calibration) = self.calibration.as_ref() else {
            let error: Box<dyn Error> = io::Error::new(
                io::ErrorKind::InvalidInput,
                "desk position must be calibrated before sampling",
            )
            .into();
            self.state.last_error = Some(error.to_string());
            return Err(error);
        };

        let previous_position = calibration.position;
        let estimate = match calibration.estimate(current_frames, &self.analysis_config) {
            Ok(estimate) => estimate,
            Err(error) => {
                self.state.last_error = Some(error.to_string());
                return Err(error);
            }
        };
        self.apply_estimate(estimate.clone());
        if estimate.has_confident_position(self.minimum_position_confidence_percent) {
            let position = estimate
                .position
                .expect("confident estimate has a position");
            let reference_frames = current_frames
                .iter()
                .map(Mat::try_clone)
                .collect::<opencv::Result<Vec<_>>>()?;
            let replacement = Calibration::from_frames(position, reference_frames, Duration::ZERO)?;
            self.calibration = Some(replacement);
            self.state.calibration_position = Some(position);
            if previous_position != position && !self.position_timer_paused {
                self.state.position_established_at = Some(SystemTime::now());
            }
        }
        Ok(estimate)
    }

    /// Record a calibration or analysis failure without changing the last known position.
    pub fn record_sampling_failure(&mut self, error: impl fmt::Display) {
        self.state.last_error = Some(error.to_string());
    }

    /// Record a successful camera capture and clear any prior capture warning.
    pub fn record_capture_success(&mut self, captured_at: SystemTime) {
        self.state.last_successful_capture_at = Some(captured_at);
        self.state.last_capture_error = None;
    }

    /// Record a camera failure without changing the last known desk state.
    pub fn record_capture_failure(&mut self, error: impl fmt::Display) {
        self.state.last_capture_error = Some(error.to_string());
    }

    fn apply_estimate(&mut self, estimate: PositionEstimate) {
        if estimate.has_confident_position(self.minimum_position_confidence_percent)
            && let Some(position) = estimate.position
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

    Ok(aggregate_measurements(calibration.position, &measurements))
}

fn aggregate_measurements(
    calibrated_position: DeskPosition,
    measurements: &[PairMeasurement],
) -> PositionEstimate {
    let mut sitting_votes = 0;
    let mut standing_votes = 0;
    let mut unavailable_pairs = 0;
    let mut sitting_weight = 0.0;
    let mut standing_weight = 0.0;

    for measurement in measurements {
        let vote = match measurement.has_vertical_shift {
            Some(true) => Some(calibrated_position.opposite()),
            Some(false) => Some(calibrated_position),
            None => None,
        };
        match vote {
            Some(DeskPosition::Sitting) => {
                sitting_votes += 1;
                sitting_weight += confidence_weight(measurement.confidence);
            }
            Some(DeskPosition::Standing) => {
                standing_votes += 1;
                standing_weight += confidence_weight(measurement.confidence);
            }
            None => unavailable_pairs += 1,
        }
    }

    let position = match sitting_weight.total_cmp(&standing_weight) {
        std::cmp::Ordering::Greater => Some(DeskPosition::Sitting),
        std::cmp::Ordering::Less => Some(DeskPosition::Standing),
        std::cmp::Ordering::Equal => None,
    };
    let total_confidence_weight: f64 = measurements
        .iter()
        .map(|measurement| confidence_weight(measurement.confidence))
        .sum();
    let pair_results = measurements
        .iter()
        .map(|measurement| {
            let pair_position = match measurement.has_vertical_shift {
                Some(true) => Some(calibrated_position.opposite()),
                Some(false) => Some(calibrated_position),
                None => None,
            };
            let impact_ratio_percent = (total_confidence_weight > 0.0).then(|| {
                confidence_weight(measurement.confidence) / total_confidence_weight * 100.0
            });
            PairResult {
                position: pair_position,
                dy: measurement.dy,
                confidence: measurement.confidence,
                impact_ratio_percent,
            }
        })
        .collect();

    PositionEstimate {
        position,
        pair_results,
        sitting_votes,
        standing_votes,
        unavailable_pairs,
        total_pairs: measurements.len(),
        median_dy: median(
            &measurements
                .iter()
                .filter_map(|measurement| measurement.dy)
                .collect::<Vec<_>>(),
        ),
        median_confidence: median(
            &measurements
                .iter()
                .map(|measurement| measurement.confidence)
                .collect::<Vec<_>>(),
        ),
    }
}

/// Confidence is a [0, 1] score; invalid scores contribute no weight.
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
    fn confidence_confirmation_requires_at_least_sixty_percent_of_positional_weight() {
        let estimate = |winner, winner_confidence, other_confidence| PositionEstimate {
            position: Some(winner),
            pair_results: vec![
                PairResult {
                    position: Some(winner),
                    dy: None,
                    confidence: winner_confidence,
                    impact_ratio_percent: None,
                },
                PairResult {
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

        assert!(!estimate(DeskPosition::Standing, 0.59, 0.41).has_confident_position(60.0));
        assert!(estimate(DeskPosition::Standing, 0.60, 0.40).has_confident_position(60.0));
        assert!(!estimate(DeskPosition::Standing, 0.5, 0.5).has_confident_position(60.0));
    }

    #[test]
    fn close_estimate_does_not_change_last_known_position_before_confirmation() {
        let established_at = SystemTime::UNIX_EPOCH;
        let mut monitor = Monitor {
            calibration: None,
            state: MonitorState {
                last_known_position: Some(DeskPosition::Sitting),
                position_established_at: Some(established_at),
                ..MonitorState::default()
            },
            position_timer_paused: false,
            minimum_position_confidence_percent: 60.0,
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
        assert_eq!(estimate.pair_results[0].impact_ratio_percent, Some(25.0));
        assert_eq!(estimate.pair_results[1].impact_ratio_percent, Some(25.0));
        assert_eq!(estimate.pair_results[2].impact_ratio_percent, Some(25.0));
        assert_eq!(estimate.pair_results[3].impact_ratio_percent, Some(25.0));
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
    fn standing_calibration_detects_sitting_fixture() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let calibration = calibration(DeskPosition::Standing, standing)?;

        let estimate = calibration.estimate(&[sitting], &AnalysisConfig::default())?;

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
        Ok(())
    }

    #[test]
    fn monitor_establishes_and_refreshes_reference_after_a_confident_sample()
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

        let estimate = monitor.sample(&[standing.try_clone()?])?;

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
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
        let next_estimate = monitor.sample(&[standing.try_clone()?])?;
        assert_eq!(next_estimate.position, Some(DeskPosition::Standing));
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
            calibration: None,
            state,
            position_timer_paused: false,
            minimum_position_confidence_percent: 60.0,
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
