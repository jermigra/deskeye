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
    if device_index < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "camera device index must be zero or greater",
        )
        .into());
    }
    if capture_duration.is_zero() || sample_count == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "camera capture duration and sample count must be greater than zero",
        )
        .into());
    }

    // Ubuntu camera device indices map to V4L2. Selecting it directly avoids
    // CAP_ANY probing GStreamer and logging a warning before falling back.
    let mut camera = videoio::VideoCapture::new(device_index, videoio::CAP_V4L2)?;
    if !camera.is_opened()? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "could not open camera device {device_index}; it may be in use by another application. Close other camera apps and retry, or check the device index and permissions"
            ),
        )
        .into());
    }

    if should_cancel() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "camera capture cancelled").into());
    }

    let sample_interval = capture_duration / sample_count as u32;
    if sample_interval.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "camera capture duration must be at least one nanosecond per sample",
        )
        .into());
    }
    let mut frames = Vec::with_capacity(sample_count);
    let first_frame = read_frame(&mut camera, device_index)?;
    let dimensions = frame_dimensions(&first_frame, device_index)?;
    frames.push(first_frame.try_clone()?);

    // Start timing once the camera has returned its first valid frame. This
    // gives a 5 FPS camera enough time to provide ten samples across the window.
    let started = Instant::now();
    let mut next_sample_at = sample_interval;

    while started.elapsed() < capture_duration {
        if should_cancel() {
            return Err(
                io::Error::new(io::ErrorKind::Interrupted, "camera capture cancelled").into(),
            );
        }
        let frame = read_frame(&mut camera, device_index)?;

        if should_cancel() {
            return Err(
                io::Error::new(io::ErrorKind::Interrupted, "camera capture cancelled").into(),
            );
        }

        let elapsed = started.elapsed();
        if elapsed >= capture_duration {
            break;
        }

        if elapsed >= next_sample_at && frames.len() < sample_count {
            if frame_dimensions(&frame, device_index)? != dimensions {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("camera device {device_index} changed frame dimensions during capture"),
                )
                .into());
            }

            frames.push(frame.try_clone()?);
            next_sample_at += sample_interval;
        }
    }

    if frames.len() != sample_count {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "camera device {device_index} supplied only {} of {sample_count} frames in {capture_duration:?}",
                frames.len(),
            ),
        )
        .into());
    }

    camera.release()?;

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
