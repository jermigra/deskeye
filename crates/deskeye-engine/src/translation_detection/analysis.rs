use std::{error::Error, io, path::Path};

use opencv::{
    core::{AlgorithmHint, Mat},
    imgcodecs, imgproc,
    prelude::MatTraitConst,
};
use rayon::prelude::*;

use crate::{
    diagnostics::{
        AnalysisDiagnostics, PhaseMeasurement, ProfileMeasurement, ProfileStripMeasurement,
        TileBounds, TileDiagnostic, VoteMeasurement,
    },
    types::VerticalPixelDirection,
};

mod aggregate;
mod confidence;
mod constants;
mod phase;
mod profiles;
mod tile;
mod voting;

use tile::split_into_pairs;

/// Tunable parameters for tile construction, profile matching, voting, and confidence.
/// `Default` preserves the analysis behavior used by earlier versions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalysisConfig {
    pub base_tile_columns: i32,
    pub base_tile_rows: i32,
    pub tile_stride_divisor: i32,
    pub profile_strips_per_tile: usize,
    pub max_profile_shift_fraction: f64,
    pub min_profile_overlap_fraction: f64,
    pub profile_overlap_score_exponent: f64,
    pub subpixel_offset_limit: f64,
    pub center_region_half_width_fraction: f64,
    pub side_region_weight: f64,
    pub center_region_weight: f64,
    pub top_tile_weight: f64,
    pub middle_tile_weight: f64,
    pub bottom_tile_weight: f64,
    pub max_horizontal_dx_fraction: f64,
    pub dx_weight_floor: f64,
    pub profile_full_weight_response: f64,
    pub min_nonzero_vertical_shift_px: f64,
    pub near_zero_dy_estimate_weight: f64,
    pub min_meaningful_vertical_shift_px: f64,
    pub max_magnitude_spread_confidence_penalty: f64,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            base_tile_columns: constants::BASE_TILE_COLUMNS,
            base_tile_rows: constants::BASE_TILE_ROWS,
            tile_stride_divisor: constants::TILE_STRIDE_DIVISOR,
            profile_strips_per_tile: constants::PROFILE_STRIPS_PER_TILE,
            max_profile_shift_fraction: constants::MAX_PROFILE_SHIFT_FRACTION,
            min_profile_overlap_fraction: constants::MIN_PROFILE_OVERLAP_FRACTION,
            profile_overlap_score_exponent: constants::PROFILE_OVERLAP_SCORE_EXPONENT,
            subpixel_offset_limit: constants::SUBPIXEL_OFFSET_LIMIT,
            center_region_half_width_fraction: constants::CENTER_REGION_HALF_WIDTH_FRACTION,
            side_region_weight: constants::SIDE_REGION_WEIGHT,
            center_region_weight: constants::CENTER_REGION_WEIGHT,
            top_tile_weight: constants::TOP_TILE_WEIGHT,
            middle_tile_weight: constants::MIDDLE_TILE_WEIGHT,
            bottom_tile_weight: constants::BOTTOM_TILE_WEIGHT,
            max_horizontal_dx_fraction: constants::MAX_HORIZONTAL_DX_FRACTION,
            dx_weight_floor: constants::DX_WEIGHT_FLOOR,
            profile_full_weight_response: constants::PROFILE_FULL_WEIGHT_RESPONSE,
            min_nonzero_vertical_shift_px: constants::MIN_NONZERO_VERTICAL_SHIFT_PX,
            near_zero_dy_estimate_weight: constants::NEAR_ZERO_DY_ESTIMATE_WEIGHT,
            min_meaningful_vertical_shift_px: constants::MIN_MEANINGFUL_VERTICAL_SHIFT_PX,
            max_magnitude_spread_confidence_penalty:
                constants::MAX_MAGNITUDE_SPREAD_CONFIDENCE_PENALTY,
        }
    }
}

