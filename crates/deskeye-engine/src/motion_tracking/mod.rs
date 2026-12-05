//! Low-cost sparse optical-flow measurements for detecting scene motion.
//!
//! This module deliberately reports motion evidence only. It does not infer a
//! desk position; callers apply their own transition rules to this evidence.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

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
    MIN_PHASE_AGREEMENT, MIN_PHASE_REGIONS, TemporalPhaseSample, refine_with_phase_correlation,
    update_temporal_phase_consensus,
};
use sparse_flow::{detect_grid_features, track_pair};

use opencv::{
    core::{self, Mat, Point2f, Vector},
    prelude::MatTraitConst,
};

const MIN_TRACKS: usize = 8;
const MIN_REGIONS: usize = 3;
const MIN_MEASURABLE_SHIFT_PX: f64 = 0.30;
const MOTION_SPEED_THRESHOLD_PX_PER_SEC: f64 = 0.45;
const STATIONARY_SPEED_THRESHOLD_PX_PER_SEC: f64 = 0.20;
const TARGET_PHASE_BASELINE: Duration = Duration::from_millis(500);
const MAX_PHASE_BASELINE: Duration = Duration::from_secs(1);

pub(super) fn motion_displacement_threshold(duration: Duration) -> f64 {
    MIN_MEASURABLE_SHIFT_PX.max(MOTION_SPEED_THRESHOLD_PX_PER_SEC * duration.as_secs_f64())
}

pub(super) fn stationary_displacement_threshold(duration: Duration) -> f64 {
    MIN_MEASURABLE_SHIFT_PX.max(STATIONARY_SPEED_THRESHOLD_PX_PER_SEC * duration.as_secs_f64())
}

struct TimedFrame {
    image: Mat,
    at: Instant,
}

/// Stateful sparse Lucas-Kanade tracker. Feed every selected low-resolution
/// camera frame; reset it after capture gaps or camera changes.
#[derive(Default)]
pub struct SparseMotionTracker {
    previous: Option<Mat>,
    previous_at: Option<Instant>,
    phase_history: VecDeque<TimedFrame>,
    previous_points: Vector<Point2f>,
    phase_direction_history: VecDeque<TemporalPhaseSample>,
}

impl SparseMotionTracker {
    pub fn reset(&mut self) {
        self.previous = None;
        self.previous_at = None;
        self.phase_history.clear();
        self.previous_points.clear();
        self.phase_direction_history.clear();
    }

    pub fn update(&mut self, frame: &Mat, at: Instant) -> opencv::Result<MotionEstimate> {
        let current = prepare_frame(frame)?;
        let Some(previous) = self.previous.as_ref() else {
            self.seed(current, at)?;
            return Ok(unavailable());
        };

        let previous_at = self.previous_at.expect("previous frame has a timestamp");
        if previous.size()? != current.size()? || at <= previous_at {
            self.reset();
            self.seed(current, at)?;
            return Ok(unavailable());
        }
        let adjacent_duration = at.saturating_duration_since(previous_at);

        if self.previous_points.len() < MIN_TRACKS {
            self.previous_points = detect_grid_features(previous)?;
        }
        let repeated_frame =
            !self.phase_history.is_empty() && core::norm2_def(previous, &current)? == 0.0;
        let mut adjacent_phase = unavailable();
        refine_with_phase_correlation(previous, &current, adjacent_duration, &mut adjacent_phase)?;
        adjacent_phase.phase_frame_span = 1;
        if adjacent_phase.phase_dy.is_some() {
            adjacent_phase.phase_duration = Some(adjacent_duration);
        }
        let extended_baseline = self
            .phase_history
            .iter()
            .enumerate()
            .filter_map(|(index, sample)| {
                let duration = at.saturating_duration_since(sample.at);
                (duration > adjacent_duration && duration <= MAX_PHASE_BASELINE)
                    .then_some((index, sample, duration))
            })
            .min_by_key(|(_, _, duration)| duration.abs_diff(TARGET_PHASE_BASELINE));
        let mut extended_phase = unavailable();
        if let Some((index, baseline, duration)) = extended_baseline {
            refine_with_phase_correlation(
                &baseline.image,
                &current,
                duration,
                &mut extended_phase,
            )?;
            extended_phase.phase_frame_span = self.phase_history.len() - index;
            if extended_phase.phase_dy.is_some() {
                extended_phase.phase_duration = Some(duration);
            }
        }
        // The LK initializer must describe this adjacent pair, not a longer
        // baseline used only to accumulate subpixel drift.
        let coarse_dy = adjacent_phase.phase_dy.filter(|_| {
            adjacent_phase.phase_consensus_regions >= MIN_PHASE_REGIONS
                && adjacent_phase
                    .phase_agreement
                    .is_some_and(|agreement| agreement >= MIN_PHASE_AGREEMENT)
        });
        let mut estimate = track_pair(
            previous,
            &current,
            &self.previous_points,
            coarse_dy,
            adjacent_duration,
        )?;
        estimate.adjacent_duration = Some(adjacent_duration);
        copy_phase_estimate(&mut estimate, adjacent_phase);
        if prefer_extended_phase(&estimate, &extended_phase, repeated_frame) {
            copy_phase_estimate(&mut estimate, extended_phase);
        }
        update_temporal_phase_consensus(
            &mut self.phase_direction_history,
            &mut estimate,
            adjacent_phase,
            previous_at,
            at,
            repeated_frame,
        );
        select_motion_source(&mut estimate);
        self.previous = Some(current.clone());
        self.previous_at = Some(at);
        self.previous_points = detect_grid_features(&current)?;
        self.phase_history
            .push_back(TimedFrame { image: current, at });
        while self
            .phase_history
            .front()
            .is_some_and(|sample| at.saturating_duration_since(sample.at) > MAX_PHASE_BASELINE)
        {
            self.phase_history.pop_front();
        }
        Ok(estimate)
    }

