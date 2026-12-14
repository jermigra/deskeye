//! Windows camera discovery and asynchronous Media Foundation capture.

use std::{
    io, ptr,
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

use opencv::{
    core::{self, Mat, Scalar},
    prelude::MatTraitManual,
};
use windows::{
    Win32::{
        Foundation::E_ACCESSDENIED,
        Media::MediaFoundation::{
            IMFActivate, IMFMediaBuffer, IMFMediaEvent, IMFMediaSource, IMFSample, IMFSourceReader,
            IMFSourceReaderCallback, IMFSourceReaderCallback_Impl,
            MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_MT_DEFAULT_STRIDE,
            MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ASYNC_CALLBACK,
            MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM,
            MF_SOURCE_READERF_ERROR, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
            MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video,
            MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoFormat_RGB32,
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    },
    core::{PWSTR, Ref, implement},
};

use super::{CameraBackend, CameraDevice, CapturedFrame, FrameSource};

const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(4);
const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct MediaFoundationBackend {
    discovered: Mutex<Vec<DeviceInfo>>,
}

impl CameraBackend for MediaFoundationBackend {
    fn available_devices(&self) -> io::Result<Vec<CameraDevice>> {
        let devices = enumerate_devices()?;
        *lock(&self.discovered) = devices.clone();
        Ok(devices
            .iter()
            .enumerate()
            .filter_map(|(index, device)| {
                Some(CameraDevice {
                    index: i32::try_from(index).ok()?,
                    name: device.friendly_name.clone(),
                })
            })
            .collect())
    }

    fn open(&self, device_index: i32, _requested_fps: u32) -> io::Result<Box<dyn FrameSource>> {
        let device_index = usize::try_from(device_index).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "camera index must be zero or greater",
            )
        })?;
        let expected_link = lock(&self.discovered)
            .get(device_index)
            .map(|device| device.symbolic_link.clone());
        Ok(Box::new(MediaFoundationStream::open(
            device_index,
            expected_link,
        )?))
    }
}

#[derive(Clone)]
struct DeviceInfo {
    friendly_name: Option<String>,
    symbolic_link: String,
}

struct ComApartment;

impl ComApartment {
    fn initialize() -> io::Result<Self> {
        // SAFETY: initializes COM for the current thread; `Drop` balances every
        // successful S_OK/S_FALSE result.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if result.is_err() {
            return Err(io::Error::other(format!(
                "could not initialize Windows COM apartment: {}",
                windows::core::Error::from(result)
            )));
        }
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct MfRuntime;

static MF_USERS: OnceLock<Mutex<usize>> = OnceLock::new();

impl MfRuntime {
    fn acquire() -> io::Result<Self> {
        let users = MF_USERS.get_or_init(|| Mutex::new(0));
        let mut users = lock(users);
        if *users == 0 {
            // SAFETY: startup is serialized and paired with shutdown after the
            // final Media Foundation user releases its guard.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(mf_error)?;
        }
        *users += 1;
        Ok(Self)
    }
}

impl Drop for MfRuntime {
    fn drop(&mut self) {
        if let Some(users) = MF_USERS.get() {
            let mut users = lock(users);
            *users = users.saturating_sub(1);
            if *users == 0 {
                let _ = unsafe { MFShutdown() };
            }
        }
    }
}

fn enumerate_devices() -> io::Result<Vec<DeviceInfo>> {
    let _com = ComApartment::initialize()?;
    let _mf = MfRuntime::acquire()?;
    let mut attributes = None;
    unsafe { MFCreateAttributes(&mut attributes, 1) }.map_err(mf_error)?;
    let attributes = attributes
        .ok_or_else(|| io::Error::other("Media Foundation returned no device attributes"))?;
    unsafe {
        attributes.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )
    }
    .map_err(mf_error)?;

