mod position;
mod transition;

pub use position::DeskPosition;
pub(crate) use transition::MAX_INTER_FRAME_GAP;
pub use transition::{
    MotionDirection, MotionObservation, MotionStatus, Transition, TransitionDetector,
    TransitionProgress, TransitionReason,
};
