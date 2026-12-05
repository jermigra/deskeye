use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    camera::CameraCaptureWorker,
    osal::camera::{CameraBackend, CameraCaptureStatus, CapturedFrame},
};

pub(super) const CAMERA_NO_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const CAMERA_STALE_WARNING: &str =
    "Camera capture has stopped delivering frames; desk position may be out of date.";

/// Owns the camera thread and the deadlines/health flags used to supervise it.
pub(super) struct CaptureSupervisor {
    pub(super) backend: Arc<dyn CameraBackend>,
    pub(super) worker: Option<CameraCaptureWorker>,
    pub(super) next_frame_at: Instant,
    pub(super) next_reconnect_at: Instant,
    pub(super) started_at: Option<Instant>,
    pub(super) unavailable_since: Option<Instant>,
    pub(super) stale_reported: bool,
    pub(super) recovery_warning_pending: bool,
    pub(super) recovery_warning_active: bool,
    pub(super) last_processed_frame_at: Option<Instant>,
}

impl CaptureSupervisor {
    pub fn new(backend: Arc<dyn CameraBackend>, now: Instant) -> Self {
        Self {
            backend,
            worker: None,
            next_frame_at: now,
            next_reconnect_at: now,
            started_at: None,
            unavailable_since: None,
            stale_reported: false,
            recovery_warning_pending: false,
            recovery_warning_active: false,
            last_processed_frame_at: None,
        }
    }

    pub fn start(&mut self, index: i32, fps: u32) -> io::Result<()> {
        self.worker = Some(CameraCaptureWorker::start_with_backend(
            index,
            fps,
            Arc::clone(&self.backend),
        )?);
        Ok(())
    }

    pub fn status(&self) -> Option<CameraCaptureStatus> {
        self.worker.as_ref().map(CameraCaptureWorker::status)
    }

    pub fn take_latest(&self) -> Option<CapturedFrame> {
        self.worker.as_ref()?.take_latest()
    }
}

pub(super) fn capture_has_timed_out(
    started_at: Instant,
    last_frame_at: Option<Instant>,
    now: Instant,
) -> bool {
    let reference = last_frame_at.unwrap_or(started_at);
    now.saturating_duration_since(reference) >= CAMERA_NO_FRAME_TIMEOUT
}

pub(super) fn capture_loss_unix_time(now: Instant, last_frame_at: Option<Instant>) -> i64 {
    unix_now().saturating_sub(
        last_frame_at
            .map(|received_at| now.saturating_duration_since(received_at).as_secs() as i64)
            .unwrap_or_default(),
    )
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
