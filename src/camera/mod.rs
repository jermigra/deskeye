//! Shared camera capture orchestration.

use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::osal::camera::{CameraBackend, CameraCaptureStatus, CapturedFrame};

const FPS_MEASUREMENT_WINDOW: Duration = Duration::from_secs(2);
const FPS_MEASUREMENT_MIN_SPAN: Duration = Duration::from_secs(1);

/// Continuously drains the camera and keeps only its newest frame.
/// The camera is opened and owned entirely by the capture thread.
pub struct CameraCaptureWorker {
    latest: Arc<Mutex<Option<CapturedFrame>>>,
    status: Arc<Mutex<CameraCaptureStatus>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl CameraCaptureWorker {
    pub fn start(device_index: i32, requested_fps: u32) -> io::Result<Self> {
        Self::start_with_backend(device_index, requested_fps, crate::osal::camera_backend())
    }

    pub fn start_with_backend(
        device_index: i32,
        requested_fps: u32,
        backend: Arc<dyn CameraBackend>,
    ) -> io::Result<Self> {
        let latest = Arc::new(Mutex::new(None));
        let status = Arc::new(Mutex::new(CameraCaptureStatus {
            running: true,
            ..CameraCaptureStatus::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_latest = Arc::clone(&latest);
        let thread_status = Arc::clone(&status);
        let thread_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name(format!("deskeye-camera-{device_index}"))
            .spawn(move || {
                capture_loop(
                    backend.as_ref(),
                    device_index,
                    requested_fps,
                    thread_latest,
                    thread_status,
                    thread_stop,
                )
            })?;
        Ok(Self {
            latest,
            status,
            stop,
            worker: Some(worker),
        })
    }

    pub fn take_latest(&self) -> Option<CapturedFrame> {
        lock(&self.latest).take()
    }

    pub fn discard_latest(&self) {
        lock(&self.latest).take();
    }

    pub fn status(&self) -> CameraCaptureStatus {
        lock(&self.status).clone()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for CameraCaptureWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn capture_loop(
    backend: &dyn CameraBackend,
    device_index: i32,
    requested_fps: u32,
    latest: Arc<Mutex<Option<CapturedFrame>>>,
    status: Arc<Mutex<CameraCaptureStatus>>,
    stop: Arc<AtomicBool>,
) {
    let mut stream = match backend.open(device_index, requested_fps) {
        Ok(stream) => stream,
        Err(error) => {
            let mut status = lock(&status);
            status.error = Some(error.to_string());
            status.running = false;
            return;
        }
    };
    {
        let mut status = lock(&status);
        status.connected = true;
        status.dimensions = Some(stream.dimensions());
    }
    let mut sequence = 0_u64;
    let mut frame_rate = FrameRateEstimator::default();
    while !stop.load(Ordering::Acquire) {
        match stream.read() {
            Ok(mut frame) => {
                sequence = sequence.saturating_add(1);
                frame.sequence = sequence;
                let received_at = frame.received_at;
                let read_duration = frame.read_duration;
                let replaced = replace_latest(&latest, frame);
                let mut status = lock(&status);
                status.measured_fps = frame_rate.record(received_at);
                status.last_received_at = Some(received_at);
                status.last_read_duration = Some(read_duration);
                status.received_frames = status.received_frames.saturating_add(1);
                if replaced {
                    status.replaced_frames = status.replaced_frames.saturating_add(1);
                }
            }
            Err(error) => {
                let mut status = lock(&status);
                status.error = Some(error.to_string());
                status.connected = false;
                status.running = false;
                return;
            }
        }
    }
    lock(&status).running = false;
}

#[derive(Default)]
struct FrameRateEstimator {
    received_at: VecDeque<Instant>,
}

impl FrameRateEstimator {
    fn record(&mut self, received_at: Instant) -> Option<f64> {
        self.received_at.push_back(received_at);
        while self.received_at.front().is_some_and(|oldest| {
            received_at.saturating_duration_since(*oldest) > FPS_MEASUREMENT_WINDOW
        }) {
            self.received_at.pop_front();
        }

        let oldest = *self.received_at.front()?;
        let elapsed = received_at.saturating_duration_since(oldest);
        let intervals = self.received_at.len().saturating_sub(1);
        if elapsed < FPS_MEASUREMENT_MIN_SPAN || intervals == 0 {
            return None;
        }

        Some(intervals as f64 / elapsed.as_secs_f64())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn replace_latest(latest: &Mutex<Option<CapturedFrame>>, frame: CapturedFrame) -> bool {
    lock(latest).replace(frame).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osal::camera::{CameraDevice, FrameSource};
    use opencv::core::Mat;
    use std::time::{Duration, Instant};

    struct FakeBackend {
        parent: thread::ThreadId,
        frames: Option<u64>,
        fail_open: bool,
    }

    impl CameraBackend for FakeBackend {
        fn available_devices(&self) -> io::Result<Vec<CameraDevice>> {
            Ok(vec![CameraDevice {
                index: 7,
                name: None,
            }])
        }

        fn open(&self, index: i32, fps: u32) -> io::Result<Box<dyn FrameSource>> {
            assert_ne!(thread::current().id(), self.parent);
            assert_eq!((index, fps), (7, 2));
            if self.fail_open {
                return Err(io::Error::other("fake open failure"));
            }
            Ok(Box::new(FakeStream {
                owner: thread::current().id(),
                remaining: self.frames,
            }))
        }
    }

    struct FakeStream {
        owner: thread::ThreadId,
        remaining: Option<u64>,
    }

    impl FrameSource for FakeStream {
        fn read(&mut self) -> io::Result<CapturedFrame> {
            assert_eq!(thread::current().id(), self.owner);
            match self.remaining.as_mut() {
                Some(0) => return Err(io::Error::other("fake read failure")),
                Some(remaining) => *remaining -= 1,
                None => thread::sleep(Duration::from_millis(1)),
            }
            Ok(CapturedFrame {
                image: Mat::default(),
                received_at: Instant::now(),
                sequence: 0,
                read_duration: Duration::from_millis(1),
            })
        }

        fn dimensions(&self) -> (i32, i32) {
            (640, 480)
        }
    }

    impl Drop for FakeStream {
        fn drop(&mut self) {
            assert_eq!(thread::current().id(), self.owner);
        }
    }

    fn wait_for(worker: &CameraCaptureWorker, condition: impl Fn(&CameraCaptureStatus) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition(&worker.status()) {
            assert!(
                Instant::now() < deadline,
                "capture worker did not reach expected status"
            );
            thread::yield_now();
        }
    }

    #[test]
    fn injected_backend_discovers_and_reports_open_failure() {
        let backend = Arc::new(FakeBackend {
            parent: thread::current().id(),
            frames: Some(0),
            fail_open: true,
        });
        assert_eq!(
            backend.available_devices().unwrap(),
            vec![CameraDevice {
                index: 7,
                name: None,
            }]
        );
        let worker = CameraCaptureWorker::start_with_backend(7, 2, backend).unwrap();
        wait_for(&worker, |status| !status.running);
        let status = worker.status();
        assert!(!status.connected);
        assert_eq!(status.error.as_deref(), Some("fake open failure"));
        assert_eq!(status.received_frames, 0);
    }

    #[test]
    fn capture_worker_keeps_latest_frame_and_reports_read_failure() {
        let worker = CameraCaptureWorker::start_with_backend(
            7,
            2,
            Arc::new(FakeBackend {
                parent: thread::current().id(),
                frames: Some(3),
                fail_open: false,
            }),
        )
        .unwrap();
        wait_for(&worker, |status| !status.running);
        let status = worker.status();
        assert!(!status.connected);
        assert_eq!(status.dimensions, Some((640, 480)));
        assert_eq!(status.received_frames, 3);
        assert_eq!(status.replaced_frames, 2);
        assert_eq!(status.measured_fps, None);
        assert_eq!(status.last_read_duration, Some(Duration::from_millis(1)));
        assert_eq!(status.error.as_deref(), Some("fake read failure"));
        let frame = worker.take_latest().unwrap();
        assert_eq!(frame.sequence, 3);
        assert_eq!(Some(frame.received_at), status.last_received_at);
        assert!(worker.take_latest().is_none());
    }

    #[test]
    fn frame_rate_estimator_smooths_bursty_receipts_over_its_window() {
        let start = Instant::now();
        let mut estimator = FrameRateEstimator::default();

        for offset in [
            Duration::ZERO,
            Duration::from_micros(100),
            Duration::from_micros(200),
        ] {
            assert_eq!(estimator.record(start + offset), None);
        }
        assert_eq!(estimator.record(start + Duration::from_secs(1)), Some(3.0));

        for offset in [
            Duration::from_millis(1500),
            Duration::from_secs(2),
            Duration::from_millis(2500),
        ] {
            let fps = estimator.record(start + offset).unwrap();
            assert!(fps <= 3.0, "bursty samples inflated the rate to {fps}");
        }
        assert_eq!(estimator.record(start + Duration::from_secs(3)), Some(2.0));
    }

    #[test]
    fn capture_worker_stops_a_cooperative_stream() {
        let mut worker = CameraCaptureWorker::start_with_backend(
            7,
            2,
            Arc::new(FakeBackend {
                parent: thread::current().id(),
                frames: None,
                fail_open: false,
            }),
        )
        .unwrap();
        wait_for(&worker, |status| status.received_frames > 0);
        worker.stop();
        assert!(!worker.status().running);
        assert!(worker.status().error.is_none());
        worker.stop(); // Idempotent shutdown.
    }

    #[test]
    fn latest_frame_slot_replaces_old_frames_instead_of_queueing() {
        let latest = Mutex::new(None);
        for sequence in 1..=100 {
            replace_latest(
                &latest,
                CapturedFrame {
                    image: Mat::default(),
                    received_at: Instant::now(),
                    sequence,
                    read_duration: Duration::ZERO,
                },
            );
        }
        assert_eq!(lock(&latest).as_ref().unwrap().sequence, 100);
        assert_eq!(lock(&latest).take().unwrap().sequence, 100);
        assert!(lock(&latest).is_none());
    }
}
