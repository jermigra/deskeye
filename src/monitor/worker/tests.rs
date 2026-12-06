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
    notifications::{ActionHandler, NotificationAction, Notifier, ReminderNotification},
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

#[test]
fn capture_watchdog_times_out_at_five_seconds_from_start_or_last_frame() {
    let started_at = Instant::now();
    assert!(!capture_has_timed_out(
        started_at,
        None,
        started_at + Duration::from_millis(4_999)
    ));
    assert!(capture_has_timed_out(
        started_at,
        None,
        started_at + CAMERA_NO_FRAME_TIMEOUT
    ));

    let last_frame_at = started_at + Duration::from_secs(20);
    assert!(!capture_has_timed_out(
        started_at,
        Some(last_frame_at),
        last_frame_at + Duration::from_millis(4_999)
    ));
    assert!(capture_has_timed_out(
        started_at,
        Some(last_frame_at),
        last_frame_at + CAMERA_NO_FRAME_TIMEOUT
    ));
}

#[test]
fn capture_outage_pauses_position_history_and_reminder_time_then_recovers_with_warning() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    worker
        .history
        .set_store_for_test(HistoryStore::open(":memory:".into()).unwrap());
    let base = Instant::now();
    let history_start = unix_now() - 100;
    worker.state.activity = super::super::ActivityStatus::Active;
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.state.position_since = Some(base);
    worker.start_history_session(crate::domain::DeskPosition::Sitting, history_start);
    worker.sitting_reminder.since = Some(base);
    worker.sitting_reminder.snoozed_until = Some(base + Duration::from_secs(40));
    worker.state.sitting_reminder_active = true;
    worker.sitting_reminder.notified = true;

    let outage_at = base + Duration::from_secs(10);
    worker.capture.recovery_warning_pending = true;
    worker.set_capture_available(false, outage_at, history_start + 10);
    assert!(worker.state.timer_paused);
    assert_eq!(
        worker.state.position,
        Some(crate::domain::DeskPosition::Sitting)
    );
    assert!(worker.state.position_since.is_none());
    assert_eq!(
        worker
            .state
            .position_elapsed(outage_at + Duration::from_secs(600)),
        Some(Duration::from_secs(10))
    );
    assert!(worker.state.sitting_reminder_active);

    worker.update_sitting_reminder(outage_at + Duration::from_secs(600));
    assert_eq!(worker.sitting_reminder.since, Some(base));
    assert_eq!(
        worker.sitting_reminder.snoozed_until,
        Some(base + Duration::from_secs(40))
    );

    let recovered_at = base + Duration::from_secs(30);
    worker.set_capture_available(true, recovered_at, history_start + 30);
    assert!(!worker.state.timer_paused);
    assert_eq!(
        worker.state.position_since,
        Some(recovered_at - Duration::from_secs(10))
    );
    assert_eq!(
        worker
            .state
            .position_elapsed(recovered_at + Duration::from_secs(5)),
        Some(Duration::from_secs(15))
    );
    assert_eq!(
        worker.state.position,
        Some(crate::domain::DeskPosition::Sitting)
    );
    assert_eq!(
        worker.sitting_reminder.since,
        Some(base + Duration::from_secs(20))
    );
    assert_eq!(
        worker.sitting_reminder.snoozed_until,
        Some(base + Duration::from_secs(60))
    );
    assert!(worker.state.warnings.camera_missed_movement);

    worker.set_capture_available(
        true,
        recovered_at + Duration::from_secs(10),
        history_start + 40,
    );
    assert!(worker.state.warnings.camera_missed_movement);

    let history = worker.history.store().unwrap();
    let total: u64 = history
        .dates(365)
        .unwrap()
        .into_iter()
        .map(|date| history.summary(date).unwrap().sitting_seconds)
        .sum();
    assert_eq!(total, 10, "history must not include the capture outage");
}

