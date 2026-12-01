//! Low-cost sparse optical-flow measurements for detecting scene motion.
//!
//! This module deliberately reports motion evidence only. It does not infer a
//! desk position; callers apply their own transition rules to this evidence.

use std::collections::VecDeque;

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
const PHASE_GRID_COLUMNS: i32 = 3;
const PHASE_GRID_ROWS: i32 = 2;
const MIN_PHASE_RESPONSE: f64 = 0.08;
const MIN_PHASE_TEXTURE_STDDEV: f64 = 3.0;
const MIN_PHASE_REGIONS: usize = 3;
const MIN_PHASE_STATIONARY_REGIONS: usize = 4;
const MIN_PHASE_AGREEMENT: f64 = 2.0 / 3.0;
const PHASE_STATIONARY_THRESHOLD_PX: f64 = 0.20;
const PHASE_MOTION_THRESHOLD_PX: f64 = MOTION_THRESHOLD_PX;
const MIN_TEMPORAL_PHASE_SHIFT_PX: f64 = 0.20;
const MIN_TEMPORAL_PHASE_SUM_PX: f64 = 0.55;
const TEMPORAL_PHASE_WINDOW: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionSource {
    SparseFlow,
    PhaseCorrelation,
    Combined,
    #[default]
    Unavailable,
}

/// Sparse-flow motion summary for one adjacent frame pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionEstimate {
    /// Median vertical displacement at the reduced analysis resolution.
    pub dy: Option<f64>,
    /// Sparse-flow estimate before coarse phase-correlation refinement.
    pub sparse_dy: Option<f64>,
    /// Median displacement across supported coarse image regions.
    pub phase_dy: Option<f64>,
    pub phase_response: Option<f64>,
    /// Frame intervals covered by the selected phase measurement.
    pub phase_frame_span: usize,
    /// Signed displacement accumulated across consecutive subthreshold phase
    /// measurements that jointly confirmed motion.
    pub phase_accumulated_dy: Option<f64>,
    /// Number of regions with a usable local phase-correlation measurement.
    pub phase_regions: usize,
    /// Number of regions agreeing with the robust phase displacement.
    pub phase_consensus_regions: usize,
    pub phase_agreement: Option<f64>,
    pub phase_moving: Option<bool>,
    pub sparse_moving: Option<bool>,
    pub sparse_moving_fraction: Option<f64>,
    pub sparse_stationary_fraction: Option<f64>,
    pub sparse_direction_agreement: Option<f64>,
    /// Estimator selected for `dy` and `moving`.
    pub source: MotionSource,
    pub valid_tracks: usize,
    /// Number of grid cells contributing at least one valid track.
    pub supporting_regions: usize,
    /// Fraction of the grid with valid tracks.
    pub spatial_coverage: f64,
    /// Whether measurable vertical motion is present; unavailable when tracking
    /// texture or spatial coverage is insufficient.
    pub moving: Option<bool>,
    /// Number of candidate tracks discarded at each validation stage.
    pub rejected: TrackRejections,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackRejections {
    pub forward_backward: usize,
    pub track_error: usize,
    pub round_trip: usize,
    pub horizontal_displacement: usize,
    pub vertical_displacement: usize,
}

/// Stateful sparse Lucas-Kanade tracker. Feed every selected low-resolution
/// camera frame; reset it after capture gaps or camera changes.
#[derive(Default)]
pub struct SparseMotionTracker {
    previous: Option<Mat>,
    older: Option<Mat>,
    previous_points: Vector<Point2f>,
    phase_direction_history: VecDeque<f64>,
}

