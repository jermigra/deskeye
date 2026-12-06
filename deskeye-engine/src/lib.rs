//! Internal DeskEye image-analysis engine.
//!
//! This crate is an implementation detail of the DeskEye workspace, not a
//! supported public SDK. It is not published to crates.io.

mod motion_tracking;

pub use motion_tracking::{MotionEstimate, MotionSource, SparseMotionTracker, TrackRejections};