impl AnalysisConfig {
    pub fn validate(&self) -> io::Result<()> {
        if !(1..=32).contains(&self.base_tile_columns)
            || !(1..=32).contains(&self.base_tile_rows)
            || !(1..=64).contains(&self.tile_stride_divisor)
            || !(1..=64).contains(&self.profile_strips_per_tile)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tile columns, rows, stride divisor, and profile strip count must be within their safe limits",
            ));
        }
        for (name, value, min, max) in [
            (
                "maximum profile shift fraction",
                self.max_profile_shift_fraction,
                0.0,
                1.0,
            ),
            (
                "minimum profile overlap fraction",
                self.min_profile_overlap_fraction,
                f64::EPSILON,
                1.0,
            ),
            (
                "profile overlap score exponent",
                self.profile_overlap_score_exponent,
                0.0,
                8.0,
            ),
            (
                "subpixel offset limit",
                self.subpixel_offset_limit,
                0.0,
                0.5,
            ),
            (
                "center region half-width fraction",
                self.center_region_half_width_fraction,
                0.0,
                0.5,
            ),
            ("side region weight", self.side_region_weight, 0.0, 100.0),
            (
                "center region weight",
                self.center_region_weight,
                0.0,
                100.0,
            ),
            ("top tile weight", self.top_tile_weight, 0.0, 100.0),
            ("middle tile weight", self.middle_tile_weight, 0.0, 100.0),
            ("bottom tile weight", self.bottom_tile_weight, 0.0, 100.0),
            (
                "maximum horizontal motion fraction",
                self.max_horizontal_dx_fraction,
                f64::EPSILON,
                1.0,
            ),
            (
                "horizontal motion weight floor",
                self.dx_weight_floor,
                0.0,
                1.0,
            ),
            (
                "full profile response",
                self.profile_full_weight_response,
                f64::EPSILON,
                1.0,
            ),
            (
                "minimum nonzero vertical shift",
                self.min_nonzero_vertical_shift_px,
                f64::EPSILON,
                100_000.0,
            ),
            (
                "near-zero estimate weight",
                self.near_zero_dy_estimate_weight,
                0.0,
                1.0,
            ),
            (
                "meaningful vertical shift",
                self.min_meaningful_vertical_shift_px,
                f64::EPSILON,
                100_000.0,
            ),
            (
                "magnitude spread confidence penalty",
                self.max_magnitude_spread_confidence_penalty,
                0.0,
                1.0,
            ),
        ] {
            if !value.is_finite() || !(min..=max).contains(&value) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{name} must be finite and within {min}..={max}"),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PhaseTranslation {
    dx: f64,
    dy: f64,
    response: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ProfileTranslation {
    dy: f64,
    response: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct TileMeasurements {
    bounds: opencv::core::Rect,
    phase: PhaseTranslation,
    profile: Option<ProfileTranslation>,
    profile_strips: Vec<profiles::ProfileStripMeasurement>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct TileVote {
    dy: Option<f64>,
    weight_factors: TileWeightFactors,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct TileWeightFactors {
    location: f64,
    horizontal_motion: f64,
    profile_match: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ImagesLoaded;

#[derive(Debug, Clone)]
pub struct Analyzed {
    estimate: TranslationEstimate,
    diagnostics: AnalysisDiagnostics,
}

#[derive(Debug, Clone)]
pub struct Analysis<State> {
    reference: Mat,
    comparison: Mat,
    reference_label: Option<String>,
    comparison_label: Option<String>,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TranslationEstimate {
    pub dy: Option<f64>,
    pub confidence: f64,
    minimum_meaningful_shift_px: f64,
}

impl From<opencv::core::Rect> for TileBounds {
    fn from(bounds: opencv::core::Rect) -> Self {
        Self {
            x: bounds.x,
            y: bounds.y,
            width: bounds.width,
            height: bounds.height,
        }
    }
}

impl From<ProfileTranslation> for ProfileMeasurement {
    fn from(profile: ProfileTranslation) -> Self {
        Self {
            dy: profile.dy,
            response: profile.response,
        }
    }
}

impl Analysis<ImagesLoaded> {
    pub fn new(
        reference_path: impl AsRef<Path>,
        comparison_path: impl AsRef<Path>,
    ) -> Result<Self, Box<dyn Error>> {
        let reference = load_grayscale(reference_path.as_ref())?;
        let comparison = load_grayscale(comparison_path.as_ref())?;
        Ok(Self {
            reference,
            comparison,
            reference_label: Some(reference_path.as_ref().display().to_string()),
            comparison_label: Some(comparison_path.as_ref().display().to_string()),
            state: ImagesLoaded,
        })
    }

    /// Prepare an analysis from two in-memory images, converting them to grayscale.
    pub fn from_mats(reference: &Mat, comparison: &Mat) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            reference: to_grayscale(reference)?,
            comparison: to_grayscale(comparison)?,
            reference_label: None,
            comparison_label: None,
            state: ImagesLoaded,
        })
    }

    pub fn analyze(
        self,
        expected_direction: VerticalPixelDirection,
    ) -> Result<Analysis<Analyzed>, Box<dyn Error>> {
        self.analyze_with_config(expected_direction, &AnalysisConfig::default())
    }

    pub fn analyze_with_config(
        self,
        expected_direction: VerticalPixelDirection,
        config: &AnalysisConfig,
    ) -> Result<Analysis<Analyzed>, Box<dyn Error>> {
        config.validate()?;
        let tile_pairs = split_into_pairs(&self.reference, &self.comparison, config)?;
        let tile_measurements = measure_tile_pairs(&tile_pairs, config)?;
        let tile_votes: Vec<_> = tile_pairs
            .iter()
            .zip(&tile_measurements)
            .map(|(tile_pair, measurement)| {
                voting::create_tile_vote(tile_pair, measurement, Some(expected_direction), config)
            })
            .collect();
        let dy = aggregate::weighted_median(&tile_votes, config);
        let confidence = confidence::calculate(dy, &tile_measurements, &tile_votes, config);
        let diagnostics = AnalysisDiagnostics {
            expected_direction,
            tiles: tile_pairs
                .iter()
                .zip(&tile_measurements)
                .zip(&tile_votes)
                .map(|((_, measurement), vote)| TileDiagnostic {
                    bounds: measurement.bounds.into(),
                    phase: PhaseMeasurement {
                        dx: measurement.phase.dx,
                        dy: measurement.phase.dy,
                        response: measurement.phase.response,
                    },
                    profile: measurement.profile.map(Into::into),
                    profile_strips: measurement
                        .profile_strips
                        .iter()
                        .map(|strip| ProfileStripMeasurement {
                            bounds: strip.bounds.into(),
                            profile: strip.profile.map(Into::into),
                        })
                        .collect(),
                    vote: VoteMeasurement {
                        dy: vote.dy,
                        location_weight: vote.weight_factors.location,
                        horizontal_motion_weight: vote.weight_factors.horizontal_motion,
                        profile_match_weight: vote.weight_factors.profile_match,
                        evidence_weight: vote.evidence_weight(),
                        near_zero_weight: vote.near_zero_weight(config),
                        estimate_weight: vote.estimate_weight(config),
                    },
                })
                .collect(),
        };
        Ok(Analysis {
            reference: self.reference,
            comparison: self.comparison,
            reference_label: self.reference_label,
            comparison_label: self.comparison_label,
            state: Analyzed {
                estimate: TranslationEstimate {
                    dy,
                    confidence,
                    minimum_meaningful_shift_px: config.min_meaningful_vertical_shift_px,
                },
                diagnostics,
            },
        })
    }
}

fn measure_tile_pairs(
    tile_pairs: &[tile::TilePair],
    config: &AnalysisConfig,
) -> opencv::Result<Vec<TileMeasurements>> {
    tile_pairs
        .par_iter()
        .map(|tile_pair| {
            let profile = profiles::estimate_profile_translation(tile_pair, config)?;
            Ok(TileMeasurements {
                bounds: tile_pair.reference.bounds,
                phase: phase::estimate_phase_translation(tile_pair)?,
                profile: profile.translation,
                profile_strips: profile.strips,
            })
        })
        .collect()
}

impl Analysis<Analyzed> {
    pub fn estimate(&self) -> &TranslationEstimate {
        &self.state.estimate
    }

    /// Measurements produced by the engine while analyzing this frame pair.
    pub fn diagnostics(&self) -> &AnalysisDiagnostics {
        &self.state.diagnostics
    }
}

impl TranslationEstimate {
    pub fn minimum_meaningful_shift_px(&self) -> f64 {
        self.minimum_meaningful_shift_px
    }

    pub fn has_vertical_shift(&self) -> Option<bool> {
        self.dy
            .map(|dy| dy.abs() >= self.minimum_meaningful_shift_px)
    }
}

fn load_grayscale(path: &Path) -> Result<Mat, Box<dyn Error>> {
    let image = imgcodecs::imread(&path.to_string_lossy(), imgcodecs::IMREAD_GRAYSCALE)?;
    if image.empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("could not read an image from '{}'", path.display()),
        )
        .into());
    }
    Ok(image)
}

