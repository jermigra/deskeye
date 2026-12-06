//! Command-driven monitor service, independent of the terminal UI.

mod activity;
mod capture;
mod channel;
mod events;
mod instance_lock;
mod recording;
mod reminder;
mod service;
mod state;
mod timing;
mod worker;

pub mod commands;

pub use events::{CameraDiscovery, HistoryLoadError, HistorySnapshot, RuntimeEvent};
pub use service::MonitorService;
pub use state::{
    ActivityStatus, CaptureDiagnostics, MonitorState, OBSERVATION_HISTORY_LIMIT,
    OBSERVATION_HISTORY_WINDOW, ObservationSample, SubsystemWarnings, WarningCategory,
};
