use std::collections::VecDeque;
use std::time::{Duration, Instant};

use opencv::{
    core::{self, Mat, Scalar},
    imgproc,
    prelude::MatTraitConst,
};

use super::{MotionEstimate, median};

const PHASE_GRID_COLUMNS: i32 = 3;
const PHASE_GRID_ROWS: i32 = 2;
const MIN_PHASE_RESPONSE: f64 = 0.08;
const MIN_PHASE_TEXTURE_STDDEV: f64 = 3.0;
pub(super) const MIN_PHASE_REGIONS: usize = 3;
pub(super) const MIN_PHASE_STATIONARY_REGIONS: usize = 4;
pub(super) const MIN_PHASE_AGREEMENT: f64 = 2.0 / 3.0;
pub(super) const PHASE_STATIONARY_THRESHOLD_PX: f64 = 0.20;
const MIN_TEMPORAL_PHASE_SHIFT_PX: f64 = 0.20;
const TEMPORAL_PHASE_CONFIRMATION_DURATION: Duration = Duration::from_millis(500);
const MAX_TEMPORAL_PHASE_DURATION: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
pub(super) struct TemporalPhaseSample {
    pub start_at: Instant,
    pub end_at: Instant,
    pub shift: f64,
}

pub(super) fn refine_with_phase_correlation(
    previous: &Mat,
    current: &Mat,
    comparison_duration: Duration,
    estimate: &mut MotionEstimate,
) -> opencv::Result<()> {
    let width = previous.cols();
    let usable_height = previous.rows() * 2 / 3;
    if width < PHASE_GRID_COLUMNS * 24 || usable_height < PHASE_GRID_ROWS * 24 {
        return Ok(());
    }
    let region_width = width / PHASE_GRID_COLUMNS;
    let region_height = usable_height / PHASE_GRID_ROWS;
    let mut vertical_shifts = Vec::new();
    let mut responses = Vec::new();
    for row in 0..PHASE_GRID_ROWS {
        for column in 0..PHASE_GRID_COLUMNS {
            let bounds = core::Rect::new(
                column * region_width,
                row * region_height,
                region_width,
                region_height,
            );
            let reference = Mat::roi(previous, bounds)?;
            let comparison = Mat::roi(current, bounds)?;
            let mut reference_float = Mat::default();
            let mut comparison_float = Mat::default();
            reference.convert_to(&mut reference_float, core::CV_32F, 1.0, 0.0)?;
            comparison.convert_to(&mut comparison_float, core::CV_32F, 1.0, 0.0)?;
            let mut reference_stddev = Scalar::default();
            let mut comparison_stddev = Scalar::default();
            core::mean_std_dev(
                &reference_float,
                &mut Scalar::default(),
                &mut reference_stddev,
                &core::no_array(),
            )?;
            core::mean_std_dev(
                &comparison_float,
                &mut Scalar::default(),
                &mut comparison_stddev,
                &core::no_array(),
            )?;
            if reference_stddev[0].min(comparison_stddev[0]) < MIN_PHASE_TEXTURE_STDDEV {
                continue;
            }
            let mut window = Mat::default();
            imgproc::create_hanning_window(&mut window, reference_float.size()?, core::CV_32F)?;
            let mut response = 0.0;
            let shift = imgproc::phase_correlate(
                &reference_float,
                &comparison_float,
                &window,
                &mut response,
            )?;
            if response.is_finite()
                && response >= MIN_PHASE_RESPONSE
                && shift.y.is_finite()
                && shift.x.abs() <= 12.0
                && shift.y.abs() <= f64::from(region_height) * 0.4
            {
                vertical_shifts.push(shift.y);
                responses.push(response);
            }
        }
    }
    if vertical_shifts.len() >= MIN_PHASE_REGIONS {
        estimate.phase_regions = vertical_shifts.len();
        estimate.phase_response = Some(responses.iter().sum::<f64>() / responses.len() as f64);
        let (dy, consensus_regions, agreement) =
            phase_consensus(&vertical_shifts).expect("phase regions meet minimum count");
        estimate.phase_consensus_regions = consensus_regions;
        estimate.phase_agreement = Some(agreement);
        estimate.phase_dy = Some(dy);
        let motion_threshold = super::motion_displacement_threshold(comparison_duration);
        let stationary_threshold = super::stationary_displacement_threshold(comparison_duration);
        if estimate
            .phase_agreement
            .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT)
            && consensus_regions >= MIN_PHASE_REGIONS
        {
            estimate.phase_moving = if dy.abs() >= motion_threshold {
                Some(true)
            } else if dy.abs() <= stationary_threshold
                && consensus_regions >= MIN_PHASE_STATIONARY_REGIONS
                && estimate
                    .phase_agreement
                    .is_some_and(|agreement| agreement >= 0.75)
            {
                Some(false)
            } else {
                None
            };
        }
    }

    Ok(())
}

