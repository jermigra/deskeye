//! Desktop notification delivery for sitting reminders.

mod linux;

use std::{io, sync::mpsc::Sender};

use crate::runtime::commands::RuntimeCommand;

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

/// Delivery must not block the caller. Actions are optional: a notification
/// service may display a reminder without supporting interactive buttons.
pub trait Notifier: Send + Sync {
    fn show(&self, request: ReminderNotification, on_action: ActionHandler) -> io::Result<()>;
}

pub fn default_notifier() -> Box<dyn Notifier> {
    Box::new(linux::LinuxNotifier)
}

/// Keep desktop delivery optional and translate generic actions to application
/// commands here, rather than coupling native backends to the runtime.
pub fn show_sitting_reminder(
    commands: Sender<RuntimeCommand>,
    reminder_id: u64,
    snooze_minutes: u64,
) {
    let _ = show_with_notifier(
        default_notifier().as_ref(),
        commands,
        ReminderNotification {
            reminder_id,
            snooze_minutes,
        },
    );
}

pub(crate) fn show_with_notifier(
    notifier: &dyn Notifier,
    commands: Sender<RuntimeCommand>,
    request: ReminderNotification,
) -> io::Result<()> {
    notifier.show(
        request,
        Box::new(move |action| match action {
            NotificationAction::Snooze => {
                let _ = commands.send(RuntimeCommand::SnoozeReminder {
                    reminder_id: request.reminder_id,
                });
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, mpsc};

    struct FakeNotifier {
        requests: Mutex<Vec<ReminderNotification>>,
        fail: bool,
    }

    impl Notifier for FakeNotifier {
        fn show(&self, request: ReminderNotification, on_action: ActionHandler) -> io::Result<()> {
            self.requests.lock().unwrap().push(request);
            if self.fail {
                return Err(io::Error::other("test delivery failure"));
            }
            on_action(NotificationAction::Snooze);
            Ok(())
        }
    }

    #[test]
    fn generic_snooze_action_becomes_a_tokenized_runtime_command() {
        let notifier = FakeNotifier {
            requests: Mutex::new(Vec::new()),
            fail: false,
        };
        let (commands, received) = mpsc::channel();
        let request = ReminderNotification {
            reminder_id: 42,
            snooze_minutes: 10,
        };
        show_with_notifier(&notifier, commands, request).unwrap();
        assert_eq!(*notifier.requests.lock().unwrap(), vec![request]);
        assert!(matches!(
            received.try_recv().unwrap(),
            RuntimeCommand::SnoozeReminder { reminder_id: 42 }
        ));
    }

    #[test]
    fn delivery_failure_does_not_send_a_snooze_command() {
        let notifier = FakeNotifier {
            requests: Mutex::new(Vec::new()),
            fail: true,
        };
        let (commands, received) = mpsc::channel();
        let request = ReminderNotification {
            reminder_id: 42,
            snooze_minutes: 10,
        };
        assert!(show_with_notifier(&notifier, commands, request).is_err());
        assert!(received.try_recv().is_err());
    }
}
