use super::*;
use std::{sync::mpsc, thread};

use super::super::MonitorService;
use std::sync::{
    Condvar, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use crate::osal::{
    activity::ActivitySource,
    camera,
    notifications::{
        ActionHandler, DeliveryErrorHandler, NotificationAction, Notifier, ReminderNotification,
    },
};
use chrono::TimeZone;

fn test_worker(
    config: AppConfig,
    store: ConfigStore,
    commands: Receiver<RuntimeCommand>,
    events: RuntimeEventSender,
) -> Worker {
    let mut worker = Worker::with_sources(
        config,
        store,
        commands,
        events,
        WorkerSources {
            activity_factory: Box::new(|| {
                Ok(Box::new(FakeActivity(Ok(Duration::ZERO))) as Box<dyn ActivitySource>)
            }),
            history: Err(io::Error::other("test history disabled")),
            camera: Arc::new(NoCamera),
            suspend: Box::new(NoSuspend),
        },
    );
    worker.apply_activity_sample(Duration::ZERO, Instant::now(), unix_now());
    worker
}

fn worker_with_activity_factory(
    config: AppConfig,
    store: ConfigStore,
    commands: Receiver<RuntimeCommand>,
    events: RuntimeEventSender,
    activity_factory: ActivitySourceFactory,
) -> Worker {
    Worker::with_sources(
        config,
        store,
        commands,
        events,
        WorkerSources {
            activity_factory,
            history: Err(io::Error::other("test history disabled")),
            camera: Arc::new(NoCamera),
            suspend: Box::new(NoSuspend),
        },
    )
}

struct NoCamera;

struct GatedCamera(Arc<(Mutex<Vec<bool>>, Condvar)>);

struct GatedFrames {
    gates: Arc<(Mutex<Vec<bool>>, Condvar)>,
    reads: usize,
}

struct ReleaseGatedReads(Arc<(Mutex<Vec<bool>>, Condvar)>);

impl Drop for ReleaseGatedReads {
    fn drop(&mut self) {
        release_read(&self.0, 0);
        release_read(&self.0, 1);
    }
}

fn release_read(gates: &Arc<(Mutex<Vec<bool>>, Condvar)>, index: usize) {
    let (released, ready) = &**gates;
    released.lock().unwrap()[index] = true;
    ready.notify_all();
}

fn wait_for_read(gates: &Arc<(Mutex<Vec<bool>>, Condvar)>, index: usize) {
    let (released, ready) = &**gates;
    let mut released = released.lock().unwrap();
    while !released[index] {
        released = ready.wait(released).unwrap();
    }
}

impl CameraBackend for GatedCamera {
    fn available_devices(&self) -> io::Result<Vec<camera::CameraDevice>> {
        Ok(vec![camera::CameraDevice {
            index: 4,
            name: None,
        }])
    }

    fn open(&self, _: i32, _: u32) -> io::Result<Box<dyn camera::FrameSource>> {
        Ok(Box::new(GatedFrames {
            gates: Arc::clone(&self.0),
            reads: 0,
        }))
    }
}

impl camera::FrameSource for GatedFrames {
    fn read(&mut self) -> io::Result<camera::CapturedFrame> {
        if self.reads >= 2 {
            return Err(io::Error::other("test capture completed"));
        }
        wait_for_read(&self.gates, self.reads);
        self.reads += 1;
        Ok(camera::CapturedFrame {
            image: opencv::core::Mat::default(),
            received_at: Instant::now(),
            sequence: 0,
            read_duration: Duration::ZERO,
        })
    }

    fn dimensions(&self) -> (i32, i32) {
        (640, 480)
    }
}

struct NoSuspend;

impl SuspendDetector for NoSuspend {
    fn observe(&mut self, _: Instant, _: SystemTime) -> Option<crate::osal::suspend::SuspendEvent> {
        None
    }
}

impl CameraBackend for NoCamera {
    fn available_devices(&self) -> io::Result<Vec<camera::CameraDevice>> {
        Ok(Vec::new())
    }

    fn open(&self, _: i32, _: u32) -> io::Result<Box<dyn camera::FrameSource>> {
        Err(io::Error::other("test camera unavailable"))
    }
}

struct RecoveringCamera {
    opens: Arc<AtomicUsize>,
    discovery_fails: bool,
}

impl CameraBackend for RecoveringCamera {
    fn available_devices(&self) -> io::Result<Vec<camera::CameraDevice>> {
        if self.discovery_fails {
            Err(io::Error::other("fake discovery failure"))
        } else {
            Ok(vec![camera::CameraDevice {
                index: 4,
                name: None,
            }])
        }
    }

    fn open(&self, index: i32, fps: u32) -> io::Result<Box<dyn camera::FrameSource>> {
        assert_eq!((index, fps), (4, 2));
        if self.opens.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(io::Error::other("fake camera disconnected"));
        }
        Ok(Box::new(ContinuousFrames))
    }
}

struct ContinuousFrames;

impl camera::FrameSource for ContinuousFrames {
    fn read(&mut self) -> io::Result<camera::CapturedFrame> {
        thread::sleep(Duration::from_millis(1));
        Ok(camera::CapturedFrame {
            image: opencv::core::Mat::default(),
            received_at: Instant::now(),
            sequence: 0,
            read_duration: Duration::from_millis(1),
        })
    }

    fn dimensions(&self) -> (i32, i32) {
        (640, 480)
    }
}

fn wait_for_capture(worker: &Worker, condition: impl Fn(&camera::CameraCaptureStatus) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition(&worker.capture.status().unwrap()) {
        assert!(
            Instant::now() < deadline,
            "capture worker did not reach expected status"
        );
        thread::yield_now();
    }
}

struct ReportSuspend;

impl SuspendDetector for ReportSuspend {
    fn observe(&mut self, _: Instant, _: SystemTime) -> Option<crate::osal::suspend::SuspendEvent> {
        Some(crate::osal::suspend::SuspendEvent {
            duration: Duration::from_secs(12),
            monotonic_includes_suspend: false,
        })
    }
}

struct ReportWindowsSuspend;

impl SuspendDetector for ReportWindowsSuspend {
    fn observe(&mut self, _: Instant, _: SystemTime) -> Option<crate::osal::suspend::SuspendEvent> {
        Some(crate::osal::suspend::SuspendEvent {
            duration: Duration::from_secs(12),
            monotonic_includes_suspend: true,
        })
    }
}

struct DeferredNotifier {
    fail: bool,
    action: Mutex<Option<ActionHandler>>,
}

impl Notifier for DeferredNotifier {
    fn show(
        &self,
        _: ReminderNotification,
        action: ActionHandler,
        _on_error: DeliveryErrorHandler,
    ) -> io::Result<()> {
        if self.fail {
            Err(io::Error::other("fake delivery failure"))
        } else {
            *self.action.lock().unwrap() = Some(action);
            Ok(())
        }
    }
}

struct FakeActivity(io::Result<Duration>);

impl ActivitySource for FakeActivity {
    fn idle_duration(&mut self) -> io::Result<Duration> {
        std::mem::replace(&mut self.0, Ok(Duration::ZERO))
    }
}

#[path = "tests/activity.rs"]
mod activity;
#[path = "tests/capture.rs"]
mod capture;
#[path = "tests/configuration.rs"]
mod configuration;
#[path = "tests/history.rs"]
mod history;
#[path = "tests/reminder.rs"]
mod reminder;
