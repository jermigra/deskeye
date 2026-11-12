use std::{error::Error, io};

use opencv::{core, core::Mat, prelude::MatTraitConst};
use rayon::prelude::*;

use super::{
    phase::{estimate_translation, Translation},
    profiles::{estimate_vertical_profile_translation, ProfileTranslation},
    statistics::{median, weighted_median},
};
use crate::translation_detection::types::ExpectedVerticalDirection;

pub(super) const BASE_TILE_COLUMNS: i32 = 4;
pub(super) const BASE_TILE_ROWS: i32 = 2;
pub(super) const TILE_STRIDE_DIVISOR: i32 = 2;
pub(super) const PROFILE_STRIPS_PER_TILE: usize = 4;
pub(super) const CENTER_REGION_HALF_WIDTH_FRACTION: f64 = 0.10;
pub(super) const SIDE_REGION_WEIGHT: f64 = 1.0;
pub(super) const CENTER_REGION_WEIGHT: f64 = 0.25;
pub(super) const TOP_TILE_WEIGHT: f64 = 1.0;
pub(super) const MIDDLE_TILE_WEIGHT: f64 = 0.20;
pub(super) const BOTTOM_TILE_WEIGHT: f64 = 0.025;
pub(super) const MAX_HORIZONTAL_DX_FRACTION: f64 = 0.04;
pub(super) const DX_WEIGHT_FLOOR: f64 = 0.03;
pub(super) const PROFILE_FULL_WEIGHT_RESPONSE: f64 = 0.55;
pub(super) const MIN_NONZERO_VERTICAL_SHIFT_PX: f64 = 3.0;
pub(super) const NEAR_ZERO_DY_ESTIMATE_WEIGHT: f64 = 0.4;

pub(super) struct TileTranslation {
    pub(super) row: usize,
    pub(super) column: usize,
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) translation: Translation,
    pub(super) profile_translation: Option<ProfileTranslation>,
    pub(super) dy_vote: Option<f64>,
    pub(super) profile_strips: Vec<ProfileStripTranslation>,
    pub(super) location_weight: f64,
    pub(super) dx_weight: f64,
    pub(super) profile_response_weight: f64,
    pub(super) weight: f64,
    pub(super) dy_estimate_weight: f64,
    pub(super) overlap_confidence_weight: f64,
    pub(super) supports_result: bool,
}

pub(super) struct ProfileStripTranslation {
    pub(super) index: usize,
    pub(super) x: i32,
    pub(super) width: i32,
    pub(super) translation: Option<ProfileTranslation>,
    pub(super) response_weight: f64,
    pub(super) estimate_weight: f64,
}

pub(super) struct TileAnalysis {
    pub(super) tile_width: i32,
    pub(super) tile_height: i32,
    pub(super) columns: usize,
    pub(super) rows: usize,
    pub(super) tiles: Vec<TileTranslation>,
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

pub(super) fn estimate_tile_translations(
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

pub(super) fn direction_adjusted_dy(dy: f64, expected_direction: ExpectedVerticalDirection) -> f64 {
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

pub(super) fn overlapping_tile_starts(image_extent: i32, tile_extent: i32) -> Vec<i32> {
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

pub(super) fn tile_location_weight(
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
        BOTTOM_TILE_WEIGHT
    } else if row == 0 {
        TOP_TILE_WEIGHT
    } else {
        MIDDLE_TILE_WEIGHT
    };
    horizontal_weight * vertical_weight
}

pub(super) fn horizontal_motion_weight(dx: f64, tile_width: i32) -> f64 {
    let cutoff = f64::from(tile_width) * MAX_HORIZONTAL_DX_FRACTION;
    if !dx.is_finite() || cutoff <= 0.0 {
        return DX_WEIGHT_FLOOR;
    }

    let taper = 1.0 - (1.0 - DX_WEIGHT_FLOOR) * dx.abs() / cutoff;
    taper.clamp(DX_WEIGHT_FLOOR, 1.0)
}

pub(super) fn profile_response_weight(response: f64) -> f64 {
    if !response.is_finite() || PROFILE_FULL_WEIGHT_RESPONSE <= 0.0 {
        return 0.0;
    }
    (response / PROFILE_FULL_WEIGHT_RESPONSE).clamp(0.0, 1.0)
}

pub(super) fn estimate_vote_weight(dy: f64, base_weight: f64) -> f64 {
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

pub(super) fn summarize_profile_strips(
    strips: &[ProfileStripTranslation],
) -> Option<ProfileTranslation> {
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
    Some(ProfileTranslation { dy, response })
}
