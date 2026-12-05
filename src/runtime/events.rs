use crate::osal::camera::CameraDevice;
use crate::{
    config::AppConfig,
    history::{DailySummary, StandingGoalAchievement},
};
use chrono::NaiveDate;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{RecvTimeoutError, TryRecvError},
    },
    time::Instant,
};

use super::{MonitorState, WarningCategory};

#[derive(Clone, Debug)]
pub struct CameraDiscovery {
    pub devices: Vec<CameraDevice>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HistorySnapshot {
    pub today: DailySummary,
    pub dates: Vec<NaiveDate>,
    pub summaries: Vec<DailySummary>,
    pub achievements: Vec<StandingGoalAchievement>,
    pub selected: Option<DailySummary>,
}

#[derive(Clone, Debug)]
pub enum HistoryLoadError {
    Unavailable(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub enum RuntimeEvent {
    CamerasDiscovered(CameraDiscovery),
    StateChanged(Box<MonitorState>),
    ConfigurationApplied {
        request_id: u64,
        config: AppConfig,
    },
    ConfigurationRejected {
        request_id: u64,
        config: AppConfig,
        message: String,
    },
    WarningChanged {
        category: WarningCategory,
        message: Option<String>,
    },
    ReminderNotificationRequested {
        reminder_id: u64,
        snooze_minutes: u64,
    },
    GoalAchieved(StandingGoalAchievement),
    HistoryLoaded(Result<HistorySnapshot, HistoryLoadError>),
    Stopped,
}

#[derive(Default)]
struct EventQueueState {
    events: VecDeque<RuntimeEvent>,
    sender_closed: bool,
    receiver_closed: bool,
}

struct SharedEventQueue {
    state: Mutex<EventQueueState>,
    ready: Condvar,
}

pub(crate) struct RuntimeEventSender(Arc<SharedEventQueue>);

pub(crate) struct RuntimeEventReceiver(Arc<SharedEventQueue>);

pub(crate) fn event_channel() -> (RuntimeEventSender, RuntimeEventReceiver) {
    let shared = Arc::new(SharedEventQueue {
        state: Mutex::new(EventQueueState::default()),
        ready: Condvar::new(),
    });
    (
        RuntimeEventSender(Arc::clone(&shared)),
        RuntimeEventReceiver(shared),
    )
}

impl RuntimeEventSender {
    /// Enqueue an event without waiting for the UI. Only the latest state
    /// snapshot is retained; control events remain ordered in the queue.
    pub(crate) fn send(&self, event: RuntimeEvent) -> bool {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.receiver_closed {
            return false;
        }

        let replaced_state = if matches!(event, RuntimeEvent::StateChanged(_)) {
            let previous_len = state.events.len();
            state
                .events
                .retain(|queued| !matches!(queued, RuntimeEvent::StateChanged(_)));
            previous_len != state.events.len()
        } else {
            false
        };
        state.events.push_back(event);
        drop(state);
        self.0.ready.notify_one();
        replaced_state
    }
}

impl Drop for RuntimeEventSender {
    fn drop(&mut self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.sender_closed = true;
        drop(state);
        self.0.ready.notify_all();
    }
}

impl RuntimeEventReceiver {
    pub(crate) fn try_recv(&self) -> Result<RuntimeEvent, TryRecvError> {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match state.events.pop_front() {
            Some(event) => Ok(event),
            None if state.sender_closed => Err(TryRecvError::Disconnected),
            None => Err(TryRecvError::Empty),
        }
    }

    pub(crate) fn recv_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<RuntimeEvent, RecvTimeoutError> {
        let started_at = Instant::now();
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(event) = state.events.pop_front() {
                return Ok(event);
            }
            if state.sender_closed {
                return Err(RecvTimeoutError::Disconnected);
            }

            let remaining = timeout.saturating_sub(started_at.elapsed());
            if remaining.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            let result = self.0.ready.wait_timeout(state, remaining);
            let (next_state, wait_result) = result.unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next_state;
            if wait_result.timed_out() && state.events.is_empty() {
                return Err(RecvTimeoutError::Timeout);
            }
        }
    }
}

impl Drop for RuntimeEventReceiver {
    fn drop(&mut self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.receiver_closed = true;
        state.events.clear();
        drop(state);
        self.0.ready.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::TryRecvError;

    #[test]
    fn latest_state_replaces_older_snapshot_without_reordering_control_events() {
        let (sender, receiver) = event_channel();
        let mut first_state = MonitorState::default();
        first_state.capture.frames_received = 1;
        let mut latest_state = MonitorState::default();
        latest_state.capture.frames_received = 2;

        assert!(!sender.send(RuntimeEvent::StateChanged(Box::new(first_state))));
        sender.send(RuntimeEvent::WarningChanged {
            category: WarningCategory::Camera,
            message: Some("important warning".into()),
        });
        assert!(sender.send(RuntimeEvent::StateChanged(Box::new(latest_state))));

        assert!(matches!(
            receiver.try_recv(),
            Ok(RuntimeEvent::WarningChanged {
                category: WarningCategory::Camera,
                message: Some(message),
            }) if message == "important warning"
        ));
        let Ok(RuntimeEvent::StateChanged(state)) = receiver.try_recv() else {
            panic!("latest state snapshot was not queued after the warning");
        };
        assert_eq!(state.capture.frames_received, 2);
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn sender_never_waits_for_the_ui_to_drain_the_event_queue() {
        let (sender, receiver) = event_channel();
        for index in 0..1_024 {
            sender.send(RuntimeEvent::WarningChanged {
                category: WarningCategory::History,
                message: Some(index.to_string()),
            });
        }
        for frames_received in 0..1_024 {
            let mut state = MonitorState::default();
            state.capture.frames_received = frames_received;
            sender.send(RuntimeEvent::StateChanged(Box::new(state)));
        }

        let queued = std::iter::from_fn(|| receiver.try_recv().ok()).collect::<Vec<_>>();
        assert_eq!(queued.len(), 1_025);
        assert!(
            matches!(queued.last(), Some(RuntimeEvent::StateChanged(state)) if state.capture.frames_received == 1_023)
        );
    }

    #[test]
    fn receiver_reports_disconnection_after_queued_events_are_drained() {
        let (sender, receiver) = event_channel();
        sender.send(RuntimeEvent::Stopped);
        drop(sender);

        assert!(matches!(receiver.try_recv(), Ok(RuntimeEvent::Stopped)));
        assert!(matches!(
            receiver.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
    }
}
