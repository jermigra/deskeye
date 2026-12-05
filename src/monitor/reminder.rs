use std::time::{Duration, Instant};

use crate::domain::DeskPosition;

use super::MonitorState;

#[derive(Default)]
pub(super) struct SittingReminder {
    pub(super) id: u64,
    pub(super) notified: bool,
    pub(super) snoozed_until: Option<Instant>,
    pub(super) since: Option<Instant>,
}

pub(super) struct ReminderUpdate {
    pub state_changed: bool,
    pub notification: Option<(u64, u64)>,
}

impl SittingReminder {
    pub fn snooze(&mut self, reminder_id: u64, active: bool, snooze_minutes: u64, now: Instant) {
        if reminder_id == self.id && active && snooze_minutes > 0 {
            self.snoozed_until = Some(now + Duration::from_secs(snooze_minutes * 60));
            self.notified = true;
        }
    }

    pub fn start_countdown(
        &mut self,
        at: Instant,
        camera_connected: bool,
        position: Option<DeskPosition>,
        minutes: u64,
    ) {
        if camera_connected && position == Some(DeskPosition::Sitting) && minutes > 0 {
            self.since = Some(at);
        }
    }

    pub fn pause_for(&mut self, duration: Duration) {
        if let Some(since) = &mut self.since {
            *since += duration;
        }
        if let Some(until) = &mut self.snoozed_until {
            *until += duration;
        }
    }

    pub fn clear(&mut self, state: &mut MonitorState) -> bool {
        let was_active = state.sitting_reminder_active;
        if was_active {
            state.sitting_reminder_active = false;
            state.sitting_reminder_id = state.sitting_reminder_id.wrapping_add(1);
        }
        self.id = state.sitting_reminder_id;
        self.notified = false;
        self.snoozed_until = None;
        self.since = None;
        was_active
    }

    pub fn update(
        &mut self,
        state: &mut MonitorState,
        now: Instant,
        camera_unavailable: bool,
        reminder_minutes: u64,
        snooze_minutes: u64,
    ) -> ReminderUpdate {
        if matches!(state.activity, super::ActivityStatus::Unavailable(_)) {
            return ReminderUpdate {
                state_changed: self.clear(state),
                notification: None,
            };
        }
        if camera_unavailable && state.position.is_some() {
            return ReminderUpdate {
                state_changed: false,
                notification: None,
            };
        }
        let eligible = state.camera_connected
            && state.activity == super::ActivityStatus::Active
            && state.position == Some(DeskPosition::Sitting)
            && reminder_minutes > 0;
        if !eligible {
            return ReminderUpdate {
                state_changed: self.clear(state),
                notification: None,
            };
        }

        let started_at = *self.since.get_or_insert(now);
        let threshold = Duration::from_secs(reminder_minutes * 60);
        if now.saturating_duration_since(started_at) < threshold {
            return ReminderUpdate {
                state_changed: if state.sitting_reminder_active {
                    self.clear(state)
                } else {
                    false
                },
                notification: None,
            };
        }

        let was_active = state.sitting_reminder_active;
        if !was_active {
            self.id = self.id.wrapping_add(1);
            state.sitting_reminder_id = self.id;
            state.sitting_reminder_active = true;
            self.notified = false;
            self.snoozed_until = None;
        }
        let snooze_expired = self.snoozed_until.is_some_and(|until| now >= until);
        let notification = if !self.notified || snooze_expired {
            self.snoozed_until = None;
            self.notified = true;
            Some((self.id, snooze_minutes))
        } else {
            None
        };
        ReminderUpdate {
            state_changed: !was_active,
            notification,
        }
    }
}
