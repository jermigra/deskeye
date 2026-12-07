use super::*;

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
    worker.capture.set_recovery_warning_active_for_test(true);
    worker.state.warnings.activity = Some("activity unavailable".into());
    worker.state.warnings.history = Some("history unavailable".into());
    worker.state.warnings.motion = Some("motion analysis failed".into());

    let mut submitted = current;
    submitted.camera.device_index = Some(4);
    worker.apply_config(43, submitted);

    assert!(worker.state.position.is_none());
    assert!(worker.state.warnings.camera.is_none());
    assert!(!worker.state.warnings.camera_missed_movement);
    assert!(!worker.capture.recovery_warning_active());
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
    worker
        .capture
        .set_unavailable_since_for_test(unavailable_since);
    worker.capture.set_recovery_warning_pending_for_test(true);
    worker.set_warning(
        crate::monitor::WarningCategory::Camera,
        Some("camera capture failed: device read error".into()),
    );

    worker.set_capture_available(true, unavailable_since + Duration::from_secs(2), unix_now());
    assert!(worker.state.warnings.camera_missed_movement);
    assert!(worker.state.warnings.camera.is_none());

    worker.set_warning(
        crate::monitor::WarningCategory::Motion,
        Some("motion analysis failed: temporary test error".into()),
    );
    worker.set_warning(
        crate::monitor::WarningCategory::Activity,
        Some("activity detection unavailable: test".into()),
    );
    worker.set_warning(
        crate::monitor::WarningCategory::History,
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
    worker.state.activity = crate::monitor::ActivityStatus::Active;
    worker.state.camera_connected = true;
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.state.position_since = Some(Instant::now());
    worker.capture.set_recovery_warning_active_for_test(true);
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
    assert!(!worker.capture.recovery_warning_active());

    worker.capture.set_recovery_warning_active_for_test(true);
    worker.state.warnings.camera_missed_movement = true;
    worker.handle_command(RuntimeCommand::SetInitialPosition(
        crate::domain::DeskPosition::Sitting,
    ));
    assert_eq!(
        worker.state.position,
        Some(crate::domain::DeskPosition::Sitting)
    );
    assert!(!worker.state.warnings.camera_missed_movement);
    assert!(!worker.capture.recovery_warning_active());

    worker.state.warnings.activity = Some("activity detection unavailable".into());
    worker.handle_command(RuntimeCommand::FlipPosition);
    assert_eq!(
        worker.state.warnings.activity.as_deref(),
        Some("activity detection unavailable")
    );
}

#[test]
fn camera_recovery_warning_expires_after_ten_seconds() {
    let (_tx, commands) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        commands,
        events,
    );
    worker.capture.set_recovery_warning_pending_for_test(true);

    let recovered_at = Instant::now();
    worker.set_capture_available(true, recovered_at, unix_now());
    assert!(worker.state.warnings.camera_missed_movement);

    worker.expire_camera_recovery_warning(
        recovered_at + super::super::super::capture::CAMERA_RECOVERY_WARNING_TIMEOUT
            - Duration::from_millis(1),
    );
    assert!(worker.state.warnings.camera_missed_movement);

    worker.expire_camera_recovery_warning(
        recovered_at + super::super::super::capture::CAMERA_RECOVERY_WARNING_TIMEOUT,
    );
    assert!(!worker.state.warnings.camera_missed_movement);
    assert!(!worker.capture.recovery_warning_active());
}
