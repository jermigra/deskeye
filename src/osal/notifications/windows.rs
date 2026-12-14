//! Windows desktop notifications are intentionally disabled for the ZIP
//! distribution; the terminal reminder remains available.

use std::io;

use super::{ActionHandler, Notifier, ReminderNotification};

pub(crate) struct WindowsNotifier;

impl Notifier for WindowsNotifier {
    fn show(&self, _request: ReminderNotification, _on_action: ActionHandler) -> io::Result<()> {
        // Do not register an application, modify the registry, or invoke an
        // external notification helper. The TUI owns the user-visible reminder.
        Ok(())
    }
}