impl SparseMotionTracker {
    pub fn reset(&mut self) {
        self.previous = None;
        self.older = None;
        self.previous_points.clear();
        self.phase_direction_history.clear();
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
        let repeated_frame = self.older.is_some() && core::norm2_def(previous, &current)? == 0.0;
        let mut adjacent_phase = unavailable();
        refine_with_phase_correlation(previous, &current, &mut adjacent_phase)?;
        adjacent_phase.phase_frame_span = 1;
        let mut extended_phase = unavailable();
        if let Some(older) = self.older.as_ref() {
            refine_with_phase_correlation(older, &current, &mut extended_phase)?;
            extended_phase.phase_frame_span = 2;
        }
        // The LK initializer must describe this adjacent pair, not a longer
        // baseline used only to accumulate subpixel drift.
        let coarse_dy = adjacent_phase.phase_dy.filter(|_| {
            adjacent_phase.phase_consensus_regions >= MIN_PHASE_REGIONS
                && adjacent_phase
                    .phase_agreement
                    .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT)
        });
        let mut estimate = track_pair(previous, &current, &self.previous_points, coarse_dy)?;
        copy_phase_estimate(&mut estimate, adjacent_phase);
        if prefer_extended_phase(&estimate, &extended_phase, repeated_frame) {
            copy_phase_estimate(&mut estimate, extended_phase);
        }
        update_temporal_phase_consensus(
            &mut self.phase_direction_history,
            &mut estimate,
            repeated_frame,
        );
        select_motion_source(&mut estimate);
        self.older = Some(previous.clone());
        self.previous = Some(current.clone());
        self.previous_points = detect_grid_features(&current)?;
        Ok(estimate)
    }
}

fn copy_phase_estimate(target: &mut MotionEstimate, phase: MotionEstimate) {
    target.phase_dy = phase.phase_dy;
    target.phase_response = phase.phase_response;
    target.phase_frame_span = phase.phase_frame_span;
    target.phase_regions = phase.phase_regions;
    target.phase_consensus_regions = phase.phase_consensus_regions;
    target.phase_agreement = phase.phase_agreement;
    target.phase_moving = phase.phase_moving;
}

fn prefer_extended_phase(
    adjacent: &MotionEstimate,
    extended: &MotionEstimate,
    repeated_frame: bool,
) -> bool {
    if repeated_frame {
        return false;
    }
    let confident = |estimate: &MotionEstimate| {
        estimate.phase_regions >= MIN_PHASE_REGIONS
            && estimate.phase_consensus_regions >= MIN_PHASE_REGIONS
            && estimate
                .phase_agreement
                .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT)
    };
    if !confident(extended) {
        return false;
    }
    if !confident(adjacent) {
        return true;
    }
    // A stationary phase vote alone is vulnerable to subpixel quantization;
    // require independent sparse-flow confirmation before it blocks a useful
    // extended baseline. This still prevents stale motion from winning on a
    // repeated frame, where both adjacent estimators report stationary.
    if adjacent.phase_moving == Some(false) && adjacent.sparse_moving == Some(false) {
        return false;
    }
    extended.phase_moving == Some(true)
        && adjacent.phase_moving != Some(true)
        && extended.phase_consensus_regions >= MIN_PHASE_STATIONARY_REGIONS
        && extended
            .phase_agreement
            .is_some_and(|agreement| agreement >= 0.75)
}

fn unavailable() -> MotionEstimate {
    MotionEstimate {
        dy: None,
        sparse_dy: None,
        phase_dy: None,
        phase_response: None,
        phase_frame_span: 0,
        phase_accumulated_dy: None,
        phase_regions: 0,
        phase_consensus_regions: 0,
        phase_agreement: None,
        phase_moving: None,
        sparse_moving: None,
        sparse_moving_fraction: None,
        sparse_stationary_fraction: None,
        sparse_direction_agreement: None,
        source: MotionSource::Unavailable,
        valid_tracks: 0,
        supporting_regions: 0,
        spatial_coverage: 0.0,
        moving: None,
        rejected: TrackRejections::default(),
    }
}

