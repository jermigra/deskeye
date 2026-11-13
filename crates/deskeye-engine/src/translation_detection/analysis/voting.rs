use crate::types::VerticalPixelDirection;

use super::{
    TileMeasurements, TileVote, TileWeightFactors,
    constants::{
        BOTTOM_TILE_WEIGHT, CENTER_REGION_HALF_WIDTH_FRACTION, CENTER_REGION_WEIGHT,
        DX_WEIGHT_FLOOR, MAX_HORIZONTAL_DX_FRACTION, MIDDLE_TILE_WEIGHT,
        MIN_NONZERO_VERTICAL_SHIFT_PX, NEAR_ZERO_DY_ESTIMATE_WEIGHT, PROFILE_FULL_WEIGHT_RESPONSE,
        SIDE_REGION_WEIGHT, TOP_TILE_WEIGHT,
    },
    tile::TilePair,
};

pub(super) fn create_tile_vote(
    tile_pair: &TilePair,
    measurement: &TileMeasurements,
    expected_direction: Option<VerticalPixelDirection>,
) -> TileVote {
    let standard_horizontal_weight =
        horizontal_motion_weight(measurement.phase.dx, measurement.bounds.width);
    let reliability =
        if measurement.phase.response.is_finite() && PROFILE_FULL_WEIGHT_RESPONSE > 0.0 {
            (measurement.phase.response / PROFILE_FULL_WEIGHT_RESPONSE).clamp(0.0, 1.0)
        } else {
            0.0
        };
    let horizontal_weight = 1.0 - reliability * (1.0 - standard_horizontal_weight);
    let weight_factors = TileWeightFactors {
        location: tile_location_weight(tile_pair, measurement),
        horizontal_motion: horizontal_weight,
        profile_match: measurement
            .profile
            .map(|profile| profile_response_weight(profile.response))
            .unwrap_or(0.0),
    };
    let dy = measurement.profile.map(|profile| {
        expected_direction
            .map(|direction| direction_adjusted_dy(profile.dy, direction))
            .unwrap_or(profile.dy)
    });

    TileVote { dy, weight_factors }
}

impl TileVote {
    /// Combined quality/location evidence, before preferring nonzero motion.
    pub(super) fn evidence_weight(&self) -> f64 {
        self.weight_factors.location
            * self.weight_factors.horizontal_motion
            * self.weight_factors.profile_match
    }

    pub(super) fn near_zero_weight(&self) -> f64 {
        self.dy.map(near_zero_weight).unwrap_or(1.0)
    }

    /// Influence on the aggregate estimate, including the near-zero adjustment.
    pub(super) fn estimate_weight(&self) -> f64 {
        self.dy
            .map(|dy| estimate_vote_weight(dy, self.evidence_weight()))
            .unwrap_or(0.0)
    }
}

fn direction_adjusted_dy(dy: f64, expected_direction: VerticalPixelDirection) -> f64 {
    let opposes_expected_direction = match expected_direction {
        VerticalPixelDirection::Down => dy < 0.0,
        VerticalPixelDirection::Up => dy > 0.0,
    };
    if opposes_expected_direction { 0.0 } else { dy }
}

