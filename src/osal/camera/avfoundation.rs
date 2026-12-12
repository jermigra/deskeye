//! macOS camera discovery, privacy authorization, and capture through
//! AVFoundation.
//!
//! Frames arrive on a private dispatch queue and replace a single-frame slot,
//! so `read` returns the newest frame, like the V4L2 backend's one-frame
//! buffer. macOS lets several apps use a camera at the same time.

use std::{
    io,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, Once, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::{
    AllocAnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
    AVCaptureOutput, AVCaptureSession, AVCaptureSessionPreset640x480, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaType, AVMediaTypeMuxed, AVMediaTypeVideo,
};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use opencv::{
    core::{CV_8UC4, Mat},
    prelude::MatTraitConst,
};

use super::{CameraBackend, CameraDevice, CapturedFrame, FrameSource};

/// How long `open` waits for an answer to the camera-access prompt before
/// reporting access as pending; the capture supervisor then retries.
const ACCESS_PROMPT_WAIT: Duration = Duration::from_secs(3);
const ACCESS_POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Cameras, especially Continuity Camera, can take seconds to start.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounds how long a stalled camera delays stopping the capture thread.
const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

const ACCESS_UNANSWERED: u8 = 0;
const ACCESS_GRANTED: u8 = 1;
const ACCESS_REFUSED: u8 = 2;

static ACCESS_REQUEST: Once = Once::new();
static ACCESS_ANSWER: AtomicU8 = AtomicU8::new(ACCESS_UNANSWERED);

pub(crate) struct AvFoundationBackend;

impl CameraBackend for AvFoundationBackend {
    fn available_devices(&self) -> io::Result<Vec<CameraDevice>> {
        Ok(capture_devices()
            .iter()
            .enumerate()
            .filter_map(|(index, device)| {
                Some(CameraDevice {
                    index: i32::try_from(index).ok()?,
                    // SAFETY: a plain property read on a valid device.
                    name: Some(unsafe { device.localizedName() }.to_string()),
                })
            })
            .collect())
    }

    /// The camera keeps its native frame rate: the capture worker keeps only
    /// the newest frame, and the monitor samples at the processing rate.
    fn open(&self, device_index: i32, _requested_fps: u32) -> io::Result<Box<dyn FrameSource>> {
        Ok(Box::new(AvFoundationStream::open(device_index)?))
    }
}

/// Lists video and muxed capture devices. The API is deprecated in favour of
/// discovery sessions, but it covers built-in, external, Continuity Camera,
/// and virtual cameras without per-macOS-version device types.
fn capture_devices() -> Vec<Retained<AVCaptureDevice>> {
    // SAFETY: AVFoundation constants, initialized when the framework loads.
    let media_types = unsafe { [AVMediaTypeVideo, AVMediaTypeMuxed] };
    media_types
        .into_iter()
        .flatten()
        .flat_map(|media_type| {
            // SAFETY: a valid media type constant.
            #[allow(deprecated)]
            unsafe { AVCaptureDevice::devicesWithMediaType(media_type) }.to_vec()
        })
        .collect()
}

fn video_media_type() -> io::Result<&'static AVMediaType> {
    // SAFETY: AVFoundation constant, initialized when the framework loads.
    unsafe { AVMediaTypeVideo }.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "AVFoundation does not provide a video media type",
        )
    })
}

/// macOS attributes camera access to the terminal app running DeskEye, and
/// asks the user the first time. Opening a device before access is granted
/// would deliver black frames, so wait briefly for the answer instead.
fn ensure_camera_access(media_type: &AVMediaType) -> io::Result<()> {
    let deadline = Instant::now() + ACCESS_PROMPT_WAIT;
    loop {
        // SAFETY: `media_type` is AVMediaTypeVideo, which this API accepts.
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(media_type) } {
            AVAuthorizationStatus::Authorized => return Ok(()),
            AVAuthorizationStatus::Denied => return Err(access_refused()),
            AVAuthorizationStatus::Restricted => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "camera access is restricted on this Mac by a device management or Screen Time policy",
                ));
            }
            _ => {}
        }
        ACCESS_REQUEST.call_once(|| {
            let record_answer = RcBlock::new(|granted: Bool| {
                let answer = if granted.as_bool() {
                    ACCESS_GRANTED
                } else {
                    ACCESS_REFUSED
                };
                ACCESS_ANSWER.store(answer, Ordering::Release);
            });
            // SAFETY: AVMediaTypeVideo is accepted, and the handler only
            // stores to an atomic, so any calling queue is fine.
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(
                    media_type,
                    &record_answer,
                );
            }
        });
        match ACCESS_ANSWER.load(Ordering::Acquire) {
            ACCESS_GRANTED => return Ok(()),
            ACCESS_REFUSED => return Err(access_refused()),
            _ if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "waiting for camera access: answer the macOS prompt for your terminal app",
                ));
            }
            _ => thread::sleep(ACCESS_POLL_INTERVAL),
        }
    }
}

