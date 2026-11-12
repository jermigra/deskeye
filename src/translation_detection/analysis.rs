use std::error::Error;

use opencv::core::Mat;

use super::{
    frame::PreparedFrame,
    types::{ExpectedVerticalDirection, FrameAnalysis, ProfileStripMeasurement, TileMeasurement},
};

#[cfg(test)]
use opencv::core;

mod aggregate;
mod phase;
mod profiles;
mod statistics;
mod tiles;

#[cfg(test)]
mod test_support;

use aggregate::summarize_tiles;
use tiles::estimate_tile_translations;

#[cfg(test)]
use self::{
    phase::{estimate_translation, Translation},
    profiles::{estimate_vertical_profile_translation, row_mean_profile, ProfileTranslation},
    tiles::{
        direction_adjusted_dy, estimate_vote_weight, horizontal_motion_weight,
        profile_response_weight, summarize_profile_strips, tile_location_weight,
        ProfileStripTranslation, TileTranslation, BOTTOM_TILE_WEIGHT, CENTER_REGION_WEIGHT,
        DX_WEIGHT_FLOOR, MAX_HORIZONTAL_DX_FRACTION, MIDDLE_TILE_WEIGHT,
        NEAR_ZERO_DY_ESTIMATE_WEIGHT, PROFILE_FULL_WEIGHT_RESPONSE, SIDE_REGION_WEIGHT,
        TOP_TILE_WEIGHT,
    },
};

#[cfg(test)]
use super::types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX;

/// Analyze two in-memory images. Conversion to the detector's internal image format is private.
pub fn analyze_frames(
    reference: &PreparedFrame,
    comparison: &PreparedFrame,
    expected_direction: ExpectedVerticalDirection,
) -> Result<FrameAnalysis, Box<dyn Error>> {
    analyze_grayscale_frames(
        reference.grayscale(),
        comparison.grayscale(),
        expected_direction,
    )
}

fn analyze_grayscale_frames(
    reference: &Mat,
    comparison: &Mat,
    expected_direction: ExpectedVerticalDirection,
) -> Result<FrameAnalysis, Box<dyn Error>> {
    let mut tile_analysis = estimate_tile_translations(reference, comparison, expected_direction)?;
    let summary = summarize_tiles(
        &mut tile_analysis.tiles,
        tile_analysis.tile_width,
        tile_analysis.tile_height,
    );
    let measurements = tile_analysis
        .tiles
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
        tile_width: tile_analysis.tile_width,
        tile_height: tile_analysis.tile_height,
        columns: tile_analysis.columns,
        rows: tile_analysis.rows,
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