fn phase_consensus(shifts: &[f64]) -> Option<(f64, usize, f64)> {
    if shifts.is_empty() {
        return None;
    }
    let mut best_consensus = Vec::new();
    for shift_class in [-1_i8, 0, 1] {
        let mut class_shifts = shifts
            .iter()
            .copied()
            .filter(|shift| phase_shift_class(*shift) == shift_class)
            .collect::<Vec<_>>();
        let Some(center) = median(&mut class_shifts) else {
            continue;
        };
        let tolerance = 0.75_f64.max(center.abs() * 0.20);
        let consensus = class_shifts
            .into_iter()
            .filter(|shift| (shift - center).abs() <= tolerance)
            .collect::<Vec<_>>();
        if consensus.len() > best_consensus.len() {
            best_consensus = consensus;
        }
    }
    let consensus_regions = best_consensus.len();
    let agreement = consensus_regions as f64 / shifts.len() as f64;
    let dy = median(&mut best_consensus)?;
    Some((dy, consensus_regions, agreement))
}

fn phase_shift_class(shift: f64) -> i8 {
    if shift > PHASE_STATIONARY_THRESHOLD_PX {
        1
    } else if shift < -PHASE_STATIONARY_THRESHOLD_PX {
        -1
    } else {
        0
    }
}

