use super::{AnalysisConfig, TileVote};

pub(super) fn weighted_median(votes: &[TileVote], config: &AnalysisConfig) -> Option<f64> {
    let mut sorted: Vec<_> = votes
        .iter()
        .filter_map(|vote| vote.dy.map(|dy| (dy, vote.estimate_weight(config))))
        .filter(|(dy, weight)| dy.is_finite() && weight.is_finite() && *weight > 0.0)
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
    for (index, (dy, weight)) in sorted.iter().enumerate() {
        cumulative_weight += weight;
        if cumulative_weight > half_weight {
            return Some(*dy);
        }
        if (cumulative_weight - half_weight).abs() <= f64::EPSILON * total_weight.max(1.0) {
            let next_dy = sorted
                .iter()
                .skip(index + 1)
                .find(|(_, next_weight)| *next_weight > 0.0)
                .map(|(next_dy, _)| *next_dy)
                .unwrap_or(*dy);
            return Some((*dy + next_dy) / 2.0);
        }
    }

    sorted.last().map(|(dy, _)| *dy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translation_detection::analysis::AnalysisConfig;

    fn vote(dy: Option<f64>, weight: f64) -> TileVote {
        let evidence_weight = if dy.is_some_and(|dy| dy.abs() < 3.0) {
            weight / super::super::constants::NEAR_ZERO_DY_ESTIMATE_WEIGHT
        } else {
            weight
        };
        TileVote {
            dy,
            weight_factors: super::super::TileWeightFactors {
                location: evidence_weight,
                horizontal_motion: 1.0,
                profile_match: 1.0,
            },
        }
    }

    #[test]
    fn weighted_median_resists_a_low_weight_outlier() {
        let votes = [
            vote(Some(10.0), 1.0),
            vote(Some(12.0), 1.0),
            vote(Some(200.0), 0.1),
        ];

        assert_eq!(
            weighted_median(&votes, &AnalysisConfig::default()),
            Some(12.0)
        );
    }

    #[test]
    fn weighted_median_averages_an_exact_half_weight_tie() {
        let votes = [vote(Some(10.0), 1.0), vote(Some(12.0), 1.0)];
        assert_eq!(
            weighted_median(&votes, &AnalysisConfig::default()),
            Some(11.0)
        );
    }

    #[test]
    fn zero_votes_can_outweigh_motion_votes() {
        let votes = [
            vote(Some(0.0), 0.4),
            vote(Some(0.0), 0.4),
            vote(Some(0.0), 0.4),
            vote(Some(0.0), 0.4),
            vote(Some(10.0), 1.0),
        ];

        assert_eq!(
            weighted_median(&votes, &AnalysisConfig::default()),
            Some(0.0)
        );
    }

    #[test]
    fn missing_non_finite_and_zero_weight_votes_are_ignored() {
        let votes = [
            vote(None, 1.0),
            vote(Some(f64::NAN), 1.0),
            vote(Some(5.0), 0.0),
            vote(Some(8.0), 1.0),
        ];

        assert_eq!(
            weighted_median(&votes, &AnalysisConfig::default()),
            Some(8.0)
        );
    }

    #[test]
    fn returns_none_when_no_usable_votes_exist() {
        let votes = [
            vote(None, 1.0),
            vote(Some(f64::INFINITY), 1.0),
            vote(Some(3.0), 0.0),
        ];

        assert_eq!(weighted_median(&votes, &AnalysisConfig::default()), None);
    }
}
