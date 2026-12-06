//! Sparse feature detection and Lucas–Kanade tracking.

use std::time::Duration;

use super::{
    MIN_REGIONS, MIN_TRACKS, MotionEstimate, MotionSource, TrackRejections, median,
    motion_displacement_threshold, stationary_displacement_threshold, unavailable,
};
use opencv::{
    core::{self, Mat, Point2f, Scalar, Size, TermCriteria, Vector},
    imgproc,
    prelude::MatTraitConst,
    video,
};

const GRID_COLUMNS: usize = 4;
const GRID_ROWS: usize = 3;
const FEATURES_PER_CELL: i32 = 20;
const FORWARD_BACKWARD_LIMIT_PX: f64 = 1.5;
const TRACK_ERROR_LIMIT: f32 = 40.0;
const LK_WINDOW_SIZE: i32 = 21;
const LK_PYRAMID_LEVEL: i32 = 2;
const MAX_HORIZONTAL_DISPLACEMENT_PX: f64 = 3.0;
const MAX_VERTICAL_DISPLACEMENT_PX: f64 = 12.0;

pub(super) fn detect_grid_features(image: &Mat) -> opencv::Result<Vector<Point2f>> {
    let mut all = Vector::new();
    for row in 0..GRID_ROWS {
        for column in 0..GRID_COLUMNS {
            // The bottom image band is most likely to contain the desk and
            // desk-mounted objects, which should not dominate background flow.
            if row + 1 == GRID_ROWS {
                continue;
            }
            let x0 = image.cols() * column as i32 / GRID_COLUMNS as i32;
            let x1 = image.cols() * (column + 1) as i32 / GRID_COLUMNS as i32;
            let y0 = image.rows() * row as i32 / GRID_ROWS as i32;
            let y1 = image.rows() * (row + 1) as i32 / GRID_ROWS as i32;
            if x1 - x0 < 8 || y1 - y0 < 8 {
                continue;
            }
            let mut mask = Mat::new_rows_cols_with_default(
                image.rows(),
                image.cols(),
                core::CV_8UC1,
                Scalar::all(0.0),
            )?;
            imgproc::rectangle(
                &mut mask,
                core::Rect::new(x0, y0, x1 - x0, y1 - y0),
                Scalar::all(255.0),
                imgproc::FILLED,
                imgproc::LINE_8,
                0,
            )?;
            let mut cell_points = Vector::<Point2f>::new();
            imgproc::good_features_to_track(
                image,
                &mut cell_points,
                FEATURES_PER_CELL,
                0.015,
                6.0,
                &mask,
                3,
                false,
                0.04,
            )?;
            for point in cell_points {
                all.push(point);
            }
        }
    }
    Ok(all)
}

