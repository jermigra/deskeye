use std::{
    collections::VecDeque,
    io,
    time::{Duration, Instant},
};

use chrono::NaiveDate;
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use deskeye_engine::MotionSource;
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Gauge, Paragraph, Row, Table},
};

use crate::{
    config::AppConfig,
    detection::MotionReason,
    domain::{DeskPosition, MotionDirection, MotionObservation, MotionStatus, TransitionReason},
    history::DailySummary,
    osal::camera::CameraDevice,
    runtime::{
        MonitorRuntime, MonitorState, OBSERVATION_HISTORY_WINDOW, RuntimeEvent,
        commands::RuntimeCommand,
    },
};

pub fn run(mut runtime: MonitorRuntime, config: AppConfig) -> io::Result<()> {
    let mut terminal = TerminalSession::enter()?;
    let mut app = App::new(config);
    runtime
        .send(RuntimeCommand::DiscoverCameras)
        .map_err(|_| io::Error::other("monitor runtime stopped"))?;
    app.request_history(&runtime);

    while !app.quit {
        while let Ok(event) = runtime.try_recv() {
            app.handle_runtime_event(event, &runtime);
        }
        if app.last_history_request.elapsed() >= Duration::from_secs(15) {
            if app.screen == Screen::History {
                app.load_selected_history(&runtime);
            } else {
                app.request_history(&runtime);
            }
        }
        terminal.terminal.draw(|frame| app.render(frame))?;
        if event::poll(Duration::from_millis(100))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            app.handle_key(key, &runtime);
        }
    }
    runtime.stop();
    Ok(())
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
    awaiting_config: bool,
    numeric_input: Option<String>,
    discard_confirmation: bool,
    diagnostic_scroll: usize,
    diagnostics_frozen: Option<(MonitorState, Instant)>,
    quit: bool,
    today_summary: Option<DailySummary>,
    history_dates: Vec<NaiveDate>,
    history_summaries: Vec<DailySummary>,
    history_selected: usize,
    selected_summary: Option<DailySummary>,
    clear_history_confirmation: bool,
    last_history_request: Instant,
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
                    CameraDevice { index }.label()
                )
            }),
            message: None,
            settings_tab: SettingsTab::Camera,
            settings_row: 0,
            settings_draft: None,
            config_camera_before_edit: None,
            awaiting_config: false,
            numeric_input: None,
            discard_confirmation: false,
            diagnostic_scroll: 0,
            diagnostics_frozen: None,
            quit: false,
            today_summary: None,
            history_dates: Vec::new(),
            history_summaries: Vec::new(),
            history_selected: 0,
            selected_summary: None,
            clear_history_confirmation: false,
            last_history_request: Instant::now(),
        }
    }

    fn handle_runtime_event(&mut self, event: RuntimeEvent, runtime: &MonitorRuntime) {
        match event {
            RuntimeEvent::CamerasDiscovered(discovery) => {
                self.cameras = discovery.devices;
                if let Some(error) = discovery.error {
                    self.error = Some(error);
                }
                let saved = self.config.camera.device_index;
                if let Some(index) = saved {
                    self.select_camera(index, runtime);
                } else {
                    self.screen = Screen::Camera;
                    self.selected_camera = 0;
                    self.error = if self.cameras.is_empty() {
                        Some("No cameras found. Press r to search again.".into())
                    } else {
                        None
                    };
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
                    && let Some(warning) = state.warning.as_deref()
                {
                    self.screen = Screen::Camera;
                    self.error = Some(warning.to_owned());
                }
                self.state = *state;
            }
            RuntimeEvent::ConfigurationApplied => {
                self.error = None;
                self.message = None;
                if self.awaiting_config {
                    self.awaiting_config = false;
                    if let Some(draft) = self.settings_draft.take() {
                        self.config = draft;
                    }
                    let camera_changed =
                        self.config_camera_before_edit != self.config.camera.device_index;
                    self.config_camera_before_edit = None;
                    self.screen = if camera_changed {
                        Screen::Position
                    } else {
                        Screen::Dashboard
                    };
                } else if self.screen == Screen::Camera {
                    self.screen = Screen::Position;
                }
            }
            RuntimeEvent::ConfigurationRejected(message) => {
                self.awaiting_config = false;
                self.message = None;
                self.error = Some(message);
            }
            RuntimeEvent::ReminderNotificationRequested {
                reminder_id,
                snooze_minutes,
            } => {
                crate::notifications::show_sitting_reminder(
                    runtime.command_sender(),
                    reminder_id,
                    snooze_minutes,
                );
            }
            RuntimeEvent::HistoryLoaded {
                today,
                dates,
                summaries,
                selected,
                error,
            } => {
                self.today_summary = Some(today);
                self.history_dates = dates;
                self.history_summaries = summaries;
                if self.history_selected >= self.history_dates.len() {
                    self.history_selected = 0;
                }
                self.selected_summary = selected;
                if let Some(error) = error {
                    self.message = Some(error);
                } else if self.screen == Screen::History {
                    self.message = None;
                }
            }
            RuntimeEvent::Warning(message) => self.message = Some(message),
            RuntimeEvent::Stopped => self.quit = true,
        }
    }

    fn handle_key(&mut self, key: KeyEvent, runtime: &MonitorRuntime) {
        if (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
            || key.code == KeyCode::Char('q')
        {
            self.quit = true;
            return;
        }
        if key.code == KeyCode::Esc {
            match self.screen {
                Screen::Diagnostics => {
                    self.screen = Screen::Dashboard;
                    return;
                }
                Screen::Config => {}
                Screen::History if self.clear_history_confirmation => {
                    self.clear_history_confirmation = false;
                    return;
                }
                Screen::History => {
                    self.screen = Screen::Dashboard;
                    return;
                }
                _ => {
                    self.quit = true;
                    return;
                }
            }
        }
        match self.screen {
            Screen::Camera => self.handle_camera_key(key, runtime),
            Screen::Position => self.handle_position_key(key, runtime),
            Screen::Dashboard => self.handle_dashboard_key(key, runtime),
            Screen::Diagnostics => self.handle_diagnostics_key(key),
            Screen::History => self.handle_history_key(key, runtime),
            Screen::Config => self.handle_config_key(key, runtime),
        }
    }

    fn handle_camera_key(&mut self, key: KeyEvent, runtime: &MonitorRuntime) {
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

    fn handle_position_key(&mut self, key: KeyEvent, runtime: &MonitorRuntime) {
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

    fn handle_dashboard_key(&mut self, key: KeyEvent, runtime: &MonitorRuntime) {
        match key.code {
            KeyCode::Char('h') => {
                self.screen = Screen::History;
                self.request_history(runtime);
            }
            KeyCode::Char('d') => {
                self.diagnostic_scroll = 0;
                self.diagnostics_frozen = None;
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

    fn handle_history_key(&mut self, key: KeyEvent, runtime: &MonitorRuntime) {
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

    fn request_history(&mut self, runtime: &MonitorRuntime) {
        let selected = (self.screen == Screen::History)
            .then(|| self.history_dates.get(self.history_selected).copied())
            .flatten();
        let _ = runtime.send(RuntimeCommand::LoadHistory(selected));
        self.last_history_request = Instant::now();
    }

    fn load_selected_history(&mut self, runtime: &MonitorRuntime) {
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
        self.settings_draft = Some(self.config.clone());
        self.config_camera_before_edit = self.config.camera.device_index;
        self.settings_tab = SettingsTab::Camera;
        self.settings_row = 0;
        self.numeric_input = None;
        self.discard_confirmation = false;
        self.screen = Screen::Config;
    }

    fn handle_config_key(&mut self, key: KeyEvent, runtime: &MonitorRuntime) {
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
                        self.set_numeric_setting(value);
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
            KeyCode::Char('s') => self.save_config(runtime),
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

    fn save_config(&mut self, runtime: &MonitorRuntime) {
        let Some(draft) = self.settings_draft.as_ref() else {
            return;
        };
        if runtime
            .send(RuntimeCommand::ApplyConfig(draft.clone()))
            .is_ok()
        {
            self.awaiting_config = true;
            self.message = Some("Saving and applying settings…".into());
        } else {
            self.error = Some("Monitor runtime stopped".into());
        }
    }

    fn cancel_config(&mut self) {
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

    fn select_camera(&mut self, index: i32, runtime: &MonitorRuntime) {
        if runtime.send(RuntimeCommand::SelectCamera(index)).is_ok() {
            self.config.camera.device_index = Some(index);
            self.error = None;
        } else {
            self.error = Some("Monitor runtime stopped".into());
        }
    }

    fn render(&self, frame: &mut ratatui::Frame<'_>) {
        match self.screen {
            Screen::Camera => self.render_camera(frame),
            Screen::Position => self.render_position(frame),
            Screen::Dashboard => self.render_dashboard(frame),
            Screen::Diagnostics => self.render_diagnostics(frame),
            Screen::Config => self.render_config(frame),
            Screen::History => self.render_history(frame),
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

    fn render_dashboard(&self, frame: &mut ratatui::Frame<'_>) {
        let mut constraints = vec![
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
        ];
        if self.state.sitting_reminder_active {
            constraints.push(Constraint::Length(3));
        }
        constraints.extend([Constraint::Min(4), Constraint::Length(3)]);
        let chunks = Layout::vertical(constraints).split(frame.area());
        self.render_brand(frame, chunks[0]);
        self.render_motion_status(frame, chunks[1]);
        self.render_today_summary(frame, chunks[2]);
        let (posture, footer) = if self.state.sitting_reminder_active {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "TIME TO STAND UP — raise your desk and stretch",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ))
                .alignment(Alignment::Center)
                .block(Block::default().borders(Borders::ALL).title(" Reminder ")),
                chunks[3],
            );
            (chunks[4], chunks[5])
        } else {
            (chunks[3], chunks[4])
        };
        self.render_posture(frame, posture);
        self.render_footer(frame, footer);
    }

    fn render_today_summary(&self, frame: &mut ratatui::Frame<'_>, area: Rect) {
        let summary = self.today_summary;
        let text = match summary {
            Some(summary) if summary.sitting_seconds + summary.standing_seconds > 0 => format!(
                "Today  Sitting {} · Standing {} · Standing {}% · Avg sessions sit {} / stand {}",
                format_duration(summary.sitting_seconds),
                format_duration(summary.standing_seconds),
                summary.standing_percent().unwrap_or(0),
                format_optional_duration(summary.average_sitting_seconds()),
                format_optional_duration(summary.average_standing_seconds()),
            ),
            _ => "Today  No tracked data yet".into(),
        };
        frame.render_widget(
            Paragraph::new(text)
                .alignment(Alignment::Center)
                .block(Block::default().borders(Borders::ALL).title(" Activity ")),
            area,
        );
    }

    fn render_history(&self, frame: &mut ratatui::Frame<'_>) {
        let chunks = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(5),
            Constraint::Length(3),
        ])
        .split(frame.area());
        frame.render_widget(
            Paragraph::new("Daily active desk-position history")
                .alignment(Alignment::Center)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" DeskEye · History "),
                ),
            chunks[0],
        );
        let visible_days = usize::from(chunks[1].height.saturating_sub(3)).max(1);
        let first_day = self
            .history_selected
            .saturating_sub(visible_days.saturating_sub(1) / 2);
        let rows = self
            .history_dates
            .iter()
            .enumerate()
            .skip(first_day)
            .take(visible_days)
            .map(|(index, date)| {
                let summary = self.history_summaries.get(index).copied();
                let sitting =
                    summary.map_or_else(|| "—".into(), |s| format_duration(s.sitting_seconds));
                let standing =
                    summary.map_or_else(|| "—".into(), |s| format_duration(s.standing_seconds));
                let percentage = summary
                    .and_then(DailySummary::standing_percent)
                    .map_or_else(|| "—".into(), |value| format!("{value}%"));
                Row::new(vec![
                    date.format("%Y-%m-%d").to_string(),
                    sitting,
                    standing,
                    percentage,
                ])
                .style(if index == self.history_selected {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                })
            });
        let history = Table::new(
            rows,
            [
                Constraint::Percentage(28),
                Constraint::Percentage(24),
                Constraint::Percentage(24),
                Constraint::Percentage(24),
            ],
        )
        .header(
            Row::new(["Date", "Sitting", "Standing", "Standing %"])
                .style(Style::default().add_modifier(Modifier::BOLD)),
        )
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Recent days "),
        );
        frame.render_widget(history, chunks[1]);

        let detail = self.selected_summary.map_or_else(
            || "Select a day with ↑/↓. No recorded days yet.".to_owned(),
            |summary| format!(
                "{}  ·  Sitting {}  ·  Standing {}  ·  Standing {}%\nAverage sitting session: {}  ·  Average standing session: {}",
                summary.date.format("%A, %B %-d"),
                format_duration(summary.sitting_seconds),
                format_duration(summary.standing_seconds),
                summary.standing_percent().map_or_else(|| "—".into(), |v| format!("{v}")),
                format_optional_duration(summary.average_sitting_seconds()),
                format_optional_duration(summary.average_standing_seconds()),
            ),
        );
        frame.render_widget(
            Paragraph::new(detail).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Selected day "),
            ),
            chunks[2],
        );
        let footer = if self.clear_history_confirmation {
            "Delete all local history? y: confirm · n / Esc: cancel"
        } else {
            "↑/↓ select day · x: clear history · Esc: dashboard · q: quit"
        };
        frame.render_widget(
            Paragraph::new(footer)
                .alignment(Alignment::Center)
                .block(Block::default().borders(Borders::ALL)),
            chunks[3],
        );
    }

    fn render_diagnostics(&self, frame: &mut ratatui::Frame<'_>) {
        let (state, display_time) = self
            .diagnostics_frozen
            .as_ref()
            .map(|(state, at)| (state, *at))
            .unwrap_or((&self.state, Instant::now()));
        let capture = &state.capture;
        let samples = state
            .recent_observations
            .iter()
            .filter(|sample| {
                display_time.saturating_duration_since(sample.received_at)
                    <= OBSERVATION_HISTORY_WINDOW
            })
            .collect::<Vec<_>>();
        let areas = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(6),
            Constraint::Length(5),
            Constraint::Min(10),
        ])
        .split(frame.area());
        let frozen = if self.diagnostics_frozen.is_some() {
            "FROZEN"
        } else {
            "LIVE"
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    "DeskEye Diagnostics",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(
                    " · {frozen} · d/Esc back · p freeze · arrows/PgUp/PgDn scroll"
                )),
            ]))
            .alignment(Alignment::Center)
            .block(Block::default().borders(Borders::ALL)),
            areas[0],
        );

        let summary_areas =
            Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(areas[1]);
        let connection = if state.camera_connected {
            "CONNECTED"
        } else {
            "DISCONNECTED"
        };
        let dimensions = capture
            .frame_dimensions
            .map(|(width, height)| format!("{width}×{height}"))
            .unwrap_or_else(|| "—".into());
        let received_age = capture
            .last_frame_received_at
            .map(|received| format_relative_age(display_time.saturating_duration_since(received)))
            .unwrap_or_else(|| "never".into());
        let measured_fps = capture
            .measured_frame_interval
            .filter(|interval| !interval.is_zero())
            .map(|interval| format!("{:.1} FPS", 1.0 / interval.as_secs_f64()))
            .unwrap_or_else(|| "—".into());
        let capture_lines = vec![
            Line::from(vec![
                Span::styled(
                    connection,
                    if state.camera_connected {
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
                    },
                ),
                Span::raw(format!(
                    " · fps {}/{} · {}",
                    capture.configured_fps, measured_fps, dimensions
                )),
            ]),
            Line::from(format!(
                "Rx age {} · read {} · analyze {}",
                received_age,
                format_duration_ms(capture.last_read_duration),
                format_duration_ms(capture.last_analysis_duration)
            )),
            Line::from(format!(
                "Frames in/proc/replaced {}/{}/{}",
                capture.frames_received, capture.frames_processed, capture.dropped_frame_updates
            )),
            Line::from(format!(
                "Warn:{} · r{} reset{} skip{}",
                state.warning.as_deref().unwrap_or("none"),
                capture.reconnects,
                capture.tracking_resets,
                capture.dropped_state_snapshots
            )),
        ];
        frame.render_widget(
            Paragraph::new(capture_lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Capture health "),
            ),
            summary_areas[0],
        );

        let progress = state.transition_progress;
        let evidence_lines = if let Some(evidence) = state.latest_motion {
            let (title, style) = evidence_title(evidence.reason, evidence.observation);
            let heading = format!(
                "{title} · {}",
                source_label(evidence.source, evidence.phase_frame_span)
            );
            let mut lines = vec![Line::from(Span::styled(heading, style))];
            lines.push(Line::from(format!(
                "dy {} · LK {} · phase {}/{}",
                format_shift(evidence.vertical_shift),
                format_shift(evidence.sparse_vertical_shift),
                format_shift(evidence.phase_vertical_shift),
                format_number(evidence.phase_response)
            )));
            lines.push(Line::from(format!(
                "LK {}t/{}c · {} · Phase {}/{} · {}",
                evidence.valid_tracks,
                evidence.supporting_regions,
                format_percent(evidence.sparse_direction_agreement),
                evidence.phase_consensus_regions,
                evidence.phase_regions,
                format_percent(evidence.phase_agreement),
            )));
            lines.push(Line::from(format!(
                "Rejected FB {} · error {} · round-trip {} · limits {}",
                evidence.rejected.forward_backward,
                evidence.rejected.track_error,
                evidence.rejected.round_trip,
                evidence.rejected.horizontal_displacement + evidence.rejected.vertical_displacement
            )));
            lines
        } else {
            vec![Line::from("Waiting for the first motion sample…")]
        };
        frame.render_widget(
            Paragraph::new(evidence_lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Motion evidence "),
            ),
            summary_areas[1],
        );

        let motion_target = Duration::from_secs(self.config.detection.minimum_motion_duration);
        let stable_target = Duration::from_secs(self.config.detection.stability_duration);
        let motion_ratio = duration_ratio(progress.motion_elapsed, motion_target);
        let stable_ratio = duration_ratio(progress.stability_elapsed, stable_target);
        let motion_label = format!(
            "Motion  {:.1} / {:.0}s",
            progress.motion_elapsed.as_secs_f64(),
            motion_target.as_secs_f64()
        );
        let stable_label = format!(
            "Confirm  {:.1} / {:.0}s",
            progress.stability_elapsed.as_secs_f64(),
            stable_target.as_secs_f64()
        );
        let transition_area = Block::default()
            .borders(Borders::ALL)
            .title(" Transition confirmation ");
        let transition_inner = transition_area.inner(areas[2]);
        frame.render_widget(transition_area, areas[2]);
        let transition_rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(transition_inner);
        frame.render_widget(
            Gauge::default()
                .ratio(motion_ratio)
                .label(motion_label)
                .gauge_style(Style::default().fg(Color::Cyan)),
            transition_rows[0],
        );
        frame.render_widget(
            Gauge::default()
                .ratio(stable_ratio)
                .label(stable_label)
                .gauge_style(Style::default().fg(Color::Green)),
            transition_rows[1],
        );
        frame.render_widget(
            Paragraph::new(format!(
                "{}  ·  {}  ·  uncertain {:.1}s",
                progress
                    .candidate_direction
                    .map(direction_label)
                    .unwrap_or("No candidate"),
                transition_reason_label(progress.last_reason),
                progress.uncertain_elapsed.as_secs_f64()
            )),
            transition_rows[2],
        );

        let history_area = Block::default().borders(Borders::ALL).title(format!(
            " Recent captures · last 30s · {} samples · newest first ",
            samples.len()
        ));
        let history_inner = history_area.inner(areas[3]);
        frame.render_widget(history_area, areas[3]);
        let visible_rows = history_inner.height.saturating_sub(1) as usize;
        let offset = self
            .diagnostic_scroll
            .min(samples.len().saturating_sub(visible_rows));
        let rows = samples
            .iter()
            .rev()
            .skip(offset)
            .take(visible_rows)
            .map(|sample| {
                let evidence = sample.evidence;
                let support = format!(
                    "{} tracks / {} regions",
                    evidence.valid_tracks, evidence.supporting_regions
                );
                let row_style = match evidence.observation {
                    MotionObservation::Direction(_) => Style::default().fg(Color::Cyan),
                    MotionObservation::Stable => Style::default().fg(Color::Green),
                    MotionObservation::Insufficient => Style::default().fg(Color::DarkGray),
                };
                Row::new(vec![
                    Cell::from(format_relative_age(
                        display_time.saturating_duration_since(sample.received_at),
                    )),
                    Cell::from(observation_label(evidence.observation)),
                    Cell::from(format_shift(evidence.vertical_shift)),
                    Cell::from(support),
                    Cell::from(sample_status_label(sample.status)),
                ])
                .style(row_style)
            })
            .collect::<Vec<_>>();
        let header = Row::new(["AGE", "OBSERVATION", "SHIFT", "SUPPORT", "STATE"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        );
        let table = Table::new(
            rows,
            [
                Constraint::Length(8),
                Constraint::Length(15),
                Constraint::Length(10),
                Constraint::Length(22),
                Constraint::Min(16),
            ],
        )
        .header(header)
        .column_spacing(1)
        .row_highlight_style(Style::default().add_modifier(Modifier::BOLD));
        frame.render_widget(table, history_inner);
    }

    fn render_brand(&self, frame: &mut ratatui::Frame<'_>, area: Rect) {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "ＤｅｓｋＥｙｅ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ))
            .alignment(ratatui::layout::Alignment::Center),
            area,
        );
    }

    fn render_config(&self, frame: &mut ratatui::Frame<'_>) {
        let area = centered(frame.area(), 88, 24);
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
                        .map(|index| CameraDevice { index }.label())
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
            lines.push(Line::from(Span::styled(
                line,
                if selected {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                },
            )));
        }
        lines.push(Line::from(""));
        let help = if self.awaiting_config {
            "Saving and applying settings…"
        } else if self.discard_confirmation {
            "Unsaved changes · press Esc again to discard or s to save"
        } else {
            "←/→ or Tab: switch tabs · ↑/↓: select · +/-: adjust · Enter: type · s: save · Esc: cancel"
        };
        lines.push(Line::from(help));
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
    }

    fn render_motion_status(&self, frame: &mut ratatui::Frame<'_>, area: Rect) {
        let status = dashboard_status_label(&self.state, self.displayed_motion_status);
        let warning = self.state.warning.as_ref();
        let title = if let Some(warning) = warning {
            format!(" {status} · {warning} ")
        } else {
            format!(" {status} ")
        };
        frame.render_widget(
            Paragraph::new(" ").block(Block::default().borders(Borders::ALL).title(title)),
            area,
        );
    }

    fn render_posture(&self, frame: &mut ratatui::Frame<'_>, area: Rect) {
        let position = self.state.position;
        let timer = self.state.position_elapsed(Instant::now());
        let title = match position {
            Some(position) => format!(
                " {} · {} ",
                position.as_str().to_uppercase(),
                format_elapsed(timer)
            ),
            None => " Awaiting initial position ".into(),
        };
        let block = Block::default().borders(Borders::ALL).title(title);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.is_empty() {
            return;
        }
        super::widgets::render_posture(
            frame,
            inner,
            position,
            self.state.activity != crate::runtime::ActivityStatus::Inactive,
        );
    }

    fn render_footer(&self, frame: &mut ratatui::Frame<'_>, area: Rect) {
        let footer = Paragraph::new(Line::from(vec![Span::raw(
            "f: flip · h: history · c: config · d: diagnostics · q / Esc / Ctrl+C: quit",
        )]))
        .alignment(ratatui::layout::Alignment::Center)
        .block(Block::default().borders(Borders::ALL));
        frame.render_widget(footer, area);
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

fn format_elapsed(duration: Option<Duration>) -> String {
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

fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

fn format_optional_duration(seconds: Option<u64>) -> String {
    seconds.map_or_else(|| "—".into(), format_duration)
}

fn position_color(position: DeskPosition) -> Color {
    match position {
        DeskPosition::Sitting => Color::Cyan,
        DeskPosition::Standing => Color::Green,
    }
}

fn motion_status_label(status: MotionStatus) -> String {
    match status {
        MotionStatus::Observing => "Observing".to_owned(),
        MotionStatus::InsufficientEvidence => "Uncertain motion evidence".to_owned(),
        MotionStatus::WaitingForStability(_) => "Waiting for confirmation".to_owned(),
        MotionStatus::Moving(direction) => match direction.resulting_position() {
            DeskPosition::Standing => "Desk rising".to_owned(),
            DeskPosition::Sitting => "Desk lowering".to_owned(),
        },
    }
}

fn sample_status_label(status: MotionStatus) -> &'static str {
    match status {
        MotionStatus::Observing => "Observing",
        MotionStatus::InsufficientEvidence => "Uncertain",
        MotionStatus::WaitingForStability(_) => "Confirming",
        MotionStatus::Moving(direction) => match direction.resulting_position() {
            DeskPosition::Standing => "Rising",
            DeskPosition::Sitting => "Lowering",
        },
    }
}

fn observation_label(observation: MotionObservation) -> &'static str {
    match observation {
        MotionObservation::Direction(MotionDirection::Up) => "Upward motion",
        MotionObservation::Direction(MotionDirection::Down) => "Downward motion",
        MotionObservation::Stable => "Stable",
        MotionObservation::Insufficient => "Uncertain",
    }
}

