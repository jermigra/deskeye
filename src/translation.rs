use std::{error::Error, io, path::Path};

use opencv::{
    core::{self, AlgorithmHint, Mat, Scalar},
    imgcodecs, imgproc,
    prelude::{MatTraitConst, MatTraitConstManual, MatTraitManual},
};
use rayon::prelude::*;

const BASE_TILE_COLUMNS: i32 = 4;
const BASE_TILE_ROWS: i32 = 2;
const TILE_STRIDE_DIVISOR: i32 = 2;
const PROFILE_STRIPS_PER_TILE: usize = 4;

// The central region is more likely to contain the person. This is a half-width
// fraction, so 0.10 downweights the central 20% of the image.
const CENTER_REGION_HALF_WIDTH_FRACTION: f64 = 0.10;
const SIDE_REGION_WEIGHT: f64 = 1.0;
const CENTER_REGION_WEIGHT: f64 = 0.25;
const TOP_TILE_WEIGHT: f64 = 1.0;
const MIDDLE_TILE_WEIGHT: f64 = 0.20;
// The bottom may contain the desk or the person, so keep it eligible but low.
const BOTTOM_TILE_RESPONSE_WEIGHT: f64 = 0.025;

// Strongly downweight horizontal motion around 4% of tile width; the original
// 10% knee left moderately moving foreground tiles too influential.
const MAX_HORIZONTAL_DX_FRACTION: f64 = 0.04;
const DX_WEIGHT_FLOOR: f64 = 0.03;
const PROFILE_FULL_WEIGHT_RESPONSE: f64 = 0.55;

const MIN_NONZERO_VERTICAL_SHIFT_PX: f64 = 3.0;
// Near-zero tile estimates still count against a shift in confidence, but pull
// less strongly on the numeric estimate.
const NEAR_ZERO_DY_ESTIMATE_WEIGHT: f64 = 0.4;
pub const MIN_MEANINGFUL_VERTICAL_SHIFT_PX: f64 = 3.0;
const MAX_PROFILE_SHIFT_FRACTION: f64 = 0.5;
const MIN_PROFILE_OVERLAP_FRACTION: f64 = 0.5;
const PROFILE_OVERLAP_SCORE_EXPONENT: f64 = 1.0;
const SUBPIXEL_OFFSET_LIMIT: f64 = 0.5;

// Perspective/parallax can legitimately spread background magnitudes. Keep its
// effect on confidence deliberately small.
const MAX_MAGNITUDE_SPREAD_CONFIDENCE_PENALTY: f64 = 0.10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpectedVerticalDirection {
    Down,
    Up,
}

pub fn compare_frames(
    reference_path: &Path,
    comparison_path: &Path,
    expected_direction: ExpectedVerticalDirection,
) -> Result<(), Box<dyn Error>> {
    let reference = load_grayscale(reference_path)?;
    let comparison = load_grayscale(comparison_path)?;
    let analysis = analyze_grayscale_frames(&reference, &comparison, expected_direction)?;
    let direction_label = match expected_direction {
        ExpectedVerticalDirection::Down => "down (dy >= 0)",
        ExpectedVerticalDirection::Up => "up (dy <= 0)",
    };

    println!(
        "Tile results ({} overlapping windows, {} columns x {} rows, {}x{} px):",
        analysis.tiles.len(),
        analysis.columns,
        analysis.rows,
        analysis.tile_width,
        analysis.tile_height
    );
    println!(
        "Expected vertical direction: {direction_label}; opposite tile estimates vote as zero"
    );
    for tile in &analysis.tiles {
        println!(
            "  row {}, column {} at ({}, {}): 2D dx={:.2} px, dy={:.2} px, response={:.4}; profile dy raw/vote={}/{}, response={}; weights location/dx/profile/base/estimate={:.3}/{:.3}/{:.3}/{:.3}/{:.3}; confidence overlap factor={:.3}; supports result={}",
            tile.row + 1,
            tile.column + 1,
            tile.x,
            tile.y,
            tile.dx,
            tile.dy,
            tile.response,
            format_optional(tile.profile_dy, 2),
            format_optional(tile.dy_vote, 2),
            format_optional(tile.profile_response, 4),
            tile.location_weight,
            tile.dx_weight,
            tile.profile_response_weight,
            tile.weight,
            tile.dy_estimate_weight,
            tile.overlap_confidence_weight,
            tile.supports_result,
        );
        for strip in &tile.profile_strips {
            println!(
                "    strip {} at x={} ({} px): profile dy={}, response={}, response weight={:.3}, within-tile dy weight={:.3}",
                strip.index + 1,
                strip.x,
                strip.width,
                format_optional(strip.profile_dy, 2),
                format_optional(strip.profile_response, 4),
                strip.response_weight,
                strip.estimate_weight,
            );
        }
    }

    println!(
        "Estimated image-content vertical shift: {} px",
        format_optional(analysis.dy, 2)
    );
    match analysis.has_vertical_shift {
        Some(true) => println!(
            "Meaningful vertical shift: yes (|dy| >= {:.1} px)",
            MIN_MEANINGFUL_VERTICAL_SHIFT_PX
        ),
        Some(false) => println!(
            "Meaningful vertical shift: no (|dy| < {:.1} px)",
            MIN_MEANINGFUL_VERTICAL_SHIFT_PX
        ),
        None => println!("Meaningful vertical shift: unavailable (no usable profiles)"),
    }
    println!(
        "Confidence: {:.3} (reliability score, not a probability)",
        analysis.confidence
    );
    println!(
        "Weighted support: {:.3}/{:.3} from {} of {} tiles",
        analysis.support_weight,
        analysis.potential_support_weight,
        analysis.supporting_tiles,
        analysis.tiles.len()
    );
    println!(
        "2D diagnostic only: median dy={}, median response={}",
        format_optional(analysis.median_2d_dy, 2),
        format_optional(analysis.median_2d_response, 4)
    );
    println!("Positive dy means image content moved down.");
    Ok(())
}

fn format_optional(value: Option<f64>, precision: usize) -> String {
    value
        .map(|value| format!("{value:.precision$}"))
        .unwrap_or_else(|| "n/a".to_owned())
}

pub fn load_grayscale(path: &Path) -> Result<Mat, Box<dyn Error>> {
    let color_image = imgcodecs::imread(&path.to_string_lossy(), imgcodecs::IMREAD_COLOR)?;
    if color_image.empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("could not read an image from '{}'", path.display()),
        )
        .into());
    }

    let mut grayscale_image = Mat::default();
    imgproc::cvt_color(
        &color_image,
        &mut grayscale_image,
        imgproc::COLOR_BGR2GRAY,
        0,
        AlgorithmHint::ALGO_HINT_DEFAULT,
    )?;

    Ok(grayscale_image)
}

