use opencv::{core, core::Mat, prelude::MatTraitConst};

use super::{AnalysisConfig, ProfileTranslation, tile::TilePair};

#[derive(Clone, Copy)]
struct ProfileMatch {
    dy: f64,
    response: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ProfileStripMeasurement {
    pub(super) bounds: core::Rect,
    pub(super) profile: Option<ProfileTranslation>,
}

pub(super) struct ProfileEstimate {
    pub(super) translation: Option<ProfileTranslation>,
    pub(super) strips: Vec<ProfileStripMeasurement>,
}

pub(super) fn estimate_profile_translation(
    tile_pair: &TilePair,
    config: &AnalysisConfig,
) -> opencv::Result<ProfileEstimate> {
    let tile_width = tile_pair.reference.bounds.width;
    let tile_height = tile_pair.reference.bounds.height;
    let strip_count = config
        .profile_strips_per_tile
        .min(tile_width as usize)
        .max(1);
    let mut strip_estimates = Vec::with_capacity(strip_count);
    let mut strips = Vec::with_capacity(strip_count);

    for index in 0..strip_count {
        let x_start = tile_width * index as i32 / strip_count as i32;
        let x_end = tile_width * (index + 1) as i32 / strip_count as i32;
        let strip_width = x_end - x_start;
        if strip_width == 0 {
            continue;
        }

        let reference_profile =
            row_mean_profile(&tile_pair.reference.pixels, x_start, strip_width)?;
        let comparison_profile =
            row_mean_profile(&tile_pair.comparison.pixels, x_start, strip_width)?;
        let estimate = correlate_profiles(&reference_profile, &comparison_profile, config);
        strips.push(ProfileStripMeasurement {
            bounds: core::Rect::new(
                tile_pair.reference.bounds.x + x_start,
                tile_pair.reference.bounds.y,
                strip_width,
                tile_height,
            ),
            profile: estimate.map(|estimate| ProfileTranslation {
                dy: estimate.dy,
                response: estimate.response,
            }),
        });
        if let Some(estimate) = estimate {
            strip_estimates.push((estimate.dy, estimate.response));
        }
    }

    if strip_estimates.is_empty() || tile_height < 2 {
        return Ok(ProfileEstimate {
            translation: None,
            strips,
        });
    }

    let mut shifts: Vec<_> = strip_estimates.iter().map(|estimate| estimate.0).collect();
    shifts.sort_by(f64::total_cmp);
    let dy = median_sorted(&shifts);
    let mut responses: Vec<_> = strip_estimates.iter().map(|estimate| estimate.1).collect();
    responses.sort_by(f64::total_cmp);
    let response = median_sorted(&responses);

    Ok(ProfileEstimate {
        translation: Some(ProfileTranslation { dy, response }),
        strips,
    })
}

fn row_mean_profile(image: &Mat, x_start: i32, width: i32) -> opencv::Result<Vec<f64>> {
    let mut profile = Vec::with_capacity(image.rows() as usize);
    for y in 0..image.rows() {
        let mut sum = 0.0;
        for x in x_start..x_start + width {
            sum += f64::from(*image.at_2d::<u8>(y, x)?);
        }
        profile.push(sum / f64::from(width));
    }
    Ok(profile)
}

fn correlate_profiles(
    reference: &[f64],
    comparison: &[f64],
    config: &AnalysisConfig,
) -> Option<ProfileMatch> {
    if reference.len() != comparison.len() || reference.len() < 2 {
        return None;
    }

    let length = reference.len() as isize;
    let max_shift = (length as f64 * config.max_profile_shift_fraction).floor() as isize;
    let min_overlap = (length as f64 * config.min_profile_overlap_fraction).ceil() as usize;
    let mut scores = Vec::with_capacity((max_shift * 2 + 1) as usize);

    for shift in -max_shift..=max_shift {
        let reference_start = (-shift).max(0) as usize;
        let comparison_start = shift.max(0) as usize;
        let overlap = reference.len() - reference_start.max(comparison_start);
        if overlap < min_overlap {
            scores.push(None);
            continue;
        }

        let reference_values = &reference[reference_start..reference_start + overlap];
        let comparison_values = &comparison[comparison_start..comparison_start + overlap];
        let reference_mean = reference_values.iter().sum::<f64>() / overlap as f64;
        let comparison_mean = comparison_values.iter().sum::<f64>() / overlap as f64;

        let mut covariance = 0.0;
        let mut reference_variance = 0.0;
        let mut comparison_variance = 0.0;
        for (&reference_value, &comparison_value) in reference_values.iter().zip(comparison_values)
        {
            let reference_delta = reference_value - reference_mean;
            let comparison_delta = comparison_value - comparison_mean;
            covariance += reference_delta * comparison_delta;
            reference_variance += reference_delta * reference_delta;
            comparison_variance += comparison_delta * comparison_delta;
        }

        if reference_variance <= f64::EPSILON || comparison_variance <= f64::EPSILON {
            scores.push(None);
            continue;
        }
        let correlation = covariance / (reference_variance * comparison_variance).sqrt();
        let overlap_fraction = overlap as f64 / reference.len() as f64;
        scores.push(Some(
            correlation * overlap_fraction.powf(config.profile_overlap_score_exponent),
        ));
    }

    let best_index = scores
        .iter()
        .enumerate()
        .filter_map(|(index, score)| score.map(|score| (index, score)))
        .max_by(|left, right| left.1.total_cmp(&right.1))?
        .0;
    let response = scores[best_index]?;
    let integer_shift = best_index as isize - max_shift;
    let subpixel_offset = if best_index > 0 && best_index + 1 < scores.len() {
        match (scores[best_index - 1], scores[best_index + 1]) {
            (Some(left), Some(right)) => {
                let denominator = left - 2.0 * response + right;
                if denominator.abs() > f64::EPSILON {
                    (0.5 * (left - right) / denominator)
                        .clamp(-config.subpixel_offset_limit, config.subpixel_offset_limit)
                } else {
                    0.0
                }
            }
            _ => 0.0,
        }
    } else {
        0.0
    };

    Some(ProfileMatch {
        dy: integer_shift as f64 + subpixel_offset,
        response,
    })
}

fn median_sorted(values: &[f64]) -> f64 {
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::{
        core::{self, Scalar},
        imgproc,
        prelude::{MatTrait, MatTraitConst},
    };

    use crate::translation_detection::analysis::AnalysisConfig;
    use crate::translation_detection::analysis::tile::{Tile, TilePair};

    fn row_patterned_image(width: i32, height: i32) -> opencv::Result<Mat> {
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

    fn translate_down(reference: &Mat, dy: i32) -> opencv::Result<Mat> {
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, dy as f64]])?;
        let mut comparison = Mat::default();
        imgproc::warp_affine(
            reference,
            &mut comparison,
            &transform,
            reference.size()?,
            imgproc::INTER_NEAREST,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;
        Ok(comparison)
    }

