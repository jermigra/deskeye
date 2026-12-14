use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    camera::CameraCaptureWorker,
    osal::camera::{CameraBackend, CameraCaptureStatus, CameraDevice, CapturedFrame},
};

use super::state::CaptureDiagnostics;

pub(super) const CAMERA_NO_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const CAMERA_STALE_WARNING: &str =
    "Camera capture has stopped delivering frames; desk position may be out of date.";
pub(super) const CAMERA_RECOVERY_WARNING_TIMEOUT: Duration = Duration::from_secs(10);

const CAPTURE_RETRY_DELAY: Duration = Duration::from_secs(5);
const CAPTURE_POLL_DELAY: Duration = Duration::from_millis(50);

/// Capture health and scheduling decisions for the active camera.
pub(super) struct CaptureSupervisor {
    backend: Arc<dyn CameraBackend>,
    worker: Option<CameraCaptureWorker>,
    next_frame_at: Instant,
    next_reconnect_at: Instant,
    started_at: Option<Instant>,
    unavailable_since: Option<Instant>,
    stale_reported: bool,
    recovery_warning_pending: bool,
    recovery_warning_active: bool,
    recovery_warning_expires_at: Option<Instant>,
    last_processed_frame_at: Option<Instant>,
}

pub(super) enum CapturePoll {
    NotDue,
    ReconnectDue,
    Failed {
        error: String,
        history_end: i64,
    },
    Sample {
        available: bool,
        stale: bool,
        stale_warning_new: bool,
        history_end: i64,
        frame: Option<CapturedFrame>,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CaptureRecovery {
    pub unavailable_for: Option<Duration>,
    pub missed_movement: bool,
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
            recovery_warning_expires_at: None,
            last_processed_frame_at: None,
        }
    }

    pub fn available_devices(&self) -> io::Result<Vec<CameraDevice>> {
        self.backend.available_devices()
    }

    pub fn has_worker(&self) -> bool {
        self.worker.is_some()
    }

    pub fn deadline(&self) -> Instant {
        if self.has_worker() {
            self.next_frame_at
        } else {
            self.next_reconnect_at
        }
    }

    pub fn start(
        &mut self,
        index: i32,
        fps: u32,
        now: Instant,
        reconnect: bool,
        diagnostics: &mut CaptureDiagnostics,
    ) -> io::Result<()> {
        if reconnect {
            diagnostics.reconnects = diagnostics.reconnects.saturating_add(1);
        }
        self.started_at = Some(now);
        match CameraCaptureWorker::start_with_backend(index, fps, Arc::clone(&self.backend)) {
            Ok(worker) => {
                self.worker = Some(worker);
                self.next_frame_at = Instant::now() + CAPTURE_POLL_DELAY;
                Ok(())
            }
            Err(error) => {
                self.started_at = None;
                self.recovery_warning_pending = true;
                self.next_reconnect_at = Instant::now() + CAPTURE_RETRY_DELAY;
                Err(error)
            }
        }
    }

    pub fn poll(
        &mut self,
        now: Instant,
        fps: u32,
        diagnostics: &mut CaptureDiagnostics,
    ) -> CapturePoll {
        let Some(worker) = &self.worker else {
            return if now >= self.next_reconnect_at {
                CapturePoll::ReconnectDue
            } else {
                CapturePoll::NotDue
            };
        };
        if now < self.next_frame_at {
            return CapturePoll::NotDue;
        }

        let status = worker.status();
        Self::update_diagnostics(diagnostics, &status);

        if let Some(error) = status.error
            && !status.running
        {
            self.started_at = None;
            self.recovery_warning_pending = true;
            let unavailable_at = status
                .last_received_at
                .filter(|received_at| {
                    now.saturating_duration_since(*received_at) >= CAMERA_NO_FRAME_TIMEOUT
                })
                .unwrap_or(now);
            self.unavailable_since.get_or_insert(unavailable_at);
            self.worker.take();
            self.next_reconnect_at = now + CAPTURE_RETRY_DELAY;
            return CapturePoll::Failed {
                error,
                history_end: capture_loss_unix_time(now, status.last_received_at),
            };
        }

        let started_at = self.started_at.unwrap_or(now);
        let stale = capture_has_timed_out(started_at, status.last_received_at, now);
        let stale_warning_new = stale && !self.stale_reported;
        if stale {
            self.recovery_warning_pending = true;
            if stale_warning_new {
                self.stale_reported = true;
            }
        } else if status.last_received_at.is_some() {
            self.stale_reported = false;
        }

        let available = status.connected && status.last_received_at.is_some() && !stale;
        if !available {
            let unavailable_at = if stale {
                status.last_received_at.unwrap_or(started_at)
            } else {
                now
            };
            self.unavailable_since.get_or_insert(unavailable_at);
        }
        let history_end = capture_loss_unix_time(now, status.last_received_at);

        let frame = if stale {
            self.next_frame_at = now + CAPTURE_POLL_DELAY;
            None
        } else if let Some(frame) = self
            .worker
            .as_ref()
            .and_then(CameraCaptureWorker::take_latest)
        {
            self.next_frame_at = now + Duration::from_secs_f64(1.0 / f64::from(fps));
            Some(frame)
        } else {
            self.next_frame_at = now + CAPTURE_POLL_DELAY;
            None
        };

        CapturePoll::Sample {
            available,
            stale,
            stale_warning_new,
            history_end,
            frame,
        }
    }