#[test]
fn startup_stall_is_reported_and_same_worker_recovers_when_read_resumes() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    let gates = Arc::new((Mutex::new(vec![false, false]), Condvar::new()));
    let _release_reads_on_drop = ReleaseGatedReads(Arc::clone(&gates));
    worker.capture.backend = Arc::new(GatedCamera(Arc::clone(&gates)));
    worker.config.camera.device_index = Some(4);
    worker.start_camera_worker();
    wait_for_capture(&worker, |status| status.connected);

    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.capture.started_at = Some(Instant::now() - CAMERA_NO_FRAME_TIMEOUT);
    worker.capture.next_frame_at = Instant::now();
    worker.process_due_camera();
    assert!(!worker.state.camera_connected);
    assert!(worker.state.timer_paused);
    assert_eq!(
        worker.state.position,
        Some(crate::domain::DeskPosition::Sitting)
    );
    assert_eq!(
        worker.state.warnings.camera.as_deref(),
        Some(CAMERA_STALE_WARNING)
    );

    release_read(&gates, 0);
    wait_for_capture(&worker, |status| {
        status.received_frames > 0 && status.running
    });
    worker.capture.next_frame_at = Instant::now();
    worker.process_due_camera();
    assert!(worker.state.camera_connected);
    assert!(!worker.state.timer_paused);
    assert_eq!(
        worker.state.position,
        Some(crate::domain::DeskPosition::Sitting)
    );
    assert!(worker.state.warnings.camera_missed_movement);

    release_read(&gates, 1);
    wait_for_capture(&worker, |status| !status.running);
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
        Ok(vec![camera::CameraDevice { index: 4 }])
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
    fn observe(&mut self, _: Instant, _: SystemTime) -> bool {
        false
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
            Ok(vec![camera::CameraDevice { index: 4 }])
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

#[test]
fn camera_discovery_uses_injected_backend_and_reports_errors() {
    for fails in [false, true] {
        let (_tx, commands) = mpsc::channel();
        let (events, received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        worker.capture.backend = Arc::new(RecoveringCamera {
            opens: Arc::new(AtomicUsize::new(0)),
            discovery_fails: fails,
        });
        worker.handle_command(RuntimeCommand::DiscoverCameras);
        let discovery = std::iter::from_fn(|| received.try_recv().ok())
            .find_map(|event| match event {
                RuntimeEvent::CamerasDiscovered(discovery) => Some(discovery),
                _ => None,
            })
            .unwrap();
        if fails {
            assert!(discovery.devices.is_empty());
            assert_eq!(discovery.error.as_deref(), Some("fake discovery failure"));
        } else {
            assert_eq!(discovery.devices, vec![camera::CameraDevice { index: 4 }]);
            assert!(discovery.error.is_none());
        }
    }
}

#[test]
fn runtime_shutdown_completes_with_an_unread_event_backlog() {
    let (commands, command_rx) = mpsc::channel();
    let (events, event_rx) = event_channel();
    for index in 0..32 {
        events.send(RuntimeEvent::WarningChanged {
            category: super::super::WarningCategory::History,
            message: Some(format!("queued warning {index}")),
        });
    }
    let worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        command_rx,
        events,
    );
    let worker = thread::spawn(move || worker.run());
    let mut monitor = MonitorService {
        commands,
        events: event_rx,
        worker: Some(worker),
        instance_lock: None,
    };

    monitor.stop();

    assert!(
        std::iter::from_fn(|| monitor.try_recv().ok())
            .any(|event| matches!(event, RuntimeEvent::Stopped))
    );
}

#[test]
fn runtime_reconnects_camera_after_backend_open_failure() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    let opens = Arc::new(AtomicUsize::new(0));
    worker.capture.backend = Arc::new(RecoveringCamera {
        opens: Arc::clone(&opens),
        discovery_fails: false,
    });
    worker.config.camera.device_index = Some(4);
    worker.start_camera_worker();
    wait_for_capture(&worker, |status| !status.running);
    worker.capture.next_frame_at = Instant::now();
    worker.process_due_camera();
    assert!(worker.capture.worker.is_none());
    assert!(!worker.state.camera_connected);
    assert!(
        worker
            .state
            .warnings
            .camera
            .as_deref()
            .unwrap()
            .contains("fake camera disconnected")
    );
    assert!(worker.capture.next_reconnect_at > Instant::now());
    worker.process_due_camera();
    assert_eq!(opens.load(Ordering::SeqCst), 1);

    worker.capture.next_reconnect_at = Instant::now();
    worker.process_due_camera();
    wait_for_capture(&worker, |status| status.received_frames > 0);
    worker.capture.next_frame_at = Instant::now();
    worker.process_due_camera();
    assert!(worker.state.camera_connected);
    assert!(worker.state.warnings.camera_missed_movement);
    assert_eq!(worker.state.capture.reconnects, 1);
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    worker.capture.next_frame_at = Instant::now();
    worker.process_due_camera();
    assert!(worker.state.warnings.camera_missed_movement);
}

