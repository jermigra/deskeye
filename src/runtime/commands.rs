use crate::{config::AppConfig, domain::DeskPosition};
use chrono::NaiveDate;

#[derive(Clone, Debug)]
pub enum RuntimeCommand {
    DiscoverCameras,
    SelectCamera(i32),
    SetInitialPosition(DeskPosition),
    FlipPosition,
    LoadHistory(Option<NaiveDate>),
    ClearHistory,
    ApplyConfig(AppConfig),
    SnoozeReminder { reminder_id: u64 },
    Shutdown,
}
