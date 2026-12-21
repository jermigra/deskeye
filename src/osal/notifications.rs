use std::io;

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "macos")]
pub(crate) mod macos;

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
    fn show(&self, request: ReminderNotification, on_action: ActionHandler) -> io::Result<()>;

    /// Deliver a reminder and report failures that occur after asynchronous
    /// delivery has started. Existing notifiers can keep implementing `show`;
    /// native backends override this method to report later failures.
    fn show_with_error(
        &self,
        request: ReminderNotification,
        on_action: ActionHandler,
        _on_error: DeliveryErrorHandler,
    ) -> io::Result<()> {
        self.show(request, on_action)
    }
}
