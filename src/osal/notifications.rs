use std::io;

pub(crate) mod linux;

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

pub trait Notifier: Send + Sync {
    fn show(&self, request: ReminderNotification, on_action: ActionHandler) -> io::Result<()>;
}