fn to_grayscale(image: &Mat) -> Result<Mat, Box<dyn Error>> {
    if image.empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "image is empty").into());
    }
    let mut grayscale = Mat::default();
    match image.channels() {
        1 => image.copy_to(&mut grayscale)?,
        3 => imgproc::cvt_color(
            image,
            &mut grayscale,
            imgproc::COLOR_BGR2GRAY,
            0,
            AlgorithmHint::ALGO_HINT_DEFAULT,
        )?,
        4 => imgproc::cvt_color(
            image,
            &mut grayscale,
            imgproc::COLOR_BGRA2GRAY,
            0,
            AlgorithmHint::ALGO_HINT_DEFAULT,
        )?,
        channels => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported image with {channels} color channels"),
            )
            .into());
        }
    }
    Ok(grayscale)
}

#[cfg(test)]
mod tests {
    use super::{Analysis, AnalysisConfig, ImagesLoaded};
    use crate::types::VerticalPixelDirection;
    use opencv::{
        core,
        prelude::{MatTrait, MatTraitConst},
    };
    use rayon::ThreadPoolBuilder;

    fn gray(width: i32, height: i32) -> opencv::Result<core::Mat> {
        core::Mat::new_rows_cols_with_default(height, width, core::CV_8UC1, core::Scalar::all(0.0))
    }

