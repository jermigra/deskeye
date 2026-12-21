use super::*;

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
    assert!(
        crate::notifications::show_with_notifier(
            &failed,
            commands.clone(),
            request,
            Box::new(|_| {}),
        )
        .is_err()
    );
    assert!(worker.state.sitting_reminder_active);
    assert!(worker.commands.try_recv().is_err());

    let notifier = DeferredNotifier {
        fail: false,
        action: Mutex::new(None),
    };
    crate::notifications::show_with_notifier(&notifier, commands, request, Box::new(|_| {}))
        .unwrap();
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