pub(super) fn track_pair(
    previous: &Mat,
    current: &Mat,
    points: &Vector<Point2f>,
    coarse_dy: Option<f64>,
    comparison_duration: Duration,
) -> opencv::Result<MotionEstimate> {
    if points.len() < MIN_TRACKS {
        return Ok(unavailable());
    }
    let criteria = TermCriteria::new(core::TermCriteria_COUNT | core::TermCriteria_EPS, 20, 0.01)?;
    let mut forward = Vector::<Point2f>::new();
    if let Some(coarse_dy) = coarse_dy {
        for point in points {
            forward.push(Point2f::new(point.x, point.y + coarse_dy as f32));
        }
    }
    let mut forward_status = Vector::<u8>::new();
    let mut forward_error = Vector::<f32>::new();
    video::calc_optical_flow_pyr_lk(
        previous,
        current,
        points,
        &mut forward,
        &mut forward_status,
        &mut forward_error,
        Size::new(LK_WINDOW_SIZE, LK_WINDOW_SIZE),
        LK_PYRAMID_LEVEL,
        criteria,
        if coarse_dy.is_some() {
            video::OPTFLOW_USE_INITIAL_FLOW
        } else {
            0
        },
        1e-4,
    )?;
    let mut backward = Vector::<Point2f>::new();
    if coarse_dy.is_some() {
        backward = points.clone();
    }
    let mut backward_status = Vector::<u8>::new();
    let mut backward_error = Vector::<f32>::new();
    video::calc_optical_flow_pyr_lk(
        current,
        previous,
        &forward,
        &mut backward,
        &mut backward_status,
        &mut backward_error,
        Size::new(LK_WINDOW_SIZE, LK_WINDOW_SIZE),
        LK_PYRAMID_LEVEL,
        criteria,
        if coarse_dy.is_some() {
            video::OPTFLOW_USE_INITIAL_FLOW
        } else {
            0
        },
        1e-4,
    )?;

    let mut shifts = Vec::new();
    let mut cell_shifts: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] = std::array::from_fn(|_| Vec::new());
    let mut rejected = TrackRejections::default();
    for index in 0..points.len().min(forward.len()).min(backward.len()) {
        if forward_status.get(index)? == 0 || backward_status.get(index)? == 0 {
            rejected.forward_backward += 1;
            continue;
        }
        if forward_error.get(index)? > TRACK_ERROR_LIMIT {
            rejected.track_error += 1;
            continue;
        }
        let original = points.get(index)?;
        let returned = backward.get(index)?;
        let round_trip = f64::from((original.x - returned.x).hypot(original.y - returned.y));
        if round_trip > FORWARD_BACKWARD_LIMIT_PX {
            rejected.round_trip += 1;
            continue;
        }
        let moved = forward.get(index)?;
        let dx = f64::from(moved.x - original.x);
        let dy = f64::from(moved.y - original.y);
        // Camera bumps and horizontal re-aiming are not desk-height evidence.
        if dx.abs() > MAX_HORIZONTAL_DISPLACEMENT_PX {
            rejected.horizontal_displacement += 1;
            continue;
        }
        if (dy - coarse_dy.unwrap_or(0.0)).abs() > MAX_VERTICAL_DISPLACEMENT_PX {
            rejected.vertical_displacement += 1;
            continue;
        }
        let column =
            ((original.x as f64 / f64::from(previous.cols()) * GRID_COLUMNS as f64).floor()
                as usize)
                .min(GRID_COLUMNS - 1);
        let row = ((original.y as f64 / f64::from(previous.rows()) * GRID_ROWS as f64).floor()
            as usize)
            .min(GRID_ROWS - 1);
        cell_shifts[row * GRID_COLUMNS + column].push(dy);
        shifts.push(dy);
    }

    let regions = cell_shifts.iter().filter(|cell| !cell.is_empty()).count();
    let coverage = regions as f64 / cell_shifts.len() as f64;
    if shifts.len() < MIN_TRACKS || regions < MIN_REGIONS {
        return Ok(MotionEstimate {
            dy: median(&mut shifts),
            sparse_dy: median(&mut shifts),
            phase_dy: None,
            phase_response: None,
            phase_frame_span: 0,
            adjacent_duration: None,
            phase_duration: None,
            measurement_duration: None,
            phase_accumulated_dy: None,
            phase_accumulated_duration: None,
            phase_regions: 0,
            phase_consensus_regions: 0,
            phase_agreement: None,
            phase_moving: None,
            sparse_moving: None,
            sparse_moving_fraction: None,
            sparse_stationary_fraction: None,
            sparse_direction_agreement: None,
            source: MotionSource::Unavailable,
            valid_tracks: shifts.len(),
            supporting_regions: regions,
            spatial_coverage: coverage,
            moving: None,
            rejected,
        });
    }
    let dy = median(&mut shifts).unwrap_or(0.0);
    let motion_threshold = motion_displacement_threshold(comparison_duration);
    let stationary_threshold = stationary_displacement_threshold(comparison_duration);
    let moving_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() >= motion_threshold)
        .count();
    let moving_fraction = moving_tracks as f64 / shifts.len() as f64;
    let stationary_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() <= stationary_threshold)
        .count();
    let stationary_fraction = stationary_tracks as f64 / shifts.len() as f64;
    let sparse_direction_agreement = shifts
        .iter()
        .filter(|shift| {
            shift.abs() >= motion_threshold && shift.is_sign_positive() == dy.is_sign_positive()
        })
        .count() as f64
        / moving_tracks.max(1) as f64;
    let moving = sparse_motion_vote(&cell_shifts, comparison_duration);
    Ok(MotionEstimate {
        dy: Some(dy),
        sparse_dy: Some(dy),
        phase_dy: None,
        phase_response: None,
        phase_frame_span: 0,
        adjacent_duration: None,
        phase_duration: None,
        measurement_duration: None,
        phase_accumulated_dy: None,
        phase_accumulated_duration: None,
        phase_regions: 0,
        phase_consensus_regions: 0,
        phase_agreement: None,
        phase_moving: None,
        sparse_moving: moving,
        sparse_moving_fraction: Some(moving_fraction),
        sparse_stationary_fraction: Some(stationary_fraction),
        sparse_direction_agreement: Some(sparse_direction_agreement),
        source: if moving.is_some() {
            MotionSource::SparseFlow
        } else {
            MotionSource::Unavailable
        },
        valid_tracks: shifts.len(),
        supporting_regions: regions,
        spatial_coverage: coverage,
        moving,
        rejected,
    })
}