    #[test]
    fn diagnostics_expose_engine_measurements_and_vote_weights()
    -> Result<(), Box<dyn std::error::Error>> {
        let reference = gray(640, 480)?;
        let analysis = Analysis::<ImagesLoaded>::from_mats(&reference, &reference)?
            .analyze(VerticalPixelDirection::Down)?;

        assert_eq!(
            analysis.diagnostics().expected_direction,
            VerticalPixelDirection::Down
        );
        assert_eq!(analysis.diagnostics().tiles.len(), 21);
        let first = &analysis.diagnostics().tiles[0];
        assert_eq!(first.bounds.width, 160);
        assert!(!first.profile_strips.is_empty());
        assert_eq!(first.vote.dy, first.profile.map(|profile| profile.dy));
        assert!(first.vote.estimate_weight <= first.vote.evidence_weight);
        Ok(())
    }

    #[test]
    fn custom_tile_configuration_changes_analysis_geometry()
    -> Result<(), Box<dyn std::error::Error>> {
        let reference = gray(640, 480)?;
        let config = AnalysisConfig {
            base_tile_columns: 2,
            ..AnalysisConfig::default()
        };
        let analysis = Analysis::<ImagesLoaded>::from_mats(&reference, &reference)?
            .analyze_with_config(VerticalPixelDirection::Down, &config)?;

        assert_eq!(analysis.diagnostics().tiles.len(), 9);
        assert_eq!(analysis.diagnostics().tiles[0].bounds.width, 320);
        Ok(())
    }

    #[test]
    fn custom_meaningful_shift_threshold_is_used_for_classification() {
        let estimate = super::TranslationEstimate {
            dy: Some(3.5),
            confidence: 1.0,
            minimum_meaningful_shift_px: 4.0,
        };
        assert_eq!(estimate.has_vertical_shift(), Some(false));
    }

