//! Application adapter for OSAL desktop notifications.

use std::{io, sync::mpsc::Sender};

use crate::monitor::commands::RuntimeCommand;
use crate::osal::notifications::{
    DeliveryErrorHandler, NotificationAction, Notifier, ReminderNotification,
};

pub fn default_notifier() -> Box<dyn Notifier> {
    crate::osal::notifier()
}

/// Keep desktop delivery optional and translate generic actions to application
/// commands here, rather than coupling native backends to the runtime.
pub fn show_sitting_reminder(
    commands: Sender<RuntimeCommand>,
    reminder_id: u64,
    snooze_minutes: u64,
    on_error: DeliveryErrorHandler,
) -> io::Result<()> {
    show_with_notifier(
        default_notifier().as_ref(),
        commands,
        ReminderNotification {
            reminder_id,
            snooze_minutes,
        },
        on_error,
    )
}

pub(crate) fn show_with_notifier(
    notifier: &dyn Notifier,
    commands: Sender<RuntimeCommand>,
    request: ReminderNotification,
    on_error: DeliveryErrorHandler,
) -> io::Result<()> {
    notifier.show_with_error(
        request,
        Box::new(move |action| match action {
            NotificationAction::Snooze => {
                let _ = commands.send(RuntimeCommand::SnoozeReminder {
                    reminder_id: request.reminder_id,
                });
            }
        }),
        on_error,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osal::notifications::ActionHandler;
    use std::sync::{Mutex, mpsc};

    struct FakeNotifier {
        requests: Mutex<Vec<ReminderNotification>>,
        fail: bool,
        fail_delivery: bool,
    }

    impl Notifier for FakeNotifier {
        fn show(&self, request: ReminderNotification, on_action: ActionHandler) -> io::Result<()> {
            self.show_with_error(request, on_action, Box::new(|_| {}))
        }

        fn show_with_error(
            &self,
            request: ReminderNotification,
            on_action: ActionHandler,
            on_error: DeliveryErrorHandler,
        ) -> io::Result<()> {
            self.requests.lock().unwrap().push(request);
            if self.fail {
                return Err(io::Error::other("test delivery failure"));
            }
            if self.fail_delivery {
                on_error(io::Error::other("fake notification service failure"));
                return Ok(());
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
            fail_delivery: false,
        };
        let (commands, received) = mpsc::channel();
        let request = ReminderNotification {
            reminder_id: 42,
            snooze_minutes: 10,
        };
        show_with_notifier(&notifier, commands, request, Box::new(|_| {})).unwrap();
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
            fail_delivery: false,
        };
        let (commands, received) = mpsc::channel();
        let request = ReminderNotification {
            reminder_id: 42,
            snooze_minutes: 10,
        };
        assert!(show_with_notifier(&notifier, commands, request, Box::new(|_| {})).is_err());
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn asynchronous_delivery_failure_is_reported_to_the_caller() {
        let notifier = FakeNotifier {
            requests: Mutex::new(Vec::new()),
            fail: false,
            fail_delivery: true,
        };
        let (commands, received) = mpsc::channel();
        let (errors, reported) = mpsc::channel();
        let request = ReminderNotification {
            reminder_id: 42,
            snooze_minutes: 10,
        };

        show_with_notifier(
            &notifier,
            commands,
            request,
            Box::new(move |error| {
                let _ = errors.send(error.to_string());
            }),
        )
        .unwrap();

        assert_eq!(
            reported.try_recv().unwrap(),
            "fake notification service failure"
        );
        assert!(received.try_recv().is_err());
    }
}
