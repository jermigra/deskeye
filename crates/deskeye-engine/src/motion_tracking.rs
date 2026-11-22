//! Low-cost sparse optical-flow measurements for detecting scene motion.
//!
//! This module deliberately reports motion evidence only. It does not infer a
//! desk position; callers must confirm a stable endpoint against calibration.

use opencv::{
    core::{self, AlgorithmHint, Mat, Point2f, Scalar, Size, TermCriteria, Vector},
    imgproc,
    prelude::MatTraitConst,
    video,
};

const TRACK_WIDTH: i32 = 320;
const GRID_COLUMNS: usize = 4;
const GRID_ROWS: usize = 3;
const FEATURES_PER_CELL: i32 = 20;
const MIN_TRACKS: usize = 8;
const MIN_REGIONS: usize = 3;
const MOTION_THRESHOLD_PX: f64 = 0.45;
const FORWARD_BACKWARD_LIMIT_PX: f64 = 1.5;
const TRACK_ERROR_LIMIT: f32 = 40.0;

/// Sparse-flow motion summary for one adjacent frame pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionEstimate {
    /// Median vertical displacement at the reduced analysis resolution.
    pub dy: Option<f64>,
    pub valid_tracks: usize,
    /// Number of grid cells contributing at least one valid track.
    pub supporting_regions: usize,
    /// Fraction of the grid with valid tracks.
    pub spatial_coverage: f64,
    /// Whether measurable vertical motion is present; unavailable when tracking
    /// texture or spatial coverage is insufficient.
    pub moving: Option<bool>,
}

/// Stateful sparse Lucas-Kanade tracker. Feed every selected low-resolution
/// camera frame; reset it after capture gaps or camera changes.
#[derive(Default)]
pub struct SparseMotionTracker {
    previous: Option<Mat>,
    previous_points: Vector<Point2f>,
}

impl SparseMotionTracker {
    pub fn reset(&mut self) {
        self.previous = None;
        self.previous_points.clear();
    }

    pub fn update(&mut self, frame: &Mat) -> opencv::Result<MotionEstimate> {
        let current = prepare_frame(frame)?;
        let Some(previous) = self.previous.as_ref() else {
            self.previous = Some(current.clone());
            self.previous_points = detect_grid_features(&current)?;
            return Ok(unavailable());
        };

        if previous.size()? != current.size()? {
            self.reset();
            self.previous = Some(current.clone());
            self.previous_points = detect_grid_features(&current)?;
            return Ok(unavailable());
        }

        if self.previous_points.len() < MIN_TRACKS {
            self.previous_points = detect_grid_features(previous)?;
        }
        let mut estimate = track_pair(previous, &current, &self.previous_points)?;
        self.previous = Some(current.clone());
        self.previous_points = detect_grid_features(&current)?;
        if self.previous_points.len() < MIN_TRACKS {
            estimate.moving = None;
        }
        Ok(estimate)
    }
}

fn unavailable() -> MotionEstimate {
    MotionEstimate {
        dy: None,
        valid_tracks: 0,
        supporting_regions: 0,
        spatial_coverage: 0.0,
        moving: None,
    }
}

fn prepare_frame(frame: &Mat) -> opencv::Result<Mat> {
    if frame.empty() {
        return Err(opencv::Error::new(core::StsBadArg, "motion frame is empty"));
    }
    let mut gray = Mat::default();
    match frame.channels() {
        1 => frame.copy_to(&mut gray)?,
        3 => imgproc::cvt_color(
            frame,
            &mut gray,
            imgproc::COLOR_BGR2GRAY,
            0,
            AlgorithmHint::ALGO_HINT_DEFAULT,
        )?,
        4 => imgproc::cvt_color(
            frame,
            &mut gray,
            imgproc::COLOR_BGRA2GRAY,
            0,
            AlgorithmHint::ALGO_HINT_DEFAULT,
        )?,
        channels => {
            return Err(opencv::Error::new(
                core::StsBadArg,
                format!("unsupported motion frame with {channels} channels"),
            ));
        }
    }
    let width = TRACK_WIDTH.min(gray.cols());
    let height = ((f64::from(gray.rows()) * f64::from(width) / f64::from(gray.cols())).round()
        as i32)
        .max(2);
    if width == gray.cols() && height == gray.rows() {
        return Ok(gray);
    }
    let mut resized = Mat::default();
    imgproc::resize(
        &gray,
        &mut resized,
        Size::new(width, height),
        0.0,
        0.0,
        imgproc::INTER_AREA,
    )?;
    Ok(resized)
}

