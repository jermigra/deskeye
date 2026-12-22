use std::{
    collections::VecDeque,
    io,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

use chrono::{Local, NaiveDate};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use crate::{
    config::AppConfig,
    domain::{DeskPosition, MotionStatus},
    history::{DailySummary, StandingGoalAchievement},
    monitor::{
        HistoryLoadError, HistorySnapshot, MonitorState, RuntimeEvent, WarningCategory,
        commands::RuntimeCommand,
    },
    osal::camera::CameraDevice,
};

use super::history::HistoryStatus;

#[cfg(all(feature = "linux-desktop", target_os = "linux"))]
#[path = "preview.rs"]
pub mod preview;

#[cfg(all(target_os = "linux", feature = "linux-desktop"))]
#[path = "embedded.rs"]
pub(crate) mod embedded;
#[path = "interactions.rs"]
mod interactions;
#[path = "terminal.rs"]
pub(super) mod terminal;

/// A command endpoint, never the owner of a monitor or its shutdown lifecycle.
#[derive(Clone)]
struct CommandClient(Sender<RuntimeCommand>);

impl CommandClient {
    fn send(
        &self,
        command: RuntimeCommand,
    ) -> Result<(), std::sync::mpsc::SendError<RuntimeCommand>> {
        self.0.send(command)
    }

    fn command_sender(&self) -> Sender<RuntimeCommand> {
        self.0.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Camera,
    Position,
    Dashboard,
    Diagnostics,
    Config,
    History,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsTab {
    Camera,
    Detection,
    Activity,
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfigRequestPurpose {
    Settings,
    CameraSelection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConfigLayout {
    Keyboard,
    Interactive,
}

#[derive(Clone, Debug)]
struct PendingConfigRequest {
    request_id: u64,
    submitted: AppConfig,
    purpose: ConfigRequestPurpose,
}

impl SettingsTab {
    const ALL: [Self; 4] = [Self::Camera, Self::Detection, Self::Activity, Self::User];

    fn title(self) -> &'static str {
        match self {
            Self::Camera => "Camera",
            Self::Detection => "Detection",
            Self::Activity => "Activity",
            Self::User => "User",
        }
    }

    fn count(self) -> usize {
        match self {
            Self::User => 3,
            Self::Camera | Self::Detection | Self::Activity => 2,
        }
    }
}

struct App {
    config: AppConfig,
    screen: Screen,
    cameras: Vec<CameraDevice>,
    selected_camera: usize,
    selected_position: DeskPosition,
    state: MonitorState,
    displayed_motion_status: MotionStatus,
    status_samples: VecDeque<MotionStatus>,
    last_status_sample_at: Option<Instant>,
    error: Option<String>,
    message: Option<String>,
    settings_tab: SettingsTab,
    settings_row: usize,
    settings_draft: Option<AppConfig>,
    config_camera_before_edit: Option<i32>,
    pending_config: Option<PendingConfigRequest>,
    next_config_request_id: u64,
    numeric_input: Option<String>,
    discard_confirmation: bool,
    diagnostic_scroll: usize,
    diagnostics_frozen: Option<(MonitorState, Instant)>,
    diagnostics_details: bool,
    today_summary: Option<DailySummary>,
    goal_achievements: Vec<StandingGoalAchievement>,
    goal_celebration_started_at: Option<Instant>,
    history_dates: Vec<NaiveDate>,
    history_summaries: Vec<DailySummary>,
    history_selected: usize,
    selected_summary: Option<DailySummary>,
    clear_history_confirmation: bool,
    last_history_request: Instant,
    history_status: HistoryStatus,
    has_successful_history: bool,
    auto_select_saved_camera: bool,
}

impl App {
    fn new(config: AppConfig) -> Self {
        let saved_camera = config.camera.device_index;
        Self {
            config,
            screen: Screen::Camera,
            cameras: Vec::new(),
            selected_camera: 0,
            selected_position: DeskPosition::Sitting,
            state: MonitorState::default(),
            displayed_motion_status: MotionStatus::Observing,
            status_samples: VecDeque::with_capacity(3),
            last_status_sample_at: None,
            error: saved_camera.map(|index| {
                format!(
                    "Looking for saved camera {}…",
                    CameraDevice { index, name: None }.label()
                )
            }),
            message: None,
            settings_tab: SettingsTab::Camera,
            settings_row: 0,
            settings_draft: None,
            config_camera_before_edit: None,
            pending_config: None,
            next_config_request_id: 1,
            numeric_input: None,
            discard_confirmation: false,
            diagnostic_scroll: 0,
            diagnostics_frozen: None,
            diagnostics_details: false,
            today_summary: None,
            goal_achievements: Vec::new(),
            goal_celebration_started_at: None,
            history_dates: Vec::new(),
            history_summaries: Vec::new(),
            history_selected: 0,
            selected_summary: None,
            clear_history_confirmation: false,
            last_history_request: Instant::now(),
            history_status: HistoryStatus::Loading,
            has_successful_history: false,
            auto_select_saved_camera: true,
        }
    }

    fn handle_runtime_event(&mut self, event: RuntimeEvent, runtime: &CommandClient) {
        match event {
            RuntimeEvent::CamerasDiscovered(discovery) => {
                self.cameras = discovery.devices;
                self.selected_camera = self
                    .selected_camera
                    .min(self.cameras.len().saturating_sub(1));
                self.error = discovery.error;
                if self.auto_select_saved_camera
                    && self.state.camera_index.is_none()
                    && let Some(index) = self.config.camera.device_index
                {
                    if self.cameras.iter().any(|camera| camera.index == index) {
                        self.auto_select_saved_camera = false;
                        self.select_camera(index, runtime);
                    } else {
                        self.error.get_or_insert_with(|| {
                            "Saved camera unavailable. Select a camera or rescan.".into()
                        });
                    }
                }
                if self.cameras.is_empty() && self.screen == Screen::Camera {
                    self.error
                        .get_or_insert_with(|| "No cameras found. Press r to search again.".into());
                }
            }
            RuntimeEvent::StateChanged(state) => {
                let camera_changed = state.camera_index != self.state.camera_index;
                if camera_changed {
                    self.status_samples.clear();
                    self.last_status_sample_at = state
                        .recent_observations
                        .back()
                        .map(|sample| sample.received_at);
                    self.displayed_motion_status = MotionStatus::Observing;
                }
                if let Some(sample) = state.recent_observations.back()
                    && self.last_status_sample_at != Some(sample.received_at)
                {
                    debounce_status(
                        &mut self.status_samples,
                        &mut self.displayed_motion_status,
                        sample.status,
                    );
                    self.last_status_sample_at = Some(sample.received_at);
                }
                if self.screen == Screen::Position
                    && state.camera_index.is_some()
                    && !state.camera_connected
                    && state.warnings.camera.is_some()
                {
                    self.screen = Screen::Camera;
                    self.error = state.warnings.camera.clone();
                }
                self.state = *state;
            }
            RuntimeEvent::ConfigurationApplied { request_id, config } => {
                self.handle_configuration_applied(request_id, config);
            }
            RuntimeEvent::ConfigurationRejected {
                request_id,
                config,
                message,
            } => self.handle_configuration_rejected(request_id, config, message),
            RuntimeEvent::WarningChanged { category, message } => {
                self.state.warnings.set(category, message);
            }
            // Delivery belongs to the owner of the monitor, not presentation.
            RuntimeEvent::ReminderNotificationRequested { .. } => {}
            RuntimeEvent::GoalAchieved(achievement) => {
                self.handle_goal_achieved(achievement, runtime);
            }
            RuntimeEvent::HistoryLoaded(result) => self.handle_history_loaded(result),
            RuntimeEvent::Stopped => {}
        }
    }

    fn notification_failed(&mut self, error: io::Error) {
        self.error = Some(format!(
            "Could not deliver sitting reminder notification: {error}"
        ));
    }

    fn handle_configuration_applied(&mut self, request_id: u64, config: AppConfig) {
        let Some(pending) = self.pending_config.as_ref() else {
            return;
        };
        if pending.request_id != request_id || pending.submitted != config {
            return;
        }
        let pending = self.pending_config.take().expect("pending request checked");
        self.error = None;
        self.message = None;
        self.config = config;
        match pending.purpose {
            ConfigRequestPurpose::CameraSelection => self.screen = Screen::Position,
            ConfigRequestPurpose::Settings => {
                self.settings_draft = None;
                let camera_changed =
                    self.config_camera_before_edit != self.config.camera.device_index;
                self.config_camera_before_edit = None;
                self.screen = if camera_changed {
                    Screen::Position
                } else {
                    Screen::Dashboard
                };
            }
        }
    }

    fn handle_configuration_rejected(
        &mut self,
        request_id: u64,
        config: AppConfig,
        message: String,
    ) {
        let Some(pending) = self.pending_config.as_ref() else {
            return;
        };
        if pending.request_id != request_id || pending.submitted != config {
            return;
        }
        self.pending_config = None;
        self.message = None;
        self.error = Some(message);
    }

    fn handle_history_loaded(&mut self, result: Result<HistorySnapshot, HistoryLoadError>) {
        match result {
            Ok(snapshot) => {
                let selected_date = self.history_dates.get(self.history_selected).copied();
                self.today_summary = Some(snapshot.today);
                self.goal_achievements = snapshot.achievements;
                self.history_dates = snapshot.dates;
                self.history_summaries = snapshot.summaries;
                self.history_selected = selected_date
                    .and_then(|date| {
                        self.history_dates
                            .iter()
                            .position(|candidate| *candidate == date)
                    })
                    .unwrap_or(0);
                let selected_date = self.history_dates.get(self.history_selected).copied();
                // Loads have no request ID: a late reply must not label another
                // day's detail as the currently selected date.
                self.selected_summary = snapshot
                    .selected
                    .filter(|summary| Some(summary.date) == selected_date)
                    .or_else(|| {
                        self.history_summaries
                            .iter()
                            .copied()
                            .find(|summary| Some(summary.date) == selected_date)
                    });
                self.history_status = if self.history_dates.is_empty() {
                    HistoryStatus::Empty
                } else {
                    HistoryStatus::Available
                };
                self.has_successful_history = true;
                self.state.warnings.set(WarningCategory::History, None);
            }
            Err(error) => {
                let (unavailable, message) = match error {
                    HistoryLoadError::Unavailable(message) => (true, message),
                    HistoryLoadError::Failed(message) => (false, message),
                };
                self.history_status = if self.has_successful_history {
                    HistoryStatus::Stale(message.clone())
                } else if unavailable {
                    HistoryStatus::Unavailable(message.clone())
                } else {
                    HistoryStatus::Failed(message.clone())
                };
                self.state
                    .warnings
                    .set(WarningCategory::History, Some(message));
            }
        }
    }

    fn handle_goal_achieved(
        &mut self,
        achievement: StandingGoalAchievement,
        runtime: &CommandClient,
    ) {
        self.goal_achievements.retain(|existing| {
            existing.date != achievement.date || existing.goal_minutes != achievement.goal_minutes
        });
        self.goal_achievements.push(achievement);
        if achievement.date == Local::now().date_naive()
            && achievement.goal_minutes == self.config.user.daily_standing_goal_minutes
        {
            if let Some(mut summary) = self.today_summary
                && summary.date == achievement.date
            {
                summary.standing_seconds = summary
                    .standing_seconds
                    .max(achievement.goal_minutes.saturating_mul(60));
                self.today_summary = Some(summary);
            }
            let age = chrono::Utc::now()
                .timestamp()
                .abs_diff(achievement.achieved_at_unix);
            if age <= 3 {
                self.goal_celebration_started_at = Some(Instant::now());
            }
        }
        self.request_history(runtime);
    }

    fn today_goal_achievement(&self) -> Option<StandingGoalAchievement> {
        let today = Local::now().date_naive();
        self.goal_achievements.iter().copied().find(|achievement| {
            achievement.date == today
                && achievement.goal_minutes == self.config.user.daily_standing_goal_minutes
        })
    }

    fn handle_key(&mut self, key: KeyEvent, runtime: &CommandClient) -> bool {
        if (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
            || key.code == KeyCode::Char('q')
        {
            return true;
        }
        if key.code == KeyCode::Esc {
            match self.screen {
                Screen::Diagnostics => {
                    self.screen = Screen::Dashboard;
                    return false;
                }
                Screen::Config => {}
                Screen::History if self.clear_history_confirmation => {
                    self.clear_history_confirmation = false;
                    return false;
                }
                Screen::History => {
                    self.screen = Screen::Dashboard;
                    return false;
                }
                _ => return true,
            }
        }
        match self.screen {
            Screen::Camera => self.handle_camera_key(key, runtime),
            Screen::Position => self.handle_position_key(key, runtime),
            Screen::Dashboard => self.handle_dashboard_key(key, runtime),
            Screen::Diagnostics => self.handle_diagnostics_key(key),
            Screen::History => self.handle_history_key(key, runtime),
            Screen::Config => self.handle_config_key(key, &runtime.command_sender()),
        }
        false
    }

    fn handle_camera_key(&mut self, key: KeyEvent, runtime: &CommandClient) {
        match key.code {
            KeyCode::Up if !self.cameras.is_empty() => {
                self.selected_camera = self.selected_camera.saturating_sub(1);
            }
            KeyCode::Down if !self.cameras.is_empty() => {
                self.selected_camera = (self.selected_camera + 1).min(self.cameras.len() - 1);
            }
            KeyCode::Char('r') => {
                let _ = runtime.send(RuntimeCommand::DiscoverCameras);
                self.error = Some("Searching for cameras…".into());
            }
            KeyCode::Enter => {
                if let Some(camera) = self.cameras.get(self.selected_camera) {
                    self.select_camera(camera.index, runtime);
                }
            }
            _ => {}
        }
    }

    fn handle_position_key(&mut self, key: KeyEvent, runtime: &CommandClient) {
        match key.code {
            KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right => {
                self.selected_position = self.selected_position.opposite();
            }
            KeyCode::Enter => {
                let _ = runtime.send(RuntimeCommand::SetInitialPosition(self.selected_position));
                self.screen = Screen::Dashboard;
            }
            _ => {}
        }
    }

    fn handle_dashboard_key(&mut self, key: KeyEvent, runtime: &CommandClient) {
        match key.code {
            KeyCode::Char('h') => {
                self.screen = Screen::History;
                self.request_history(runtime);
            }
            KeyCode::Char('d') => {
                self.diagnostic_scroll = 0;
                self.diagnostics_frozen = None;
                self.diagnostics_details = false;
                self.screen = Screen::Diagnostics;
            }
            KeyCode::Char('f') => {
                let _ = runtime.send(RuntimeCommand::FlipPosition);
                self.message = Some("Position corrected".into());
            }
            KeyCode::Char('c') => {
                self.open_config();
            }
            _ => {}
        }
    }

    fn handle_history_key(&mut self, key: KeyEvent, runtime: &CommandClient) {
        if self.clear_history_confirmation {
            match key.code {
                KeyCode::Char('y') => {
                    self.clear_history_confirmation = false;
                    let _ = runtime.send(RuntimeCommand::ClearHistory);
                }
                KeyCode::Char('n') | KeyCode::Esc => self.clear_history_confirmation = false,
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Up => {
                self.history_selected = self.history_selected.saturating_sub(1);
                self.load_selected_history(runtime);
            }
            KeyCode::Down if !self.history_dates.is_empty() => {
                self.history_selected =
                    (self.history_selected + 1).min(self.history_dates.len() - 1);
                self.load_selected_history(runtime);
            }
            KeyCode::Char('x') if !self.history_dates.is_empty() => {
                self.clear_history_confirmation = true;
            }
            _ => {}
        }
    }

    fn request_history(&mut self, runtime: &CommandClient) {
        let selected = (self.screen == Screen::History)
            .then(|| self.history_dates.get(self.history_selected).copied())
            .flatten();
        let _ = runtime.send(RuntimeCommand::LoadHistory(selected));
        self.last_history_request = Instant::now();
    }

    fn load_selected_history(&mut self, runtime: &CommandClient) {
        let selected = self.history_dates.get(self.history_selected).copied();
        let _ = runtime.send(RuntimeCommand::LoadHistory(selected));
        self.last_history_request = Instant::now();
    }

    fn handle_diagnostics_key(&mut self, key: KeyEvent) {
        let history_len = self
            .diagnostics_frozen
            .as_ref()
            .map(|(state, _)| state.recent_observations.len())
            .unwrap_or(self.state.recent_observations.len());
        let maximum_scroll = history_len.saturating_add(12);
        match key.code {
            KeyCode::Char('d') => self.screen = Screen::Dashboard,
            KeyCode::Char('i') => self.diagnostics_details = !self.diagnostics_details,
            KeyCode::Char('p') => {
                if self.diagnostics_frozen.is_some() {
                    self.diagnostics_frozen = None;
                } else {
                    self.diagnostics_frozen = Some((self.state.clone(), Instant::now()));
                }
            }
            KeyCode::Up => self.diagnostic_scroll = self.diagnostic_scroll.saturating_sub(1),
            KeyCode::Down => {
                self.diagnostic_scroll =
                    self.diagnostic_scroll.saturating_add(1).min(maximum_scroll)
            }
            KeyCode::PageUp => self.diagnostic_scroll = self.diagnostic_scroll.saturating_sub(10),
            KeyCode::PageDown => {
                self.diagnostic_scroll = self
                    .diagnostic_scroll
                    .saturating_add(10)
                    .min(maximum_scroll)
            }
            _ => {}
        }
    }

    fn open_config(&mut self) {
        if self.settings_draft.is_some() {
            self.screen = Screen::Config;
            return;
        }
        if self.pending_config.is_some() {
            return;
        }
        self.settings_draft = Some(self.config.clone());
        self.config_camera_before_edit = self.config.camera.device_index;
        self.settings_tab = SettingsTab::Camera;
        self.settings_row = 0;
        self.numeric_input = None;
        self.discard_confirmation = false;
        self.screen = Screen::Config;
    }

    fn handle_config_key(&mut self, key: KeyEvent, commands: &Sender<RuntimeCommand>) {
        if self.pending_config.is_some() {
            return;
        }
        if let Some(input) = self.numeric_input.as_mut() {
            match key.code {
                KeyCode::Char(value) if value.is_ascii_digit() => input.push(value),
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Enter => {
                    let value = input.parse::<u64>().ok();
                    self.numeric_input = None;
                    if let Some(value) = value {
                        self.message = None;
                        self.set_numeric_setting(value);
                    } else {
                        self.message = Some("Enter a whole number".into());
                    }
                }
                KeyCode::Esc => self.numeric_input = None,
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Left => self.change_tab(false),
            KeyCode::Right | KeyCode::Tab => self.change_tab(true),
            KeyCode::Up => {
                self.settings_row = self.settings_row.saturating_sub(1);
                self.discard_confirmation = false;
            }
            KeyCode::Down => {
                self.settings_row = (self.settings_row + 1).min(self.settings_tab.count() - 1);
                self.discard_confirmation = false;
            }
            KeyCode::Char('s') => self.save_config(commands),
            KeyCode::Esc => self.cancel_config(),
            KeyCode::Enter => {
                if self.settings_tab == SettingsTab::Camera && self.settings_row == 0 {
                    self.adjust_camera(1);
                } else {
                    self.numeric_input = Some(String::new());
                }
            }
            KeyCode::Char('+') => self.adjust_setting(true),
            KeyCode::Char('-') => self.adjust_setting(false),
            KeyCode::Char(value)
                if value.is_ascii_digit()
                    && !(self.settings_tab == SettingsTab::Camera && self.settings_row == 0) =>
            {
                self.numeric_input = Some(value.to_string());
            }
            _ => {}
        }
    }

    fn change_tab(&mut self, forward: bool) {
        let index = SettingsTab::ALL
            .iter()
            .position(|tab| *tab == self.settings_tab)
            .unwrap_or(0);
        let next = if forward {
            (index + 1) % SettingsTab::ALL.len()
        } else {
            (index + SettingsTab::ALL.len() - 1) % SettingsTab::ALL.len()
        };
        self.settings_tab = SettingsTab::ALL[next];
        self.settings_row = 0;
        self.discard_confirmation = false;
    }

    fn adjust_setting(&mut self, increase: bool) {
        match (self.settings_tab, self.settings_row) {
            (SettingsTab::Camera, 0) => self.adjust_camera(if increase { 1 } else { -1 }),
            (SettingsTab::Camera, 1) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.camera.processing_fps =
                        bounded_step(u64::from(draft.camera.processing_fps), increase, 1, 1, 10)
                            as u32;
                }
            }
            (SettingsTab::Detection, 0) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.detection.minimum_motion_duration =
                        bounded_step(draft.detection.minimum_motion_duration, increase, 1, 1, 60);
                }
            }
            (SettingsTab::Detection, 1) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.detection.stability_duration =
                        bounded_step(draft.detection.stability_duration, increase, 1, 1, 30);
                }
            }
            (SettingsTab::Activity, 0) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.activity.inactivity_timeout =
                        bounded_step(draft.activity.inactivity_timeout, increase, 30, 1, 86_400);
                }
            }
            (SettingsTab::Activity, 1) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.activity.poll_interval =
                        bounded_step(draft.activity.poll_interval, increase, 1, 1, 60);
                }
            }
            (SettingsTab::User, 0) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.user.sitting_reminder_minutes = bounded_optional_step(
                        draft.user.sitting_reminder_minutes,
                        increase,
                        5,
                        1_440,
                    );
                }
            }
            (SettingsTab::User, 1) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.user.daily_standing_goal_minutes = bounded_optional_step(
                        draft.user.daily_standing_goal_minutes,
                        increase,
                        5,
                        1_440,
                    );
                }
            }
            (SettingsTab::User, 2) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.user.sitting_reminder_snooze_minutes = bounded_step(
                        draft.user.sitting_reminder_snooze_minutes,
                        increase,
                        5,
                        1,
                        1_440,
                    );
                }
            }
            _ => {}
        }
        self.discard_confirmation = false;
    }

    fn set_numeric_setting(&mut self, value: u64) {
        match (self.settings_tab, self.settings_row) {
            (SettingsTab::Camera, 1) if (1..=10).contains(&value) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.camera.processing_fps = value as u32;
                }
            }
            (SettingsTab::Detection, 0) if (1..=60).contains(&value) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.detection.minimum_motion_duration = value;
                }
            }
            (SettingsTab::Detection, 1) if (1..=30).contains(&value) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.detection.stability_duration = value;
                }
            }
            (SettingsTab::Activity, 0) if (1..=86_400).contains(&value) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.activity.inactivity_timeout = value;
                }
            }
            (SettingsTab::Activity, 1) if (1..=60).contains(&value) => {
                if let Some(draft) = &mut self.settings_draft {
                    draft.activity.poll_interval = value;
                }
            }
            (SettingsTab::User, 0..=2) if value <= 1_440 => {
                if let Some(draft) = &mut self.settings_draft {
                    match self.settings_row {
                        0 => draft.user.sitting_reminder_minutes = value,
                        1 => draft.user.daily_standing_goal_minutes = value,
                        2 if value > 0 => draft.user.sitting_reminder_snooze_minutes = value,
                        _ => {
                            self.message = Some("Snooze duration must be at least 1 minute".into())
                        }
                    }
                }
            }
            _ => self.message = Some("Value is outside the allowed range".into()),
        }
        self.discard_confirmation = false;
    }

    /// Prefer the discovered device, which may carry a name, over the index.
    fn camera_label(&self, index: i32) -> String {
        self.cameras
            .iter()
            .find(|camera| camera.index == index)
            .map(CameraDevice::label)
            .unwrap_or_else(|| CameraDevice { index, name: None }.label())
    }

    fn adjust_camera(&mut self, delta: isize) {
        if self.cameras.is_empty() {
            self.message = Some("No cameras are available to select".into());
            return;
        }
        let current = self
            .settings_draft
            .as_ref()
            .and_then(|config| config.camera.device_index)
            .and_then(|index| self.cameras.iter().position(|camera| camera.index == index))
            .unwrap_or(0);
        let next = (current as isize + delta).rem_euclid(self.cameras.len() as isize) as usize;
        if let Some(draft) = &mut self.settings_draft {
            draft.camera.device_index = Some(self.cameras[next].index);
        }
    }

    fn save_config(&mut self, commands: &Sender<RuntimeCommand>) {
        if self.pending_config.is_some() {
            return;
        }
        let Some(draft) = self.settings_draft.as_ref() else {
            return;
        };
        let submitted = draft.clone();
        if let Err(error) = submitted.validate() {
            self.error = Some(error);
            return;
        }
        if self.send_config_request(commands, submitted, ConfigRequestPurpose::Settings) {
            self.message = Some("Saving and applying settings…".into());
        } else {
            self.error = Some("Monitor runtime stopped".into());
        }
    }

    fn send_config_request(
        &mut self,
        commands: &Sender<RuntimeCommand>,
        submitted: AppConfig,
        purpose: ConfigRequestPurpose,
    ) -> bool {
        if self.pending_config.is_some() {
            return false;
        }
        let request_id = self.next_config_request_id;
        if commands
            .send(RuntimeCommand::ApplyConfig {
                request_id,
                config: submitted.clone(),
            })
            .is_err()
        {
            return false;
        }
        self.next_config_request_id = request_id.wrapping_add(1).max(1);
        self.pending_config = Some(PendingConfigRequest {
            request_id,
            submitted,
            purpose,
        });
        true
    }

    fn cancel_config(&mut self) {
        if self.pending_config.is_some() {
            return;
        }
        if self.settings_draft.as_ref() == Some(&self.config) || self.discard_confirmation {
            self.close_config();
        } else {
            self.discard_confirmation = true;
        }
    }

    fn close_config(&mut self) {
        self.settings_draft = None;
        self.config_camera_before_edit = None;
        self.numeric_input = None;
        self.discard_confirmation = false;
        self.screen = Screen::Dashboard;
    }

    fn select_camera(&mut self, index: i32, runtime: &CommandClient) {
        if self.pending_config.is_some() {
            return;
        }
        self.auto_select_saved_camera = false;
        let mut submitted = self.config.clone();
        submitted.camera.device_index = Some(index);
        if self.send_config_request(
            &runtime.command_sender(),
            submitted,
            ConfigRequestPurpose::CameraSelection,
        ) {
            self.error = None;
        } else {
            self.error = Some("Monitor runtime stopped".into());
        }
    }

    fn render(&self, frame: &mut ratatui::Frame<'_>) {
        match self.screen {
            Screen::Camera => self.render_camera(frame),
            Screen::Position => self.render_position(frame),
            Screen::Dashboard => super::dashboard::render_with_history_status(
                frame,
                frame.area(),
                &self.state,
                self.today_summary,
                self.displayed_motion_status,
                self.config.user.daily_standing_goal_minutes,
                super::dashboard::RenderOptions {
                    footer_hint: None,
                    history_status: Some(&self.history_status),
                    goal_achievement: self.today_goal_achievement(),
                    goal_celebration_started_at: self.goal_celebration_started_at,
                    show_live_status: true,
                },
            ),
            Screen::Diagnostics => self.render_diagnostics(frame),
            Screen::Config => self.render_config(frame),
            Screen::History => super::history::render(
                frame,
                frame.area(),
                &self.history_dates,
                &self.history_summaries,
                super::history::HistoryRenderOptions {
                    selected: self.history_selected,
                    selected_summary: self.selected_summary,
                    clear_confirmation: self.clear_history_confirmation,
                    status: &self.history_status,
                    warnings: &self.state.warnings,
                    goal_achievements: &self.goal_achievements,
                },
            ),
        }
    }

    fn render_camera(&self, frame: &mut ratatui::Frame<'_>) {
        let area = centered(frame.area(), 60, 18);
        let mut lines = vec![Line::from("Choose the camera mounted on your desk")];
        lines.push(Line::from(""));
        for (index, camera) in self.cameras.iter().enumerate() {
            let selected = index == self.selected_camera;
            let prefix = if selected { "❯ " } else { "  " };
            lines.push(Line::from(Span::styled(
                format!("{prefix}{}", camera.label()),
                if selected {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                },
            )));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(
            "↑/↓ select · Enter confirm · r rescan · Esc quit",
        ));
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(
                error,
                Style::default().fg(Color::Yellow),
            )));
        }
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" DeskEye · Camera "),
            ),
            area,
        );
    }

    fn render_position(&self, frame: &mut ratatui::Frame<'_>) {
        let area = centered(frame.area(), 60, 13);
        let options = [DeskPosition::Sitting, DeskPosition::Standing];
        let mut lines = vec![Line::from("What position is your desk in right now?")];
        lines.push(Line::from(""));
        for position in options {
            let selected = position == self.selected_position;
            lines.push(Line::from(Span::styled(
                format!(
                    "{}{}",
                    if selected { "❯ " } else { "  " },
                    position.as_str()
                ),
                if selected {
                    Style::default()
                        .fg(position_color(position))
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                },
            )));
        }
        lines.push(Line::from(""));
        lines.push(Line::from("↑/↓ select · Enter continue · Esc quit"));
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" DeskEye · Starting position "),
            ),
            area,
        );
    }

    fn render_diagnostics(&self, frame: &mut ratatui::Frame<'_>) {
        let (state, display_time) = self
            .diagnostics_frozen
            .as_ref()
            .map(|(state, at)| (state, *at))
            .unwrap_or((&self.state, Instant::now()));
        super::diagnostics::render(
            frame,
            frame.area(),
            state,
            super::diagnostics::RenderOptions {
                display_time,
                frozen: self.diagnostics_frozen.is_some(),
                details: self.diagnostics_details,
                scroll: self.diagnostic_scroll,
                motion_target: Duration::from_secs(self.config.detection.minimum_motion_duration),
                stable_target: Duration::from_secs(self.config.detection.stability_duration),
                footer_hint: None,
            },
        );
    }

    fn render_config(&self, frame: &mut ratatui::Frame<'_>) {
        let area = centered(frame.area(), 88, 24);
        self.render_config_at(frame, area, ConfigLayout::Keyboard);
    }

    fn render_config_at(&self, frame: &mut ratatui::Frame<'_>, area: Rect, layout: ConfigLayout) {
        let Some(draft) = self.settings_draft.as_ref() else {
            return;
        };
        let tabs = SettingsTab::ALL
            .iter()
            .map(|tab| {
                let label = if *tab == self.settings_tab {
                    format!("[ {} ]", tab.title())
                } else {
                    format!("  {}  ", tab.title())
                };
                Span::styled(
                    label,
                    if *tab == self.settings_tab {
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    },
                )
            })
            .collect::<Vec<_>>();
        let mut lines = vec![Line::from(tabs), Line::from("")];
        let settings = match self.settings_tab {
            SettingsTab::Camera => vec![
                (
                    "Selected camera",
                    draft
                        .camera
                        .device_index
                        .map(|index| self.camera_label(index))
                        .unwrap_or_else(|| "not selected".into()),
                ),
                (
                    "Processing rate",
                    format!("{} FPS", draft.camera.processing_fps),
                ),
            ],
            SettingsTab::Detection => vec![
                (
                    "Minimum directional motion",
                    format!("{} seconds", draft.detection.minimum_motion_duration),
                ),
                (
                    "Stability required",
                    format!("{} seconds", draft.detection.stability_duration),
                ),
            ],
            SettingsTab::Activity => vec![
                (
                    "Inactivity timeout",
                    format!("{} seconds", draft.activity.inactivity_timeout),
                ),
                (
                    "Activity polling interval",
                    format!("{} seconds", draft.activity.poll_interval),
                ),
            ],
            SettingsTab::User => vec![
                (
                    "Sitting reminder after",
                    format_optional_minutes(draft.user.sitting_reminder_minutes),
                ),
                (
                    "Daily standing goal",
                    format_optional_minutes(draft.user.daily_standing_goal_minutes),
                ),
                (
                    "Reminder snooze duration",
                    format!("{} minutes", draft.user.sitting_reminder_snooze_minutes),
                ),
            ],
        };
        let mut field_lines = Vec::new();
        for (index, (label, value)) in settings.into_iter().enumerate() {
            let selected = index == self.settings_row;
            let value = if selected {
                self.numeric_input
                    .as_ref()
                    .map(|input| format!("{input}_"))
                    .unwrap_or(value)
            } else {
                value
            };
            let line = format!(
                "{}{:32}  {}",
                if selected { "❯ " } else { "  " },
                label,
                value
            );
            let line = Line::from(Span::styled(
                line,
                if selected {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                },
            ));
            if layout == ConfigLayout::Keyboard {
                lines.push(line);
            } else {
                // Clip the value to its own hit region, not underneath the
                // adjustment buttons when a camera name is very long.
                field_lines.push(line);
                lines.push(Line::from(""));
            }
        }
        lines.push(Line::from(""));
        let help = if self.pending_config.is_some() {
            "Saving and applying settings…"
        } else if self.discard_confirmation {
            if layout == ConfigLayout::Keyboard {
                "Unsaved changes · press Esc again to discard or s to save"
            } else {
                "Unsaved changes · Cancel again to discard"
            }
        } else {
            "←/→ or Tab: switch tabs · ↑/↓: select · +/-: adjust · Enter: type · s: save · Esc: cancel"
        };
        if layout == ConfigLayout::Keyboard
            || self.discard_confirmation
            || self.pending_config.is_some()
        {
            lines.push(Line::from(help));
        }
        if let Some(message) = &self.message {
            lines.push(Line::from(Span::styled(
                message,
                Style::default().fg(Color::Cyan),
            )));
        }
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(
                error,
                Style::default().fg(Color::Red),
            )));
        }
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Configuration "),
            ),
            area,
        );
        if layout == ConfigLayout::Interactive {
            let geometry = ConfigGeometry::new(area, self.settings_tab.count());
            for (rect, tab) in geometry.tabs.iter().zip(SettingsTab::ALL) {
                let label = if tab == self.settings_tab {
                    format!("[ {} ]", tab.title())
                } else {
                    format!("  {}  ", tab.title())
                };
                frame.render_widget(
                    Paragraph::new(label).style(if tab == self.settings_tab {
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    }),
                    *rect,
                );
            }
            for (row, line) in geometry.rows.iter().zip(field_lines) {
                frame.render_widget(Paragraph::new(line), row.0);
                for (rect, label) in [(row.1, "[-]"), (row.2, "[+]")] {
                    frame.render_widget(
                        Paragraph::new(label).style(Style::default().fg(Color::Cyan)),
                        rect,
                    );
                }
            }
            for (rect, label) in [(geometry.save, "[Save]"), (geometry.cancel, "[Cancel]")] {
                frame.render_widget(
                    Paragraph::new(label).style(Style::default().fg(Color::Cyan)),
                    rect,
                );
            }
        }
    }
}

