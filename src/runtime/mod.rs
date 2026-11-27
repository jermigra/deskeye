//! Command-driven monitor runtime, independent of the terminal UI.

mod events;
mod state;
mod worker;

pub mod commands;

pub use events::{CameraDiscovery, RuntimeEvent};
pub use state::{
    ActivityStatus, CaptureDiagnostics, MonitorState, OBSERVATION_HISTORY_LIMIT,
    OBSERVATION_HISTORY_WINDOW, ObservationSample,
};
pub use worker::MonitorRuntime;