fn tile_location_weight(tile_pair: &TilePair, measurement: &TileMeasurements) -> f64 {
    let center_x = f64::from(measurement.bounds.x) + f64::from(measurement.bounds.width) / 2.0;
    let normalized_x = center_x / f64::from(tile_pair.image_width);
    let is_center_region = (normalized_x - 0.5).abs() <= CENTER_REGION_HALF_WIDTH_FRACTION;
    let horizontal_weight = if is_center_region {
        CENTER_REGION_WEIGHT
    } else {
        SIDE_REGION_WEIGHT
    };
    let vertical_weight = if tile_pair.rows > 0 && tile_pair.row + 1 == tile_pair.rows {
        BOTTOM_TILE_WEIGHT
    } else if tile_pair.row == 0 {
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

fn estimate_vote_weight(dy: f64, evidence_weight: f64) -> f64 {
    if !dy.is_finite() || !evidence_weight.is_finite() || evidence_weight <= 0.0 {
        return 0.0;
    }
    evidence_weight * near_zero_weight(dy)
}

fn near_zero_weight(dy: f64) -> f64 {
    if dy.abs() < MIN_NONZERO_VERTICAL_SHIFT_PX {
        NEAR_ZERO_DY_ESTIMATE_WEIGHT
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translation_detection::analysis::{
        PhaseTranslation, ProfileTranslation, tile::Tile,
    };
    use opencv::core::{Mat, Rect};

    fn measurement(
        x: i32,
        row: usize,
        profile_dy: Option<f64>,
        phase_dx: f64,
        profile_response: f64,
    ) -> (TilePair, TileMeasurements) {
        let bounds = Rect::new(x, row as i32 * 120, 128, 240);
        let tile_pair = TilePair {
            reference: Tile {
                bounds,
                pixels: Mat::default(),
            },
            comparison: Tile {
                bounds,
                pixels: Mat::default(),
            },
            row,
            rows: 3,
            image_width: 512,
        };
        let measurement = TileMeasurements {
            bounds,
            phase: PhaseTranslation {
                dx: phase_dx,
                dy: 0.0,
                response: 1.0,
            },
            profile: profile_dy.map(|dy| ProfileTranslation {
                dy,
                response: profile_response,
            }),
            profile_strips: Vec::new(),
        };
        (tile_pair, measurement)
    }

    #[test]
    fn tile_vote_weights_use_dx_response_and_near_zero_factors() {
        let (near_zero_pair, near_zero) =
            measurement(0, 0, Some(2.0), 0.0, PROFILE_FULL_WEIGHT_RESPONSE);
        let (weak_response_pair, weak_response) =
            measurement(0, 0, Some(8.0), 0.0, PROFILE_FULL_WEIGHT_RESPONSE / 2.0);
        let (horizontal_motion_pair, horizontal_motion) = measurement(
            0,
            0,
            Some(8.0),
            128.0 * MAX_HORIZONTAL_DX_FRACTION,
            PROFILE_FULL_WEIGHT_RESPONSE,
        );

        assert_eq!(
            create_tile_vote(
                &near_zero_pair,
                &near_zero,
                Some(VerticalPixelDirection::Down),
            )
            .estimate_weight(),
            NEAR_ZERO_DY_ESTIMATE_WEIGHT
        );
        assert_eq!(
            create_tile_vote(
                &weak_response_pair,
                &weak_response,
                Some(VerticalPixelDirection::Down),
            )
            .estimate_weight(),
            0.5
        );
        assert!(
            (create_tile_vote(
                &horizontal_motion_pair,
                &horizontal_motion,
                Some(VerticalPixelDirection::Down),
            )
            .estimate_weight()
                - DX_WEIGHT_FLOOR)
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn missing_profile_produces_no_vote() {
        let (tile_pair, measurement) = measurement(0, 0, None, 0.0, 0.0);
        assert_eq!(
            create_tile_vote(&tile_pair, &measurement, Some(VerticalPixelDirection::Up),),
            TileVote {
                dy: None,
                weight_factors: TileWeightFactors {
                    location: 1.0,
                    horizontal_motion: 1.0,
                    profile_match: 0.0,
                },
            }
        );
    }

    #[test]
    fn phase_response_aware_weighting_only_trusts_dx_when_phase_is_reliable() {
        let (tile_pair, mut measurement) = measurement(
            0,
            0,
            Some(8.0),
            128.0 * MAX_HORIZONTAL_DX_FRACTION,
            PROFILE_FULL_WEIGHT_RESPONSE,
        );
        measurement.phase.response = 0.0;
        let unreliable =
            create_tile_vote(&tile_pair, &measurement, Some(VerticalPixelDirection::Down));
        assert_eq!(unreliable.weight_factors.horizontal_motion, 1.0);

        measurement.phase.response = PROFILE_FULL_WEIGHT_RESPONSE;
        let reliable =
            create_tile_vote(&tile_pair, &measurement, Some(VerticalPixelDirection::Down));
        assert!((reliable.weight_factors.horizontal_motion - DX_WEIGHT_FLOOR).abs() < 1e-12);
    }
}
