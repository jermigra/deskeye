//! Internal DeskEye image-analysis engine.
//!
//! This crate is an implementation detail of the DeskEye workspace, not a
//! supported public SDK. It is not published to crates.io.

mod motion_tracking;
mod translation_detection;
mod types;

pub mod diagnostics;

pub use motion_tracking::{MotionEstimate, MotionSource, SparseMotionTracker, TrackRejections};
pub use translation_detection::analysis::{
    Analysis, AnalysisConfig, Analyzed, ImagesLoaded, TranslationEstimate,
};
pub use types::VerticalPixelDirection;