fn access_refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "camera access was denied: allow your terminal app in System Settings > Privacy & Security > Camera, then restart it",
    )
}

struct AvFoundationStream {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    device: Retained<AVCaptureDevice>,
    queue: DispatchRetained<DispatchQueue>,
    /// Kept alive for as long as the output may call it.
    _delegate: Retained<FrameDelegate>,
    slot: Arc<FrameSlot>,
    device_index: i32,
    dimensions: (i32, i32),
}

impl AvFoundationStream {
    fn open(device_index: i32) -> io::Result<Self> {
        let Ok(position) = usize::try_from(device_index) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "camera device index must be zero or greater",
            ));
        };
        ensure_camera_access(video_media_type()?)?;
        let device = capture_devices().into_iter().nth(position).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("could not open camera device {device_index}"),
            )
        })?;
        // SAFETY: a valid device; failure is reported through NSError.
        let input = unsafe { AVCaptureDeviceInput::deviceInputWithDevice_error(&device) }.map_err(
            |error| {
                io::Error::other(format!(
                    "could not open camera {device_index}: {}",
                    error.localizedDescription()
                ))
            },
        )?;

        // SAFETY: the session is configured on this thread before it starts,
        // and every object passed to it is valid.
        let session = unsafe { AVCaptureSession::new() };
        if !unsafe { session.canAddInput(&input) } {
            return Err(session_error(device_index, "input"));
        }
        unsafe { session.addInput(&input) };
        // Motion tracking works on 320-pixel-wide frames, so VGA is plenty
        // and keeps per-frame copies small.
        let preset = unsafe { AVCaptureSessionPreset640x480 };
        if unsafe { session.canSetSessionPreset(preset) } {
            unsafe { session.setSessionPreset(preset) };
        }

        let slot = Arc::new(FrameSlot::default());
        let delegate = FrameDelegate::new(Arc::clone(&slot));
        let queue = DispatchQueue::new("deskeye.camera", None);
        // SAFETY: as above; the queue is serial, as AVFoundation requires.
        let output = unsafe { AVCaptureVideoDataOutput::new() };
        unsafe {
            output.setVideoSettings(Some(&bgra_video_settings()));
            output.setAlwaysDiscardsLateVideoFrames(true);
            output.setSampleBufferDelegate_queue(
                Some(ProtocolObject::from_ref(&*delegate)),
                Some(&queue),
            );
        }
        if !unsafe { session.canAddOutput(&output) } {
            return Err(session_error(device_index, "output"));
        }
        unsafe { session.addOutput(&output) };

        let mut stream = Self {
            session,
            output,
            device,
            queue,
            _delegate: delegate,
            slot,
            device_index,
            dimensions: (0, 0),
        };
        // Blocks until the camera starts. From here on, dropping `stream`
        // stops the session on any error.
        unsafe { stream.session.startRunning() };
        let first = stream.next_frame(FIRST_FRAME_TIMEOUT)?;
        stream.dimensions = dimensions(&first, device_index)?;
        Ok(stream)
    }

    fn next_frame(&self, timeout: Duration) -> io::Result<Mat> {
        let state = lock(&self.slot.state);
        let (mut state, _) = self
            .slot
            .ready
            .wait_timeout_while(state, timeout, |state| state.frame.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(frame) = state.frame.take() {
            return Ok(frame);
        }
        let problem = state.problem.take();
        drop(state);
        // SAFETY: a plain property read on a valid device.
        if !unsafe { self.device.isConnected() } {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                format!("camera {} was disconnected", self.device_index),
            ));
        }
        let detail = problem
            .map(|problem| format!(": {problem}"))
            .unwrap_or_default();
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!(
                "camera {} did not return a frame{detail}",
                self.device_index
            ),
        ))
    }
}

impl FrameSource for AvFoundationStream {
    fn read(&mut self) -> io::Result<CapturedFrame> {
        let read_started = Instant::now();
        let image = self.next_frame(FRAME_TIMEOUT)?;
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

impl Drop for AvFoundationStream {
    fn drop(&mut self) {
        // SAFETY: valid objects; clearing the delegate needs no queue.
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None, None);
        }
        // Let a callback that is already running finish before the slot and
        // delegate go away.
        self.queue.exec_sync(|| {});
    }
}

fn session_error(device_index: i32, part: &str) -> io::Error {
    io::Error::other(format!(
        "camera {device_index} {part} cannot be added to a capture session"
    ))
}

/// Ask AVFoundation for packed BGRA, which OpenCV and the tracker accept.
fn bgra_video_settings() -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: a CoreVideo constant; CFString is toll-free bridged to NSString.
    let key = unsafe { &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString) };
    let format = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_32BGRA);
    let value: &AnyObject = &format;
    NSDictionary::from_slices(&[key], &[value])
}

/// The newest frame from the capture queue, or why the last one was dropped.
#[derive(Default)]
struct FrameSlot {
    state: Mutex<SlotState>,
    ready: Condvar,
}

