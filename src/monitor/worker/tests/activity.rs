use super::*;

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
    worker.state.activity = crate::monitor::ActivityStatus::Active;
    for (result, expected) in [
        (
            Ok(Duration::from_secs(300)),
            crate::monitor::ActivityStatus::Inactive,
        ),
        (Ok(Duration::ZERO), crate::monitor::ActivityStatus::Active),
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
        crate::monitor::ActivityStatus::Unavailable(_)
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
        crate::monitor::ActivityStatus::Unavailable(_)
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
    assert_eq!(
        worker.state.activity,
        crate::monitor::ActivityStatus::Active
    );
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
                    category: crate::monitor::WarningCategory::Activity,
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
        crate::monitor::ActivityStatus::Unavailable(_)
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
        crate::monitor::ActivityStatus::Inactive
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
        crate::monitor::ActivityStatus::Unavailable(_)
    ));
    assert!(worker.state.timer_paused);
    assert_eq!(worker.state.paused_position_elapsed, None);
    assert_eq!(worker.history.session_id(), None);

    let inactive_recovery_at = inactive_at + Duration::from_secs(20);
    worker.apply_activity_sample(idle, inactive_recovery_at, inactive_wall + 20);
    assert_eq!(
        worker.state.activity,
        crate::monitor::ActivityStatus::Inactive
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
    assert_eq!(
        worker.state.activity,
        crate::monitor::ActivityStatus::Active
    );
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