    let activations = enumerate_activations(&attributes)?;
    activations
        .into_iter()
        .flatten()
        .map(|activation| {
            Ok(DeviceInfo {
                friendly_name: allocated_string(&activation, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                    .ok(),
                symbolic_link: allocated_string(
                    &activation,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                )?,
            })
        })
        .collect()
}

struct ActivationArray {
    raw: *mut Option<IMFActivate>,
    count: usize,
    moved: usize,
}

impl ActivationArray {
    fn into_vec(mut self) -> Vec<Option<IMFActivate>> {
        let mut activations = Vec::with_capacity(self.count);
        while self.moved < self.count {
            activations.push(unsafe { self.raw.add(self.moved).read() });
            self.moved += 1;
        }
        activations
    }
}

impl Drop for ActivationArray {
    fn drop(&mut self) {
        if self.raw.is_null() {
            return;
        }
        for index in self.moved..self.count {
            drop(unsafe { self.raw.add(index).read() });
        }
        unsafe { CoTaskMemFree(Some(self.raw.cast())) };
    }
}

fn enumerate_activations(
    attributes: &windows::Win32::Media::MediaFoundation::IMFAttributes,
) -> io::Result<Vec<Option<IMFActivate>>> {
    let mut raw = ptr::null_mut();
    let mut count = 0;
    let result = unsafe { MFEnumDeviceSources(attributes, &mut raw, &mut count) };
    if raw.is_null() {
        return result.map(|()| Vec::new()).map_err(mf_error);
    }
    let activations = ActivationArray {
        raw,
        count: count as usize,
        moved: 0,
    };
    result.map_err(mf_error)?;
    Ok(activations.into_vec())
}

fn allocated_string(activation: &IMFActivate, key: &windows::core::GUID) -> io::Result<String> {
    let mut value = PWSTR::null();
    let mut length = 0;
    if let Err(error) = unsafe { activation.GetAllocatedString(key, &mut value, &mut length) } {
        if !value.is_null() {
            unsafe { CoTaskMemFree(Some(value.0.cast())) };
        }
        return Err(mf_error(error));
    }
    if value.is_null() {
        return Err(io::Error::other(
            "Media Foundation returned an empty device string",
        ));
    }
    // The native length excludes the trailing NUL. Free the allocation even
    // if UTF-16 decoding finds invalid data.
    let units = unsafe { std::slice::from_raw_parts(value.0, length as usize) };
    let decoded = String::from_utf16(units)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
    unsafe { CoTaskMemFree(Some(value.0.cast())) };
    decoded
}

#[derive(Default)]
struct CallbackState {
    result: Mutex<Option<CallbackResult>>,
    format: Mutex<Option<((i32, i32), i32)>>,
    ready: Condvar,
    stopping: Mutex<bool>,
}

enum CallbackResult {
    Frame(Result<Mat, String>),
    Skipped,
}

#[implement(IMFSourceReaderCallback)]
struct CaptureCallback {
    state: Arc<CallbackState>,
}

impl IMFSourceReaderCallback_Impl for CaptureCallback_Impl {
    fn OnReadSample(
        &self,
        status: windows::core::HRESULT,
        _stream_index: u32,
        stream_flags: u32,
        _timestamp: i64,
        sample: Ref<'_, IMFSample>,
    ) -> windows::core::Result<()> {
        if *lock(&self.state.stopping) {
            return Ok(());
        }
        let result = if status.is_err() {
            CallbackResult::Frame(Err(format!(
                "Media Foundation camera read failed: {status}"
            )))
        } else if stream_flags & (MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
            CallbackResult::Frame(Err("Media Foundation reported a camera stream error".into()))
        } else if stream_flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            CallbackResult::Frame(Err("Media Foundation camera stream ended".into()))
        } else if sample.is_null() {
            CallbackResult::Skipped
        } else {
            let sample = sample
                .as_ref()
                .ok_or_else(|| "camera returned an empty frame".to_owned());
            CallbackResult::Frame(sample.and_then(|sample| {
                let buffer = unsafe { sample.ConvertToContiguousBuffer() }
                    .map_err(|error| error.to_string())?;
                let mut data = ptr::null_mut();
                let mut max_length = 0;
                let mut current_length = 0;
                unsafe { buffer.Lock(&mut data, Some(&mut max_length), Some(&mut current_length)) }
                    .map_err(|error| error.to_string())?;
                let buffer_lock = MediaBufferLock::new(&buffer);
                let frame = (|| {
                    if data.is_null() || current_length > max_length {
                        return Err("Media Foundation returned an invalid camera buffer".to_owned());
                    }
                    // The buffer remains locked while the conversion copies
                    // every pixel into an owned Mat.
                    let bytes =
                        unsafe { std::slice::from_raw_parts(data, current_length as usize) };
                    let format = lock(&self.state.format)
                        .as_ref()
                        .copied()
                        .ok_or_else(|| "camera format was not initialized".to_owned())?;
                    copy_rgb32(bytes, format.0, format.1)
                })();
                buffer_lock.unlock().map_err(|error| error.to_string())?;
                frame
            }))
        };
        *lock(&self.state.result) = Some(result);
        self.state.ready.notify_one();
        Ok(())
    }

    fn OnFlush(&self, _stream_index: u32) -> windows::core::Result<()> {
        self.state.ready.notify_all();
        Ok(())
    }

    fn OnEvent(
        &self,
        _stream_index: u32,
        _event: Ref<'_, IMFMediaEvent>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

struct MediaFoundationStream {
    reader: IMFSourceReader,
    source: MediaSource,
    state: Arc<CallbackState>,
    dimensions: (i32, i32),
    sequence: u64,
    first_read: bool,
    _mf: MfRuntime,
    _com: ComApartment,
}

struct MediaSource(IMFMediaSource);

impl Drop for MediaSource {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Shutdown() };
    }
}

