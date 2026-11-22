use std::{
    error::Error,
    io,
    time::{Duration, Instant},
};

use opencv::{
    core::Mat,
    prelude::{MatTraitConst, VideoCaptureTrait, VideoCaptureTraitConst},
    videoio,
};

pub struct CaptureBatch {
    pub frames: Vec<Mat>,
    pub elapsed: Duration,
}

/// Persistent V4L2 capture handle shared by hybrid tracking and endpoint
/// confirmation. Frames are never written to disk.
pub(crate) struct CameraStream {
    camera: videoio::VideoCapture,
    device_index: i32,
    dimensions: (i32, i32),
}

impl CameraStream {
    pub(crate) fn open(device_index: i32, preferred_width: i32) -> Result<Self, Box<dyn Error>> {
        if device_index < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "camera device index must be zero or greater",
            )
            .into());
        }
        let mut camera = videoio::VideoCapture::new(device_index, videoio::CAP_V4L2)?;
        if !camera.is_opened()? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("could not open camera device {device_index}"),
            )
            .into());
        }
        // V4L2 may reject or round the requested size. Always inspect actual
        // dimensions from the first valid frame rather than assuming success.
        if preferred_width > 0 {
            let _ = camera.set(videoio::CAP_PROP_FRAME_WIDTH, f64::from(preferred_width));
        }
        // Best-effort: reduce stale-frame latency on backends that support this.
        let _ = camera.set(videoio::CAP_PROP_BUFFERSIZE, 1.0);
        let first = read_frame(&mut camera, device_index)?;
        let dimensions = frame_dimensions(&first, device_index)?;
        Ok(Self {
            camera,
            device_index,
            dimensions,
        })
    }

    pub(crate) fn read(&mut self) -> Result<Mat, Box<dyn Error>> {
        let frame = read_frame(&mut self.camera, self.device_index)?;
        if frame_dimensions(&frame, self.device_index)? != self.dimensions {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "camera device {} changed frame dimensions",
                    self.device_index
                ),
            )
            .into());
        }
        Ok(frame)
    }

    pub(crate) fn dimensions(&self) -> (i32, i32) {
        self.dimensions
    }

    pub(crate) fn capture_batch(
        &mut self,
        capture_duration: Duration,
        sample_count: usize,
        mut should_cancel: impl FnMut() -> bool,
    ) -> Result<CaptureBatch, Box<dyn Error>> {
        capture_from_stream(self, capture_duration, sample_count, &mut should_cancel)
    }
}

/// Return indices for camera devices that the V4L2 backend can open.
pub(crate) fn available_devices() -> Result<Vec<i32>, Box<dyn Error>> {
    let mut devices = Vec::new();
    // V4L2 indices are conventionally small; stop after a generous range to
    // avoid probing indefinitely when no camera is attached.
    for device_index in 0..32 {
        let mut camera = videoio::VideoCapture::new(device_index, videoio::CAP_V4L2)?;
        if camera.is_opened()? {
            devices.push(device_index);
            camera.release()?;
        }
    }
    Ok(devices)
}

pub(crate) fn capture_batch(
    device_index: i32,
    capture_duration: Duration,
    sample_count: usize,
    mut should_cancel: impl FnMut() -> bool,
) -> Result<CaptureBatch, Box<dyn Error>> {
    if should_cancel() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "camera capture cancelled").into());
    }
    let mut stream = CameraStream::open(device_index, 0)?;
    let batch = stream.capture_batch(capture_duration, sample_count, should_cancel)?;
    stream.camera.release()?;
    Ok(batch)
}

fn capture_from_stream(
    stream: &mut CameraStream,
    capture_duration: Duration,
    sample_count: usize,
    should_cancel: &mut impl FnMut() -> bool,
) -> Result<CaptureBatch, Box<dyn Error>> {
    if should_cancel() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "camera capture cancelled").into());
    }
    if capture_duration.is_zero() || sample_count == 0 || sample_count > u32::MAX as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "camera capture duration and sample count must be greater than zero",
        )
        .into());
    }
    let sample_interval = capture_duration / sample_count as u32;
    if sample_interval.is_zero() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "capture interval is too short").into(),
        );
    }
    let mut frames = Vec::with_capacity(sample_count);
    let first = stream.read()?;
    frames.push(first);
    let started = Instant::now();
    let mut next_sample_at = sample_interval;
    while started.elapsed() < capture_duration && frames.len() < sample_count {
        if should_cancel() {
            return Err(
                io::Error::new(io::ErrorKind::Interrupted, "camera capture cancelled").into(),
            );
        }
        let frame = stream.read()?;
        let elapsed = started.elapsed();
        if elapsed >= next_sample_at && elapsed < capture_duration {
            frames.push(frame);
            next_sample_at += sample_interval;
        }
    }
    if frames.len() != sample_count {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "camera supplied only {} of {sample_count} frames",
                frames.len()
            ),
        )
        .into());
    }
    Ok(CaptureBatch {
        frames,
        elapsed: started.elapsed(),
    })
}

fn read_frame(
    camera: &mut videoio::VideoCapture,
    device_index: i32,
) -> Result<Mat, Box<dyn Error>> {
    let mut frame = Mat::default();
    if !camera.read(&mut frame)? || frame.empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("camera device {device_index} did not return a frame"),
        )
        .into());
    }
    Ok(frame)
}

fn frame_dimensions(frame: &Mat, device_index: i32) -> Result<(i32, i32), Box<dyn Error>> {
    let size = frame.size()?;
    if size.width <= 0 || size.height <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("camera device {device_index} returned a frame with invalid dimensions"),
        )
        .into());
    }
    Ok((size.width, size.height))
}
