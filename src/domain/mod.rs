mod position;
mod transition;

pub use position::DeskPosition;
pub use transition::{
    MotionDirection, MotionObservation, MotionStatus, Transition, TransitionDetector,
    TransitionProgress, TransitionReason,
};