struct ReportSuspend;

impl SuspendDetector for ReportSuspend {
    fn observe(&mut self, _: Instant, _: SystemTime) -> bool {
        true
    }
}

#[test]
fn detected_suspend_closes_history_at_checkpoint_and_starts_a_new_interval() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    worker
        .history
        .set_store_for_test(HistoryStore::open(":memory:".into()).unwrap());
    worker
        .history
        .set_suspend_detector_for_test(Box::new(ReportSuspend));
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    let start = unix_now() - 120;
    worker.start_history_session(crate::domain::DeskPosition::Sitting, start);
    let previous_session = worker.history.session_id().unwrap();
    worker
        .history
        .store_mut()
        .unwrap()
        .checkpoint_session(previous_session, start + 20)
        .unwrap();
    worker.history.set_last_checkpoint(start + 20);

    worker.sync_history_activity(Duration::ZERO, Instant::now(), unix_now());
    assert_ne!(worker.history.session_id().unwrap(), previous_session);
    let history = worker.history.store().unwrap();
    let total: u64 = history
        .dates(365)
        .unwrap()
        .into_iter()
        .map(|date| history.summary(date).unwrap().sitting_seconds)
        .sum();
    assert_eq!(total, 20, "the resumed gap must not enter history");
    assert!(worker.history.last_checkpoint() >= start + 120);
}