/// Compact rendering and mouse input share these exact cells.
struct ConfigGeometry {
    tabs: Vec<Rect>,
    rows: Vec<(Rect, Rect, Rect)>,
    save: Rect,
    cancel: Rect,
}

impl ConfigGeometry {
    fn new(area: Rect, count: usize) -> Self {
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let cell = |x: u16, y: u16, width: u16| {
            Rect::new(
                inner.x.saturating_add(x),
                inner.y.saturating_add(y),
                width,
                1,
            )
            .intersection(inner)
        };
        let mut x = 0;
        let tabs = SettingsTab::ALL
            .iter()
            .map(|tab| {
                let width = tab.title().len() as u16 + 4;
                let rect = cell(x, 0, width);
                x += width;
                rect
            })
            .collect();
        let rows = (0..count)
            .map(|row| {
                let y = row as u16 + 2;
                let controls = inner.width.saturating_sub(8);
                (
                    cell(0, y, controls),
                    cell(controls, y, 3),
                    cell(controls + 4, y, 3),
                )
            })
            .collect();
        // Keep the existing message/validation lines above the action buttons.
        let y = inner.height.saturating_sub(1);
        Self {
            tabs,
            rows,
            save: cell(0, y, 13),
            cancel: cell(16, y, 8),
        }
    }
}

