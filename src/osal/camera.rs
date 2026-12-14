use std::{
    io,
    time::{Duration, Instant},
};

use opencv::core::Mat;

#[cfg(target_os = "macos")]
pub(crate) mod avfoundation;
#[cfg(target_os = "windows")]
pub(crate) mod media_foundation;
#[cfg(target_os = "linux")]
pub(crate) mod v4l2;

pub trait CameraBackend: Send + Sync {
    fn available_devices(&self) -> io::Result<Vec<CameraDevice>>;
    fn open(&self, device_index: i32, requested_fps: u32) -> io::Result<Box<dyn FrameSource>>;
}

pub trait FrameSource {
    fn read(&mut self) -> io::Result<CapturedFrame>;
    fn dimensions(&self) -> (i32, i32);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraDevice {
    pub index: i32,
    /// Human-readable device name, when the platform reports one.
    pub name: Option<String>,
}

impl CameraDevice {
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("Camera {}: {name}", self.index),
            None => format!("Camera {}", self.index),
        }
    }
}

#[derive(Debug)]
pub struct CapturedFrame {
    pub image: Mat,
    /// Local monotonic time when `read` completed, not sensor exposure time.
    pub received_at: Instant,
    pub sequence: u64,
    pub read_duration: Duration,
}

#[derive(Clone, Debug, Default)]
pub struct CameraCaptureStatus {
    pub connected: bool,
    pub running: bool,
    pub error: Option<String>,
    pub dimensions: Option<(i32, i32)>,
    pub received_frames: u64,
    pub replaced_frames: u64,
    pub last_received_at: Option<Instant>,
    /// Frame receipts per second over a recent time window.
    pub measured_fps: Option<f64>,
    pub last_read_duration: Option<Duration>,
}