#[test]
fn reached_standing_goal_is_persisted_and_announced_only_once() {
    let (_commands, command_rx) = mpsc::channel();
    let (events, received) = event_channel();
    let mut config = AppConfig::default();
    config.user.daily_standing_goal_minutes = 1;
    let mut worker = test_worker(
        config,
        ConfigStore::new("unused.toml".into()),
        command_rx,
        events,
    );
    let date = chrono::Local::now().date_naive();
    let start = chrono::Local
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .unwrap()
        .timestamp();
    let mut history = HistoryStore::open(":memory:".into()).unwrap();
    history
        .record_interval(
            crate::domain::DeskPosition::Standing,
            start + 10,
            start + 100,
        )
        .unwrap();
    worker.history.set_store_for_test(history);
    let _ = std::iter::from_fn(|| received.try_recv().ok()).collect::<Vec<_>>();

    worker.check_standing_goal();
    worker.check_standing_goal();

    let achievements = worker.history.store().unwrap().goal_achievements().unwrap();
    assert_eq!(achievements.len(), 1);
    assert_eq!(achievements[0].date, date);
    assert_eq!(achievements[0].goal_minutes, 1);
    assert_eq!(achievements[0].achieved_at_unix, start + 70);
    let goal_events = std::iter::from_fn(|| received.try_recv().ok())
        .filter_map(|event| match event {
            RuntimeEvent::GoalAchieved(achievement) => Some(achievement),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(goal_events, achievements);
}

struct DeferredNotifier {
    fail: bool,
    action: Mutex<Option<ActionHandler>>,
}

impl Notifier for DeferredNotifier {
    fn show(&self, _: ReminderNotification, action: ActionHandler) -> io::Result<()> {
        if self.fail {
            Err(io::Error::other("fake delivery failure"))
        } else {
            *self.action.lock().unwrap() = Some(action);
            Ok(())
        }
    }
}

#[test]
fn notification_failure_preserves_banner_and_late_snooze_is_validated() {
    let (commands, command_rx) = mpsc::channel();
    let (events, received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        command_rx,
        events,
    );
    let now = Instant::now();
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.sitting_reminder.since = Some(now);
    worker.update_sitting_reminder(now + Duration::from_secs(45 * 60));
    let request = std::iter::from_fn(|| received.try_recv().ok())
        .find_map(|event| match event {
            RuntimeEvent::ReminderNotificationRequested {
                reminder_id,
                snooze_minutes,
            } => Some(ReminderNotification {
                reminder_id,
                snooze_minutes,
            }),
            _ => None,
        })
        .unwrap();

    let failed = DeferredNotifier {
        fail: true,
        action: Mutex::new(None),
    };
    assert!(crate::notifications::show_with_notifier(&failed, commands.clone(), request).is_err());
    assert!(worker.state.sitting_reminder_active);
    assert!(worker.commands.try_recv().is_err());

    let notifier = DeferredNotifier {
        fail: false,
        action: Mutex::new(None),
    };
    crate::notifications::show_with_notifier(&notifier, commands, request).unwrap();
    let callback = notifier.action.lock().unwrap().take().unwrap();
    callback(NotificationAction::Snooze);
    let command = worker.commands.try_recv().unwrap();
    worker.handle_command(command);
    assert!(worker.sitting_reminder.snoozed_until.is_some());
    assert!(worker.state.sitting_reminder_active);

    worker.clear_sitting_reminder();
    callback(NotificationAction::Snooze);
    let command = worker.commands.try_recv().unwrap();
    worker.handle_command(command);
    assert!(worker.sitting_reminder.snoozed_until.is_none());
    assert!(!worker.state.sitting_reminder_active);
}

struct FakeActivity(io::Result<Duration>);

impl ActivitySource for FakeActivity {
    fn idle_duration(&mut self) -> io::Result<Duration> {
        std::mem::replace(&mut self.0, Ok(Duration::ZERO))
    }
}

#[test]
fn activity_polling_handles_idle_active_and_provider_failure() {
    let (_tx, rx) = mpsc::channel();
    let (events, _rx) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new(std::env::temp_dir().join("unused-activity-test.toml")),
        rx,
        events,
    );
    worker.state.activity = super::super::ActivityStatus::Active;
    for (result, expected) in [
        (
            Ok(Duration::from_secs(300)),
            super::super::ActivityStatus::Inactive,
        ),
        (Ok(Duration::ZERO), super::super::ActivityStatus::Active),
    ] {
        worker
            .activity
            .set_source_for_test(Box::new(FakeActivity(result)));
        worker.activity.set_due_for_test(Instant::now());
        worker.process_due_activity();
        assert_eq!(worker.state.activity, expected);
    }
    worker
        .activity
        .set_source_for_test(Box::new(FakeActivity(Err(io::Error::other(
            "lost activity",
        )))));
    worker.activity.set_due_for_test(Instant::now());
    worker.process_due_activity();
    assert!(!worker.activity.is_connected());
    assert!(matches!(
        worker.state.activity,
        super::super::ActivityStatus::Unavailable(_)
    ));
}

#[test]
fn startup_activity_unavailability_retries_and_restarts_eligibility_without_backfill() {
    let (_tx, commands) = mpsc::channel();
    let (events, received) = event_channel();
    let attempts = Arc::new(AtomicUsize::new(0));
    let factory_attempts = Arc::clone(&attempts);
    let mut worker = worker_with_activity_factory(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
        Box::new(
            move || match factory_attempts.fetch_add(1, Ordering::SeqCst) {
                0 => Err(io::Error::other("activity source missing at startup")),
                1 => Err(io::Error::other("activity source still missing")),
                _ => Ok(Box::new(FakeActivity(Ok(Duration::ZERO))) as Box<dyn ActivitySource>),
            },
        ),
    );
    worker
        .history
        .set_store_for_test(HistoryStore::open(":memory:".into()).unwrap());
    worker.config.user.sitting_reminder_minutes = 1;
    worker.state.camera_connected = true;
    worker.handle_command(RuntimeCommand::SetInitialPosition(
        crate::domain::DeskPosition::Sitting,
    ));

    assert!(matches!(
        worker.state.activity,
        super::super::ActivityStatus::Unavailable(_)
    ));
    assert!(worker.state.timer_paused);
    assert_eq!(worker.state.position_since, None);
    assert_eq!(worker.history.session_id(), None);
    assert_eq!(worker.sitting_reminder.since, None);
    worker.update_sitting_reminder(Instant::now() + Duration::from_secs(3_600));
    assert!(!worker.state.sitting_reminder_active);
    assert_eq!(worker.sitting_reminder.since, None);

    worker.activity.set_due_for_test(Instant::now());
    worker.process_due_activity();
    assert!(!worker.activity.is_connected());
    assert!(worker.activity.deadline() > Instant::now());
    assert_eq!(
        worker.activity.retry_delay_for_test(),
        Duration::from_secs(4)
    );

    worker.activity.set_due_for_test(Instant::now());
    worker.process_due_activity();
    assert!(worker.activity.is_connected());
    assert!(
        worker.state.timer_paused,
        "a source handle alone is not an active sample"
    );

    let recovered_at = Instant::now() + Duration::from_secs(30);
    let recovered_wall = unix_now() + 30;
    worker.apply_activity_sample(Duration::ZERO, recovered_at, recovered_wall);
    assert_eq!(worker.state.activity, super::super::ActivityStatus::Active);
    assert!(!worker.state.timer_paused);
    assert_eq!(worker.state.position_since, Some(recovered_at));
    assert_eq!(
        worker
            .state
            .position_elapsed(recovered_at + Duration::from_secs(20)),
        Some(Duration::from_secs(20))
    );
    assert_eq!(worker.sitting_reminder.since, Some(recovered_at));
    assert!(!worker.state.sitting_reminder_active);
    assert!(worker.history.session_id().is_some());

    worker.update_sitting_reminder(recovered_at + Duration::from_secs(59));
    assert!(!worker.state.sitting_reminder_active);
    worker.update_sitting_reminder(recovered_at + Duration::from_secs(60));
    assert!(worker.state.sitting_reminder_active);

    let emitted_events = std::iter::from_fn(|| received.try_recv().ok()).collect::<Vec<_>>();
    let warnings = emitted_events
        .iter()
        .filter(|event| {
            matches!(event, RuntimeEvent::WarningChanged {
                    category: super::super::WarningCategory::Activity,
                    message: Some(message),
                } if message.contains("activity source missing"))
        })
        .count();
    assert_eq!(warnings, 1, "retry failures must not flood warning events");
    assert!(worker.activity.retry_delay_for_test() <= ACTIVITY_RETRY_MAX);
}

#[test]
fn activity_failure_freezes_display_and_history_then_restarts_timer_and_reminder() {
    let (_tx, commands) = mpsc::channel();
    let (events, received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    worker
        .history
        .set_store_for_test(HistoryStore::open(":memory:".into()).unwrap());
    worker.config.user.sitting_reminder_minutes = 1;
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    let position_started = Instant::now() - Duration::from_secs(60);
    worker.state.position_since = Some(position_started);
    let history_started = unix_now() - 100;
    worker.start_history_session(crate::domain::DeskPosition::Sitting, history_started);
    worker.sitting_reminder.since = Some(position_started);
    worker.sitting_reminder.snoozed_until = Some(position_started + Duration::from_secs(120));
    worker.state.sitting_reminder_active = true;
    worker.state.sitting_reminder_id = 42;
    worker.sitting_reminder.id = 42;
    worker.sitting_reminder.notified = true;

    let last_good_at = position_started + Duration::from_secs(40);
    let last_good_wall = history_started + 20;
    worker.apply_activity_sample(Duration::ZERO, last_good_at, last_good_wall);
    let failed_at = last_good_at + Duration::from_secs(25);
    worker.handle_activity_failure(
        io::Error::other("activity provider disconnected"),
        failed_at,
        last_good_wall + 25,
    );

    assert!(matches!(
        worker.state.activity,
        super::super::ActivityStatus::Unavailable(_)
    ));
    assert!(worker.state.timer_paused);
    assert_eq!(worker.state.position_since, None);
    assert_eq!(
        worker
            .state
            .position_elapsed(failed_at + Duration::from_secs(600)),
        Some(Duration::from_secs(40)),
        "activity detection and retry gaps must not accrue position time"
    );
    assert_eq!(worker.history.session_id(), None);
    assert_eq!(worker.history.last_checkpoint(), last_good_wall);
    let history = worker.history.store().unwrap();
    let total: u64 = history
        .dates(365)
        .unwrap()
        .into_iter()
        .map(|date| history.summary(date).unwrap().sitting_seconds)
        .sum();
    assert_eq!(total, 20, "history must end at the last successful check");
    assert!(!worker.state.sitting_reminder_active);
    assert_ne!(worker.state.sitting_reminder_id, 42);
    assert_eq!(worker.sitting_reminder.since, None);
    assert_eq!(worker.sitting_reminder.snoozed_until, None);
    assert!(!worker.sitting_reminder.notified);
    worker.handle_command(RuntimeCommand::SnoozeReminder { reminder_id: 42 });
    assert_eq!(worker.sitting_reminder.snoozed_until, None);
    worker.update_sitting_reminder(failed_at + Duration::from_secs(600));
    assert!(!worker.state.sitting_reminder_active);
    assert_eq!(worker.sitting_reminder.since, None);
    assert!(
        std::iter::from_fn(|| received.try_recv().ok())
            .all(|event| !matches!(event, RuntimeEvent::ReminderNotificationRequested { .. })),
        "no reminder notification should remain eligible during an outage"
    );

    let recovered_at = failed_at + Duration::from_secs(30);
    worker.apply_activity_sample(Duration::ZERO, recovered_at, last_good_wall + 55);
    assert_eq!(worker.state.position_since, Some(recovered_at));
    assert_eq!(
        worker.state.position_elapsed(recovered_at),
        Some(Duration::ZERO)
    );
    assert_eq!(worker.sitting_reminder.since, Some(recovered_at));
    assert_eq!(worker.sitting_reminder.snoozed_until, None);
    assert!(!worker.state.sitting_reminder_active);
    assert_eq!(
        worker
            .state
            .position_elapsed(recovered_at + Duration::from_secs(10)),
        Some(Duration::from_secs(10))
    );
    worker.update_sitting_reminder(recovered_at + Duration::from_secs(59));
    assert!(!worker.state.sitting_reminder_active);
    worker.update_sitting_reminder(recovered_at + Duration::from_secs(60));
    assert!(worker.state.sitting_reminder_active);
    assert!(worker.activity.deadline() > Instant::now());
}

#[test]
fn inactive_activity_failure_recovers_only_after_a_successful_sample() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    worker
        .history
        .set_store_for_test(HistoryStore::open(":memory:".into()).unwrap());
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.state.position_since = Some(Instant::now() - Duration::from_secs(90));
    let inactive_at = Instant::now();
    let inactive_wall = unix_now();
    let idle = Duration::from_secs(worker.config.activity.inactivity_timeout);
    worker.apply_activity_sample(idle, inactive_at, inactive_wall);
    assert_eq!(
        worker.state.activity,
        super::super::ActivityStatus::Inactive
    );
    assert!(worker.state.timer_paused);
    assert_eq!(worker.state.paused_position_elapsed, None);
    assert_eq!(worker.history.session_id(), None);
    assert!(!worker.state.sitting_reminder_active);

    worker.handle_activity_failure(
        io::Error::other("activity provider disconnected while inactive"),
        inactive_at + Duration::from_secs(5),
        inactive_wall + 5,
    );
    assert!(matches!(
        worker.state.activity,
        super::super::ActivityStatus::Unavailable(_)
    ));
    assert!(worker.state.timer_paused);
    assert_eq!(worker.state.paused_position_elapsed, None);
    assert_eq!(worker.history.session_id(), None);

    let inactive_recovery_at = inactive_at + Duration::from_secs(20);
    worker.apply_activity_sample(idle, inactive_recovery_at, inactive_wall + 20);
    assert_eq!(
        worker.state.activity,
        super::super::ActivityStatus::Inactive
    );
    assert!(worker.state.timer_paused);
    assert_eq!(
        worker.state.position_elapsed(inactive_recovery_at),
        Some(Duration::ZERO)
    );
    assert_eq!(worker.history.session_id(), None);
    assert!(!worker.state.sitting_reminder_active);

    let active_at = inactive_recovery_at + Duration::from_secs(10);
    worker.apply_activity_sample(Duration::ZERO, active_at, inactive_wall + 30);
    assert_eq!(worker.state.activity, super::super::ActivityStatus::Active);
    assert!(!worker.state.timer_paused);
    assert_eq!(worker.state.position_since, Some(active_at));
    assert!(worker.history.session_id().is_some());
    assert_eq!(worker.sitting_reminder.since, Some(active_at));
}

#[test]
fn activity_provider_retry_backoff_is_capped() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    worker
        .activity
        .set_retry_delay_for_test(Duration::from_secs(32));
    let first_retry = Instant::now();
    worker.activity.schedule_retry_for_test(first_retry);
    assert_eq!(
        worker.activity.deadline(),
        first_retry + Duration::from_secs(32)
    );
    assert_eq!(worker.activity.retry_delay_for_test(), ACTIVITY_RETRY_MAX);

    let second_retry = worker.activity.deadline();
    worker.activity.schedule_retry_for_test(second_retry);
    assert_eq!(
        worker.activity.deadline(),
        second_retry + ACTIVITY_RETRY_MAX
    );
    assert_eq!(worker.activity.retry_delay_for_test(), ACTIVITY_RETRY_MAX);
}