struct MediaBufferLock<'a> {
    buffer: &'a IMFMediaBuffer,
    locked: bool,
}

impl<'a> MediaBufferLock<'a> {
    fn new(buffer: &'a IMFMediaBuffer) -> Self {
        Self {
            buffer,
            locked: true,
        }
    }

    fn unlock(mut self) -> windows::core::Result<()> {
        self.locked = false;
        unsafe { self.buffer.Unlock() }
    }
}

impl Drop for MediaBufferLock<'_> {
    fn drop(&mut self) {
        if self.locked {
            let _ = unsafe { self.buffer.Unlock() };
        }
    }
}

impl MediaFoundationStream {
    fn open(device_index: usize, expected_link: Option<String>) -> io::Result<Self> {
        let com = ComApartment::initialize()?;
        let mf = MfRuntime::acquire()?;
        let device = enumerate_device_activation(device_index, expected_link.as_deref())?;
        // SAFETY: the activation object was returned by MFEnumDeviceSources and
        // is used from the initialized MTA apartment.
        let source = MediaSource(unsafe { device.ActivateObject() }.map_err(mf_error)?);
        let state = Arc::new(CallbackState::default());
        let callback_impl = CaptureCallback {
            state: Arc::clone(&state),
        };
        let callback: IMFSourceReaderCallback = callback_impl.into();
        let mut attributes = None;
        unsafe { MFCreateAttributes(&mut attributes, 1) }.map_err(mf_error)?;
        let attributes = attributes
            .ok_or_else(|| io::Error::other("Media Foundation returned no reader attributes"))?;
        unsafe { attributes.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback) }
            .map_err(mf_error)?;
        // SAFETY: source and callback live at least as long as the reader.
        let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source.0, &attributes) }
            .map_err(mf_error)?;
        let stream_index = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        unsafe { reader.SetStreamSelection(stream_index, true) }.map_err(mf_error)?;

        let media_type = unsafe { MFCreateMediaType() }.map_err(mf_error)?;
        unsafe {
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(stream_index, None, &media_type)?;
        }
        .map_err(mf_error)?;
        let current_type = unsafe { reader.GetCurrentMediaType(stream_index) }.map_err(mf_error)?;
        let frame_size = unsafe { current_type.GetUINT64(&MF_MT_FRAME_SIZE) }.map_err(mf_error)?;
        let width = i32::try_from(frame_size >> 32).unwrap_or(0);
        let height = i32::try_from(frame_size & 0xffff_ffff).unwrap_or(0);
        if width <= 0 || height <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Media Foundation camera reported invalid frame dimensions",
            ));
        }
        let stride = unsafe { current_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
            .map(|stride| stride as i32)
            .unwrap_or_else(|_| width.saturating_mul(4));
        if stride == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Media Foundation camera reported a zero frame stride",
            ));
        }
        *lock(&state.format) = Some(((width, height), stride));
        let mut stream = Self {
            reader,
            source,
            state,
            dimensions: (width, height),
            sequence: 0,
            first_read: true,
            _mf: mf,
            _com: com,
        };
        Ok(stream)
    }

    fn read_with_timeout(&mut self, timeout: Duration) -> io::Result<CapturedFrame> {
        let started = Instant::now();
        let stream_index = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let image = loop {
            unsafe {
                self.reader
                    .ReadSample(stream_index, 0, None, None, None, None)
            }
            .map_err(mf_error)?;
            let remaining = timeout.saturating_sub(started.elapsed());
            let result = lock(&self.state.result);
            let (mut result, wait) = self
                .state
                .ready
                .wait_timeout_while(result, remaining, |result| result.is_none())
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let outcome = result.take();
            if wait.timed_out() && outcome.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for a frame from the Windows camera",
                ));
            }
            match outcome
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "camera stopped"))?
            {
                CallbackResult::Frame(frame) => break frame.map_err(io::Error::other)?,
                CallbackResult::Skipped if started.elapsed() < timeout => continue,
                CallbackResult::Skipped => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out waiting for a frame from the Windows camera",
                    ));
                }
            }
        };
        self.sequence = self.sequence.saturating_add(1);
        Ok(CapturedFrame {
            image,
            received_at: Instant::now(),
            sequence: self.sequence,
            read_duration: started.elapsed(),
        })
    }
}

impl FrameSource for MediaFoundationStream {
    fn read(&mut self) -> io::Result<CapturedFrame> {
        let timeout = if self.first_read {
            self.first_read = false;
            FIRST_FRAME_TIMEOUT
        } else {
            FRAME_TIMEOUT
        };
        self.read_with_timeout(timeout)
    }

