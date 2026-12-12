use super::*;
use crate::monitor::capture::{CAMERA_NO_FRAME_TIMEOUT, capture_has_timed_out};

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
    worker.state.activity = crate::monitor::ActivityStatus::Active;
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.state.position_since = Some(base);
    worker.start_history_session(crate::domain::DeskPosition::Sitting, history_start);
    worker.sitting_reminder.since = Some(base);
    worker.sitting_reminder.snoozed_until = Some(base + Duration::from_secs(40));
    worker.state.sitting_reminder_active = true;
    worker.sitting_reminder.notified = true;

    let outage_at = base + Duration::from_secs(10);
    worker.capture.set_recovery_warning_pending_for_test(true);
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
    worker
        .capture
        .set_backend_for_test(Arc::new(GatedCamera(Arc::clone(&gates))));
    worker.config.camera.device_index = Some(4);
    worker.start_camera_worker();
    wait_for_capture(&worker, |status| status.connected);

    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker
        .capture
        .set_started_at_for_test(Instant::now() - CAMERA_NO_FRAME_TIMEOUT);
    worker.capture.make_frame_due_for_test();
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
    worker.capture.make_frame_due_for_test();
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
        worker
            .capture
            .set_backend_for_test(Arc::new(RecoveringCamera {
                opens: Arc::new(AtomicUsize::new(0)),
                discovery_fails: fails,
            }));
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
            assert_eq!(
                discovery.devices,
                vec![camera::CameraDevice {
                    index: 4,
                    name: None,
                }]
            );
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
            category: crate::monitor::WarningCategory::History,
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
    worker
        .capture
        .set_backend_for_test(Arc::new(RecoveringCamera {
            opens: Arc::clone(&opens),
            discovery_fails: false,
        }));
    worker.config.camera.device_index = Some(4);
    worker.start_camera_worker();
    wait_for_capture(&worker, |status| !status.running);
    worker.capture.make_frame_due_for_test();
    worker.process_due_camera();
    assert!(!worker.capture.has_worker());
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
    assert!(worker.capture.reconnect_is_scheduled());
    worker.process_due_camera();
    assert_eq!(opens.load(Ordering::SeqCst), 1);

    worker.capture.make_reconnect_due_for_test();
    worker.process_due_camera();
    wait_for_capture(&worker, |status| status.received_frames > 0);
    worker.capture.make_frame_due_for_test();
    worker.process_due_camera();
    assert!(worker.state.camera_connected);
    assert!(worker.state.warnings.camera_missed_movement);
    assert_eq!(worker.state.capture.reconnects, 1);
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    worker.capture.make_frame_due_for_test();
    worker.process_due_camera();
    assert!(worker.state.warnings.camera_missed_movement);
}