#[test]
fn config_apply_rejects_invalid_values_before_persisting() {
    let temp = std::env::temp_dir().join(format!("deskeye-monitor-{}.toml", std::process::id()));
    let (command_tx, command_rx) = mpsc::channel();
    let (event_tx, _event_rx) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new(temp.clone()),
        command_rx,
        event_tx,
    );
    let mut invalid = AppConfig::default();
    invalid.camera.processing_fps = 0;
    worker.apply_config(17, invalid.clone());
    assert_eq!(worker.config.camera.processing_fps, 2);
    assert!(!temp.exists());
    assert!(
        std::iter::from_fn(|| _event_rx.try_recv().ok()).any(|event| matches!(
            event,
            RuntimeEvent::ConfigurationRejected { request_id: 17, config, .. }
                if config == invalid
        ))
    );
    drop(command_tx);
}

#[test]
fn camera_selection_config_acknowledges_request_and_exact_submitted_config() {
    let temp = std::env::temp_dir().join(format!(
        "deskeye-camera-selection-{}-{}.toml",
        std::process::id(),
        unix_now()
    ));
    let (_command_tx, command_rx) = mpsc::channel();
    let (event_tx, event_rx) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new(temp.clone()),
        command_rx,
        event_tx,
    );
    let mut submitted = AppConfig::default();
    submitted.camera.device_index = Some(7);
    worker.apply_config(42, submitted.clone());

    assert!(
        std::iter::from_fn(|| event_rx.try_recv().ok()).any(|event| matches!(
            event,
            RuntimeEvent::ConfigurationApplied { request_id: 42, config }
                if config == submitted
        ))
    );
    assert_eq!(worker.config, submitted);
    assert_eq!(worker.state.camera_index, Some(7));
    let _ = std::fs::remove_file(temp);
}

