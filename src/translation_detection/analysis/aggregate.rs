use super::{
    statistics::{median, weighted_median},
    tiles::TileTranslation,
};
use crate::translation_detection::types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX;

pub(super) const MIN_NONZERO_VERTICAL_SHIFT_PX: f64 = 3.0;
pub(super) const MAX_MAGNITUDE_SPREAD_CONFIDENCE_PENALTY: f64 = 0.10;

pub(super) struct TileSummary {
    pub(super) dy: Option<f64>,
    pub(super) has_vertical_shift: Option<bool>,
    pub(super) confidence: f64,
    pub(super) supporting_tiles: usize,
    pub(super) support_weight: f64,
    pub(super) potential_support_weight: f64,
    pub(super) median_2d_dy: Option<f64>,
    pub(super) median_2d_response: Option<f64>,
    pub(super) median_profile_response: Option<f64>,
}

pub(super) fn summarize_tiles(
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

pub(super) fn set_overlap_confidence_weights(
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

pub(super) fn rectangles_overlap(
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    width: i32,
    height: i32,
) -> bool {
    x1.max(x2) < (x1 + width).min(x2 + width) && y1.max(y2) < (y1 + height).min(y2 + height)
}

pub(super) fn magnitude_spread_penalty(
    tiles: &[TileTranslation],
    dy: f64,
    tile_height: i32,
) -> f64 {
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