fn refine_with_phase_correlation(
    previous: &Mat,
    current: &Mat,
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
        if estimate
            .phase_agreement
            .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT)
            && consensus_regions >= MIN_PHASE_REGIONS
        {
            estimate.phase_moving = if dy.abs() >= PHASE_MOTION_THRESHOLD_PX {
                Some(true)
            } else if dy.abs() <= PHASE_STATIONARY_THRESHOLD_PX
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
        let tolerance = 0.20_f64.max(center.abs() * 0.20);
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

fn update_temporal_phase_consensus(
    history: &mut VecDeque<f64>,
    estimate: &mut MotionEstimate,
    repeated_frame: bool,
) {
    if repeated_frame {
        history.clear();
        return;
    }
    if estimate.phase_moving.is_some() {
        history.clear();
        return;
    }
    let reliable_phase = estimate.phase_regions >= MIN_PHASE_REGIONS
        && estimate.phase_consensus_regions >= MIN_PHASE_REGIONS
        && estimate
            .phase_agreement
            .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT);
    let Some(shift) = estimate
        .phase_dy
        .filter(|shift| shift.is_finite() && shift.abs() >= MIN_TEMPORAL_PHASE_SHIFT_PX)
        .filter(|_| reliable_phase)
    else {
        history.clear();
        return;
    };

    if history
        .back()
        .is_some_and(|previous| previous.is_sign_positive() != shift.is_sign_positive())
    {
        history.clear();
    }
    history.push_back(shift);
    while history.len() > TEMPORAL_PHASE_WINDOW {
        history.pop_front();
    }
    if history.len() == TEMPORAL_PHASE_WINDOW
        && history.iter().map(|shift| shift.abs()).sum::<f64>() >= MIN_TEMPORAL_PHASE_SUM_PX
    {
        estimate.phase_moving = Some(true);
        estimate.phase_accumulated_dy = Some(history.iter().sum());
    }
}

