//! Desktop notification delivery for sitting reminders.

use std::{sync::mpsc::Sender, thread};

use notify_rust::{Notification, Timeout};

use crate::runtime::commands::RuntimeCommand;

/// Deliver a Linux desktop notification without blocking the terminal UI.
///
/// Notification action support varies by desktop environment. When supported,
/// the Snooze action sends a tokenized command back to the monitor runtime.
pub fn show_sitting_reminder(
    commands: Sender<RuntimeCommand>,
    reminder_id: u64,
    snooze_minutes: u64,
) {
    let _ = thread::Builder::new()
        .name("deskeye-notification".into())
        .spawn(move || {
            let snooze_label = format!("Snooze for {snooze_minutes} minutes");
            let Ok(handle) = Notification::new()
                .appname("DeskEye")
                .summary("Time to stand up")
                .body("You have been sitting for a while. Raise your desk and stretch.")
                .action("snooze", &snooze_label)
                .timeout(Timeout::Milliseconds(10_000))
                .show()
            else {
                // Desktop notification services are optional; the TUI banner
                // remains available even when D-Bus delivery fails.
                return;
            };
            handle.wait_for_action(move |action| {
                if action == "snooze" {
                    let _ = commands.send(RuntimeCommand::SnoozeReminder { reminder_id });
                }
            });
        });
}
