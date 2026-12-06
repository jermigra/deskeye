use crate::osal::camera::CameraDevice;
use crate::{
    config::AppConfig,
    history::{DailySummary, StandingGoalAchievement},
};
use chrono::NaiveDate;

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