    #[test]
    fn algorithm_configuration_rejects_unsafe_and_non_finite_values() {
        for config in [
            AnalysisConfig {
                base_tile_columns: 0,
                ..AnalysisConfig::default()
            },
            AnalysisConfig {
                min_profile_overlap_fraction: f64::NAN,
                ..AnalysisConfig::default()
            },
            AnalysisConfig {
                dx_weight_floor: 1.1,
                ..AnalysisConfig::default()
            },
        ] {
            assert!(config.validate().is_err());
        }
    }

    #[test]
    fn from_mats_accepts_grayscale_and_color_images() -> Result<(), Box<dyn std::error::Error>> {
        let grayscale = gray(640, 480)?;
        let color =
            core::Mat::new_rows_cols_with_default(480, 640, core::CV_8UC3, core::Scalar::all(0.0))?;

        let analysis = Analysis::<ImagesLoaded>::from_mats(&grayscale, &color)?
            .analyze(VerticalPixelDirection::Down)?;

        assert_eq!(analysis.estimate().dy, None);
        assert_eq!(analysis.estimate().has_vertical_shift(), None);
        Ok(())
    }

    #[test]
    fn from_mats_rejects_empty_input() -> Result<(), Box<dyn std::error::Error>> {
        let empty = core::Mat::default();
        let image = gray(640, 480)?;
        assert!(Analysis::<ImagesLoaded>::from_mats(&empty, &image).is_err());
        Ok(())
    }

    #[test]
    fn analysis_rejects_mismatched_dimensions() -> Result<(), Box<dyn std::error::Error>> {
        let reference = gray(640, 480)?;
        let comparison = gray(641, 480)?;
        assert!(
            Analysis::<ImagesLoaded>::from_mats(&reference, &comparison)?
                .analyze(VerticalPixelDirection::Down)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn analysis_rejects_too_small_images() -> Result<(), Box<dyn std::error::Error>> {
        let reference = gray(7, 3)?;
        let comparison = gray(7, 3)?;
        assert!(
            Analysis::<ImagesLoaded>::from_mats(&reference, &comparison)?
                .analyze(VerticalPixelDirection::Down)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn file_constructor_reports_missing_images() {
        assert!(
            Analysis::<ImagesLoaded>::new("missing-reference.jpg", "missing-comparison.jpg")
                .is_err()
        );
    }

    #[test]
    fn meaningful_shift_threshold_is_signed_and_inclusive() {
        use super::TranslationEstimate;

        for (dy, expected) in [(2.99, false), (3.0, true), (-3.0, true)] {
            assert_eq!(
                (TranslationEstimate {
                    dy: Some(dy),
                    confidence: 1.0,
                    minimum_meaningful_shift_px: super::constants::MIN_MEANINGFUL_VERTICAL_SHIFT_PX,
                })
                .has_vertical_shift(),
                Some(expected)
            );
        }
    }

    #[test]
    fn parallel_tile_measurements_are_stable_across_pool_sizes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut reference = gray(640, 480)?;
        let mut state = 0x1234_5678_u32;
        for y in 0..reference.rows() {
            for x in 0..reference.cols() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *reference.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }
        let comparison = reference.try_clone()?;
        let config = AnalysisConfig::default();
        let tile_pairs = super::split_into_pairs(&reference, &comparison, &config)?;

        let one_worker = ThreadPoolBuilder::new().num_threads(1).build()?;
        let four_workers = ThreadPoolBuilder::new().num_threads(4).build()?;
        let serial_pool_result =
            one_worker.install(|| super::measure_tile_pairs(&tile_pairs, &config))?;
        let parallel_pool_result =
            four_workers.install(|| super::measure_tile_pairs(&tile_pairs, &config))?;

        assert_eq!(serial_pool_result, parallel_pool_result);
        assert_eq!(serial_pool_result.len(), 21);
        assert!(serial_pool_result.windows(2).all(
            |pair| pair[0].bounds.x <= pair[1].bounds.x || pair[0].bounds.y < pair[1].bounds.y
        ));
        Ok(())
    }
}
