//! Linux desktop notification service integration.

use std::{io, thread};

use notify_rust::{Notification, Timeout};

use super::{
    ActionHandler, DeliveryErrorHandler, NotificationAction, Notifier, REMINDER_BODY,
    REMINDER_SUMMARY, ReminderNotification,
};

pub(crate) struct LinuxNotifier;

impl Notifier for LinuxNotifier {
    fn show(&self, request: ReminderNotification, on_action: ActionHandler) -> io::Result<()> {
        self.show_with_error(
            request,
            on_action,
            Box::new(|error| eprintln!("could not deliver sitting reminder: {error}")),
        )
    }

    fn show_with_error(
        &self,
        request: ReminderNotification,
        on_action: ActionHandler,
        on_error: DeliveryErrorHandler,
    ) -> io::Result<()> {
        thread::Builder::new()
            .name("deskeye-notification".into())
            .spawn(move || {
                let snooze_label = format!("Snooze for {} minutes", request.snooze_minutes);
                let handle = match Notification::new()
                    .appname("DeskEye")
                    .summary(REMINDER_SUMMARY)
                    .body(REMINDER_BODY)
                    .action("snooze", &snooze_label)
                    .timeout(Timeout::Milliseconds(10_000))
                    .show()
                {
                    Ok(handle) => handle,
                    Err(error) => {
                        on_error(io::Error::other(error));
                        return;
                    }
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