pub(super) fn update_temporal_phase_consensus(
    history: &mut VecDeque<TemporalPhaseSample>,
    estimate: &mut MotionEstimate,
    adjacent_phase: MotionEstimate,
    previous_at: Instant,
    at: Instant,
    repeated_frame: bool,
) {
    if repeated_frame || estimate.phase_moving == Some(true) {
        history.clear();
        return;
    }
    let reliable_phase = adjacent_phase.phase_regions >= MIN_PHASE_REGIONS
        && adjacent_phase.phase_consensus_regions >= MIN_PHASE_REGIONS
        && adjacent_phase
            .phase_agreement
            .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT);
    let Some(shift) = adjacent_phase
        .phase_dy
        .filter(|shift| shift.is_finite() && shift.abs() >= MIN_TEMPORAL_PHASE_SHIFT_PX)
        .filter(|_| reliable_phase)
    else {
        history.clear();
        return;
    };

    if history.back().is_some_and(|previous| {
        previous.end_at != previous_at
            || previous.shift.is_sign_positive() != shift.is_sign_positive()
    }) {
        history.clear();
    }
    history.push_back(TemporalPhaseSample {
        start_at: previous_at,
        end_at: at,
        shift,
    });
    while history.front().is_some_and(|first| {
        at.saturating_duration_since(first.start_at) > MAX_TEMPORAL_PHASE_DURATION
    }) {
        history.pop_front();
    }

    let Some(first) = history.front() else {
        return;
    };
    let duration = at.saturating_duration_since(first.start_at);
    let accumulated_shift = history.iter().map(|sample| sample.shift).sum::<f64>();
    if duration >= TEMPORAL_PHASE_CONFIRMATION_DURATION
        && accumulated_shift.abs() >= super::motion_displacement_threshold(duration)
    {
        estimate.phase_moving = Some(true);
        estimate.phase_accumulated_dy = Some(accumulated_shift);
        estimate.phase_accumulated_duration = Some(duration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::{
        core::{self, Mat, Scalar},
        imgproc,
        prelude::{MatTrait, MatTraitConst},
    };

    #[test]
    fn repeated_frame_clears_pending_subpixel_motion() {
        let base = Instant::now();
        let mut history = VecDeque::from([TemporalPhaseSample {
            start_at: base,
            end_at: base + Duration::from_millis(250),
            shift: 0.30,
        }]);
        let mut estimate = super::super::unavailable();
        estimate.phase_dy = Some(0.30);
        estimate.phase_regions = MIN_PHASE_REGIONS;
        estimate.phase_consensus_regions = MIN_PHASE_REGIONS;
        estimate.phase_agreement = Some(1.0);

        let adjacent_phase = estimate;
        update_temporal_phase_consensus(
            &mut history,
            &mut estimate,
            adjacent_phase,
            base + Duration::from_millis(250),
            base + Duration::from_millis(500),
            true,
        );

        assert!(history.is_empty());
        assert_eq!(estimate.phase_moving, None);
    }

    #[test]
    fn phase_consensus_does_not_count_stationary_regions_as_moving() {
        let shifts = [0.0, 0.0, 0.0, 0.6, 0.6, 0.6];
        let (_, consensus_regions, agreement) = phase_consensus(&shifts).unwrap();

        assert_eq!(consensus_regions, 3);
        assert_eq!(agreement, 0.5);
    }

    #[test]
    fn phase_consensus_does_not_merge_opposing_directions() {
        let shifts = [-0.3, -0.3, -0.3, 0.3, 0.3, 0.3];
        let (_, consensus_regions, agreement) = phase_consensus(&shifts).unwrap();

        assert_eq!(consensus_regions, 3);
        assert_eq!(agreement, 0.5);
    }

    #[test]
    fn phase_consensus_retains_consistent_subpixel_motion() {
        let shifts = [0.28, 0.30, 0.31, 0.32, 0.29, 0.30];
        let (dy, consensus_regions, agreement) = phase_consensus(&shifts).unwrap();

        assert_eq!(consensus_regions, shifts.len());
        assert_eq!(agreement, 1.0);
        assert!(dy > MIN_TEMPORAL_PHASE_SHIFT_PX);
    }

    #[test]
    fn subthreshold_phase_confirmation_uses_elapsed_duration() {
        let mut history = VecDeque::new();
        let base = Instant::now();
        let mut final_estimate = super::super::unavailable();
        for step in 1..=4 {
            let previous_at = base + Duration::from_millis((step - 1) * 125);
            let at = base + Duration::from_millis(step * 125);
            let mut adjacent = super::super::unavailable();
            adjacent.phase_dy = Some(0.25);
            adjacent.phase_regions = 5;
            adjacent.phase_consensus_regions = 5;
            adjacent.phase_agreement = Some(1.0);
            final_estimate = adjacent;

            update_temporal_phase_consensus(
                &mut history,
                &mut final_estimate,
                adjacent,
                previous_at,
                at,
                false,
            );
            if step < 4 {
                assert_eq!(final_estimate.phase_moving, None);
            }
        }
        super::super::select_motion_source(&mut final_estimate);
        assert_eq!(final_estimate.phase_moving, Some(true));
        assert_eq!(final_estimate.phase_accumulated_dy, Some(1.0));
        assert_eq!(
            final_estimate.phase_accumulated_duration,
            Some(Duration::from_millis(500))
        );
        assert_eq!(final_estimate.moving, Some(true));
        assert_eq!(
            final_estimate.source,
            super::super::MotionSource::PhaseCorrelation
        );
    }

    #[test]
    fn conflicting_region_directions_are_not_reported_as_motion() -> opencv::Result<()> {
        let mut first = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x75eed_u32;
        for y in 0..first.rows() {
            for x in 0..first.cols() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *first.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }
        let mut shifted_down = Mat::default();
        let down = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, 10.0]])?;
        imgproc::warp_affine(
            &first,
            &mut shifted_down,
            &down,
            first.size()?,
            imgproc::INTER_LINEAR,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;
        let mut shifted_up = Mat::default();
        let up = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, -10.0]])?;
        imgproc::warp_affine(
            &first,
            &mut shifted_up,
            &up,
            first.size()?,
            imgproc::INTER_LINEAR,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;
        let mut mixed = first.clone();
        for (start_y, source) in [(0, &shifted_down), (80, &shifted_up)] {
            let region = core::Rect::new(0, start_y, 320, 80);
            let source = Mat::roi(source, region)?;
            let mut destination = Mat::roi_mut(&mut mixed, region)?;
            source.copy_to(&mut destination)?;
        }

        let mut estimate = super::super::unavailable();
        refine_with_phase_correlation(&first, &mixed, Duration::from_secs(1), &mut estimate)?;
        super::super::select_motion_source(&mut estimate);
        assert!(estimate.phase_regions >= MIN_PHASE_REGIONS);
        assert!(estimate.phase_agreement.unwrap() < MIN_PHASE_AGREEMENT);
        assert_eq!(estimate.moving, None);
        Ok(())
    }
}
