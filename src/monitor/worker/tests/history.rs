use super::*;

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
fn windows_resume_excludes_sleep_from_position_and_reminder_timers() {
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
        .set_suspend_detector_for_test(Box::new(ReportWindowsSuspend));
    let resumed = Instant::now();
    worker.state.position = Some(crate::domain::DeskPosition::Sitting);
    worker.state.position_since = Some(resumed - Duration::from_secs(60));
    worker.sitting_reminder.since = Some(resumed - Duration::from_secs(45));
    let resets = worker.state.capture.tracking_resets;

    worker.observe_suspend(resumed, SystemTime::now());

    assert_eq!(
        worker.state.position_since,
        Some(resumed - Duration::from_secs(48))
    );
    assert_eq!(
        worker.sitting_reminder.since,
        Some(resumed - Duration::from_secs(33))
    );
    assert_eq!(worker.state.capture.tracking_resets, resets + 1);
    assert_eq!(
        worker.state.position_elapsed(resumed),
        Some(Duration::from_secs(48))
    );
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

#[test]
fn history_recorder_builds_a_consistent_selected_day_snapshot() {
    let (_commands, command_rx) = mpsc::channel();
    let (events, _received) = event_channel();
    let mut worker = test_worker(
        AppConfig::default(),
        ConfigStore::new("unused.toml".into()),
        command_rx,
        events,
    );
    let local_now = chrono::Local::now();
    let date = local_now.date_naive();
    let now = local_now.timestamp();
    worker
        .history
        .set_store_for_test(HistoryStore::open(":memory:".into()).unwrap());
    worker
        .history
        .store_mut()
        .unwrap()
        .record_interval(crate::domain::DeskPosition::Sitting, now - 60, now)
        .unwrap();

    let snapshot = worker.history.snapshot(Some(date)).unwrap().unwrap();

    assert_eq!(snapshot.today.date, date);
    assert_eq!(snapshot.today.sitting_seconds, 60);
    assert_eq!(snapshot.selected, Some(snapshot.today));
    assert!(snapshot.dates.contains(&date));
    assert_eq!(snapshot.summaries.len(), snapshot.dates.len());
}