fn direction_label(direction: MotionDirection) -> &'static str {
    match direction {
        MotionDirection::Up => "Upward candidate",
        MotionDirection::Down => "Downward candidate",
    }
}

fn evidence_title(reason: MotionReason, observation: MotionObservation) -> (&'static str, Style) {
    match observation {
        MotionObservation::Direction(MotionDirection::Up) => (
            "Upward image motion",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        MotionObservation::Direction(MotionDirection::Down) => (
            "Downward image motion",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        MotionObservation::Stable => ("Scene appears stable", Style::default().fg(Color::Green)),
        MotionObservation::Insufficient => evidence_reason_title(reason),
    }
}

fn evidence_reason_title(reason: MotionReason) -> (&'static str, Style) {
    match reason {
        MotionReason::EngineMoving => (
            "Directional flow detected",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        MotionReason::SupportedDirectionalShift => (
            "Supported directional shift",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        MotionReason::EngineStationary => {
            ("Scene appears stable", Style::default().fg(Color::Green))
        }
        MotionReason::TooFewTracks => ("Insufficient tracks", Style::default().fg(Color::Yellow)),
        MotionReason::TooFewRegions => ("Weak spatial support", Style::default().fg(Color::Yellow)),
        MotionReason::AmbiguousFlow => ("Ambiguous flow", Style::default().fg(Color::Yellow)),
        MotionReason::PhaseCorrelation => (
            "Phase-consensus motion",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
    }
}

fn source_label(source: MotionSource, phase_frame_span: usize) -> String {
    match source {
        MotionSource::SparseFlow => "sparse flow".into(),
        MotionSource::PhaseCorrelation if phase_frame_span > 1 => {
            format!("phase · {phase_frame_span}-frame baseline")
        }
        MotionSource::PhaseCorrelation => "phase correlation".into(),
        MotionSource::Combined => "sparse + phase".into(),
        MotionSource::Unavailable => "no consensus".into(),
    }
}

fn transition_reason_label(reason: Option<TransitionReason>) -> &'static str {
    match reason {
        Some(TransitionReason::DirectionStarted) => "motion candidate started",
        Some(TransitionReason::DirectionReversed) => "direction reversed",
        Some(TransitionReason::StabilityStarted) => "confirmation timing started",
        Some(TransitionReason::UncertainEvidence) => "evidence temporarily uncertain",
        Some(TransitionReason::UncertainGapReset) => "candidate reset after evidence gap",
        Some(TransitionReason::MotionTooShort) => "motion did not meet minimum duration",
        Some(TransitionReason::Confirmed) => "position transition confirmed",
        Some(TransitionReason::PositionUnchanged) => "confirmed direction matches current position",
        None => "no recent transition event",
    }
}

fn format_shift(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:+.1} px"))
        .unwrap_or_else(|| "—".into())
}

fn format_number(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.2}"))
        .unwrap_or_else(|| "—".into())
}

fn format_percent(value: Option<f64>) -> String {
    value
        .map(|value| format!("{:.0}%", value * 100.0))
        .unwrap_or_else(|| "—".into())
}

fn format_relative_age(age: Duration) -> String {
    format!("−{:.1}s", age.as_secs_f64())
}

fn duration_ratio(elapsed: Duration, target: Duration) -> f64 {
    if target.is_zero() {
        0.0
    } else {
        (elapsed.as_secs_f64() / target.as_secs_f64()).clamp(0.0, 1.0)
    }
}

fn dashboard_status_label(state: &MonitorState, displayed_status: MotionStatus) -> String {
    if state.camera_index.is_some() && !state.camera_connected {
        "Camera disconnected".to_owned()
    } else {
        motion_status_label(displayed_status)
    }
}

fn format_duration_ms(duration: Option<Duration>) -> String {
    duration
        .map(|duration| format!("{:.1}ms", duration.as_secs_f64() * 1000.0))
        .unwrap_or_else(|| "--".into())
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

struct TerminalSession {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
}

impl TerminalSession {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(terminal) => terminal,
            Err(error) => {
                let _ = execute!(io::stdout(), LeaveAlternateScreen);
                let _ = disable_raw_mode();
                return Err(error);
            }
        };
        Ok(Self { terminal })
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            motion_status_label(MotionStatus::InsufficientEvidence),
            "Uncertain motion evidence"
        );
        assert_eq!(motion_status_label(MotionStatus::Observing), "Observing");
        assert_eq!(
            motion_status_label(MotionStatus::WaitingForStability(
                crate::domain::MotionDirection::Up
            ),),
            "Waiting for confirmation"
        );
    }

    #[test]
    fn live_motion_direction_is_displayed_without_waiting_for_position_confirmation() {
        assert_eq!(
            motion_status_label(MotionStatus::Moving(crate::domain::MotionDirection::Down),),
            "Desk rising"
        );
        assert_eq!(
            motion_status_label(MotionStatus::Moving(crate::domain::MotionDirection::Up),),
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
            dashboard_status_label(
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
}