fn select_motion_source(estimate: &mut MotionEstimate) {
    let phase_confident = estimate
        .phase_agreement
        .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT)
        && estimate.phase_consensus_regions >= MIN_PHASE_REGIONS;
    let sparse_confident = match estimate.sparse_moving {
        Some(true) => {
            estimate.valid_tracks >= MIN_TRACKS
                && estimate.supporting_regions >= MIN_REGIONS
                && estimate
                    .sparse_moving_fraction
                    .is_some_and(|fraction| fraction >= 0.60)
                && estimate
                    .sparse_direction_agreement
                    .is_some_and(|agreement| agreement >= 0.60)
        }
        Some(false) => {
            estimate.valid_tracks >= MIN_TRACKS
                && estimate.supporting_regions >= MIN_REGIONS
                && estimate
                    .sparse_stationary_fraction
                    .is_some_and(|fraction| fraction >= 0.75)
                && estimate
                    .sparse_dy
                    .is_some_and(|shift| shift.abs() <= PHASE_STATIONARY_THRESHOLD_PX)
        }
        None => false,
    };
    let phase_vote = if phase_confident {
        estimate.phase_moving
    } else {
        None
    };
    let sparse_vote = if sparse_confident {
        estimate.sparse_moving
    } else {
        None
    };
    let directional_conflict = phase_confident
        && sparse_confident
        && sparse_vote == Some(true)
        && estimate.phase_dy.is_some_and(|phase| {
            phase.abs() > PHASE_STATIONARY_THRESHOLD_PX
                && estimate
                    .sparse_dy
                    .is_some_and(|sparse| phase.is_sign_positive() != sparse.is_sign_positive())
        });

    let selected = if directional_conflict {
        None
    } else {
        match (phase_vote, sparse_vote) {
            (Some(true), Some(false)) | (Some(false), Some(true)) => None,
            (Some(true), Some(true)) => {
                let aligned =
                    estimate
                        .phase_dy
                        .zip(estimate.sparse_dy)
                        .is_some_and(|(phase, sparse)| {
                            phase.is_sign_positive() == sparse.is_sign_positive()
                        });
                aligned.then_some((
                    MotionSource::Combined,
                    true,
                    estimate.phase_dy.or(estimate.sparse_dy),
                ))
            }
            (Some(false), Some(false)) => Some((
                MotionSource::Combined,
                false,
                estimate.phase_dy.or(estimate.sparse_dy),
            )),
            (Some(phase), None) => Some((MotionSource::PhaseCorrelation, phase, estimate.phase_dy)),
            (None, Some(sparse)) => Some((MotionSource::SparseFlow, sparse, estimate.sparse_dy)),
            (None, None) => None,
        }
    };

    if let Some((source, moving, dy)) = selected {
        estimate.source = source;
        estimate.dy = dy;
        estimate.moving = Some(moving);
    } else {
        estimate.source = MotionSource::Unavailable;
        estimate.dy = None;
        estimate.moving = None;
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
    coarse_dy: Option<f64>,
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
        Size::new(21, 21),
        2,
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
        Size::new(21, 21),
        2,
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
        if dx.abs() > 3.0 {
            rejected.horizontal_displacement += 1;
            continue;
        }
        if (dy - coarse_dy.unwrap_or(0.0)).abs() > 12.0 {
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
            phase_accumulated_dy: None,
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
    let moving_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() >= MOTION_THRESHOLD_PX)
        .count();
    let moving_fraction = moving_tracks as f64 / shifts.len() as f64;
    let stationary_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() <= PHASE_STATIONARY_THRESHOLD_PX)
        .count();
    let stationary_fraction = stationary_tracks as f64 / shifts.len() as f64;
    let sparse_direction_agreement = shifts
        .iter()
        .filter(|shift| {
            shift.abs() >= MOTION_THRESHOLD_PX && shift.is_sign_positive() == dy.is_sign_positive()
        })
        .count() as f64
        / moving_tracks.max(1) as f64;
    let moving = sparse_motion_vote(&cell_shifts);
    Ok(MotionEstimate {
        dy: Some(dy),
        sparse_dy: Some(dy),
        phase_dy: None,
        phase_response: None,
        phase_frame_span: 0,
        phase_accumulated_dy: None,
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

fn sparse_motion_vote(cell_shifts: &[Vec<f64>; GRID_COLUMNS * GRID_ROWS]) -> Option<bool> {
    let shifts = cell_shifts.iter().flatten().copied().collect::<Vec<_>>();
    let regions = cell_shifts.iter().filter(|cell| !cell.is_empty()).count();
    if shifts.len() < MIN_TRACKS || regions < MIN_REGIONS {
        return None;
    }
    let dy = median(&mut shifts.clone())?;
    let moving_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() >= MOTION_THRESHOLD_PX)
        .count();
    let moving_fraction = moving_tracks as f64 / shifts.len() as f64;
    let stationary_tracks = shifts
        .iter()
        .filter(|shift| shift.abs() <= PHASE_STATIONARY_THRESHOLD_PX)
        .count();
    let stationary_fraction = stationary_tracks as f64 / shifts.len() as f64;
    let direction_agreement = shifts
        .iter()
        .filter(|shift| {
            shift.abs() >= MOTION_THRESHOLD_PX && shift.is_sign_positive() == dy.is_sign_positive()
        })
        .count() as f64
        / moving_tracks.max(1) as f64;
    let mut moving_regions = 0;
    let mut stationary_regions = 0;
    for cell in cell_shifts.iter().filter(|cell| !cell.is_empty()) {
        let cell_dy = median(&mut cell.clone())?;
        let cell_moving_tracks = cell
            .iter()
            .filter(|shift| shift.abs() >= MOTION_THRESHOLD_PX)
            .count();
        let cell_moving_fraction = cell_moving_tracks as f64 / cell.len() as f64;
        let cell_direction_agreement = cell
            .iter()
            .filter(|shift| {
                shift.abs() >= MOTION_THRESHOLD_PX
                    && shift.is_sign_positive() == cell_dy.is_sign_positive()
            })
            .count() as f64
            / cell_moving_tracks.max(1) as f64;
        if cell_moving_fraction >= 0.60
            && cell_dy.abs() >= MOTION_THRESHOLD_PX
            && cell_direction_agreement >= 0.60
        {
            moving_regions += 1;
        }

        let cell_stationary_fraction = cell
            .iter()
            .filter(|shift| shift.abs() <= PHASE_STATIONARY_THRESHOLD_PX)
            .count() as f64
            / cell.len() as f64;
        if cell_stationary_fraction >= 0.75 && cell_dy.abs() <= PHASE_STATIONARY_THRESHOLD_PX {
            stationary_regions += 1;
        }
    }
    if moving_fraction >= 0.60
        && dy.abs() >= MOTION_THRESHOLD_PX
        && direction_agreement >= 0.60
        && moving_regions >= MIN_REGIONS
    {
        Some(true)
    } else if stationary_fraction >= 0.75
        && dy.abs() <= PHASE_STATIONARY_THRESHOLD_PX
        && stationary_regions >= MIN_REGIONS
    {
        Some(false)
    } else {
        None
    }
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
    fn sparse_vote_rejects_motion_confined_to_one_region() {
        let mut cell_shifts: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] =
            std::array::from_fn(|_| Vec::new());
        cell_shifts[0].extend([2.0; 20]);
        cell_shifts[1].extend([0.0; 4]);
        cell_shifts[2].extend([0.0; 4]);

        assert_eq!(sparse_motion_vote(&cell_shifts), None);
    }

    #[test]
    fn sparse_vote_rejects_stationarity_confined_to_one_region() {
        let mut cell_shifts: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] =
            std::array::from_fn(|_| Vec::new());
        cell_shifts[0].extend([0.0; 16]);
        cell_shifts[1].extend([2.0; 2]);
        cell_shifts[2].extend([2.0; 2]);

        assert_eq!(sparse_motion_vote(&cell_shifts), None);
    }

    #[test]
    fn sparse_vote_accepts_motion_and_stationarity_across_regions() {
        let mut moving_cells: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] =
            std::array::from_fn(|_| Vec::new());
        moving_cells[0].extend([2.0; 4]);
        moving_cells[1].extend([2.0; 4]);
        moving_cells[2].extend([2.0; 4]);
        assert_eq!(sparse_motion_vote(&moving_cells), Some(true));

        let mut stationary_cells: [Vec<f64>; GRID_COLUMNS * GRID_ROWS] =
            std::array::from_fn(|_| Vec::new());
        stationary_cells[0].extend([0.0; 4]);
        stationary_cells[1].extend([0.0; 4]);
        stationary_cells[2].extend([0.0; 4]);
        assert_eq!(sparse_motion_vote(&stationary_cells), Some(false));
    }

    #[test]
    fn repeated_adjacent_frame_blocks_extended_motion_without_sparse_vote() {
        let mut adjacent = unavailable();
        adjacent.phase_regions = 6;
        adjacent.phase_consensus_regions = 6;
        adjacent.phase_agreement = Some(1.0);
        adjacent.phase_moving = Some(false);

        let mut extended = unavailable();
        extended.phase_regions = 6;
        extended.phase_consensus_regions = 6;
        extended.phase_agreement = Some(1.0);
        extended.phase_moving = Some(true);

        assert!(!prefer_extended_phase(&adjacent, &extended, true));
        assert!(prefer_extended_phase(&adjacent, &extended, false));
    }

    #[test]
    fn repeated_frame_clears_pending_subpixel_motion() {
        let mut history = VecDeque::from([0.30]);
        let mut estimate = unavailable();
        estimate.phase_dy = Some(0.30);
        estimate.phase_regions = MIN_PHASE_REGIONS;
        estimate.phase_consensus_regions = MIN_PHASE_REGIONS;
        estimate.phase_agreement = Some(1.0);

        update_temporal_phase_consensus(&mut history, &mut estimate, true);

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
    fn blank_frames_are_unavailable_not_stationary() -> opencv::Result<()> {
        let blank = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(40.0))?;
        let mut tracker = SparseMotionTracker::default();
        assert_eq!(tracker.update(&blank)?.moving, None);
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
        let stable = tracker.update(&second)?;
        assert_eq!(stable.moving, Some(false), "estimate: {stable:?}");
        Ok(())
    }

    #[test]
    fn phase_consensus_tracks_large_inter_frame_shifts_at_one_and_two_fps() -> opencv::Result<()> {
        let mut first = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x15eed_u32;
        for y in 0..first.rows() {
            for x in 0..first.cols() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *first.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }

        for shift in [10.0, 20.0] {
            let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, shift]])?;
            let mut moved = Mat::default();
            imgproc::warp_affine(
                &first,
                &mut moved,
                &transform,
                first.size()?,
                imgproc::INTER_LINEAR,
                core::BORDER_REFLECT_101,
                Scalar::all(0.0),
            )?;
            let mut estimate = unavailable();
            refine_with_phase_correlation(&first, &moved, &mut estimate)?;
            select_motion_source(&mut estimate);
            assert!(estimate.moving == Some(true), "shift {shift}: {estimate:?}");
            assert!(estimate.phase_regions >= MIN_PHASE_REGIONS);
            assert!(estimate.phase_agreement.unwrap() >= MIN_PHASE_AGREEMENT);
            assert_eq!(estimate.source, MotionSource::PhaseCorrelation);
            assert!((estimate.phase_dy.unwrap() - shift).abs() < 1.0);

            let mut tracker = SparseMotionTracker::default();
            tracker.update(&first)?;
            let guided = tracker.update(&moved)?;
            assert_eq!(guided.moving, Some(true), "shift {shift}: {guided:?}");
            assert!(
                guided.valid_tracks >= MIN_TRACKS,
                "shift {shift}: {guided:?}"
            );
            assert!(
                guided.sparse_dy.is_some_and(|dy| (dy - shift).abs() < 1.0),
                "shift {shift}: {guided:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn repeated_frame_does_not_reuse_older_phase_motion_without_sparse_tracks() -> opencv::Result<()>
    {
        let mut first = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x25eed_u32;
        for y in 0..first.rows() {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let value = (state >> 24) as u8;
            for x in 0..first.cols() {
                *first.at_2d_mut::<u8>(y, x)? = value;
            }
        }
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, 10.0]])?;
        let mut moved = Mat::default();
        imgproc::warp_affine(
            &first,
            &mut moved,
            &transform,
            first.size()?,
            imgproc::INTER_LINEAR,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;

        let mut tracker = SparseMotionTracker::default();
        tracker.update(&first)?;
        let moving = tracker.update(&moved)?;
        assert_eq!(moving.valid_tracks, 0, "movement estimate: {moving:?}");
        assert_eq!(moving.moving, Some(true), "movement estimate: {moving:?}");

        let repeated = tracker.update(&moved)?;
        assert_eq!(repeated.valid_tracks, 0, "repeated estimate: {repeated:?}");
        assert_eq!(
            repeated.moving,
            Some(false),
            "repeated estimate: {repeated:?}"
        );
        assert_eq!(repeated.source, MotionSource::PhaseCorrelation);
        let repeated_again = tracker.update(&moved)?;
        assert_eq!(
            repeated_again.moving,
            Some(false),
            "repeated estimate: {repeated_again:?}"
        );
        Ok(())
    }

    #[test]
    fn consecutive_subthreshold_phase_shifts_confirm_slow_motion() {
        let mut history = VecDeque::new();
        let mut first = unavailable();
        first.phase_dy = Some(0.30);
        first.phase_regions = 5;
        first.phase_consensus_regions = 5;
        first.phase_agreement = Some(1.0);
        update_temporal_phase_consensus(&mut history, &mut first, false);
        select_motion_source(&mut first);
        assert_eq!(first.moving, None);

        let mut second = first;
        second.phase_moving = None;
        update_temporal_phase_consensus(&mut history, &mut second, false);
        select_motion_source(&mut second);
        assert_eq!(second.moving, Some(true));
        assert_eq!(second.source, MotionSource::PhaseCorrelation);
        assert_eq!(second.dy, Some(0.30));
    }

    #[test]
    fn tracker_accumulates_consistent_subpixel_motion_across_frames() -> opencv::Result<()> {
        let mut first = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x35eed_u32;
        for y in 0..first.rows() {
            for x in 0..first.cols() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *first.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }
        let mut tracker = SparseMotionTracker::default();
        tracker.update(&first)?;
        let mut last = None;
        for step in 1..=5 {
            let transform =
                Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, f64::from(step) * 0.30]])?;
            let mut frame = Mat::default();
            imgproc::warp_affine(
                &first,
                &mut frame,
                &transform,
                first.size()?,
                imgproc::INTER_LINEAR,
                core::BORDER_REFLECT_101,
                Scalar::all(0.0),
            )?;
            last = Some(tracker.update(&frame)?);
        }
        let estimate = last.expect("sequence has samples");
        assert_eq!(estimate.moving, Some(true), "estimate: {estimate:?}");
        assert_eq!(estimate.source, MotionSource::PhaseCorrelation);
        Ok(())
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

        let mut estimate = unavailable();
        refine_with_phase_correlation(&first, &mixed, &mut estimate)?;
        select_motion_source(&mut estimate);
        assert!(estimate.phase_regions >= MIN_PHASE_REGIONS);
        assert!(estimate.phase_agreement.unwrap() < MIN_PHASE_AGREEMENT);
        assert_eq!(estimate.moving, None);
        Ok(())
    }
}