#[derive(Default)]
struct SlotState {
    frame: Option<Mat>,
    problem: Option<String>,
}

impl FrameSlot {
    fn publish(&self, frame: Result<Mat, String>) {
        let mut state = lock(&self.state);
        match frame {
            Ok(frame) => {
                state.frame = Some(frame);
                state.problem = None;
            }
            Err(problem) => state.problem = Some(problem),
        }
        drop(state);
        self.ready.notify_all();
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `FrameDelegate`
    // does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "DeskEyeCameraFrameDelegate"]
    #[ivars = Arc<FrameSlot>]
    struct FrameDelegate;

    unsafe impl NSObjectProtocol for FrameDelegate {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for FrameDelegate {
        /// Runs on the capture queue for every frame; it must not panic.
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn capture_output_did_output_sample_buffer(
            &self,
            _output: &AVCaptureOutput,
            sample_buffer: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            self.ivars().publish(copy_frame(sample_buffer));
        }
    }
);

impl FrameDelegate {
    fn new(slot: Arc<FrameSlot>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(slot);
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// Copies a frame out of AVFoundation's buffer pool so the pool never runs
/// dry while DeskEye holds frames.
fn copy_frame(sample_buffer: &CMSampleBuffer) -> Result<Mat, String> {
    // SAFETY: the sample buffer is valid for the duration of the callback.
    let pixel_buffer = unsafe { sample_buffer.image_buffer() }
        .ok_or_else(|| "camera frame has no image buffer".to_owned())?;
    let format = CVPixelBufferGetPixelFormatType(&pixel_buffer);
    if format != kCVPixelFormatType_32BGRA {
        return Err(format!("unexpected camera pixel format {format:#010x}"));
    }
    // SAFETY: a valid pixel buffer, unlocked below with the same flags.
    let locked =
        unsafe { CVPixelBufferLockBaseAddress(&pixel_buffer, CVPixelBufferLockFlags::ReadOnly) };
    if locked != kCVReturnSuccess {
        return Err(format!(
            "could not read camera frame (CoreVideo error {locked})"
        ));
    }
    let copied = copy_locked_bgra(&pixel_buffer);
    // SAFETY: paired with the successful lock above.
    unsafe { CVPixelBufferUnlockBaseAddress(&pixel_buffer, CVPixelBufferLockFlags::ReadOnly) };
    copied
}

fn copy_locked_bgra(pixel_buffer: &CVPixelBuffer) -> Result<Mat, String> {
    let width = i32::try_from(CVPixelBufferGetWidth(pixel_buffer)).unwrap_or(0);
    let height = i32::try_from(CVPixelBufferGetHeight(pixel_buffer)).unwrap_or(0);
    let base = CVPixelBufferGetBaseAddress(pixel_buffer);
    if base.is_null() || width <= 0 || height <= 0 {
        return Err("camera returned an empty frame".into());
    }
    let step = CVPixelBufferGetBytesPerRow(pixel_buffer);
    // SAFETY: while the buffer is locked, `base` addresses `height` rows of
    // `step` bytes, each starting with `width` BGRA pixels. The borrowing Mat
    // is deep-copied before this function returns.
    let borrowed =
        unsafe { Mat::new_rows_cols_with_data_unsafe(height, width, CV_8UC4, base, step) }
            .map_err(|error| error.to_string())?;
    borrowed.try_clone().map_err(|error| error.to_string())
}

fn dimensions(image: &Mat, device_index: i32) -> io::Result<(i32, i32)> {
    let size = image.size().map_err(io::Error::other)?;
    if size.width <= 0 || size.height <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("camera {device_index} returned invalid frame dimensions"),
        ));
    }
    Ok((size.width, size.height))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_index_is_rejected_without_opening_a_device() {
        let error = AvFoundationBackend.open(-1, 2).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn video_settings_request_bgra_frames() {
        let settings = bgra_video_settings();
        assert_eq!(settings.len(), 1);
        let key = NSString::from_str("PixelFormatType");
        let value = settings.objectForKey(&key).unwrap();
        let value = value.downcast::<NSNumber>().unwrap();
        assert_eq!(value.unsignedIntValue(), kCVPixelFormatType_32BGRA);
    }

    #[test]
    fn frame_slot_keeps_only_the_newest_frame() {
        let slot = FrameSlot::default();
        slot.publish(Err("first problem".into()));
        assert_eq!(lock(&slot.state).problem.as_deref(), Some("first problem"));
        for rows in [1, 2, 3] {
            slot.publish(Ok(Mat::new_rows_cols_with_default(
                rows,
                1,
                CV_8UC4,
                opencv::core::Scalar::all(0.0),
            )
            .unwrap()));
        }
        let state = lock(&slot.state);
        assert!(state.problem.is_none());
        assert_eq!(state.frame.as_ref().unwrap().rows(), 3);
    }
}