fn sparse_motion_vote(
    cell_shifts: &[Vec<f64>; GRID_COLUMNS * GRID_ROWS],
    comparison_duration: Duration,
) -> Option<bool> {
    let shifts = cell_shifts.iter().flatten().copied().collect::<Vec<_>>();
    let regions = cell_shifts.iter().filter(|cell| !cell.is_empty()).count();
    if shifts.len() < MIN_TRACKS || regions < MIN_REGIONS {
        return None;
    }
    let dy = median(&mut shifts.clone())?;
    let motion_threshold = motion_displacement_threshold(comparison_duration);
    let stationary_threshold = stationary_displacement_threshold(comparison_duration);
    let moving_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() >= motion_threshold)
        .count();
    let moving_fraction = moving_tracks as f64 / shifts.len() as f64;
    let stationary_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() <= stationary_threshold)
        .count();
    let stationary_fraction = stationary_tracks as f64 / shifts.len() as f64;
    let direction_agreement = shifts
        .iter()
        .filter(|shift| {
            shift.abs() >= motion_threshold && shift.is_sign_positive() == dy.is_sign_positive()
        })
        .count() as f64
        / moving_tracks.max(1) as f64;
    let mut moving_regions = 0;
    let mut stationary_regions = 0;
    for cell in cell_shifts.iter().filter(|cell| !cell.is_empty()) {
        let cell_dy = median(&mut cell.clone())?;
        let cell_moving_tracks = cell
            .iter()
            .filter(|shift| shift.abs() >= motion_threshold)
            .count();
        let cell_moving_fraction = cell_moving_tracks as f64 / cell.len() as f64;
        let cell_direction_agreement = cell
            .iter()
            .filter(|shift| {
                shift.abs() >= motion_threshold
                    && shift.is_sign_positive() == cell_dy.is_sign_positive()
            })
            .count() as f64
            / cell_moving_tracks.max(1) as f64;
        if cell_moving_fraction >= 0.60
            && cell_dy.abs() >= motion_threshold
            && cell_direction_agreement >= 0.60
        {
            moving_regions += 1;
        }

        let cell_stationary_fraction = cell
            .iter()
            .filter(|shift| shift.abs() <= stationary_threshold)
            .count() as f64
            / cell.len() as f64;
        if cell_stationary_fraction >= 0.75 && cell_dy.abs() <= stationary_threshold {
            stationary_regions += 1;
        }
    }
    if moving_fraction >= 0.60
        && dy.abs() >= motion_threshold
        && direction_agreement >= 0.60
        && moving_regions >= MIN_REGIONS
    {
        Some(true)
    } else if stationary_fraction >= 0.75
        && dy.abs() <= stationary_threshold
        && stationary_regions >= MIN_REGIONS
    {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_DURATION: Duration = Duration::from_secs(1);

    #[test]
    fn sparse_vote_rejects_motion_confined_to_one_region() {
        let mut cell_shifts: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] =
            std::array::from_fn(|_| Vec::new());
        cell_shifts[0].extend([2.0; 20]);
        cell_shifts[1].extend([0.0; 4]);
        cell_shifts[2].extend([0.0; 4]);

        assert_eq!(sparse_motion_vote(&cell_shifts, TEST_DURATION), None);
    }

    #[test]
    fn sparse_vote_rejects_stationarity_confined_to_one_region() {
        let mut cell_shifts: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] =
            std::array::from_fn(|_| Vec::new());
        cell_shifts[0].extend([0.0; 16]);
        cell_shifts[1].extend([2.0; 2]);
        cell_shifts[2].extend([2.0; 2]);

        assert_eq!(sparse_motion_vote(&cell_shifts, TEST_DURATION), None);
    }

    #[test]
    fn sparse_vote_accepts_motion_and_stationarity_across_regions() {
        let mut moving_cells: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] =
            std::array::from_fn(|_| Vec::new());
        moving_cells[0].extend([2.0; 4]);
        moving_cells[1].extend([2.0; 4]);
        moving_cells[2].extend([2.0; 4]);
        assert_eq!(sparse_motion_vote(&moving_cells, TEST_DURATION), Some(true));

        let mut stationary_cells: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] =
            std::array::from_fn(|_| Vec::new());
        stationary_cells[0].extend([0.0; 4]);
        stationary_cells[1].extend([0.0; 4]);
        stationary_cells[2].extend([0.0; 4]);
        assert_eq!(
            sparse_motion_vote(&stationary_cells, TEST_DURATION),
            Some(false)
        );
    }
}