fn debounce_status(
    samples: &mut VecDeque<MotionStatus>,
    displayed: &mut MotionStatus,
    observed: MotionStatus,
) {
    samples.push_back(observed);
    while samples.len() > 3 {
        samples.pop_front();
    }
    if let Some(candidate) = samples.iter().copied().find(|candidate| {
        samples
            .iter()
            .filter(|status| **status == *candidate)
            .count()
            >= 2
    }) {
        *displayed = candidate;
    }
}

pub(super) fn format_elapsed(duration: Option<Duration>) -> String {
    match duration {
        Some(duration) => {
            let minutes = duration.as_secs() / 60;
            if minutes == 0 {
                "<1 MIN".into()
            } else {
                format!("{minutes} MIN")
            }
        }
        None => "--".into(),
    }
}

pub(super) fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

pub(super) fn format_optional_duration(seconds: Option<u64>) -> String {
    seconds.map_or_else(|| "—".into(), format_duration)
}

fn position_color(position: DeskPosition) -> Color {
    match position {
        DeskPosition::Sitting => Color::Cyan,
        DeskPosition::Standing => Color::Green,
    }
}

fn bounded_step(value: u64, increase: bool, step: u64, minimum: u64, maximum: u64) -> u64 {
    if increase {
        value.saturating_add(step).min(maximum)
    } else {
        value.saturating_sub(step).max(minimum)
    }
}

