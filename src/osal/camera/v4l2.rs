//! Linux device discovery and OpenCV V4L2 stream access.

use std::{collections::BTreeSet, fs, io, time::Instant};

use opencv::{
    core::Mat,
    prelude::{MatTraitConst, VideoCaptureTrait, VideoCaptureTraitConst},
    videoio,
};

use super::{CameraBackend, CameraDevice, CapturedFrame, FrameSource};

pub(crate) struct V4l2Backend;

impl CameraBackend for V4l2Backend {
    fn available_devices(&self) -> io::Result<Vec<CameraDevice>> {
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
                devices.push(CameraDevice { index, name: None });
                capture.release().map_err(camera_error)?;
            }
        }
        Ok(devices)
    }

    fn open(&self, device_index: i32, requested_fps: u32) -> io::Result<Box<dyn FrameSource>> {
        Ok(Box::new(V4l2Stream::open(device_index, requested_fps)?))
    }
}

struct V4l2Stream {
    capture: videoio::VideoCapture,
    device_index: i32,
    dimensions: (i32, i32),
}

impl V4l2Stream {
    fn open(device_index: i32, requested_fps: u32) -> io::Result<Self> {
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
}

impl FrameSource for V4l2Stream {
    fn read(&mut self) -> io::Result<CapturedFrame> {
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

    fn dimensions(&self) -> (i32, i32) {
        self.dimensions
    }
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
    fn negative_index_is_rejected_without_opening_a_device() {
        let error = V4l2Backend.open(-1, 2).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
