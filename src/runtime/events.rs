use crate::history::DailySummary;
use crate::osal::camera::CameraDevice;
use chrono::NaiveDate;

use super::MonitorState;

#[derive(Clone, Debug)]
pub struct CameraDiscovery {
    pub devices: Vec<CameraDevice>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum RuntimeEvent {
    CamerasDiscovered(CameraDiscovery),
    StateChanged(Box<MonitorState>),
    ConfigurationApplied,
    ConfigurationRejected(String),
    ReminderNotificationRequested {
        reminder_id: u64,
        snooze_minutes: u64,
    },
    HistoryLoaded {
        today: DailySummary,
        dates: Vec<NaiveDate>,
        summaries: Vec<DailySummary>,
        selected: Option<DailySummary>,
        error: Option<String>,
    },
    Warning(String),
    Stopped,
}