fn detect_grid_features(image: &Mat) -> opencv::Result<Vector<Point2f>> {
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

fn track_pair(
    previous: &Mat,
    current: &Mat,
    points: &Vector<Point2f>,
) -> opencv::Result<MotionEstimate> {
    if points.len() < MIN_TRACKS {
        return Ok(unavailable());
    }
    let criteria = TermCriteria::new(core::TermCriteria_COUNT | core::TermCriteria_EPS, 20, 0.01)?;
    let mut forward = Vector::<Point2f>::new();
    let mut forward_status = Vector::<u8>::new();
    let mut forward_error = Vector::<f32>::new();
    video::calc_optical_flow_pyr_lk(
        previous,
        current,
        points,
        &mut forward,
        &mut forward_status,
        &mut forward_error,
        Size::new(21, 21),
        2,
        criteria,
        0,
        1e-4,
    )?;
    let mut backward = Vector::<Point2f>::new();
    let mut backward_status = Vector::<u8>::new();
    let mut backward_error = Vector::<f32>::new();
    video::calc_optical_flow_pyr_lk(
        current,
        previous,
        &forward,
        &mut backward,
        &mut backward_status,
        &mut backward_error,
        Size::new(21, 21),
        2,
        criteria,
        0,
        1e-4,
    )?;

    let mut shifts = Vec::new();
    let mut cells = [false; GRID_COLUMNS * GRID_ROWS];
    for index in 0..points.len().min(forward.len()).min(backward.len()) {
        if forward_status.get(index)? == 0
            || backward_status.get(index)? == 0
            || forward_error.get(index)? > TRACK_ERROR_LIMIT
        {
            continue;
        }
        let original = points.get(index)?;
        let returned = backward.get(index)?;
        let round_trip = f64::from((original.x - returned.x).hypot(original.y - returned.y));
        if round_trip > FORWARD_BACKWARD_LIMIT_PX {
            continue;
        }
        let moved = forward.get(index)?;
        let dx = f64::from(moved.x - original.x);
        let dy = f64::from(moved.y - original.y);
        // Camera bumps and horizontal re-aiming are not desk-height evidence.
        if dx.abs() > 3.0 || dy.abs() > 12.0 {
            continue;
        }
        let column =
            ((original.x as f64 / f64::from(previous.cols()) * GRID_COLUMNS as f64).floor()
                as usize)
                .min(GRID_COLUMNS - 1);
        let row = ((original.y as f64 / f64::from(previous.rows()) * GRID_ROWS as f64).floor()
            as usize)
            .min(GRID_ROWS - 1);
        cells[row * GRID_COLUMNS + column] = true;
        shifts.push(dy);
    }

    let regions = cells.iter().filter(|supported| **supported).count();
    let coverage = regions as f64 / cells.len() as f64;
    if shifts.len() < MIN_TRACKS || regions < MIN_REGIONS {
        return Ok(MotionEstimate {
            dy: median(&mut shifts),
            valid_tracks: shifts.len(),
            supporting_regions: regions,
            spatial_coverage: coverage,
            moving: None,
        });
    }
    let dy = median(&mut shifts).unwrap_or(0.0);
    let moving_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() >= MOTION_THRESHOLD_PX)
        .count();
    let moving_fraction = moving_tracks as f64 / shifts.len() as f64;
    let direction_agreement = shifts
        .iter()
        .filter(|shift| {
            shift.abs() >= MOTION_THRESHOLD_PX && shift.is_sign_positive() == dy.is_sign_positive()
        })
        .count() as f64
        / moving_tracks.max(1) as f64;
    let moving = if moving_fraction >= 0.60
        && dy.abs() >= MOTION_THRESHOLD_PX
        && direction_agreement >= 0.60
    {
        Some(true)
    } else if moving_fraction <= 0.25 && dy.abs() < MOTION_THRESHOLD_PX {
        Some(false)
    } else {
        None
    };
    Ok(MotionEstimate {
        dy: Some(dy),
        valid_tracks: shifts.len(),
        supporting_regions: regions,
        spatial_coverage: coverage,
        moving,
    })
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some(values[values.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::{imgproc, prelude::MatTrait};

    #[test]
    fn blank_frames_are_unavailable_not_stationary() -> opencv::Result<()> {
        let blank = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(40.0))?;
        let mut tracker = SparseMotionTracker::default();
        assert_eq!(tracker.update(&blank)?.moving, None);
        assert_eq!(tracker.update(&blank)?.moving, None);
        Ok(())
    }

    #[test]
    fn reset_makes_next_frame_a_fresh_baseline() -> opencv::Result<()> {
        let image = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(40.0))?;
        let mut tracker = SparseMotionTracker::default();
        let _ = tracker.update(&image)?;
        tracker.reset();
        assert_eq!(tracker.update(&image)?.dy, None);
        Ok(())
    }

    #[test]
    fn distributed_textured_background_reports_vertical_motion() -> opencv::Result<()> {
        let mut first = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x5eed_u32;
        for y in 0..first.rows() {
            for x in 0..first.cols() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *first.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, 3.0]])?;
        let mut second = Mat::default();
        imgproc::warp_affine(
            &first,
            &mut second,
            &transform,
            first.size()?,
            imgproc::INTER_LINEAR,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;

        let mut tracker = SparseMotionTracker::default();
        assert_eq!(tracker.update(&first)?.moving, None);
        let still = tracker.update(&first)?;
        assert_eq!(still.moving, Some(false));
        tracker.reset();
        assert_eq!(tracker.update(&first)?.moving, None);
        let estimate = tracker.update(&second)?;
        assert_eq!(estimate.moving, Some(true));
        assert!(estimate.dy.is_some_and(|dy| dy > 0.45));
        assert!(estimate.supporting_regions >= MIN_REGIONS);
        assert_eq!(tracker.update(&second)?.moving, Some(false));
        Ok(())
    }
}
