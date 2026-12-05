//! Command-driven monitor runtime, independent of the terminal UI.

mod activity;
mod capture;
mod events;
mod recording;
mod reminder;
mod state;
mod worker;

pub mod commands;

pub use events::{CameraDiscovery, HistoryLoadError, HistorySnapshot, RuntimeEvent};
pub use state::{
    ActivityStatus, CaptureDiagnostics, MonitorState, OBSERVATION_HISTORY_LIMIT,
    OBSERVATION_HISTORY_WINDOW, ObservationSample, SubsystemWarnings, WarningCategory,
};
pub use worker::MonitorRuntime;