#[derive(Debug, Clone)]
pub struct TileMeasurement {
    pub row: usize,
    pub column: usize,
    pub x: i32,
    pub y: i32,
    /// Horizontal shift from 2D phase correlation; used only to downweight the tile.
    pub dx: f64,
    /// Vertical shift from 2D phase correlation; diagnostic only.
    pub dy: f64,
    /// 2D phase-correlation response; diagnostic only.
    pub response: f64,
    /// Unmodified signed vertical-profile measurement.
    pub profile_dy: Option<f64>,
    /// Value used as this tile's vote after neutralizing estimates opposing the expected direction.
    pub dy_vote: Option<f64>,
    pub profile_response: Option<f64>,
    pub profile_strips: Vec<ProfileStripMeasurement>,
    pub location_weight: f64,
    pub dx_weight: f64,
    pub profile_response_weight: f64,
    /// Product of location, dx, and profile-response weights before neutral-vote discount.
    pub weight: f64,
    /// Weight used for the weighted-median estimate after reducing near-zero votes.
    pub dy_estimate_weight: f64,
    /// Tile weight adjusted for overlapping windows. Used only for confidence.
    pub overlap_confidence_weight: f64,
    pub supports_result: bool,
}

#[derive(Debug, Clone)]
pub struct ProfileStripMeasurement {
    pub index: usize,
    pub x: i32,
    pub width: i32,
    pub profile_dy: Option<f64>,
    pub profile_response: Option<f64>,
    pub response_weight: f64,
    pub estimate_weight: f64,
}

#[derive(Debug)]
pub struct FrameAnalysis {
    pub tile_width: i32,
    pub tile_height: i32,
    pub columns: usize,
    pub rows: usize,
    pub tiles: Vec<TileMeasurement>,
    /// Weighted-median vertical-profile estimate. `None` means no usable profile votes.
    pub dy: Option<f64>,
    /// `None` when `dy` is unavailable; otherwise uses the configured shift threshold.
    pub has_vertical_shift: Option<bool>,
    /// Relative reliability score in [0, 1], not a probability.
    pub confidence: f64,
    pub supporting_tiles: usize,
    pub support_weight: f64,
    pub potential_support_weight: f64,
    /// 2D phase-correlation values are retained for diagnostics only.
    pub median_2d_dy: Option<f64>,
    pub median_2d_response: Option<f64>,
    pub median_profile_response: Option<f64>,
}

pub fn analyze_grayscale_frames(
    reference: &Mat,
    comparison: &Mat,
    expected_direction: ExpectedVerticalDirection,
) -> Result<FrameAnalysis, Box<dyn Error>> {
    let TileAnalysis {
        tile_width,
        tile_height,
        columns,
        rows,
        mut tiles,
    } = estimate_tile_translations(reference, comparison, expected_direction)?;

    let summary = summarize_tiles(&mut tiles, tile_width, tile_height);
    let measurements = tiles
        .into_iter()
        .map(|tile| TileMeasurement {
            row: tile.row,
            column: tile.column,
            x: tile.x,
            y: tile.y,
            dx: tile.translation.dx,
            dy: tile.translation.dy,
            response: tile.translation.response,
            profile_dy: tile.profile_translation.map(|translation| translation.dy),
            dy_vote: tile.dy_vote,
            profile_response: tile
                .profile_translation
                .map(|translation| translation.response),
            profile_strips: tile
                .profile_strips
                .into_iter()
                .map(|strip| ProfileStripMeasurement {
                    index: strip.index,
                    x: strip.x,
                    width: strip.width,
                    profile_dy: strip.translation.map(|translation| translation.dy),
                    profile_response: strip.translation.map(|translation| translation.response),
                    response_weight: strip.response_weight,
                    estimate_weight: strip.estimate_weight,
                })
                .collect(),
            location_weight: tile.location_weight,
            dx_weight: tile.dx_weight,
            profile_response_weight: tile.profile_response_weight,
            weight: tile.weight,
            dy_estimate_weight: tile.dy_estimate_weight,
            overlap_confidence_weight: tile.overlap_confidence_weight,
            supports_result: tile.supports_result,
        })
        .collect();

    Ok(FrameAnalysis {
        tile_width,
        tile_height,
        columns,
        rows,
        tiles: measurements,
        dy: summary.dy,
        has_vertical_shift: summary.has_vertical_shift,
        confidence: summary.confidence,
        supporting_tiles: summary.supporting_tiles,
        support_weight: summary.support_weight,
        potential_support_weight: summary.potential_support_weight,
        median_2d_dy: summary.median_2d_dy,
        median_2d_response: summary.median_2d_response,
        median_profile_response: summary.median_profile_response,
    })
}

#[derive(Clone, Copy)]
struct Translation {
    dx: f64,
    dy: f64,
    response: f64,
}

fn estimate_translation(reference: &Mat, comparison: &Mat) -> Result<Translation, Box<dyn Error>> {
    if reference.size()? != comparison.size()? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reference and comparison images must have the same dimensions",
        )
        .into());
    }

    let mut reference_float = Mat::default();
    reference.convert_to(&mut reference_float, core::CV_32F, 1.0, 0.0)?;

    let mut comparison_float = Mat::default();
    comparison.convert_to(&mut comparison_float, core::CV_32F, 1.0, 0.0)?;

    let mut window = Mat::default();
    imgproc::create_hanning_window(&mut window, reference_float.size()?, core::CV_32F)?;

    let mut response = 0.0;
    let shift =
        imgproc::phase_correlate(&reference_float, &comparison_float, &window, &mut response)?;

    Ok(Translation {
        dx: shift.x,
        dy: shift.y,
        response,
    })
}

fn estimate_vertical_profile_translation(
    reference: &Mat,
    comparison: &Mat,
) -> Result<Option<Translation>, Box<dyn Error>> {
    if reference.size()? != comparison.size()? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reference and comparison profile tiles must have the same dimensions",
        )
        .into());
    }

    let reference_profile = row_mean_profile(reference)?;
    let comparison_profile = row_mean_profile(comparison)?;
    let (Some(reference_profile), Some(comparison_profile)) =
        (reference_profile, comparison_profile)
    else {
        return Ok(None);
    };

    correlate_vertical_profiles(&reference_profile, &comparison_profile)
}

