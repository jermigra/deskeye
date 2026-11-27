//! Linux V4L2 camera discovery and continuous capture.

use std::{
    collections::BTreeSet,
    fs, io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use opencv::{
    core::Mat,
    prelude::{MatTraitConst, VideoCaptureTrait, VideoCaptureTraitConst},
    videoio,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CameraDevice {
    pub index: i32,
}

impl CameraDevice {
    pub fn label(self) -> String {
        format!("Camera {}", self.index)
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

pub struct CameraStream {
    capture: videoio::VideoCapture,
    device_index: i32,
    dimensions: (i32, i32),
}

impl CameraStream {
    pub fn open(device_index: i32, requested_fps: u32) -> io::Result<Self> {
        if device_index < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "camera device index must be zero or greater",
            ));
        }
        let mut capture =
            videoio::VideoCapture::new(device_index, videoio::CAP_V4L2).map_err(camera_error)?;
        if !capture.is_opened().map_err(camera_error)? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("could not open camera device {device_index}"),
            ));
        }
        let _ = capture.set(videoio::CAP_PROP_FPS, f64::from(requested_fps));
        let _ = capture.set(videoio::CAP_PROP_BUFFERSIZE, 1.0);
        let first = read_image(&mut capture, device_index)?;
        let dimensions = dimensions(&first, device_index)?;
        Ok(Self {
            capture,
            device_index,
            dimensions,
        })
    }

    pub fn read(&mut self) -> io::Result<CapturedFrame> {
        let read_started = Instant::now();
        let image = read_image(&mut self.capture, self.device_index)?;
        let received_at = Instant::now();
        if dimensions(&image, self.device_index)? != self.dimensions {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("camera {} changed frame dimensions", self.device_index),
            ));
        }
        Ok(CapturedFrame {
            image,
            received_at,
            sequence: 0,
            read_duration: read_started.elapsed(),
        })
    }

    pub fn device_index(&self) -> i32 {
        self.device_index
    }

    pub fn dimensions(&self) -> (i32, i32) {
        self.dimensions
    }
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
    pub measured_interval: Option<Duration>,
    pub last_read_duration: Option<Duration>,
}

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
    device_index: i32,
    requested_fps: u32,
    latest: Arc<Mutex<Option<CapturedFrame>>>,
    status: Arc<Mutex<CameraCaptureStatus>>,
    stop: Arc<AtomicBool>,
) {
    let mut stream = match CameraStream::open(device_index, requested_fps) {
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
    while !stop.load(Ordering::Acquire) {
        match stream.read() {
            Ok(mut frame) => {
                sequence = sequence.saturating_add(1);
                frame.sequence = sequence;
                let received_at = frame.received_at;
                let read_duration = frame.read_duration;
                let replaced = replace_latest(&latest, frame);
                let mut status = lock(&status);
                if let Some(previous) = status.last_received_at {
                    status.measured_interval =
                        Some(received_at.saturating_duration_since(previous));
                }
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

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn replace_latest(latest: &Mutex<Option<CapturedFrame>>, frame: CapturedFrame) -> bool {
    lock(latest).replace(frame).is_some()
}

pub fn available_devices() -> io::Result<Vec<CameraDevice>> {
    let device_indices = fs::read_dir("/dev")?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
        .filter_map(|name| name.strip_prefix("video")?.parse::<i32>().ok())
        .collect::<BTreeSet<_>>();
    let mut devices = Vec::new();
    for index in device_indices {
        let mut capture =
            videoio::VideoCapture::new(index, videoio::CAP_V4L2).map_err(camera_error)?;
        if capture.is_opened().map_err(camera_error)? {
            devices.push(CameraDevice { index });
            capture.release().map_err(camera_error)?;
        }
    }
    Ok(devices)
}

fn read_image(capture: &mut videoio::VideoCapture, device_index: i32) -> io::Result<Mat> {
    let mut image = Mat::default();
    if !capture.read(&mut image).map_err(camera_error)? || image.empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("camera {device_index} did not return a frame"),
        ));
    }
    Ok(image)
}

fn dimensions(image: &Mat, device_index: i32) -> io::Result<(i32, i32)> {
    let size = image.size().map_err(camera_error)?;
    if size.width <= 0 || size.height <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("camera {device_index} returned invalid frame dimensions"),
        ));
    }
    Ok((size.width, size.height))
}

fn camera_error(error: opencv::Error) -> io::Error {
    io::Error::other(error)
}

#[cfg(test)]
mod tests {
    use super::*;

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
