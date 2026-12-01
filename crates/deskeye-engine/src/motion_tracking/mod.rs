//! Low-cost sparse optical-flow measurements for detecting scene motion.
//!
//! This module deliberately reports motion evidence only. It does not infer a
//! desk position; callers apply their own transition rules to this evidence.

use std::collections::VecDeque;

mod estimate;
mod frame;
mod fusion;
mod phase_correlation;
mod sparse_flow;

use estimate::unavailable;
pub use estimate::{MotionEstimate, MotionSource, TrackRejections};
use frame::prepare_frame;
use fusion::{copy_phase_estimate, prefer_extended_phase, select_motion_source};
use phase_correlation::{
    MIN_PHASE_AGREEMENT, MIN_PHASE_REGIONS, PHASE_STATIONARY_THRESHOLD_PX,
    refine_with_phase_correlation, update_temporal_phase_consensus,
};
use sparse_flow::{detect_grid_features, track_pair};

use opencv::{
    core::{self, Mat, Point2f, Vector},
    prelude::MatTraitConst,
};

const MIN_TRACKS: usize = 8;
const MIN_REGIONS: usize = 3;
const MOTION_THRESHOLD_PX: f64 = 0.45;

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

pub(super) fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some(values[values.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::{core::Scalar, imgproc, prelude::MatTrait};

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
}
