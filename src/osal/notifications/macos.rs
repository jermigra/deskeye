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

use super::{ActionHandler, Notifier, REMINDER_BODY, REMINDER_SUMMARY, ReminderNotification};

/// Notifications are fire-and-forget, so there is no Snooze action on macOS.
pub(crate) struct MacNotifier;

impl Notifier for MacNotifier {
    fn show(&self, _request: ReminderNotification, _on_action: ActionHandler) -> io::Result<()> {
        thread::Builder::new()
            .name("deskeye-notification".into())
            .spawn(|| {
                // Delivery is optional; the TUI banner remains available when
                // it fails. Waiting reaps the child process.
                let _ = notification_command().status();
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
