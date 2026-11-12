use std::{error::Error, io};

use opencv::{
    core::{self, Mat, Scalar},
    prelude::{MatTraitConst, MatTraitConstManual, MatTraitManual},
};

#[derive(Clone, Copy)]
pub(super) struct ProfileTranslation {
    pub(super) dy: f64,
    pub(super) response: f64,
}

pub(super) const MAX_PROFILE_SHIFT_FRACTION: f64 = 0.5;
pub(super) const MIN_PROFILE_OVERLAP_FRACTION: f64 = 0.5;
pub(super) const PROFILE_OVERLAP_SCORE_EXPONENT: f64 = 1.0;
pub(super) const SUBPIXEL_OFFSET_LIMIT: f64 = 0.5;

pub(super) fn estimate_vertical_profile_translation(
    reference: &Mat,
    comparison: &Mat,
) -> Result<Option<ProfileTranslation>, Box<dyn Error>> {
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

pub(super) fn correlate_vertical_profiles(
    reference: &[f32],
    comparison: &[f32],
) -> Result<Option<ProfileTranslation>, Box<dyn Error>> {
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

    Ok(Some(ProfileTranslation {
        dy: best_shift as f64 + subpixel_offset,
        response,
    }))
}

pub(super) fn linear_cross_correlation(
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

pub(super) fn prefix_sums(values: &[f32]) -> (Vec<f64>, Vec<f64>) {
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

pub(super) fn overlap_adjusted_correlation(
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

pub(super) fn row_mean_profile(image: &Mat) -> Result<Option<Vec<f32>>, Box<dyn Error>> {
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
