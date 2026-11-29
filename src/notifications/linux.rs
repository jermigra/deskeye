//! Linux desktop notification service integration.

use std::{io, thread};

use notify_rust::{Notification, Timeout};

use super::{ActionHandler, NotificationAction, Notifier, ReminderNotification};

pub(super) struct LinuxNotifier;

impl Notifier for LinuxNotifier {
    fn show(&self, request: ReminderNotification, on_action: ActionHandler) -> io::Result<()> {
        thread::Builder::new()
            .name("deskeye-notification".into())
            .spawn(move || {
                let snooze_label = format!("Snooze for {} minutes", request.snooze_minutes);
                let Ok(handle) = Notification::new()
                    .appname("DeskEye")
                    .summary("Time to stand up")
                    .body("You have been sitting for a while. Raise your desk and stretch.")
                    .action("snooze", &snooze_label)
                    .timeout(Timeout::Milliseconds(10_000))
                    .show()
                else {
                    // Delivery is optional; the TUI banner remains available
                    // even when D-Bus delivery fails.
                    return;
                };
                handle.wait_for_action(move |action| {
                    if action == "snooze" {
                        on_action(NotificationAction::Snooze);
                    }
                });
            })
            .map(|_| ())
    }
}