#[test]
fn changing_camera_clears_only_the_previous_camera_recovery_warnings() {
    let temp = std::env::temp_dir().join(format!(
        "deskeye-camera-warning-reset-{}-{}.toml",
        std::process::id(),
        unix_now()
    ));
    let (_command_tx, command_rx) = mpsc::channel();
    let (event_tx, _event_rx) = event_channel();
    let mut current = AppConfig::default();
    current.camera.device_index = Some(3);
    let mut worker = test_worker(
        current.clone(),
        ConfigStore::new(temp.clone()),
        command_rx,
        event_tx,
    );
    worker.state.camera_index = Some(3);
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.state.warnings.camera = Some("old camera failed".into());
    worker.state.warnings.camera_missed_movement = true;
    worker.capture.recovery_warning_active = true;
    worker.state.warnings.activity = Some("activity unavailable".into());
    worker.state.warnings.history = Some("history unavailable".into());
    worker.state.warnings.motion = Some("motion analysis failed".into());

    let mut submitted = current;
    submitted.camera.device_index = Some(4);
    worker.apply_config(43, submitted);

    assert!(worker.state.position.is_none());
    assert!(worker.state.warnings.camera.is_none());
    assert!(!worker.state.warnings.camera_missed_movement);
    assert!(!worker.capture.recovery_warning_active);
    assert_eq!(
        worker.state.warnings.activity.as_deref(),
        Some("activity unavailable")
    );
    assert_eq!(
        worker.state.warnings.history.as_deref(),
        Some("history unavailable")
    );
    assert_eq!(
        worker.state.warnings.motion.as_deref(),
        Some("motion analysis failed")
    );
    let _ = std::fs::remove_file(temp);
}

