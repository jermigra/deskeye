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
        let tile_pairs = split_into_pairs(&self.reference, &self.comparison)?;
        let tile_measurements = measure_tile_pairs(&tile_pairs)?;
        let tile_votes: Vec<_> = tile_pairs
            .iter()
            .zip(&tile_measurements)
            .map(|(tile_pair, measurement)| {
                voting::create_tile_vote(tile_pair, measurement, Some(expected_direction))
            })
            .collect();
        let dy = aggregate::weighted_median(&tile_votes);
        let confidence = confidence::calculate(dy, &tile_measurements, &tile_votes);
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
                        near_zero_weight: vote.near_zero_weight(),
                        estimate_weight: vote.estimate_weight(),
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
                estimate: TranslationEstimate { dy, confidence },
                diagnostics,
            },
        })
    }
}

fn measure_tile_pairs(tile_pairs: &[tile::TilePair]) -> opencv::Result<Vec<TileMeasurements>> {
    tile_pairs
        .par_iter()
        .map(|tile_pair| {
            let profile = profiles::estimate_profile_translation(tile_pair)?;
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
    pub fn has_vertical_shift(&self) -> Option<bool> {
        self.dy
            .map(|dy| dy.abs() >= constants::MIN_MEANINGFUL_VERTICAL_SHIFT_PX)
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
    use super::{Analysis, ImagesLoaded};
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
        let tile_pairs = super::split_into_pairs(&reference, &comparison)?;

        let one_worker = ThreadPoolBuilder::new().num_threads(1).build()?;
        let four_workers = ThreadPoolBuilder::new().num_threads(4).build()?;
        let serial_pool_result = one_worker.install(|| super::measure_tile_pairs(&tile_pairs))?;
        let parallel_pool_result =
            four_workers.install(|| super::measure_tile_pairs(&tile_pairs))?;

        assert_eq!(serial_pool_result, parallel_pool_result);
        assert_eq!(serial_pool_result.len(), 21);
        assert!(serial_pool_result.windows(2).all(
            |pair| pair[0].bounds.x <= pair[1].bounds.x || pair[0].bounds.y < pair[1].bounds.y
        ));
        Ok(())
    }
}