fn correlate_vertical_profiles(
    reference: &[f32],
    comparison: &[f32],
) -> Result<Option<Translation>, Box<dyn Error>> {
    if reference.len() != comparison.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "vertical profiles must have the same length",
        )
        .into());
    }
    if reference.len() < 2 {
        return Ok(None);
    }

    let length = reference.len();
    let cross_correlation = linear_cross_correlation(reference, comparison)?;
    let (reference_sum, reference_square_sum) = prefix_sums(reference);
    let (comparison_sum, comparison_square_sum) = prefix_sums(comparison);
    let max_shift = (length as f64 * MAX_PROFILE_SHIFT_FRACTION).floor() as isize;
    let (first_shift, last_shift) = (-max_shift, max_shift);
    let mut scores = Vec::with_capacity((last_shift - first_shift + 1) as usize);
    for shift in first_shift..=last_shift {
        scores.push((
            shift,
            overlap_adjusted_correlation(
                reference,
                shift,
                &cross_correlation,
                &reference_sum,
                &reference_square_sum,
                &comparison_sum,
                &comparison_square_sum,
            ),
        ));
    }

    let Some(best_index) = scores
        .iter()
        .enumerate()
        .filter_map(|(index, (_, score))| score.map(|score| (index, score)))
        .max_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(index, _)| index)
    else {
        return Ok(None);
    };
    let (best_shift, response) = scores[best_index];
    let Some(response) = response else {
        return Ok(None);
    };

    let subpixel_offset = if best_index > 0 && best_index + 1 < scores.len() {
        let (left_shift, left_score) = scores[best_index - 1];
        let (right_shift, right_score) = scores[best_index + 1];
        if left_shift == best_shift - 1 && right_shift == best_shift + 1 {
            match (left_score, right_score) {
                (Some(left), Some(right)) => {
                    let denominator = left - 2.0 * response + right;
                    if denominator.abs() > f64::EPSILON {
                        (0.5 * (left - right) / denominator)
                            .clamp(-SUBPIXEL_OFFSET_LIMIT, SUBPIXEL_OFFSET_LIMIT)
                    } else {
                        0.0
                    }
                }
                _ => 0.0,
            }
        } else {
            0.0
        }
    } else {
        0.0
    };

    Ok(Some(Translation {
        dx: 0.0,
        dy: best_shift as f64 + subpixel_offset,
        response,
    }))
}

fn linear_cross_correlation(
    reference: &[f32],
    comparison: &[f32],
) -> Result<Vec<f32>, Box<dyn Error>> {
    let fft_length = (reference.len() * 2 - 1).next_power_of_two();
    let mut reference_input =
        Mat::new_rows_cols_with_default(fft_length as i32, 1, core::CV_32F, Scalar::all(0.0))?;
    let mut comparison_input =
        Mat::new_rows_cols_with_default(fft_length as i32, 1, core::CV_32F, Scalar::all(0.0))?;
    reference_input.data_typed_mut::<f32>()?[..reference.len()].copy_from_slice(reference);
    comparison_input.data_typed_mut::<f32>()?[..comparison.len()].copy_from_slice(comparison);

    let mut reference_spectrum = Mat::default();
    let mut comparison_spectrum = Mat::default();
    core::dft(
        &reference_input,
        &mut reference_spectrum,
        core::DFT_COMPLEX_OUTPUT,
        0,
    )?;
    core::dft(
        &comparison_input,
        &mut comparison_spectrum,
        core::DFT_COMPLEX_OUTPUT,
        0,
    )?;

    let mut cross_spectrum =
        Mat::new_rows_cols_with_default(fft_length as i32, 1, core::CV_32FC2, Scalar::all(0.0))?;
    let reference_bins = reference_spectrum.data_typed::<core::Vec2f>()?;
    let comparison_bins = comparison_spectrum.data_typed::<core::Vec2f>()?;
    for ((reference_bin, comparison_bin), cross_bin) in reference_bins
        .iter()
        .zip(comparison_bins)
        .zip(cross_spectrum.data_typed_mut::<core::Vec2f>()?.iter_mut())
    {
        // conj(reference) * comparison yields sum(reference[i] * comparison[i + dy]).
        cross_bin[0] = reference_bin[0] * comparison_bin[0] + reference_bin[1] * comparison_bin[1];
        cross_bin[1] = reference_bin[0] * comparison_bin[1] - reference_bin[1] * comparison_bin[0];
    }

    let mut correlation = Mat::default();
    core::idft(
        &cross_spectrum,
        &mut correlation,
        core::DFT_REAL_OUTPUT | core::DFT_SCALE,
        0,
    )?;
    Ok(correlation.data_typed::<f32>()?.to_vec())
}

fn prefix_sums(values: &[f32]) -> (Vec<f64>, Vec<f64>) {
    let mut sums = Vec::with_capacity(values.len() + 1);
    let mut square_sums = Vec::with_capacity(values.len() + 1);
    sums.push(0.0);
    square_sums.push(0.0);
    for value in values {
        let value = f64::from(*value);
        sums.push(sums.last().copied().unwrap() + value);
        square_sums.push(square_sums.last().copied().unwrap() + value * value);
    }
    (sums, square_sums)
}

fn overlap_adjusted_correlation(
    reference: &[f32],
    shift: isize,
    cross_correlation: &[f32],
    reference_sum: &[f64],
    reference_square_sum: &[f64],
    comparison_sum: &[f64],
    comparison_square_sum: &[f64],
) -> Option<f64> {
    let length = reference.len() as isize;
    let reference_start = (-shift).max(0) as usize;
    let reference_end = (length - shift).min(length) as usize;
    let comparison_start = (reference_start as isize + shift) as usize;
    let comparison_end = comparison_start + reference_end - reference_start;
    let overlap = reference_end.saturating_sub(reference_start);
    let minimum_overlap = (reference.len() as f64 * MIN_PROFILE_OVERLAP_FRACTION).ceil() as usize;
    if overlap < minimum_overlap {
        return None;
    }

    let sum_reference = reference_sum[reference_end] - reference_sum[reference_start];
    let sum_comparison = comparison_sum[comparison_end] - comparison_sum[comparison_start];
    let sum_square_reference =
        reference_square_sum[reference_end] - reference_square_sum[reference_start];
    let sum_square_comparison =
        comparison_square_sum[comparison_end] - comparison_square_sum[comparison_start];
    let correlation_index = if shift < 0 {
        (cross_correlation.len() as isize + shift) as usize
    } else {
        shift as usize
    };
    let sum_product = f64::from(cross_correlation[correlation_index]);
    let covariance = sum_product - sum_reference * sum_comparison / overlap as f64;
    let reference_variance = sum_square_reference - sum_reference * sum_reference / overlap as f64;
    let comparison_variance =
        sum_square_comparison - sum_comparison * sum_comparison / overlap as f64;

    let denominator = (reference_variance * comparison_variance).sqrt();
    if denominator <= f64::EPSILON || !denominator.is_finite() {
        return None;
    }

    let normalized_correlation = (covariance / denominator).clamp(-1.0, 1.0);
    let overlap_fraction = overlap as f64 / length as f64;
    Some(normalized_correlation * overlap_fraction.powf(PROFILE_OVERLAP_SCORE_EXPONENT))
}