#[test]
fn camera_recovery_preserves_independent_typed_warnings() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    let unavailable_since = Instant::now();
    worker.capture.unavailable_since = Some(unavailable_since);
    worker.capture.recovery_warning_pending = true;
    worker.set_warning(
        super::super::WarningCategory::Camera,
        Some("camera capture failed: device read error".into()),
    );

    worker.set_capture_available(true, unavailable_since + Duration::from_secs(2), unix_now());
    assert!(worker.state.warnings.camera_missed_movement);
    assert!(worker.state.warnings.camera.is_none());

    worker.set_warning(
        super::super::WarningCategory::Motion,
        Some("motion analysis failed: temporary test error".into()),
    );
    worker.set_warning(
        super::super::WarningCategory::Activity,
        Some("activity detection unavailable: test".into()),
    );
    worker.set_warning(
        super::super::WarningCategory::History,
        Some("history write failed: test".into()),
    );
    worker.apply_activity_sample(Duration::ZERO, Instant::now(), unix_now());
    assert!(worker.state.warnings.camera_missed_movement);
    assert!(worker.state.warnings.activity.is_none());
    assert!(worker.state.warnings.history.is_some());
    assert!(worker.state.warnings.motion.is_some());

    worker.set_capture_available(
        true,
        unavailable_since + Duration::from_secs(10),
        unix_now(),
    );
    assert!(worker.state.warnings.camera_missed_movement);
    assert!(worker.state.warnings.history.is_some());
    assert!(worker.state.warnings.motion.is_some());
}

