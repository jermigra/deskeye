use crate::{config::AppConfig, domain::DeskPosition};
use chrono::NaiveDate;

#[derive(Clone, Debug)]
pub enum RuntimeCommand {
    DiscoverCameras,
    SetInitialPosition(DeskPosition),
    FlipPosition,
    LoadHistory(Option<NaiveDate>),
    ClearHistory,
    ApplyConfig { request_id: u64, config: AppConfig },
    SnoozeReminder { reminder_id: u64 },
    Shutdown,
}