fn row_mean_profile(image: &Mat) -> Result<Option<Vec<f32>>, Box<dyn Error>> {
    let size = image.size()?;
    if size.height < 2 || size.width < 1 {
        return Ok(None);
    }

    let mut image_float = Mat::default();
    image.convert_to(&mut image_float, core::CV_32F, 1.0, 0.0)?;

    let mut profile = Vec::with_capacity(size.height as usize);
    for row in 0..size.height {
        let mut sum = 0.0_f64;
        for column in 0..size.width {
            sum += f64::from(*image_float.at_2d::<f32>(row, column)?);
        }
        profile.push((sum / f64::from(size.width)) as f32);
    }

    let mean = profile.iter().map(|value| f64::from(*value)).sum::<f64>() / profile.len() as f64;
    let variance = profile
        .iter()
        .map(|value| (f64::from(*value) - mean).powi(2))
        .sum::<f64>()
        / profile.len() as f64;
    let standard_deviation = variance.sqrt();
    if !standard_deviation.is_finite() || standard_deviation <= f64::EPSILON {
        return Ok(None);
    }

    for value in &mut profile {
        *value = ((f64::from(*value) - mean) / standard_deviation) as f32;
    }

    Ok(Some(profile))
}

struct TileTranslation {
    row: usize,
    column: usize,
    x: i32,
    y: i32,
    translation: Translation,
    profile_translation: Option<Translation>,
    dy_vote: Option<f64>,
    profile_strips: Vec<ProfileStripTranslation>,
    location_weight: f64,
    dx_weight: f64,
    profile_response_weight: f64,
    weight: f64,
    dy_estimate_weight: f64,
    overlap_confidence_weight: f64,
    supports_result: bool,
}

struct ProfileStripTranslation {
    index: usize,
    x: i32,
    width: i32,
    translation: Option<Translation>,
    response_weight: f64,
    estimate_weight: f64,
}

struct TileAnalysis {
    tile_width: i32,
    tile_height: i32,
    columns: usize,
    rows: usize,
    tiles: Vec<TileTranslation>,
}

#[derive(Clone, Copy)]
struct TilePosition {
    row: usize,
    column: usize,
    x: i32,
    y: i32,
}

#[derive(Clone, Copy)]
struct TileDimensions {
    width: i32,
    height: i32,
    image_width: i32,
    rows: usize,
}

fn estimate_tile_translations(
    reference: &Mat,
    comparison: &Mat,
    expected_direction: ExpectedVerticalDirection,
) -> Result<TileAnalysis, Box<dyn Error>> {
    if reference.size()? != comparison.size()? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reference and comparison images must have the same dimensions",
        )
        .into());
    }

    let size = reference.size()?;
    let tile_width = size.width / BASE_TILE_COLUMNS;
    let tile_height = size.height / BASE_TILE_ROWS;
    if tile_width < 2 || tile_height < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "images are too small to create useful phase-correlation tiles",
        )
        .into());
    }

    let x_starts = overlapping_tile_starts(size.width, tile_width);
    let y_starts = overlapping_tile_starts(size.height, tile_height);
    let rows = y_starts.len();
    let tile_positions: Vec<_> = y_starts
        .iter()
        .enumerate()
        .flat_map(|(row, &y)| {
            x_starts
                .iter()
                .enumerate()
                .map(move |(column, &x)| TilePosition { row, column, x, y })
        })
        .collect();

    // The indexed parallel iterator preserves row-major order when collected.
    // Each worker reads the source frames and owns all of its temporary Mats.
    let tiles = tile_positions
        .into_par_iter()
        .map(|position| {
            estimate_tile_translation(
                reference,
                comparison,
                expected_direction,
                position,
                TileDimensions {
                    width: tile_width,
                    height: tile_height,
                    image_width: size.width,
                    rows,
                },
            )
            .map_err(|error| {
                io::Error::other(format!(
                    "failed analyzing tile at row {}, column {}: {error}",
                    position.row + 1,
                    position.column + 1
                ))
            })
        })
        .collect::<Result<Vec<_>, io::Error>>()?;

    Ok(TileAnalysis {
        tile_width,
        tile_height,
        columns: x_starts.len(),
        rows,
        tiles,
    })
}

fn estimate_tile_translation(
    reference: &Mat,
    comparison: &Mat,
    expected_direction: ExpectedVerticalDirection,
    position: TilePosition,
    dimensions: TileDimensions,
) -> Result<TileTranslation, Box<dyn Error>> {
    let TilePosition { row, column, x, y } = position;
    let TileDimensions {
        width: tile_width,
        height: tile_height,
        image_width,
        rows: tile_rows,
    } = dimensions;
    let rect = core::Rect::new(x, y, tile_width, tile_height);
    let reference_tile = Mat::roi(reference, rect)?.try_clone()?;
    let comparison_tile = Mat::roi(comparison, rect)?.try_clone()?;
    let translation = estimate_translation(&reference_tile, &comparison_tile)?;
    let strip_count = PROFILE_STRIPS_PER_TILE.min(tile_width as usize).max(1);
    let mut profile_strips = Vec::with_capacity(strip_count);
    for index in 0..strip_count {
        let strip_start = tile_width * index as i32 / strip_count as i32;
        let strip_end = tile_width * (index + 1) as i32 / strip_count as i32;
        let strip_width = strip_end - strip_start;
        if strip_width <= 0 {
            continue;
        }

        let strip_rect = core::Rect::new(strip_start, 0, strip_width, tile_height);
        let reference_strip = Mat::roi(&reference_tile, strip_rect)?.try_clone()?;
        let comparison_strip = Mat::roi(&comparison_tile, strip_rect)?.try_clone()?;
        let translation =
            estimate_vertical_profile_translation(&reference_strip, &comparison_strip)?;
        let response_weight = translation
            .map(|translation| profile_response_weight(translation.response))
            .unwrap_or(0.0);
        let estimate_weight = translation
            .map(|translation| estimate_vote_weight(translation.dy, response_weight))
            .unwrap_or(0.0);
        profile_strips.push(ProfileStripTranslation {
            index,
            x: x + strip_start,
            width: strip_width,
            translation,
            response_weight,
            estimate_weight,
        });
    }
    let profile_translation = summarize_profile_strips(&profile_strips);
    let dy_vote =
        profile_translation.map(|profile| direction_adjusted_dy(profile.dy, expected_direction));
    let valid_strip_count = profile_strips
        .iter()
        .filter(|strip| strip.translation.is_some())
        .count();

    let location_weight = tile_location_weight(x, row, tile_width, image_width, tile_rows);
    let dx_weight = horizontal_motion_weight(translation.dx, tile_width);
    let profile_coverage = valid_strip_count as f64 / strip_count as f64;
    let profile_response_weight = profile_translation
        .map(|profile| profile_response_weight(profile.response) * profile_coverage)
        .unwrap_or(0.0);
    let weight = location_weight * dx_weight * profile_response_weight;
    let dy_estimate_weight = dy_vote
        .map(|dy| estimate_vote_weight(dy, weight))
        .unwrap_or(0.0);

    Ok(TileTranslation {
        row,
        column,
        x,
        y,
        translation,
        profile_translation,
        dy_vote,
        profile_strips,
        location_weight,
        dx_weight,
        profile_response_weight,
        weight,
        dy_estimate_weight,
        overlap_confidence_weight: 1.0,
        supports_result: false,
    })
}