#[test]
fn manual_position_correction_acknowledges_only_the_recovery_warning() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    worker.state.activity = super::super::ActivityStatus::Active;
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.state.position_since = Some(Instant::now());
    worker.capture.recovery_warning_active = true;
    worker.state.warnings.camera_missed_movement = true;
    worker.state.warnings.activity = Some("activity detection unavailable".into());
    worker.state.warnings.motion = Some("motion analysis failed".into());

    worker.handle_command(RuntimeCommand::FlipPosition);
    assert_eq!(
        worker.state.position,
        Some(crate::domain::DeskPosition::Standing)
    );
    assert!(!worker.state.warnings.camera_missed_movement);
    assert_eq!(
        worker.state.warnings.activity.as_deref(),
        Some("activity detection unavailable")
    );
    assert_eq!(
        worker.state.warnings.motion.as_deref(),
        Some("motion analysis failed")
    );
    assert!(!worker.capture.recovery_warning_active);

    worker.capture.recovery_warning_active = true;
    worker.state.warnings.camera_missed_movement = true;
    worker.handle_command(RuntimeCommand::SetInitialPosition(
        crate::domain::DeskPosition::Sitting,
    ));
    assert_eq!(
        worker.state.position,
        Some(crate::domain::DeskPosition::Sitting)
    );
    assert!(!worker.state.warnings.camera_missed_movement);
    assert!(!worker.capture.recovery_warning_active);

    worker.state.warnings.activity = Some("activity detection unavailable".into());
    worker.handle_command(RuntimeCommand::FlipPosition);
    assert_eq!(
        worker.state.warnings.activity.as_deref(),
        Some("activity detection unavailable")
    );
}

#[test]
fn sitting_threshold_activates_once_and_standing_clears_reminder() {
    let temp = std::env::temp_dir().join(format!(
        "deskeye-reminder-monitor-{}.toml",
        std::process::id()
    ));
    let (_command_tx, command_rx) = mpsc::channel();
    let (event_tx, event_rx) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new(temp),
        command_rx,
        event_tx,
    );
    let now = Instant::now();
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.state.position_since = Some(now);
    worker.sitting_reminder.since = Some(now);

    worker.update_sitting_reminder(now + Duration::from_secs(45 * 60));
    let reminder_id = worker.state.sitting_reminder_id;
    assert!(worker.state.sitting_reminder_active);
    assert!(
        std::iter::from_fn(|| event_rx.try_recv().ok()).any(|event| matches!(
            event,
            RuntimeEvent::ReminderNotificationRequested { reminder_id: id, .. }
                if id == reminder_id
        ))
    );

    worker.update_sitting_reminder(now + Duration::from_secs(45 * 60 + 10));
    assert!(
        !std::iter::from_fn(|| event_rx.try_recv().ok())
            .any(|event| matches!(event, RuntimeEvent::ReminderNotificationRequested { .. }))
    );

    worker.state.position = Some(crate::domain::DeskPosition::Standing);
    worker.update_sitting_reminder(now + Duration::from_secs(45 * 60 + 20));
    assert!(!worker.state.sitting_reminder_active);
    assert_ne!(worker.state.sitting_reminder_id, reminder_id);
    drop(_command_tx);
}

#[test]
fn snooze_command_requires_the_current_reminder_id() {
    let temp = std::env::temp_dir().join(format!(
        "deskeye-reminder-snooze-{}.toml",
        std::process::id()
    ));
    let (command_tx, command_rx) = mpsc::channel();
    let (event_tx, _event_rx) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new(temp),
        command_rx,
        event_tx,
    );
    worker.state.sitting_reminder_active = true;
    worker.state.sitting_reminder_id = 42;
    worker.sitting_reminder.id = 42;
    worker.sitting_reminder.since = Some(Instant::now());
    worker.handle_command(RuntimeCommand::SnoozeReminder { reminder_id: 41 });
    assert!(worker.sitting_reminder.snoozed_until.is_none());
    worker.handle_command(RuntimeCommand::SnoozeReminder { reminder_id: 42 });
    assert!(worker.sitting_reminder.snoozed_until.is_some());
    drop(command_tx);
}