    fn dimensions(&self) -> (i32, i32) {
        self.dimensions
    }
}

impl Drop for MediaFoundationStream {
    fn drop(&mut self) {
        *lock(&self.state.stopping) = true;
        let _ = unsafe {
            self.reader
                .Flush(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
        };
    }
}

fn enumerate_device_activation(
    index: usize,
    expected_link: Option<&str>,
) -> io::Result<IMFActivate> {
    let _com = ComApartment::initialize()?;
    let _mf = MfRuntime::acquire()?;
    let mut attributes = None;
    unsafe { MFCreateAttributes(&mut attributes, 1) }.map_err(mf_error)?;
    let attributes = attributes
        .ok_or_else(|| io::Error::other("Media Foundation returned no device attributes"))?;
    unsafe {
        attributes.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )
    }
    .map_err(mf_error)?;
    let activations = enumerate_activations(&attributes)?;
    for (position, activation) in activations.into_iter().enumerate() {
        let Some(activation) = activation else {
            continue;
        };
        let matches = if let Some(expected_link) = expected_link {
            allocated_string(
                &activation,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            )
            .is_ok_and(|link| link == expected_link)
        } else {
            position == index
        };
        if matches {
            return Ok(activation);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("camera {index} is no longer available"),
    ))
}

fn copy_rgb32(bytes: &[u8], dimensions: (i32, i32), stride: i32) -> Result<Mat, String> {
    let (width, height) = dimensions;
    if width <= 0 || height <= 0 || stride == 0 {
        return Err("invalid Media Foundation frame geometry".into());
    }
    let row_bytes = usize::try_from(width)
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or_else(|| "camera frame dimensions overflow".to_owned())?;
    let stride_abs = usize::try_from(stride.unsigned_abs())
        .map_err(|_| "camera frame stride overflow".to_owned())?;
    if stride_abs < row_bytes {
        return Err("camera frame stride is smaller than its pixel row".into());
    }
    let required = stride_abs
        .checked_mul(height as usize - 1)
        .and_then(|rows| rows.checked_add(row_bytes))
        .ok_or_else(|| "camera frame buffer size overflow".to_owned())?;
    if bytes.len() < required {
        return Err(format!(
            "camera frame buffer is truncated: expected at least {required} bytes, got {}",
            bytes.len()
        ));
    }
    let mut image = Mat::new_rows_cols_with_default(height, width, core::CV_8UC3, Scalar::all(0.0))
        .map_err(|error| error.to_string())?;
    let destination = image.data_bytes_mut().map_err(|error| error.to_string())?;
    for y in 0..height as usize {
        let source_y = if stride < 0 {
            height as usize - 1 - y
        } else {
            y
        };
        let source_start = source_y * stride_abs;
        let target_start = y * width as usize * 3;
        for x in 0..width as usize {
            let source = source_start + x * 4;
            let target = target_start + x * 3;
            destination[target..target + 3].copy_from_slice(&bytes[source..source + 3]);
        }
    }
    Ok(image)
}

fn mf_error(error: windows::core::Error) -> io::Error {
    if error.code() == E_ACCESSDENIED {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Windows denied access to this camera; check Settings > Privacy & security > Camera and any organization camera policy",
        )
    } else {
        io::Error::other(format!("Media Foundation: {error}"))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_rgb32_to_owned_bgr_and_discards_padding() {
        let source = [1, 2, 3, 99, 4, 5, 6, 99, 7, 8, 9, 99, 10, 11, 12, 99];
        let image = copy_rgb32(&source, (1, 2), 8).unwrap();
        assert_eq!(image.rows(), 2);
        assert_eq!(image.cols(), 1);
        assert_eq!(image.data_bytes().unwrap(), [1, 2, 3, 7, 8, 9]);
    }

    #[test]
    fn accepts_a_last_row_without_trailing_stride_padding() {
        let image = copy_rgb32(&[1, 2, 3, 99], (1, 1), 8).unwrap();
        assert_eq!(image.data_bytes().unwrap(), [1, 2, 3]);
    }

    #[test]
    fn supports_negative_stride_and_rejects_invalid_buffers() {
        let source = [7, 8, 9, 99, 1, 2, 3, 99];
        let image = copy_rgb32(&source, (1, 2), -4).unwrap();
        assert_eq!(image.data_bytes().unwrap(), [1, 2, 3, 7, 8, 9]);
        assert!(copy_rgb32(&[1, 2, 3], (1, 1), 4).is_err());
        assert!(copy_rgb32(&[0; 8], (1, 1), 3).is_err());
    }
}