fn direction_adjusted_dy(dy: f64, expected_direction: ExpectedVerticalDirection) -> f64 {
    let opposes_expected_direction = match expected_direction {
        ExpectedVerticalDirection::Down => dy < 0.0,
        ExpectedVerticalDirection::Up => dy > 0.0,
    };
    if opposes_expected_direction {
        0.0
    } else {
        dy
    }
}

fn overlapping_tile_starts(image_extent: i32, tile_extent: i32) -> Vec<i32> {
    let last_start = image_extent - tile_extent;
    let stride = (tile_extent / TILE_STRIDE_DIVISOR).max(1);
    let mut starts = Vec::new();
    let mut start = 0;

    loop {
        starts.push(start);
        if start == last_start {
            break;
        }
        start = (start + stride).min(last_start);
    }

    starts
}

fn tile_location_weight(
    x: i32,
    row: usize,
    tile_width: i32,
    image_width: i32,
    tile_rows: usize,
) -> f64 {
    let center_x = f64::from(x) + f64::from(tile_width) / 2.0;
    let normalized_x = center_x / f64::from(image_width);
    let is_center_region = (normalized_x - 0.5).abs() <= CENTER_REGION_HALF_WIDTH_FRACTION;
    let horizontal_weight = if is_center_region {
        CENTER_REGION_WEIGHT
    } else {
        SIDE_REGION_WEIGHT
    };
    let vertical_weight = if tile_rows > 0 && row + 1 == tile_rows {
        BOTTOM_TILE_RESPONSE_WEIGHT
    } else if row == 0 {
        TOP_TILE_WEIGHT
    } else {
        MIDDLE_TILE_WEIGHT
    };
    horizontal_weight * vertical_weight
}

fn horizontal_motion_weight(dx: f64, tile_width: i32) -> f64 {
    let cutoff = f64::from(tile_width) * MAX_HORIZONTAL_DX_FRACTION;
    if !dx.is_finite() || cutoff <= 0.0 {
        return DX_WEIGHT_FLOOR;
    }

    let taper = 1.0 - (1.0 - DX_WEIGHT_FLOOR) * dx.abs() / cutoff;
    taper.clamp(DX_WEIGHT_FLOOR, 1.0)
}

fn profile_response_weight(response: f64) -> f64 {
    if !response.is_finite() || PROFILE_FULL_WEIGHT_RESPONSE <= 0.0 {
        return 0.0;
    }
    (response / PROFILE_FULL_WEIGHT_RESPONSE).clamp(0.0, 1.0)
}

fn estimate_vote_weight(dy: f64, base_weight: f64) -> f64 {
    if !dy.is_finite() || !base_weight.is_finite() || base_weight <= 0.0 {
        return 0.0;
    }
    let neutral_vote_weight = if dy.abs() < MIN_NONZERO_VERTICAL_SHIFT_PX {
        NEAR_ZERO_DY_ESTIMATE_WEIGHT
    } else {
        1.0
    };
    base_weight * neutral_vote_weight
}

fn summarize_profile_strips(strips: &[ProfileStripTranslation]) -> Option<Translation> {
    let dy_votes: Vec<_> = strips
        .iter()
        .filter_map(|strip| {
            let translation = strip.translation?;
            (translation.dy.is_finite()
                && strip.estimate_weight.is_finite()
                && strip.estimate_weight > 0.0)
                .then_some((translation.dy, strip.estimate_weight))
        })
        .collect();
    let dy = weighted_median(&dy_votes)?;
    let response = median(
        strips
            .iter()
            .filter_map(|strip| strip.translation.map(|translation| translation.response))
            .filter(|response| response.is_finite())
            .collect(),
    )?;
    Some(Translation {
        dx: 0.0,
        dy,
        response,
    })
}

struct TileSummary {
    dy: Option<f64>,
    has_vertical_shift: Option<bool>,
    confidence: f64,
    supporting_tiles: usize,
    support_weight: f64,
    potential_support_weight: f64,
    median_2d_dy: Option<f64>,
    median_2d_response: Option<f64>,
    median_profile_response: Option<f64>,
}

