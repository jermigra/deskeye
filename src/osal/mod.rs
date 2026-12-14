//! Operating-system boundaries for the application crate.
//!
//! Contracts live in the capability modules; this module selects the
//! implementations for the current platform (Linux, macOS, or Windows). Application
//! policy stays outside the OSAL.

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!("DeskEye supports Linux, macOS, and Windows only");

pub mod activity;
pub mod camera;
pub mod notifications;
pub mod paths;
pub mod suspend;

use std::{io, path::PathBuf, sync::Arc};

#[cfg(target_os = "linux")]
pub fn activity_source() -> io::Result<Box<dyn activity::ActivitySource>> {
    activity::x11::X11ActivitySource::connect()
        .map(|source| Box::new(source) as Box<dyn activity::ActivitySource>)
}

#[cfg(target_os = "macos")]
pub fn activity_source() -> io::Result<Box<dyn activity::ActivitySource>> {
    Ok(Box::new(activity::macos::MacActivitySource))
}

#[cfg(target_os = "windows")]
pub fn activity_source() -> io::Result<Box<dyn activity::ActivitySource>> {
    Ok(Box::new(activity::windows::WindowsActivitySource))
}

#[cfg(target_os = "linux")]
pub fn camera_backend() -> Arc<dyn camera::CameraBackend> {
    Arc::new(camera::v4l2::V4l2Backend)
}

#[cfg(target_os = "macos")]
pub fn camera_backend() -> Arc<dyn camera::CameraBackend> {
    Arc::new(camera::avfoundation::AvFoundationBackend)
}

#[cfg(target_os = "windows")]
pub fn camera_backend() -> Arc<dyn camera::CameraBackend> {
    Arc::new(camera::media_foundation::MediaFoundationBackend::default())
}

#[cfg(target_os = "linux")]
pub fn notifier() -> Box<dyn notifications::Notifier> {
    Box::new(notifications::linux::LinuxNotifier)
}

#[cfg(target_os = "macos")]
pub fn notifier() -> Box<dyn notifications::Notifier> {
    Box::new(notifications::macos::MacNotifier)
}

#[cfg(target_os = "windows")]
pub fn notifier() -> Box<dyn notifications::Notifier> {
    Box::new(notifications::windows::WindowsNotifier)
}

#[cfg(target_os = "windows")]
pub fn path_provider() -> Box<dyn paths::PathProvider> {
    Box::new(paths::windows::WindowsPathProvider)
}

#[cfg(not(target_os = "windows"))]
pub fn path_provider() -> Box<dyn paths::PathProvider> {
    Box::new(paths::xdg::XdgPathProvider)
}

#[cfg(not(target_os = "windows"))]
pub fn suspend_detector() -> Box<dyn suspend::SuspendDetector> {
    Box::new(suspend::wall_clock::WallClockSuspendDetector::default())
}

#[cfg(target_os = "windows")]
pub fn suspend_detector() -> Box<dyn suspend::SuspendDetector> {
    Box::new(suspend::windows::WindowsSuspendDetector::default())
}

/// Resolve the default configuration path using the selected OS implementation.
pub fn default_config_path() -> io::Result<PathBuf> {
    path_provider().config_path()
}

/// Resolve the default history path using the selected OS implementation.
pub fn default_history_path() -> io::Result<PathBuf> {
    path_provider().history_path()
}