    fn update_diagnostics(diagnostics: &mut CaptureDiagnostics, status: &CameraCaptureStatus) {
        diagnostics.frames_received = status.received_frames;
        diagnostics.dropped_frame_updates = status.replaced_frames;
        diagnostics.last_frame_received_at = status.last_received_at;
        diagnostics.measured_fps = status.measured_fps;
        diagnostics.frame_dimensions = status.dimensions;
        diagnostics.last_read_duration = status.last_read_duration;
    }

    pub fn frame_processed_at(&mut self, received_at: Instant) -> Option<Duration> {
        let interval = self
            .last_processed_frame_at
            .map(|previous| received_at.saturating_duration_since(previous));
        self.last_processed_frame_at = Some(received_at);
        interval
    }

    pub fn reset_frame_baseline(&mut self) {
        self.last_processed_frame_at = None;
    }

    pub fn discard_pending_frame(&self) {
        if let Some(worker) = &self.worker {
            worker.discard_latest();
        }
    }

    /// Tear down the pre-suspend stream so buffered callbacks cannot be
    /// mistaken for fresh post-resume camera evidence.
    pub fn stop_after_suspend(&mut self, now: Instant) {
        self.worker.take();
        self.started_at = None;
        self.next_reconnect_at = now;
        self.next_frame_at = now;
        self.last_processed_frame_at = None;
    }

    pub fn unavailable_since(&self) -> Option<Instant> {
        self.unavailable_since
    }

    pub fn mark_unavailable(&mut self, at: Instant) {
        self.unavailable_since.get_or_insert(at);
    }

    pub fn mark_available(&mut self, now: Instant) -> CaptureRecovery {
        let unavailable_for = self
            .unavailable_since
            .take()
            .map(|since| now.saturating_duration_since(since));
        let missed_movement = self.recovery_warning_pending;
        if missed_movement {
            self.recovery_warning_active = true;
            self.recovery_warning_expires_at = Some(now + CAMERA_RECOVERY_WARNING_TIMEOUT);
            self.recovery_warning_pending = false;
        }
        CaptureRecovery {
            unavailable_for,
            missed_movement,
        }
    }

    pub fn mark_disconnected(&mut self, was_available: bool, now: Instant) {
        if was_available {
            self.recovery_warning_pending = true;
        }
        self.mark_unavailable(now);
    }

    pub fn prepare_reconfiguration(&mut self, camera_changed: bool, was_available: bool) {
        if camera_changed {
            self.recovery_warning_active = false;
            self.recovery_warning_expires_at = None;
            self.recovery_warning_pending = false;
            self.unavailable_since = None;
            self.stale_reported = false;
        } else if was_available {
            self.recovery_warning_pending = true;
        }
    }

    pub fn finish_reconfiguration(
        &mut self,
        camera_changed: bool,
        camera_index: Option<i32>,
        now: Instant,
    ) {
        // Dropping the worker joins its thread; a stuck OpenCV read can
        // therefore block reconfiguration here despite the watchdog.
        self.worker.take();
        self.started_at = None;
        if camera_changed {
            self.recovery_warning_pending = false;
        }
        if camera_index.is_none() {
            self.unavailable_since = None;
        }
        self.next_reconnect_at = now;
        self.next_frame_at = Instant::now();
    }

    pub fn acknowledge_recovery_warning(&mut self) -> bool {
        self.recovery_warning_expires_at = None;
        std::mem::take(&mut self.recovery_warning_active)
    }

    pub fn expire_recovery_warning(&mut self, now: Instant) -> bool {
        if self.recovery_warning_active
            && self
                .recovery_warning_expires_at
                .is_some_and(|expires_at| now >= expires_at)
        {
            self.recovery_warning_active = false;
            self.recovery_warning_expires_at = None;
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub fn status(&self) -> Option<CameraCaptureStatus> {
        self.worker.as_ref().map(CameraCaptureWorker::status)
    }

    #[cfg(test)]
    pub fn set_backend_for_test(&mut self, backend: Arc<dyn CameraBackend>) {
        self.backend = backend;
    }

    #[cfg(test)]
    pub fn set_started_at_for_test(&mut self, at: Instant) {
        self.started_at = Some(at);
    }

    #[cfg(test)]
    pub fn make_frame_due_for_test(&mut self) {
        self.next_frame_at = Instant::now();
    }

    #[cfg(test)]
    pub fn make_reconnect_due_for_test(&mut self) {
        self.next_reconnect_at = Instant::now();
    }

    #[cfg(test)]
    pub fn reconnect_is_scheduled(&self) -> bool {
        self.next_reconnect_at > Instant::now()
    }

    #[cfg(test)]
    pub fn set_unavailable_since_for_test(&mut self, at: Instant) {
        self.unavailable_since = Some(at);
    }

    #[cfg(test)]
    pub fn set_recovery_warning_active_for_test(&mut self, active: bool) {
        self.recovery_warning_active = active;
        self.recovery_warning_expires_at = active.then_some(Instant::now());
    }

    #[cfg(test)]
    pub fn set_recovery_warning_pending_for_test(&mut self, pending: bool) {
        self.recovery_warning_pending = pending;
    }

    #[cfg(test)]
    pub fn recovery_warning_active(&self) -> bool {
        self.recovery_warning_active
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

fn capture_loss_unix_time(now: Instant, last_frame_at: Option<Instant>) -> i64 {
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