    fn tile_pair(reference: Mat, comparison: Mat) -> TilePair {
        let bounds = core::Rect::new(0, 0, reference.cols(), reference.rows());
        TilePair {
            reference: Tile {
                bounds,
                pixels: reference,
            },
            comparison: Tile {
                bounds,
                pixels: comparison,
            },
            row: 0,
            rows: 1,
            image_width: bounds.width,
        }
    }

    #[test]
    fn vertical_profile_measurement_estimates_signed_shift() -> opencv::Result<()> {
        let reference = row_patterned_image(256, 192)?;
        let comparison = translate_down(&reference, 11)?;
        let pair = tile_pair(reference, comparison);

        let estimate = estimate_profile_translation(&pair, &AnalysisConfig::default())?
            .translation
            .expect("profiles should be usable");
        assert!((estimate.dy - 11.0).abs() < 1.5);
        assert!(estimate.response.is_finite());
        assert!(estimate.response > 0.0);
        Ok(())
    }

    #[test]
    fn flat_profiles_have_no_measurement() -> opencv::Result<()> {
        let flat = Mat::new_rows_cols_with_default(64, 64, core::CV_8UC1, Scalar::all(80.0))?;
        let pair = tile_pair(flat.try_clone()?, flat);
        let estimate = estimate_profile_translation(&pair, &AnalysisConfig::default())?;
        assert!(estimate.translation.is_none());
        assert!(estimate.strips.iter().all(|strip| strip.profile.is_none()));
        Ok(())
    }

    #[test]
    fn custom_profile_strip_count_is_respected() -> opencv::Result<()> {
        let image = row_patterned_image(256, 192)?;
        let pair = tile_pair(image.try_clone()?, image);
        let config = AnalysisConfig {
            profile_strips_per_tile: 2,
            ..AnalysisConfig::default()
        };

        let result = estimate_profile_translation(&pair, &config)?;

        assert_eq!(result.strips.len(), 2);
        Ok(())
    }
}