fn bounded_optional_step(value: u64, increase: bool, step: u64, maximum: u64) -> u64 {
    if increase {
        value.saturating_add(step).min(maximum)
    } else {
        value.saturating_sub(step)
    }
}

fn format_optional_minutes(minutes: u64) -> String {
    if minutes == 0 {
        "Off".into()
    } else {
        format!("{minutes} minutes")
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let vertical = Layout::vertical([Constraint::Length(height)])
        .flex(ratatui::layout::Flex::Center)
        .split(area)[0];
    Layout::horizontal([Constraint::Length(width)])
        .flex(ratatui::layout::Flex::Center)
        .split(vertical)[0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use std::sync::mpsc;

    #[test]
    fn notification_errors_are_retained_for_the_terminal_renderer() {
        let mut app = App::new(AppConfig::default());
        app.notification_failed(io::Error::other("session bus unavailable"));
        assert_eq!(
            app.error.as_deref(),
            Some("Could not deliver sitting reminder notification: session bus unavailable")
        );
    }

    #[test]
    fn setting_steps_are_clamped_to_valid_ranges() {
        assert_eq!(bounded_step(10, true, 1, 1, 10), 10);
        assert_eq!(bounded_step(1, false, 1, 1, 10), 1);
        assert_eq!(bounded_step(300, true, 30, 1, 86_400), 330);
        assert_eq!(bounded_optional_step(0, false, 5, 1_440), 0);
        assert_eq!(bounded_optional_step(4, false, 5, 1_440), 0);
        assert_eq!(bounded_optional_step(5, true, 5, 1_440), 10);
        assert_eq!(bounded_optional_step(1_440, true, 5, 1_440), 1_440);
        assert_eq!(format_optional_minutes(0), "Off");
        assert_eq!(format_optional_minutes(45), "45 minutes");
    }

    #[test]
    fn settings_edits_cancellation_and_repeat_saves_are_locked_while_pending() {
        let (commands, received) = mpsc::channel();
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::Config;
        let submitted = app.config.clone();
        app.settings_draft = Some(submitted.clone());
        app.pending_config = Some(PendingConfigRequest {
            request_id: 8,
            submitted,
            purpose: ConfigRequestPurpose::Settings,
        });
        app.next_config_request_id = 9;
        app.settings_tab = SettingsTab::Detection;
        app.settings_row = 0;

        app.handle_config_key(
            KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE),
            &commands,
        );
        app.handle_config_key(
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            &commands,
        );
        app.save_config(&commands);
        app.cancel_config();

        assert_eq!(app.settings_draft.as_ref(), Some(&app.config));
        assert_eq!(app.pending_config.as_ref().unwrap().request_id, 8);
        assert_eq!(app.next_config_request_id, 9);
        assert_eq!(app.screen, Screen::Config);
        assert!(matches!(
            received.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn configuration_replies_require_matching_request_and_submitted_configuration() {
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::Config;
        let mut submitted = app.config.clone();
        submitted.detection.stability_duration += 1;
        app.settings_draft = Some(submitted.clone());
        app.pending_config = Some(PendingConfigRequest {
            request_id: 12,
            submitted: submitted.clone(),
            purpose: ConfigRequestPurpose::Settings,
        });

        app.handle_configuration_applied(11, submitted.clone());
        let mut mismatched = submitted.clone();
        mismatched.detection.stability_duration += 1;
        app.handle_configuration_applied(12, mismatched);
        assert_eq!(app.pending_config.as_ref().unwrap().request_id, 12);
        assert_ne!(app.config, submitted);

        app.handle_configuration_applied(12, submitted.clone());
        assert!(app.pending_config.is_none());
        assert_eq!(app.config, submitted);
        assert_eq!(app.screen, Screen::Dashboard);
    }

    #[test]
    fn rejected_configuration_replies_keep_draft_and_ignore_stale_requests() {
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::Config;
        let mut submitted = app.config.clone();
        submitted.activity.poll_interval = 2;
        app.settings_draft = Some(submitted.clone());
        app.pending_config = Some(PendingConfigRequest {
            request_id: 3,
            submitted: submitted.clone(),
            purpose: ConfigRequestPurpose::Settings,
        });

        app.handle_configuration_rejected(2, submitted.clone(), "old rejection".into());
        assert!(app.pending_config.is_some());
        assert!(app.error.is_none());

        let mut mismatched = submitted.clone();
        mismatched.activity.poll_interval += 1;
        app.handle_configuration_rejected(3, mismatched, "mismatched rejection".into());
        assert!(app.pending_config.is_some());
        assert!(app.error.is_none());

        app.handle_configuration_rejected(3, submitted.clone(), "invalid setting".into());
        assert!(app.pending_config.is_none());
        assert_eq!(app.settings_draft, Some(submitted));
        assert_eq!(app.error.as_deref(), Some("invalid setting"));
        assert_eq!(app.screen, Screen::Config);
    }

    #[test]
    fn camera_selection_replies_are_correlated_before_navigation_or_config_update() {
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::Camera;
        let mut submitted = app.config.clone();
        submitted.camera.device_index = Some(4);
        app.pending_config = Some(PendingConfigRequest {
            request_id: 21,
            submitted: submitted.clone(),
            purpose: ConfigRequestPurpose::CameraSelection,
        });

        app.handle_configuration_applied(20, submitted.clone());
        assert_eq!(app.screen, Screen::Camera);
        assert_eq!(app.config.camera.device_index, None);
        app.handle_configuration_applied(21, submitted.clone());
        assert_eq!(app.config, submitted);
        assert_eq!(app.screen, Screen::Position);

        app.screen = Screen::Camera;
        let mut rejected_config = app.config.clone();
        rejected_config.camera.device_index = Some(5);
        app.pending_config = Some(PendingConfigRequest {
            request_id: 22,
            submitted: rejected_config.clone(),
            purpose: ConfigRequestPurpose::CameraSelection,
        });
        app.handle_configuration_rejected(22, rejected_config, "camera rejected".into());
        assert_eq!(app.screen, Screen::Camera);
        assert_eq!(app.config.camera.device_index, Some(4));
        assert_eq!(app.error.as_deref(), Some("camera rejected"));
    }

    #[test]
    fn history_empty_and_initial_errors_are_distinct() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let mut empty = App::new(AppConfig::default());
        empty.handle_history_loaded(Ok(HistorySnapshot {
            today: DailySummary {
                date,
                ..DailySummary::default()
            },
            dates: Vec::new(),
            summaries: Vec::new(),
            achievements: Vec::new(),
            selected: None,
        }));
        assert_eq!(empty.history_status, HistoryStatus::Empty);
        assert!(empty.today_summary.is_some());

        let mut failed = App::new(AppConfig::default());
        failed.handle_history_loaded(Err(HistoryLoadError::Failed("read failed".into())));
        assert_eq!(
            failed.history_status,
            HistoryStatus::Failed("read failed".into())
        );
        assert!(failed.today_summary.is_none());

        let mut unavailable = App::new(AppConfig::default());
        unavailable.handle_history_loaded(Err(HistoryLoadError::Unavailable(
            "database unavailable".into(),
        )));
        assert_eq!(
            unavailable.history_status,
            HistoryStatus::Unavailable("database unavailable".into())
        );
        assert!(unavailable.today_summary.is_none());

        for (screen, expected) in [
            (Screen::Dashboard, "History unavailable"),
            (Screen::History, "History unavailable: database unavailable"),
        ] {
            let backend = ratatui::backend::TestBackend::new(120, 30);
            let mut terminal = Terminal::new(backend).unwrap();
            unavailable.screen = screen;
            terminal.draw(|frame| unavailable.render(frame)).unwrap();
            let area = terminal.backend().buffer().area;
            let rendered = (area.top()..area.bottom())
                .map(|y| {
                    (area.left()..area.right())
                        .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<String>();
            assert!(rendered.contains(expected), "missing {expected:?}");
        }
    }

    #[test]
    fn history_snapshot_keeps_achievements_for_the_configured_goal() {
        let date = Local::now().date_naive();
        let achievement = StandingGoalAchievement {
            date,
            goal_minutes: 60,
            achieved_at_unix: chrono::Utc::now().timestamp(),
        };
        let mut app = App::new(AppConfig::default());
        app.handle_history_loaded(Ok(HistorySnapshot {
            today: DailySummary {
                date,
                standing_seconds: 3_600,
                ..DailySummary::default()
            },
            dates: vec![date],
            summaries: Vec::new(),
            achievements: vec![achievement],
            selected: None,
        }));

        assert_eq!(app.today_goal_achievement(), Some(achievement));
        app.config.user.daily_standing_goal_minutes = 90;
        assert_eq!(app.today_goal_achievement(), None);
        assert_eq!(app.goal_achievements, vec![achievement]);
    }

    #[test]
    fn failed_history_refresh_retains_last_successful_cache_as_stale() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let summary = DailySummary {
            date,
            sitting_seconds: 120,
            ..DailySummary::default()
        };
        let mut app = App::new(AppConfig::default());
        app.handle_history_loaded(Ok(HistorySnapshot {
            today: summary,
            dates: vec![date],
            summaries: vec![summary],
            achievements: Vec::new(),
            selected: Some(summary),
        }));
        app.history_selected = 0;
        app.handle_history_loaded(Err(HistoryLoadError::Failed("database busy".into())));

        assert_eq!(
            app.history_status,
            HistoryStatus::Stale("database busy".into())
        );
        assert_eq!(app.today_summary, Some(summary));
        assert_eq!(app.history_dates, vec![date]);
        assert_eq!(app.history_summaries, vec![summary]);
        assert_eq!(app.selected_summary, Some(summary));
        assert_eq!(app.state.warnings.history.as_deref(), Some("database busy"));
    }

    #[test]
    fn subsystem_warnings_and_history_degradation_are_visible_across_screens() {
        let mut app = App::new(AppConfig::default());
        app.state.warnings.camera = Some("camera reconnecting".into());
        app.state.warnings.camera_missed_movement = true;
        app.state.warnings.activity = Some("activity provider failed".into());
        app.state.warnings.history = Some("history write failed".into());
        app.state.warnings.motion = Some("motion analysis failed".into());
        app.history_status = HistoryStatus::Stale("database busy".into());

        for (width, height) in [(140, 40), (80, 24)] {
            for screen in [Screen::Dashboard, Screen::History, Screen::Diagnostics] {
                let backend = ratatui::backend::TestBackend::new(width, height);
                let mut terminal = Terminal::new(backend).unwrap();
                app.screen = screen;
                terminal.draw(|frame| app.render(frame)).unwrap();
                let area = terminal.backend().buffer().area;
                let rendered = (area.top()..area.bottom())
                    .map(|y| {
                        (area.left()..area.right())
                            .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                for expected in [
                    "camera reconnecting",
                    "movement may have been missed",
                    "activity provider failed",
                    "history write failed",
                    "motion analysis failed",
                ] {
                    assert!(
                        rendered.contains(expected),
                        "missing {expected:?} on {screen:?} at {width}×{height}:\n{rendered}"
                    );
                }
                if screen != Screen::Diagnostics {
                    let status_label = if screen == Screen::Dashboard {
                        "History stale"
                    } else {
                        "History is stale"
                    };
                    assert!(
                        rendered.contains(status_label),
                        "missing {status_label:?} on {screen:?}:\n{rendered}"
                    );
                }
            }
        }
    }

    #[test]
    fn user_preferences_can_be_edited_to_off_or_exact_minutes() {
        let mut app = App::new(AppConfig::default());
        app.settings_draft = Some(app.config.clone());
        app.settings_tab = SettingsTab::User;
        app.settings_row = 0;

        app.set_numeric_setting(0);
        app.settings_row = 1;
        app.set_numeric_setting(95);
        app.settings_row = 2;
        app.set_numeric_setting(20);

        let draft = app.settings_draft.unwrap();
        assert_eq!(draft.user.sitting_reminder_minutes, 0);
        assert_eq!(draft.user.daily_standing_goal_minutes, 95);
        assert_eq!(draft.user.sitting_reminder_snooze_minutes, 20);
        assert_eq!(app.message, None);
    }

    #[test]
    fn elapsed_position_time_is_rendered_as_minutes() {
        assert_eq!(format_elapsed(None), "--");
        assert_eq!(format_elapsed(Some(Duration::from_secs(20))), "<1 MIN");
        assert_eq!(format_elapsed(Some(Duration::from_secs(121))), "2 MIN");
        assert_eq!(format_duration(7_500), "2h 5m");
        assert_eq!(format_optional_duration(None), "—");
    }

    #[test]
    fn uncertain_and_stability_states_are_distinct_from_idle_observation() {
        assert_eq!(
            super::super::dashboard::motion_status_label(MotionStatus::InsufficientEvidence),
            "Uncertain motion evidence"
        );
        assert_eq!(
            super::super::dashboard::motion_status_label(MotionStatus::Observing),
            "Observing"
        );
        assert_eq!(
            super::super::dashboard::motion_status_label(MotionStatus::WaitingForStability(
                crate::domain::MotionDirection::Up
            ),),
            "Waiting for confirmation"
        );
    }

    #[test]
    fn live_motion_direction_is_displayed_without_waiting_for_position_confirmation() {
        assert_eq!(
            super::super::dashboard::motion_status_label(MotionStatus::Moving(
                crate::domain::MotionDirection::Down
            ),),
            "Desk rising"
        );
        assert_eq!(
            super::super::dashboard::motion_status_label(MotionStatus::Moving(
                crate::domain::MotionDirection::Up
            ),),
            "Desk lowering"
        );
    }

    #[test]
    fn diagnostics_freeze_is_a_display_snapshot_only() {
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::Diagnostics;
        app.state.capture.frames_received = 7;
        app.handle_diagnostics_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        app.state.capture.frames_received = 8;
        assert_eq!(
            app.diagnostics_frozen
                .as_ref()
                .unwrap()
                .0
                .capture
                .frames_received,
            7
        );
        assert_eq!(app.state.capture.frames_received, 8);
        app.handle_diagnostics_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(app.diagnostics_frozen.is_none());
    }

    #[test]
    fn diagnostics_details_toggle_on_and_off_with_i() {
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::Diagnostics;
        assert!(!app.diagnostics_details);

        app.handle_diagnostics_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        assert!(app.diagnostics_details);

        app.handle_diagnostics_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        assert!(!app.diagnostics_details);
    }

    #[test]
    fn dashboard_status_requires_a_two_of_three_majority() {
        use crate::domain::MotionDirection;

        let rising = MotionStatus::Moving(MotionDirection::Down);
        let uncertain = MotionStatus::InsufficientEvidence;
        let waiting = MotionStatus::WaitingForStability(MotionDirection::Down);
        let mut samples = VecDeque::with_capacity(3);
        let mut displayed = MotionStatus::Observing;

        for status in [rising, rising, uncertain, waiting] {
            debounce_status(&mut samples, &mut displayed, status);
        }
        assert_eq!(displayed, rising);

        debounce_status(&mut samples, &mut displayed, uncertain);
        assert_eq!(displayed, uncertain);
    }

    #[test]
    fn dashboard_reports_camera_disconnect_without_debounce() {
        let state = MonitorState {
            camera_index: Some(0),
            ..MonitorState::default()
        };
        assert_eq!(
            super::super::dashboard::dashboard_status_label(
                &state,
                MotionStatus::Moving(crate::domain::MotionDirection::Down),
            ),
            "Camera disconnected"
        );
    }

    #[test]
    fn diagnostics_layout_renders_at_common_terminal_sizes() {
        for (width, height) in [(100, 30), (80, 24)] {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            let mut app = App::new(AppConfig::default());
            app.screen = Screen::Diagnostics;
            terminal.draw(|frame| app.render(frame)).unwrap();
        }
    }

    #[test]
    fn activity_screens_render_at_common_terminal_sizes() {
        for (width, height) in [(100, 30), (80, 24)] {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            let mut app = App::new(AppConfig::default());
            app.screen = Screen::Dashboard;
            app.today_summary = Some(DailySummary {
                date: chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
                sitting_seconds: 3_600,
                standing_seconds: 1_800,
                sitting_sessions: 2,
                standing_sessions: 1,
            });
            terminal.draw(|frame| app.render(frame)).unwrap();

            app.screen = Screen::History;
            app.history_dates = vec![chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap()];
            app.history_summaries = vec![app.today_summary.unwrap()];
            app.selected_summary = app.today_summary;
            terminal.draw(|frame| app.render(frame)).unwrap();
        }
    }

    #[test]
    fn history_renders_the_full_width_table_and_selected_day_summary() {
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::History;
        app.history_status = HistoryStatus::Available;
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let summary = DailySummary {
            date,
            sitting_seconds: 3_600,
            standing_seconds: 1_800,
            sitting_sessions: 2,
            standing_sessions: 1,
        };
        app.history_dates = vec![date];
        app.history_summaries = vec![summary];
        app.selected_summary = Some(summary);

        terminal.draw(|frame| app.render(frame)).unwrap();

        let area = terminal.backend().buffer().area;
        let rendered = (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "DeskEye · History",
            "1 recorded day",
            "RECENT DAYS",
            "Standing %",
            "› Fri, Jan 2",
            "FRIDAY, JANUARY 2",
            "TRACKED TIME",
            "SESSION AVERAGES",
        ] {
            assert!(
                rendered.contains(expected),
                "missing {expected:?} in history view:\n{rendered}"
            );
        }
        assert!(!rendered.contains("┌"));
        assert!(!rendered.contains("┘"));
    }

    #[test]
    fn history_empty_state_renders_without_panels() {
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::History;
        app.history_status = HistoryStatus::Empty;

        terminal.draw(|frame| app.render(frame)).unwrap();

        let area = terminal.backend().buffer().area;
        let rendered = (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("No recorded days yet."));
        assert!(rendered.contains("↑/↓ select day"));
        assert!(!rendered.contains("┌"));
        assert!(!rendered.contains("┘"));
    }

    #[test]
    fn history_clear_confirmation_renders_as_an_emphasized_footer() {
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::History;
        app.history_dates = vec![chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap()];
        app.clear_history_confirmation = true;

        terminal.draw(|frame| app.render(frame)).unwrap();

        let area = terminal.backend().buffer().area;
        let rendered = (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Delete all local history? y: confirm"));
        assert!(!rendered.contains("↑/↓ select day"));
    }

    #[test]
    fn history_layout_renders_at_compact_terminal_sizes() {
        for (width, height) in [(56, 15), (40, 10)] {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            let mut app = App::new(AppConfig::default());
            app.screen = Screen::History;
            let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
            let summary = DailySummary {
                date,
                sitting_seconds: 3_600,
                standing_seconds: 1_800,
                sitting_sessions: 2,
                standing_sessions: 1,
            };
            app.history_dates = vec![date];
            app.history_summaries = vec![summary];
            app.selected_summary = Some(summary);

            terminal.draw(|frame| app.render(frame)).unwrap();
        }
    }

    #[test]
    fn dashboard_renders_position_activity_and_controls() {
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new(AppConfig::default());
        app.screen = Screen::Dashboard;
        app.state.camera_index = Some(0);
        app.state.camera_connected = true;
        app.state.position = Some(DeskPosition::Sitting);
        app.state.position_since = Some(Instant::now());
        app.state.warnings.camera_missed_movement = true;
        app.today_summary = Some(DailySummary {
            date: chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
            sitting_seconds: 3_600,
            standing_seconds: 1_800,
            sitting_sessions: 2,
            standing_sessions: 1,
        });
        terminal.draw(|frame| app.render(frame)).unwrap();

        let area = terminal.backend().buffer().area;
        let rendered = (area.top()..area.bottom())
            .map(|y| {
                let line = (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>();
                format!("{line}\n")
            })
            .collect::<String>();
        for expected in [
            "Observing",
            "TODAY",
            "SESSION AVERAGES",
            "SITTING",
            "movement may have been missed",
            "f correct",
        ] {
            assert!(
                rendered.contains(expected),
                "missing {expected:?} in dashboard"
            );
        }
        assert_eq!(rendered.matches("Observing").count(), 1);
        assert!(!rendered.contains("DESK MONITOR"));
        let your_desk_row = rendered
            .lines()
            .position(|line| line.contains("YOUR DESK"))
            .unwrap();
        let today_row = rendered
            .lines()
            .position(|line| line.contains("TODAY"))
            .unwrap();
        assert_eq!(today_row, your_desk_row + 3);
    }
}
