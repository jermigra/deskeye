//! macOS Notification Center delivery through AppleScript.
//!
//! A command-line tool has no app bundle, and Notification Center denies the
//! legacy `NSUserNotification` API that libraries use to post on behalf of
//! another app. `osascript` posts as Script Editor instead, which works
//! without extra setup.

use std::{
    io,
    process::{Command, Stdio},
    thread,
};

use super::{
    ActionHandler, DeliveryErrorHandler, Notifier, REMINDER_BODY, REMINDER_SUMMARY,
    ReminderNotification,
};

/// Notifications are fire-and-forget, so there is no Snooze action on macOS.
pub(crate) struct MacNotifier;

impl Notifier for MacNotifier {
    fn show(&self, request: ReminderNotification, on_action: ActionHandler) -> io::Result<()> {
        self.show_with_error(
            request,
            on_action,
            Box::new(|error| eprintln!("could not deliver sitting reminder: {error}")),
        )
    }

    fn show_with_error(
        &self,
        _request: ReminderNotification,
        _on_action: ActionHandler,
        on_error: DeliveryErrorHandler,
    ) -> io::Result<()> {
        thread::Builder::new()
            .name("deskeye-notification".into())
            .spawn(move || {
                // Waiting reaps the child process and reports a failed delivery.
                match notification_command().status() {
                    Ok(status) if status.success() => {}
                    Ok(status) => on_error(io::Error::other(format!(
                        "osascript exited with status {status}"
                    ))),
                    Err(error) => on_error(error),
                }
            })
            .map(|_| ())
    }
}

fn notification_command() -> Command {
    let mut command = Command::new("/usr/bin/osascript");
    command
        .args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title \"DeskEye\" subtitle (item 1 of argv)",
            "-e",
            "end run",
            REMINDER_SUMMARY,
            REMINDER_BODY,
        ])
        // Keep any AppleScript diagnostics out of the terminal UI.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_text_is_passed_as_arguments_not_script_source() {
        let command = notification_command();
        let args = command.get_args().collect::<Vec<_>>();
        let (script, text) = args.split_at(args.len() - 2);
        assert_eq!(text, [REMINDER_SUMMARY, REMINDER_BODY]);
        assert!(
            script
                .iter()
                .all(|arg| !arg.to_string_lossy().contains(REMINDER_BODY))
        );
    }
}
