//! Operating-system boundaries for the application crate.
//!
//! Contracts live in the capability modules; this module selects the current
//! Linux implementations. Application policy stays outside the OSAL.

pub mod activity;
pub mod camera;
pub mod notifications;
pub mod paths;
pub mod suspend;

use std::{io, path::PathBuf, sync::Arc};

pub fn activity_source() -> io::Result<Box<dyn activity::ActivitySource>> {
    activity::x11::X11ActivitySource::connect()
        .map(|source| Box::new(source) as Box<dyn activity::ActivitySource>)
}

pub fn camera_backend() -> Arc<dyn camera::CameraBackend> {
    Arc::new(camera::v4l2::V4l2Backend)
}

pub fn notifier() -> Box<dyn notifications::Notifier> {
    Box::new(notifications::linux::LinuxNotifier)
}

pub fn path_provider() -> Box<dyn paths::PathProvider> {
    Box::new(paths::linux::LinuxPathProvider)
}

pub fn suspend_detector() -> Box<dyn suspend::SuspendDetector> {
    Box::new(suspend::linux::LinuxSuspendDetector::default())
}

/// Resolve the default configuration path using the selected OS implementation.
pub fn default_config_path() -> io::Result<PathBuf> {
    path_provider().config_path()
}

/// Resolve the default history path using the selected OS implementation.
pub fn default_history_path() -> io::Result<PathBuf> {
    path_provider().history_path()
}