fn summarize_tiles(
    tiles: &mut [TileTranslation],
    tile_width: i32,
    tile_height: i32,
) -> TileSummary {
    set_overlap_confidence_weights(tiles, tile_width, tile_height);
    let weighted_profiles: Vec<_> = tiles
        .iter()
        .filter_map(|tile| {
            let dy_vote = tile.dy_vote?;
            (dy_vote.is_finite()
                && tile.dy_estimate_weight.is_finite()
                && tile.dy_estimate_weight > 0.0)
                .then_some((dy_vote, tile.dy_estimate_weight))
        })
        .collect();
    let dy = weighted_median(&weighted_profiles);
    let has_vertical_shift = dy.map(|dy| dy.abs() >= MIN_MEANINGFUL_VERTICAL_SHIFT_PX);

    if let Some(dy) = dy {
        for tile in tiles.iter_mut() {
            tile.supports_result = tile.dy_vote.is_some_and(|dy_vote| {
                if has_vertical_shift == Some(true) {
                    dy_vote.is_finite()
                        && dy_vote.abs() >= MIN_NONZERO_VERTICAL_SHIFT_PX
                        && dy_vote.is_sign_positive() == dy.is_sign_positive()
                } else {
                    dy_vote.is_finite() && dy_vote.abs() < MIN_MEANINGFUL_VERTICAL_SHIFT_PX
                }
            });
        }
    }

    let supporting_tiles = tiles.iter().filter(|tile| tile.supports_result).count();
    let support_weight = tiles
        .iter()
        .filter(|tile| tile.supports_result)
        .map(|tile| tile.weight * tile.overlap_confidence_weight)
        .sum::<f64>();
    let potential_support_weight = tiles
        .iter()
        .map(|tile| tile.location_weight * tile.overlap_confidence_weight)
        .sum::<f64>();

    let support_ratio = if dy.is_some() && potential_support_weight > 0.0 {
        (support_weight / potential_support_weight).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let magnitude_spread_penalty = dy
        .map(|dy| magnitude_spread_penalty(tiles, dy, tile_height))
        .unwrap_or(0.0);
    let confidence = (support_ratio * (1.0 - magnitude_spread_penalty)).clamp(0.0, 1.0);

    let median_2d_dy = median(
        tiles
            .iter()
            .map(|tile| tile.translation.dy)
            .filter(|value| value.is_finite())
            .collect(),
    );
    let median_2d_response = median(
        tiles
            .iter()
            .map(|tile| tile.translation.response)
            .filter(|value| value.is_finite())
            .collect(),
    );
    let median_profile_response = median(
        tiles
            .iter()
            .filter_map(|tile| {
                tile.profile_translation
                    .map(|translation| translation.response)
            })
            .filter(|value| value.is_finite())
            .collect(),
    );

    TileSummary {
        dy,
        has_vertical_shift,
        confidence,
        supporting_tiles,
        support_weight,
        potential_support_weight,
        median_2d_dy,
        median_2d_response,
        median_profile_response,
    }
}

fn set_overlap_confidence_weights(
    tiles: &mut [TileTranslation],
    tile_width: i32,
    tile_height: i32,
) {
    for index in 0..tiles.len() {
        let overlaps = tiles
            .iter()
            .filter(|other| {
                rectangles_overlap(
                    tiles[index].x,
                    tiles[index].y,
                    other.x,
                    other.y,
                    tile_width,
                    tile_height,
                )
            })
            .count();
        tiles[index].overlap_confidence_weight = if overlaps == 0 {
            1.0
        } else {
            1.0 / overlaps as f64
        };
    }
}

fn rectangles_overlap(x1: i32, y1: i32, x2: i32, y2: i32, width: i32, height: i32) -> bool {
    x1.max(x2) < (x1 + width).min(x2 + width) && y1.max(y2) < (y1 + height).min(y2 + height)
}

fn magnitude_spread_penalty(tiles: &[TileTranslation], dy: f64, tile_height: i32) -> f64 {
    if tile_height <= 0 {
        return 0.0;
    }
    let deviations: Vec<_> = tiles
        .iter()
        .filter(|tile| tile.supports_result && tile.weight > 0.0)
        .filter_map(|tile| {
            tile.dy_vote
                .map(|dy_vote| ((dy_vote - dy).abs(), tile.weight))
        })
        .collect();
    let Some(median_absolute_deviation) = weighted_median(&deviations) else {
        return 0.0;
    };
    MAX_MAGNITUDE_SPREAD_CONFIDENCE_PENALTY
        * (median_absolute_deviation / f64::from(tile_height)).clamp(0.0, 1.0)
}

fn weighted_median(values: &[(f64, f64)]) -> Option<f64> {
    let mut sorted: Vec<_> = values
        .iter()
        .copied()
        .filter(|(value, weight)| value.is_finite() && weight.is_finite() && *weight > 0.0)
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|left, right| left.0.total_cmp(&right.0));
    let total_weight = sorted.iter().map(|(_, weight)| *weight).sum::<f64>();
    if !total_weight.is_finite() || total_weight <= 0.0 {
        return None;
    }

    let half_weight = total_weight / 2.0;
    let mut cumulative_weight = 0.0;
    for (index, (value, weight)) in sorted.iter().enumerate() {
        cumulative_weight += weight;
        if cumulative_weight > half_weight {
            return Some(*value);
        }
        if (cumulative_weight - half_weight).abs() <= f64::EPSILON * total_weight.max(1.0) {
            let next_value = sorted
                .iter()
                .skip(index + 1)
                .find(|(_, next_weight)| *next_weight > 0.0)
                .map(|(next_value, _)| *next_value)
                .unwrap_or(*value);
            return Some((*value + next_value) / 2.0);
        }
    }
    sorted.last().map(|(value, _)| *value)
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.retain(|value| value.is_finite());
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::{core::Scalar, imgproc, prelude::MatTrait};

    fn textured_image(width: i32, height: i32) -> Result<Mat, Box<dyn Error>> {
        let mut image =
            Mat::new_rows_cols_with_default(height, width, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x1234_5678_u32;
        for y in 0..height {
            for x in 0..width {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *image.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }
        Ok(image)
    }

    fn row_patterned_image(width: i32, height: i32) -> Result<Mat, Box<dyn Error>> {
        let mut image =
            Mat::new_rows_cols_with_default(height, width, core::CV_8UC1, Scalar::all(0.0))?;
        for y in 0..height {
            let row_level = (y * 73 + y * y * 19) % 180 + 30;
            for x in 0..width {
                let horizontal_texture = (x * 13 + y * 7) % 31;
                *image.at_2d_mut::<u8>(y, x)? = (row_level + horizontal_texture) as u8;
            }
        }
        Ok(image)
    }

    fn translate_image(reference: &Mat, dx: i32, dy: i32) -> Result<Mat, Box<dyn Error>> {
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, dx as f64], [0.0, 1.0, dy as f64]])?;
        let size = reference.size()?;
        let mut comparison = Mat::default();
        imgproc::warp_affine(
            reference,
            &mut comparison,
            &transform,
            size,
            imgproc::INTER_NEAREST,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;
        Ok(comparison)
    }

    #[allow(clippy::too_many_arguments)]
    fn test_tile(
        row: usize,
        column: usize,
        x: i32,
        y: i32,
        tile_width: i32,
        _tile_height: i32,
        image_width: i32,
        tile_rows: usize,
        dx: f64,
        profile_dy: Option<f64>,
        response: f64,
    ) -> TileTranslation {
        let location_weight = tile_location_weight(x, row, tile_width, image_width, tile_rows);
        let dx_weight = horizontal_motion_weight(dx, tile_width);
        let profile_response_weight = profile_dy
            .map(|_| profile_response_weight(response))
            .unwrap_or(0.0);
        let weight = location_weight * dx_weight * profile_response_weight;
        let dy_estimate_weight = profile_dy
            .map(|dy| estimate_vote_weight(dy, weight))
            .unwrap_or(0.0);
        TileTranslation {
            row,
            column,
            x,
            y,
            translation: Translation {
                dx,
                dy: 0.0,
                response: 0.0,
            },
            profile_translation: profile_dy.map(|dy| Translation {
                dx: 0.0,
                dy,
                response,
            }),
            dy_vote: profile_dy,
            profile_strips: Vec::new(),
            location_weight,
            dx_weight,
            profile_response_weight,
            weight,
            dy_estimate_weight,
            overlap_confidence_weight: 1.0,
            supports_result: false,
        }
    }

    #[test]
    fn estimates_known_2d_translation_for_dx_diagnostics() -> Result<(), Box<dyn Error>> {
        let reference = textured_image(256, 192)?;
        let comparison = translate_image(&reference, 14, -9)?;
        let shift = estimate_translation(&reference, &comparison)?;

        assert!((shift.dy + 9.0).abs() < 1.0);
        assert!((shift.dx - 14.0).abs() < 1.0);
        assert!(shift.response.is_finite());
        assert!(shift.response > 0.0);
        Ok(())
    }

    #[test]
    fn profile_estimate_preserves_direction_and_subpixel_precision() -> Result<(), Box<dyn Error>> {
        let reference = row_patterned_image(256, 192)?;
        for (dx, dy) in [(0, 11), (17, -8)] {
            let comparison = translate_image(&reference, dx, dy)?;
            let estimate = estimate_vertical_profile_translation(&reference, &comparison)?
                .expect("patterned row profile should be measurable");
            assert!(
                (estimate.dy - f64::from(dy)).abs() < 1.5,
                "expected dy {dy}, got {} for dx {dx}",
                estimate.dy
            );
        }
        Ok(())
    }

    #[test]
    fn strip_consensus_rejects_one_moving_foreground_strip() {
        let shifts = [12.0, 13.0, 14.0, -30.0];
        let strips: Vec<_> = shifts
            .iter()
            .enumerate()
            .map(|(index, dy)| ProfileStripTranslation {
                index,
                x: index as i32 * 10,
                width: 10,
                translation: Some(Translation {
                    dx: 0.0,
                    dy: *dy,
                    response: 0.95,
                }),
                response_weight: 1.0,
                estimate_weight: estimate_vote_weight(*dy, 1.0),
            })
            .collect();

        let estimate = summarize_profile_strips(&strips).unwrap();
        assert_eq!(estimate.dy, 12.5);
    }

    #[test]
    fn frame_analysis_uses_profile_estimate_and_preserves_tile_layout() -> Result<(), Box<dyn Error>>
    {
        let reference = row_patterned_image(512, 480)?;
        let comparison = translate_image(&reference, 5, -12)?;
        let analysis =
            analyze_grayscale_frames(&reference, &comparison, ExpectedVerticalDirection::Up)?;

        assert_eq!(analysis.tile_width, 128);
        assert_eq!(analysis.tile_height, 240);
        assert_eq!(analysis.columns, 7);
        assert_eq!(analysis.rows, 3);
        assert_eq!(analysis.tiles.len(), 21);
        assert!((analysis.dy.expect("profile dy should be available") + 12.0).abs() < 1.5);
        assert_eq!(analysis.has_vertical_shift, Some(true));
        assert!((0.0..=1.0).contains(&analysis.confidence));
        assert!(analysis.median_2d_dy.is_some());
        Ok(())
    }

    #[test]
    fn wrong_direction_tile_estimates_vote_as_zero() -> Result<(), Box<dyn Error>> {
        let reference = row_patterned_image(256, 192)?;
        let downward = translate_image(&reference, 0, 12)?;
        let upward = translate_image(&reference, 0, -10)?;

        let down = estimate_vertical_profile_translation(&reference, &downward)?.unwrap();
        let up = estimate_vertical_profile_translation(&reference, &upward)?.unwrap();
        assert!((down.dy - 12.0).abs() < 1.5);
        assert!((up.dy + 10.0).abs() < 1.5);
        assert_eq!(
            direction_adjusted_dy(down.dy, ExpectedVerticalDirection::Up),
            0.0
        );
        assert_eq!(
            direction_adjusted_dy(up.dy, ExpectedVerticalDirection::Up),
            up.dy
        );
        assert_eq!(
            direction_adjusted_dy(up.dy, ExpectedVerticalDirection::Down),
            0.0
        );
        assert_eq!(
            direction_adjusted_dy(down.dy, ExpectedVerticalDirection::Down),
            down.dy
        );
        assert_eq!(
            estimate_vote_weight(
                direction_adjusted_dy(down.dy, ExpectedVerticalDirection::Up),
                1.0
            ),
            NEAR_ZERO_DY_ESTIMATE_WEIGHT
        );

        let analysis =
            analyze_grayscale_frames(&reference, &downward, ExpectedVerticalDirection::Up)?;
        assert_eq!(analysis.dy, Some(0.0));
        assert!(analysis
            .tiles
            .iter()
            .filter_map(|tile| tile.profile_dy)
            .any(|dy| dy >= MIN_MEANINGFUL_VERTICAL_SHIFT_PX));
        assert!(analysis
            .tiles
            .iter()
            .filter(|tile| tile
                .profile_dy
                .is_some_and(|dy| dy >= MIN_MEANINGFUL_VERTICAL_SHIFT_PX))
            .all(|tile| tile.dy_vote == Some(0.0)));
        Ok(())
    }

    #[test]
    fn flat_profile_is_unavailable() -> Result<(), Box<dyn Error>> {
        let flat = Mat::new_rows_cols_with_default(64, 64, core::CV_8UC1, Scalar::all(80.0))?;
        assert!(row_mean_profile(&flat)?.is_none());
        assert!(estimate_vertical_profile_translation(&flat, &flat)?.is_none());
        Ok(())
    }

    #[test]
    fn high_dx_is_softly_downweighted_not_rejected() {
        let cutoff = 128.0 * MAX_HORIZONTAL_DX_FRACTION;
        assert_eq!(horizontal_motion_weight(0.0, 128), 1.0);
        assert!((horizontal_motion_weight(cutoff, 128) - DX_WEIGHT_FLOOR).abs() < 1e-12);
        assert!((horizontal_motion_weight(cutoff * 4.0, 128) - DX_WEIGHT_FLOOR).abs() < 1e-12);
        assert_eq!(horizontal_motion_weight(f64::NAN, 128), DX_WEIGHT_FLOOR);
    }

    #[test]
    fn response_weight_is_linear_below_full_weight_response() {
        assert_eq!(profile_response_weight(PROFILE_FULL_WEIGHT_RESPONSE), 1.0);
        assert_eq!(profile_response_weight(0.95), 1.0);
        assert!((profile_response_weight(PROFILE_FULL_WEIGHT_RESPONSE / 2.0) - 0.5).abs() < 1e-12);
        assert_eq!(profile_response_weight(0.0), 0.0);
        assert_eq!(profile_response_weight(-0.2), 0.0);
    }

    #[test]
    fn spatial_weights_favor_sides_and_reduce_bottom_influence() {
        let side_top = tile_location_weight(0, 0, 128, 512, 3);
        let center_top = tile_location_weight(192, 0, 128, 512, 3);
        let side_middle = tile_location_weight(0, 1, 128, 512, 3);
        let center_middle = tile_location_weight(192, 1, 128, 512, 3);
        let side_bottom = tile_location_weight(0, 2, 128, 512, 3);
        let center_bottom = tile_location_weight(192, 2, 128, 512, 3);
        assert_eq!(side_top, SIDE_REGION_WEIGHT * TOP_TILE_WEIGHT);
        assert_eq!(center_top, CENTER_REGION_WEIGHT * TOP_TILE_WEIGHT);
        assert_eq!(side_middle, SIDE_REGION_WEIGHT * MIDDLE_TILE_WEIGHT);
        assert_eq!(center_middle, CENTER_REGION_WEIGHT * MIDDLE_TILE_WEIGHT);
        assert_eq!(
            side_bottom,
            SIDE_REGION_WEIGHT * BOTTOM_TILE_RESPONSE_WEIGHT
        );
        assert_eq!(
            center_bottom,
            CENTER_REGION_WEIGHT * BOTTOM_TILE_RESPONSE_WEIGHT
        );
    }

    #[test]
    fn weighted_median_is_robust_to_parallax_magnitude_spread() {
        let mut tiles = vec![
            test_tile(0, 0, 0, 0, 128, 64, 1024, 3, 0.0, Some(12.0), 0.95),
            test_tile(0, 1, 600, 0, 128, 64, 1024, 3, 0.0, Some(20.0), 0.95),
            test_tile(0, 2, 800, 0, 128, 64, 1024, 3, 0.0, Some(35.0), 0.95),
        ];
        let summary = summarize_tiles(&mut tiles, 128, 64);
        assert_eq!(summary.dy, Some(20.0));
        assert_eq!(summary.has_vertical_shift, Some(true));
        assert_eq!(summary.supporting_tiles, 3);
        assert!(summary.confidence > 0.8);
    }

    #[test]
    fn near_zero_votes_reduce_confidence_without_dragging_dy_to_zero() {
        let mut neutral = test_tile(0, 0, 0, 0, 128, 64, 1024, 3, 0.0, Some(0.0), 0.95);
        let mut moving = test_tile(0, 1, 800, 0, 128, 64, 1024, 3, 0.0, Some(12.0), 0.95);

        neutral.weight = 1.0;
        neutral.dy_estimate_weight = estimate_vote_weight(0.0, neutral.weight);
        moving.weight = 0.75;
        moving.dy_estimate_weight = moving.weight;

        let mut tiles = vec![neutral, moving];
        let summary = summarize_tiles(&mut tiles, 128, 64);

        assert_eq!(summary.dy, Some(12.0));
        assert_eq!(summary.has_vertical_shift, Some(true));
        assert_eq!(summary.supporting_tiles, 1);
        assert!(summary.confidence > 0.0 && summary.confidence < 0.5);
    }

    #[test]
    fn confident_near_zero_result_is_not_reported_as_shift() {
        let mut tiles = vec![
            test_tile(0, 0, 0, 0, 128, 64, 512, 3, 0.0, Some(0.5), 0.95),
            test_tile(0, 2, 128, 0, 128, 64, 512, 3, 0.0, Some(-1.0), 0.95),
            test_tile(0, 4, 256, 0, 128, 64, 512, 3, 0.0, Some(2.0), 0.95),
        ];
        let summary = summarize_tiles(&mut tiles, 128, 64);
        assert!(summary.dy.unwrap().abs() < MIN_MEANINGFUL_VERTICAL_SHIFT_PX);
        assert_eq!(summary.has_vertical_shift, Some(false));
        assert_eq!(summary.supporting_tiles, 3);
        assert!(summary.confidence > 0.8);
    }

    #[test]
    fn one_usable_tile_produces_low_nonzero_confidence() {
        let tile_width = 128;
        let tile_height = 240;
        let x_starts = [0, 64, 128, 192, 256, 320, 384];
        let y_starts = [0, 120, 240];
        let mut tiles = Vec::new();
        for (row, y) in y_starts.into_iter().enumerate() {
            for (column, x) in x_starts.into_iter().enumerate() {
                let profile_dy = (row == 0 && column == 0).then_some(18.0);
                tiles.push(test_tile(
                    row,
                    column,
                    x,
                    y,
                    tile_width,
                    tile_height,
                    512,
                    3,
                    0.0,
                    profile_dy,
                    0.95,
                ));
            }
        }
        let summary = summarize_tiles(&mut tiles, tile_width, tile_height);
        assert_eq!(summary.dy, Some(18.0));
        assert_eq!(summary.supporting_tiles, 1);
        assert!(summary.confidence > 0.0);
        assert!(summary.confidence < 0.25);
    }

    #[test]
    fn overlapping_duplicate_measurements_do_not_inflate_confidence() {
        let mut single = vec![test_tile(
            0,
            0,
            0,
            0,
            128,
            64,
            512,
            1,
            0.0,
            Some(18.0),
            0.95,
        )];
        let single_summary = summarize_tiles(&mut single, 128, 64);

        let mut duplicates = vec![
            test_tile(0, 0, 0, 0, 128, 64, 512, 1, 0.0, Some(18.0), 0.95),
            test_tile(0, 1, 0, 0, 128, 64, 512, 1, 0.0, Some(18.0), 0.95),
        ];
        let duplicate_summary = summarize_tiles(&mut duplicates, 128, 64);

        assert_eq!(single_summary.dy, duplicate_summary.dy);
        assert!((single_summary.confidence - duplicate_summary.confidence).abs() < 1e-12);
        assert!(duplicates
            .iter()
            .all(|tile| (tile.overlap_confidence_weight - 0.5).abs() < 1e-12));
    }

    #[test]
    fn no_usable_profiles_returns_unavailable_and_zero_confidence() {
        let mut tiles = vec![
            test_tile(0, 0, 0, 0, 128, 64, 512, 1, 0.0, None, 0.0),
            test_tile(0, 2, 128, 0, 128, 64, 512, 1, 0.0, None, 0.0),
        ];
        let summary = summarize_tiles(&mut tiles, 128, 64);
        assert_eq!(summary.dy, None);
        assert_eq!(summary.has_vertical_shift, None);
        assert_eq!(summary.confidence, 0.0);
        assert_eq!(summary.supporting_tiles, 0);
    }

    #[test]
    fn rejects_images_with_different_dimensions() -> Result<(), Box<dyn Error>> {
        let reference = Mat::new_rows_cols_with_default(32, 32, core::CV_8UC1, Scalar::all(0.0))?;
        let comparison = Mat::new_rows_cols_with_default(32, 31, core::CV_8UC1, Scalar::all(0.0))?;
        assert!(estimate_tile_translations(
            &reference,
            &comparison,
            ExpectedVerticalDirection::Down
        )
        .is_err());
        Ok(())
    }
}