    fn seed(&mut self, current: Mat, at: Instant) -> opencv::Result<()> {
        self.previous_points = detect_grid_features(&current)?;
        self.phase_history.push_back(TimedFrame {
            image: current.clone(),
            at,
        });
        self.previous = Some(current);
        self.previous_at = Some(at);
        Ok(())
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
    use std::time::Duration;

    #[test]
    fn blank_frames_are_unavailable_not_stationary() -> opencv::Result<()> {
        let blank = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(40.0))?;
        let mut tracker = SparseMotionTracker::default();
        assert_eq!(tracker.update(&blank, Instant::now())?.moving, None);
        assert_eq!(tracker.update(&blank, Instant::now())?.moving, None);
        assert_eq!(tracker.update(&blank, Instant::now())?.moving, None);
        Ok(())
    }

    #[test]
    fn reset_makes_next_frame_a_fresh_baseline() -> opencv::Result<()> {
        let image = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(40.0))?;
        let mut tracker = SparseMotionTracker::default();
        let _ = tracker.update(&image, Instant::now())?;
        tracker.reset();
        assert_eq!(tracker.update(&image, Instant::now())?.dy, None);
        Ok(())
    }

    #[test]
    fn estimate_reports_actual_comparison_durations() -> opencv::Result<()> {
        let mut first = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x4eed_u32;
        for y in 0..first.rows() {
            for x in 0..first.cols() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *first.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, 3.0]])?;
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

        let base = Instant::now();
        let mut tracker = SparseMotionTracker::default();
        assert_eq!(tracker.update(&first, base)?.measurement_duration, None);
        let estimate = tracker.update(&moved, base + Duration::from_millis(500))?;

        assert_eq!(estimate.adjacent_duration, Some(Duration::from_millis(500)));
        assert_eq!(estimate.phase_duration, Some(Duration::from_millis(500)));
        assert_eq!(
            estimate.measurement_duration,
            Some(Duration::from_millis(500))
        );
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
        assert_eq!(tracker.update(&first, Instant::now())?.moving, None);
        let still = tracker.update(&first, Instant::now())?;
        assert_eq!(still.moving, Some(false));
        tracker.reset();
        assert_eq!(tracker.update(&first, Instant::now())?.moving, None);
        let estimate = tracker.update(&second, Instant::now())?;
        assert_eq!(estimate.moving, Some(true));
        assert!(estimate.dy.is_some_and(|dy| dy > 0.45));
        assert!(estimate.supporting_regions >= MIN_REGIONS);
        let stable = tracker.update(&second, Instant::now())?;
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
            refine_with_phase_correlation(&first, &moved, Duration::from_secs(1), &mut estimate)?;
            select_motion_source(&mut estimate);
            assert!(estimate.moving == Some(true), "shift {shift}: {estimate:?}");
            assert!(estimate.phase_regions >= MIN_PHASE_REGIONS);
            assert!(estimate.phase_agreement.unwrap() >= MIN_PHASE_AGREEMENT);
            assert_eq!(estimate.source, MotionSource::PhaseCorrelation);
            assert!((estimate.phase_dy.unwrap() - shift).abs() < 1.0);

            let mut tracker = SparseMotionTracker::default();
            tracker.update(&first, Instant::now())?;
            let guided = tracker.update(&moved, Instant::now())?;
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
        tracker.update(&first, Instant::now())?;
        let moving = tracker.update(&moved, Instant::now())?;
        assert_eq!(moving.valid_tracks, 0, "movement estimate: {moving:?}");
        assert_eq!(moving.moving, Some(true), "movement estimate: {moving:?}");

        let repeated = tracker.update(&moved, Instant::now())?;
        assert_eq!(repeated.valid_tracks, 0, "repeated estimate: {repeated:?}");
        assert_eq!(
            repeated.moving,
            Some(false),
            "repeated estimate: {repeated:?}"
        );
        assert_eq!(repeated.source, MotionSource::PhaseCorrelation);
        let repeated_again = tracker.update(&moved, Instant::now())?;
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
        let base = Instant::now();
        tracker.update(&first, base)?;
        let mut last = None;
        for step in 1..=5 {
            let transform =
                Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, f64::from(step) * 0.15]])?;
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
            last = Some(tracker.update(&frame, base + Duration::from_millis(step as u64 * 250))?);
        }
        let estimate = last.expect("sequence has samples");
        assert_eq!(estimate.moving, Some(true), "estimate: {estimate:?}");
        assert!(matches!(
            estimate.source,
            MotionSource::PhaseCorrelation | MotionSource::Combined
        ));
        Ok(())
    }

    #[test]
    fn tracker_classifies_the_same_velocity_at_different_sample_rates() -> opencv::Result<()> {
        let mut first = Mat::new_rows_cols_with_default(240, 320, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x45eed_u32;
        for y in 0..first.rows() {
            for x in 0..first.cols() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *first.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }

        for rate in [1_u64, 2, 4] {
            let base = Instant::now();
            let mut tracker = SparseMotionTracker::default();
            tracker.update(&first, base)?;
            let mut final_estimate = unavailable();
            for step in 1..=rate {
                let elapsed = Duration::from_millis(step * 1000 / rate);
                let shift = 0.60 * elapsed.as_secs_f64();
                let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, shift]])?;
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
                final_estimate = tracker.update(&frame, base + elapsed)?;
            }
            assert_eq!(
                final_estimate.moving,
                Some(true),
                "rate {rate} FPS: {final_estimate:?}"
            );
            if rate == 4 {
                assert_eq!(
                    final_estimate.measurement_duration,
                    Some(Duration::from_millis(500)),
                    "high-rate motion should use a timestamp-selected multi-frame baseline: {final_estimate:?}"
                );
                assert!(final_estimate.phase_frame_span >= 2);
            }
        }

        let base = Instant::now();
        let mut tracker = SparseMotionTracker::default();
        tracker.update(&first, base)?;
        let mut elapsed = Duration::ZERO;
        let mut final_estimate = unavailable();
        for interval in [125_u64, 375, 250, 250] {
            elapsed += Duration::from_millis(interval);
            let shift = 0.60 * elapsed.as_secs_f64();
            let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, 0.0], [0.0, 1.0, shift]])?;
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
            final_estimate = tracker.update(&frame, base + elapsed)?;
            assert_eq!(
                final_estimate.adjacent_duration,
                Some(Duration::from_millis(interval))
            );
        }
        assert_eq!(final_estimate.moving, Some(true), "{final_estimate:?}");
        assert_eq!(
            final_estimate.measurement_duration,
            Some(Duration::from_millis(500)),
            "irregular sampling should select the actual elapsed baseline: {final_estimate:?}"
        );
        Ok(())
    }
}
