use super::{AnalysisConfig, TileMeasurements, TileVote};

pub(super) fn calculate(
    dy: Option<f64>,
    measurements: &[TileMeasurements],
    votes: &[TileVote],
    config: &AnalysisConfig,
) -> f64 {
    let Some(dy) = dy.filter(|dy| dy.is_finite()) else {
        return 0.0;
    };
    if measurements.is_empty() || measurements.len() != votes.len() {
        return 0.0;
    }

    let overlap_factors = measurements
        .iter()
        .map(|measurement| {
            let overlapping_count = measurements
                .iter()
                .filter(|other| rectangles_overlap(measurement.bounds, other.bounds))
                .count();
            1.0 / overlapping_count.max(1) as f64
        })
        .collect::<Vec<_>>();

    let supports_meaningful_shift = dy.abs() >= config.min_meaningful_vertical_shift_px;
    let mut supporting_deviations = Vec::new();
    let mut support_weight = 0.0;
    let mut potential_support_weight = 0.0;

    for (vote, overlap_factor) in votes.iter().zip(overlap_factors) {
        let potential = vote.weight_factors.location * overlap_factor;
        if potential.is_finite() && potential > 0.0 {
            potential_support_weight += potential;
        }

        let Some(vote_dy) = vote.dy.filter(|value| value.is_finite()) else {
            continue;
        };
        let supports = if supports_meaningful_shift {
            vote_dy.abs() >= config.min_meaningful_vertical_shift_px
                && vote_dy.is_sign_positive() == dy.is_sign_positive()
        } else {
            vote_dy.abs() < config.min_meaningful_vertical_shift_px
        };
        let evidence_weight = vote.evidence_weight();
        if !supports || !evidence_weight.is_finite() || evidence_weight <= 0.0 {
            continue;
        }

        support_weight += evidence_weight * overlap_factor;
        supporting_deviations.push(((vote_dy - dy).abs(), evidence_weight));
    }

    if !potential_support_weight.is_finite() || potential_support_weight <= 0.0 {
        return 0.0;
    }
    let support_ratio = (support_weight / potential_support_weight).clamp(0.0, 1.0);
    let tile_height = measurements
        .iter()
        .map(|measurement| measurement.bounds.height)
        .filter(|height| *height > 0)
        .min()
        .unwrap_or(0);
    let spread_penalty = if tile_height > 0 {
        weighted_median(&supporting_deviations)
            .map(|mad| {
                config.max_magnitude_spread_confidence_penalty
                    * (mad / f64::from(tile_height)).clamp(0.0, 1.0)
            })
            .unwrap_or(0.0)
    } else {
        0.0
    };

    (support_ratio * (1.0 - spread_penalty)).clamp(0.0, 1.0)
}

fn rectangles_overlap(left: opencv::core::Rect, right: opencv::core::Rect) -> bool {
    left.x.max(right.x) < (left.x + left.width).min(right.x + right.width)
        && left.y.max(right.y) < (left.y + left.height).min(right.y + right.height)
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
    let mut cumulative = 0.0;
    for (index, (value, weight)) in sorted.iter().enumerate() {
        cumulative += weight;
        if cumulative > half_weight {
            return Some(*value);
        }
        if (cumulative - half_weight).abs() <= f64::EPSILON * total_weight.max(1.0) {
            let next = sorted
                .iter()
                .skip(index + 1)
                .find(|(_, weight)| *weight > 0.0)
                .map(|(value, _)| *value)
                .unwrap_or(*value);
            return Some((*value + next) / 2.0);
        }
    }
    sorted.last().map(|(value, _)| *value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translation_detection::analysis::AnalysisConfig;
    use crate::translation_detection::analysis::{PhaseTranslation, ProfileTranslation};

    fn measurement(x: i32, width: i32) -> TileMeasurements {
        TileMeasurements {
            bounds: opencv::core::Rect::new(x, 0, width, 20),
            phase: PhaseTranslation {
                dx: 0.0,
                dy: 0.0,
                response: 1.0,
            },
            profile: Some(ProfileTranslation {
                dy: 10.0,
                response: 1.0,
            }),
            profile_strips: Vec::new(),
        }
    }

    fn vote(dy: Option<f64>, evidence_weight: f64) -> TileVote {
        TileVote {
            dy,
            weight_factors: super::super::TileWeightFactors {
                location: 1.0,
                horizontal_motion: evidence_weight,
                profile_match: 1.0,
            },
        }
    }

    #[test]
    fn sparse_tile_support_reduces_confidence() {
        let measurements = [
            measurement(0, 10),
            measurement(20, 10),
            measurement(40, 10),
            measurement(60, 10),
        ];
        let votes = [
            vote(Some(10.0), 1.0),
            vote(None, 0.0),
            vote(None, 0.0),
            vote(None, 0.0),
        ];

        assert!(
            (calculate(
                Some(10.0),
                &measurements,
                &votes,
                &AnalysisConfig::default()
            ) - 0.25)
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn overlapping_duplicate_tiles_do_not_inflate_confidence() {
        let measurement = measurement(0, 10);
        let measurements = [measurement.clone(), measurement];
        let votes = [vote(Some(10.0), 1.0); 2];

        assert!(
            (calculate(
                Some(10.0),
                &measurements,
                &votes,
                &AnalysisConfig::default()
            ) - 1.0)
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn unavailable_estimate_has_zero_confidence() {
        let measurements = [measurement(0, 10)];
        let votes = [vote(None, 0.0)];
        assert_eq!(
            calculate(None, &measurements, &votes, &AnalysisConfig::default()),
            0.0
        );
    }

    #[test]
    fn configured_shift_threshold_changes_confidence_support_classification() {
        let measurements = [measurement(0, 20)];
        let votes = [vote(Some(0.0), 1.0)];
        let config = AnalysisConfig {
            min_meaningful_vertical_shift_px: 11.0,
            ..AnalysisConfig::default()
        };

        assert!((calculate(Some(10.0), &measurements, &votes, &config) - 0.95).abs() < 1e-12);
        assert_eq!(
            calculate(
                Some(10.0),
                &measurements,
                &votes,
                &AnalysisConfig::default()
            ),
            0.0
        );
    }
}
