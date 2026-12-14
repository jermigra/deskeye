use std::io;

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "windows")]
pub(crate) mod windows;

const REMINDER_SUMMARY: &str = "Time to stand up";
const REMINDER_BODY: &str = "You have been sitting for a while. Raise your desk and stretch.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReminderNotification {
    pub reminder_id: u64,
    pub snooze_minutes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationAction {
    Snooze,
}

pub type ActionHandler = Box<dyn Fn(NotificationAction) + Send + 'static>;
pub type DeliveryErrorHandler = Box<dyn FnOnce(io::Error) + Send + 'static>;

pub trait Notifier: Send + Sync {
    /// Return scheduling errors directly and report later delivery failures via
    /// `on_error`; both callbacks may run on a notifier-owned worker thread.
    fn show(
        &self,
        request: ReminderNotification,
        on_action: ActionHandler,
        on_error: DeliveryErrorHandler,
    ) -> io::Result<()>;
}
