//! Live presentation and input mapping. Monitor ownership and transport live
//! outside this controller; tests can drive it with an ordinary command channel.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use super::{App, CommandClient, ConfigGeometry, Screen, SettingsTab, centered, position_color};
use crate::{
    config::AppConfig,
    domain::DeskPosition,
    monitor::{RuntimeEvent, commands::RuntimeCommand},
    ui::Page,
};
#[cfg(any(test, all(target_os = "linux", feature = "linux-desktop")))]
use crate::{
    domain::MotionStatus,
    monitor::{CameraDiscovery, MonitorState},
};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    widgets::{Block, Borders, Clear, Paragraph},
};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::ui) enum Effect {
    Hide,
    Quit,
    QuitPending,
    CancelQuit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum UiHost {
    Standalone,
    Embedded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuitState {
    None,
    Confirm,
    Waiting,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Page(Page),
    Key(KeyCode),
    Camera(usize),
    Position(DeskPosition),
    Day(usize),
    Tab(SettingsTab),
    Field(usize),
    Adjust(usize, bool),
    Reselect,
    Quit,
    Hide,
    QuitSave,
    QuitDiscard,
    QuitCancel,
}

pub(in crate::ui) struct LiveUi {
    app: App,
    host: UiHost,
    hits: Vec<(Rect, Action)>,
    area: Rect,
    queued_page: Option<Page>,
    quit_state: QuitState,
    pub(in crate::ui) effects: VecDeque<Effect>,
    host_warning: Option<String>,
}

impl LiveUi {
    pub(in crate::ui) fn new(config: AppConfig, host: UiHost) -> Self {
        Self {
            app: App::new(config),
            host,
            hits: Vec::new(),
            area: Rect::default(),
            queued_page: None,
            quit_state: QuitState::None,
            effects: VecDeque::new(),
            host_warning: None,
        }
    }

    /// Request history through the shared controller rather than exposing its
    /// application state to a runtime host.
    pub(in crate::ui) fn request_history(&mut self, commands: &CommandClient) {
        self.app.request_history(commands);
    }

    pub(in crate::ui) fn notification_failed(&mut self, error: std::io::Error) {
        self.app.notification_failed(error);
    }

    pub(in crate::ui) fn render_keyboard(&self, frame: &mut Frame<'_>) {
        self.app.render(frame);
    }

    #[cfg(all(test, target_os = "linux", feature = "linux-desktop"))]
    pub(in crate::ui) fn config(&self) -> &AppConfig {
        &self.app.config
    }

    #[cfg(all(target_os = "linux", feature = "linux-desktop"))]
    pub(in crate::ui) fn state(&self) -> &MonitorState {
        &self.app.state
    }

    #[cfg(all(target_os = "linux", feature = "linux-desktop"))]
    pub(in crate::ui) fn current_screen(&self) -> Screen {
        self.app.screen
    }

    #[cfg(all(test, target_os = "linux", feature = "linux-desktop"))]
    pub(in crate::ui) fn has_error(&self) -> bool {
        self.app.error.is_some()
    }

    #[cfg(all(test, target_os = "linux", feature = "linux-desktop"))]
    pub(in crate::ui) fn configuration_pending(&self) -> bool {
        self.app.pending_config.is_some()
    }

    #[cfg(all(test, target_os = "linux", feature = "linux-desktop"))]
    pub(in crate::ui) fn has_history_dates(&self) -> bool {
        !self.app.history_dates.is_empty()
    }

    /// Bootstrap from the parent's current state, not the camera-selection
    /// event handler: applying a running camera would reset its known position.
    #[cfg(any(test, all(target_os = "linux", feature = "linux-desktop")))]
    pub(in crate::ui) fn initialize(
        &mut self,
        config: AppConfig,
        state: MonitorState,
        cameras: CameraDiscovery,
        commands: &CommandClient,
    ) {
        self.app.config = config;
        self.app.cameras = cameras.devices;
        self.app.error = cameras.error;
        self.app.displayed_motion_status = state
            .recent_observations
            .back()
            .map(|sample| sample.status)
            .unwrap_or(MotionStatus::Observing);
        self.app.last_status_sample_at = state
            .recent_observations
            .back()
            .map(|sample| sample.received_at);
        self.app.auto_select_saved_camera =
            state.camera_index.is_none() && state.position.is_none();
        self.app.screen = if state.position.is_some() {
            Screen::Dashboard
        } else if state.camera_index.is_some() {
            Screen::Position
        } else {
            Screen::Camera
        };
        self.app.state = state;
        if self.app.auto_select_saved_camera {
            self.try_initial_camera(commands);
        }
        self.resume_page(commands);
        self.app.request_history(commands);
        self.invalidate_hits();
    }

    #[cfg(any(test, all(target_os = "linux", feature = "linux-desktop")))]
    fn try_initial_camera(&mut self, commands: &CommandClient) {
        if let Some(index) = self.app.config.camera.device_index
            && self.app.cameras.iter().any(|camera| camera.index == index)
        {
            self.app.select_camera(index, commands);
        }
    }

    #[cfg(any(test, all(target_os = "linux", feature = "linux-desktop")))]
    pub(in crate::ui) fn configuration(&mut self, config: AppConfig) {
        // A clean open editor can follow external changes; a dirty editor (or
        // in-flight submission) remains exactly what the user was editing.
        if self.app.pending_config.is_none()
            && self.app.numeric_input.is_none()
            && self.app.settings_draft.as_ref() == Some(&self.app.config)
        {
            self.app.settings_draft = Some(config.clone());
            self.app.config_camera_before_edit = config.camera.device_index;
        }
        self.app.config = config;
    }

    #[cfg(any(test, all(target_os = "linux", feature = "linux-desktop")))]
    pub(in crate::ui) fn warning(&mut self, warning: Option<String>) {
        self.host_warning = warning;
    }

    pub(in crate::ui) fn transport_failure(&mut self, error: String) {
        if self.quit_state != QuitState::None {
            self.effects.push_back(Effect::CancelQuit);
        }
        self.app.pending_config = None;
        self.app.message = None;
        self.app.error = Some(error);
        self.quit_state = QuitState::None;
        if self.app.settings_draft.is_some() {
            self.app.screen = Screen::Config;
        }
    }

    pub(in crate::ui) fn runtime_event(&mut self, event: RuntimeEvent, commands: &CommandClient) {
        let matched_save = matches!(&event, RuntimeEvent::ConfigurationApplied { request_id, config }
            if self.app.pending_config.as_ref().is_some_and(|pending| pending.request_id == *request_id && pending.submitted == *config));
        let rejected = matches!(&event, RuntimeEvent::ConfigurationRejected { request_id, config, .. }
            if self.app.pending_config.as_ref().is_some_and(|pending| pending.request_id == *request_id && pending.submitted == *config));
        let stopped = matches!(event, RuntimeEvent::Stopped);
        self.app.handle_runtime_event(event, commands);
        if stopped {
            match self.host {
                UiHost::Standalone => self.effects.push_back(Effect::Quit),
                UiHost::Embedded => self.transport_failure("Monitor runtime stopped".into()),
            }
        }
        if rejected {
            if self.quit_state != QuitState::None {
                self.effects.push_back(Effect::CancelQuit);
            }
            self.quit_state = QuitState::None;
            if self.app.settings_draft.is_some() {
                self.app.screen = Screen::Config;
            }
        }
        if matched_save && self.quit_state == QuitState::Waiting {
            self.quit_state = QuitState::None;
            self.effects.push_back(Effect::Quit);
        }
        self.resume_page(commands);
        self.invalidate_hits();
    }

    pub(in crate::ui) fn tick(&mut self, commands: &CommandClient) {
        if self.app.last_history_request.elapsed() >= Duration::from_secs(15) {
            self.app.request_history(commands);
        }
    }

    pub(in crate::ui) fn invalidate_hits(&mut self) {
        self.hits.clear();
    }

    pub(in crate::ui) fn open_page(&mut self, page: Page, commands: &CommandClient) {
        if self.quit_state != QuitState::None || self.app.pending_config.is_some() {
            return;
        }
        if self.app.state.position.is_none() {
            self.queued_page = Some(page);
            return;
        }
        self.app.clear_history_confirmation = false;
        self.app.screen = match page {
            Page::Dashboard => Screen::Dashboard,
            Page::History => Screen::History,
            Page::Diagnostics => Screen::Diagnostics,
            Page::Settings => {
                self.app.open_config();
                Screen::Config
            }
        };
        if page == Page::History {
            self.app.load_selected_history(commands);
        }
        self.invalidate_hits();
    }

    fn resume_page(&mut self, commands: &CommandClient) {
        if self.app.state.position.is_some()
            && self.app.pending_config.is_none()
            && let Some(page) = self.queued_page.take()
        {
            self.open_page(page, commands);
        }
    }

    fn dirty(&self) -> bool {
        self.app.numeric_input.is_some()
            || self
                .app
                .settings_draft
                .as_ref()
                .is_some_and(|draft| *draft != self.app.config)
    }

    pub(in crate::ui) fn request_quit(&mut self) {
        if self.quit_state != QuitState::None {
            self.effects.push_back(Effect::QuitPending);
            return;
        }
        if self.dirty() || self.app.pending_config.is_some() {
            self.quit_state = QuitState::Confirm;
            self.effects.push_back(Effect::QuitPending);
        } else {
            self.effects.push_back(Effect::Quit);
        }
        self.invalidate_hits();
    }

    fn commit_numeric(&mut self) -> bool {
        let Some(input) = self.app.numeric_input.as_ref() else {
            return true;
        };
        let Ok(value) = input.parse::<u64>() else {
            self.app.message = None;
            self.app.error = Some("Enter a whole number before saving".into());
            return false;
        };
        self.app.message = None;
        self.app.set_numeric_setting(value);
        if let Some(message) = self.app.message.take() {
            self.app.error = Some(message);
            return false;
        }
        self.app.numeric_input = None;
        self.app.error = None;
        true
    }

    fn save(&mut self, commands: &CommandClient) {
        if self.app.pending_config.is_none() && self.commit_numeric() {
            self.app.save_config(&commands.command_sender());
        }
    }

    fn quit_action(&mut self, action: Action, commands: &CommandClient) {
        match action {
            Action::QuitCancel => {
                self.quit_state = QuitState::None;
                self.effects.push_back(Effect::CancelQuit);
            }
            Action::QuitDiscard if self.app.pending_config.is_none() => {
                self.app.close_config();
                self.quit_state = QuitState::None;
                self.effects.push_back(Effect::Quit);
            }
            Action::QuitSave => {
                if self.app.pending_config.is_none() && !self.dirty() {
                    self.quit_state = QuitState::None;
                    self.effects.push_back(Effect::Quit);
                    self.invalidate_hits();
                    return;
                }
                if self.app.pending_config.is_none() {
                    self.save(commands);
                }
                if self.app.pending_config.is_some() {
                    self.quit_state = QuitState::Waiting;
                } else {
                    self.quit_state = QuitState::None;
                    self.app.screen = Screen::Config;
                    self.effects.push_back(Effect::CancelQuit);
                }
            }
            _ => {}
        }
        self.invalidate_hits();
    }

    pub(in crate::ui) fn key(&mut self, key: KeyEvent, commands: &CommandClient) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.invalidate_hits();
        if self.host == UiHost::Standalone
            && (key.code == KeyCode::Char('q')
                || (key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL)))
        {
            self.effects.push_back(Effect::Quit);
            return;
        }
        if self.quit_state != QuitState::None {
            let action = match key.code {
                KeyCode::Char('s') => Action::QuitSave,
                KeyCode::Char('d') => Action::QuitDiscard,
                KeyCode::Esc | KeyCode::Char('c') => Action::QuitCancel,
                _ => return,
            };
            self.quit_action(action, commands);
            return;
        }
        if key
            .modifiers
            .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
            && matches!(key.code, KeyCode::Char('q' | 'Q'))
        {
            if self.host == UiHost::Embedded {
                self.request_quit();
            } else {
                // The keyboard-only standalone renderer has no quit modal;
                // retain its normal q/Ctrl+C exit behavior.
                self.effects.push_back(Effect::Quit);
            }
            return;
        }
        if let KeyCode::F(number @ 1..=4) = key.code {
            self.open_page(
                [
                    Page::Dashboard,
                    Page::History,
                    Page::Diagnostics,
                    Page::Settings,
                ][number as usize - 1],
                commands,
            );
            return;
        }
        if self.host == UiHost::Embedded
            && (key.code == KeyCode::Char('q')
                || (key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL)))
        {
            self.effects.push_back(Effect::Hide);
            return;
        }
        if self.host == UiHost::Embedded
            && key.code == KeyCode::Esc
            && !matches!(
                self.app.screen,
                Screen::Config | Screen::History | Screen::Diagnostics
            )
        {
            self.effects.push_back(Effect::Hide);
            return;
        }
        if self.app.pending_config.is_some() {
            return;
        }
        if self.app.screen == Screen::Config {
            if key.code == KeyCode::Char('s') {
                self.save(commands);
            } else if key.code == KeyCode::Enter && self.app.numeric_input.is_some() {
                self.commit_numeric();
            } else {
                self.app.handle_config_key(key, &commands.command_sender());
            }
            return;
        }
        if key.code == KeyCode::Char('r') && self.app.screen != Screen::Config {
            self.reselect(commands);
            return;
        }
        if self.app.screen == Screen::History && !self.app.clear_history_confirmation {
            let selected = self.app.history_selected;
            let index = match key.code {
                KeyCode::PageUp => Some(selected.saturating_sub(5)),
                KeyCode::PageDown => Some(selected.saturating_add(5)),
                KeyCode::Home => Some(0),
                KeyCode::End => Some(self.app.history_dates.len().saturating_sub(1)),
                _ => None,
            };
            if let Some(index) = index {
                self.select_day(index, commands);
                return;
            }
        }
        // Page shortcuts are translated rather than reinitializing settings.
        if self.app.screen == Screen::Dashboard {
            match key.code {
                KeyCode::Char('h') => {
                    self.open_page(Page::History, commands);
                    return;
                }
                KeyCode::Char('d') => {
                    self.open_page(Page::Diagnostics, commands);
                    return;
                }
                KeyCode::Char('c') => {
                    self.open_page(Page::Settings, commands);
                    return;
                }
                _ => {}
            }
        }
        if self.app.handle_key(key, commands) {
            self.effects.push_back(Effect::Quit);
        }
    }

    fn reselect(&mut self, commands: &CommandClient) {
        if self.app.pending_config.is_some() {
            return;
        }
        self.app.auto_select_saved_camera = false;
        self.app.screen = Screen::Camera;
        self.app.error = Some("Searching for cameras…".into());
        if commands.send(RuntimeCommand::DiscoverCameras).is_err() {
            self.transport_failure("Monitor runtime stopped".into());
        }
        self.invalidate_hits();
    }

    fn select_day(&mut self, index: usize, commands: &CommandClient) {
        self.app.history_selected = index.min(self.app.history_dates.len().saturating_sub(1));
        self.app.selected_summary = self
            .app
            .history_dates
            .get(self.app.history_selected)
            .and_then(|date| {
                self.app
                    .history_summaries
                    .iter()
                    .copied()
                    .find(|summary| summary.date == *date)
            });
        self.app.load_selected_history(commands);
        self.invalidate_hits();
    }

    fn action(&mut self, action: Action, commands: &CommandClient) {
        if self.quit_state != QuitState::None {
            self.quit_action(action, commands);
            return;
        }
        match action {
            Action::Hide => {
                if self.host == UiHost::Embedded {
                    self.effects.push_back(Effect::Hide);
                } else {
                    self.effects.push_back(Effect::Quit);
                }
            }
            Action::Quit => self.request_quit(),
            Action::Page(page) => self.open_page(page, commands),
            _ if self.app.pending_config.is_some() => {}
            Action::Key(code) => self.key(KeyEvent::new(code, KeyModifiers::NONE), commands),
            Action::Reselect => self.reselect(commands),
            Action::Camera(index) => {
                self.app.selected_camera = index;
            }
            Action::Position(position) => {
                self.app.selected_position = position;
            }
            Action::Day(index) => self.select_day(index, commands),
            Action::Tab(tab) if self.commit_numeric() => {
                self.app.settings_tab = tab;
                self.app.settings_row = 0;
            }
            Action::Field(row) if self.commit_numeric() => {
                self.app.settings_row = row;
                if !(self.app.settings_tab == SettingsTab::Camera && row == 0) {
                    self.app.numeric_input = Some(String::new());
                }
            }
            Action::Adjust(row, increase) if self.commit_numeric() => {
                self.app.settings_row = row;
                self.app.adjust_setting(increase);
            }
            _ => {}
        }
        self.invalidate_hits();
    }

    pub(in crate::ui) fn mouse(&mut self, event: MouseEvent, commands: &CommandClient) {
        let point = Position::new(event.column, event.row);
        if !self.area.contains(point) {
            return;
        }
        if event.kind == MouseEventKind::Down(MouseButton::Left) {
            if let Some(action) = self
                .hits
                .iter()
                .find(|(rect, _)| rect.contains(point))
                .map(|(_, action)| *action)
            {
                self.action(action, commands);
            }
        } else if self.quit_state == QuitState::None && self.app.pending_config.is_none() {
            let down = match event.kind {
                MouseEventKind::ScrollDown => true,
                MouseEventKind::ScrollUp => false,
                _ => return,
            };
            match self.app.screen {
                Screen::History if !self.app.clear_history_confirmation => self.select_day(
                    if down {
                        self.app.history_selected.saturating_add(3)
                    } else {
                        self.app.history_selected.saturating_sub(3)
                    },
                    commands,
                ),
                Screen::Diagnostics => self.key(
                    KeyEvent::new(
                        if down {
                            KeyCode::PageDown
                        } else {
                            KeyCode::PageUp
                        },
                        KeyModifiers::NONE,
                    ),
                    commands,
                ),
                Screen::Camera => self.key(
                    KeyEvent::new(
                        if down { KeyCode::Down } else { KeyCode::Up },
                        KeyModifiers::NONE,
                    ),
                    commands,
                ),
                _ => {}
            }
        }
    }

    fn controls(&mut self, frame: &mut Frame<'_>, area: Rect, controls: &[(&str, Action)]) {
        let columns = Layout::horizontal(
            controls
                .iter()
                .map(|(label, _)| Constraint::Length(label.len() as u16 + 2)),
        )
        .split(area);
        for ((label, action), rect) in controls.iter().zip(columns.iter()) {
            let active = matches!(
                (action, self.app.screen),
                (Action::Page(Page::Dashboard), Screen::Dashboard)
                    | (Action::Page(Page::History), Screen::History)
                    | (Action::Page(Page::Diagnostics), Screen::Diagnostics)
                    | (Action::Page(Page::Settings), Screen::Config)
            );
            let style = if active {
                Style::default()
                    .fg(crate::ui::theme::CYAN)
                    .bg(Color::Rgb(33, 49, 56))
                    .add_modifier(Modifier::BOLD)
            } else if matches!(action, Action::Page(_)) {
                Style::default().fg(crate::ui::theme::TEXT)
            } else {
                Style::default().fg(crate::ui::theme::CYAN)
            };
            frame.render_widget(Paragraph::new(*label).style(style), *rect);
            if !rect.is_empty() {
                self.hits.push((*rect, *action));
            }
        }
    }

    pub(in crate::ui) fn render(&mut self, frame: &mut Frame<'_>, area: Rect) {
        self.area = area.intersection(frame.area());
        self.hits.clear();
        if self.area.is_empty() {
            return;
        }
        // A persistent tray warning must not hide camera/setup errors or the
        // result of the user's last action.
        let messages: Vec<_> = [&self.app.error, &self.host_warning, &self.app.message]
            .into_iter()
            .filter_map(|message| message.as_deref())
            .collect();
        let status = (!messages.is_empty()).then(|| messages.join(" · "));
        let rows = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(u16::from(status.is_some())),
            Constraint::Length(1), // Non-clickable gap above global navigation.
            Constraint::Length(1),
        ])
        .split(self.area);
        let mut navigation = vec![
            (" F1 Dashboard ", Action::Page(Page::Dashboard)),
            (" F2 History ", Action::Page(Page::History)),
            (" F3 Diagnostics ", Action::Page(Page::Diagnostics)),
            (" F4 Settings ", Action::Page(Page::Settings)),
        ];
        if self.host == UiHost::Standalone {
            navigation.extend([("[Exit]", Action::Hide), ("[Quit]", Action::Quit)]);
        }
        self.controls(frame, rows[4], &navigation);
        let content = rows[0];
        // If the window cannot fit the gap, omit page actions rather than
        // squeezing a destructive action directly against navigation.
        let controls = if rows[3].is_empty() {
            Rect::default()
        } else {
            rows[1]
        };
        match self.app.screen {
            Screen::Dashboard => {
                super::super::dashboard::render_with_history_status(
                    frame,
                    content,
                    &self.app.state,
                    self.app.today_summary,
                    self.app.displayed_motion_status,
                    self.app.config.user.daily_standing_goal_minutes,
                    super::super::dashboard::RenderOptions {
                        footer_hint: Some(""),
                        history_status: Some(&self.app.history_status),
                        goal_achievement: self.app.today_goal_achievement(),
                        goal_celebration_started_at: self.app.goal_celebration_started_at,
                        show_live_status: false,
                    },
                );
                self.controls(
                    frame,
                    controls,
                    &[
                        ("[f Correct position]", Action::Key(KeyCode::Char('f'))),
                        ("[Change camera]", Action::Reselect),
                    ],
                );
            }
            Screen::Config => {
                let config_area = centered(content, 88, 13);
                self.app
                    .render_config_at(frame, config_area, super::ConfigLayout::Interactive);
                let geometry = ConfigGeometry::new(config_area, self.app.settings_tab.count());
                self.hits.extend(
                    geometry
                        .tabs
                        .into_iter()
                        .zip(SettingsTab::ALL)
                        .map(|(rect, tab)| (rect, Action::Tab(tab))),
                );
                for (index, (field, minus, plus)) in geometry.rows.into_iter().enumerate() {
                    self.hits.extend([
                        (field, Action::Field(index)),
                        (minus, Action::Adjust(index, false)),
                        (plus, Action::Adjust(index, true)),
                    ]);
                }
                self.hits.extend([
                    (geometry.save, Action::Key(KeyCode::Char('s'))),
                    (geometry.cancel, Action::Key(KeyCode::Esc)),
                ]);
            }
            Screen::History => {
                super::super::history::render_at(
                    frame,
                    content,
                    &self.app.history_dates,
                    &self.app.history_summaries,
                    super::super::history::HistoryRenderOptions {
                        selected: self.app.history_selected,
                        selected_summary: self.app.selected_summary,
                        clear_confirmation: false,
                        status: &self.app.history_status,
                        warnings: &self.app.state.warnings,
                        goal_achievements: &self.app.goal_achievements,
                    },
                    true,
                );
                if self.app.clear_history_confirmation {
                    self.controls(
                        frame,
                        controls,
                        &[
                            ("[Delete all history? Yes]", Action::Key(KeyCode::Char('y'))),
                            ("[Cancel]", Action::Key(KeyCode::Char('n'))),
                        ],
                    );
                } else {
                    self.hits.extend(
                        super::super::history::day_regions(
                            content,
                            self.app.history_dates.len(),
                            self.app.history_selected,
                            self.app.state.warnings.entries().len(),
                        )
                        .into_iter()
                        .map(|(index, rect)| (rect, Action::Day(index))),
                    );
                    self.controls(
                        frame,
                        controls,
                        &[("[Clear history]", Action::Key(KeyCode::Char('x')))],
                    );
                }
            }
            Screen::Diagnostics => {
                let (state, display_time) = self
                    .app
                    .diagnostics_frozen
                    .as_ref()
                    .map(|(state, at)| (state, *at))
                    .unwrap_or((&self.app.state, Instant::now()));
                super::super::diagnostics::render(
                    frame,
                    content,
                    state,
                    super::super::diagnostics::RenderOptions {
                        display_time,
                        frozen: self.app.diagnostics_frozen.is_some(),
                        details: self.app.diagnostics_details,
                        scroll: self.app.diagnostic_scroll,
                        motion_target: Duration::from_secs(
                            self.app.config.detection.minimum_motion_duration,
                        ),
                        stable_target: Duration::from_secs(
                            self.app.config.detection.stability_duration,
                        ),
                        footer_hint: Some(""),
                    },
                );
                self.controls(
                    frame,
                    controls,
                    &[
                        (
                            if self.app.diagnostics_details {
                                "[i Less detail]"
                            } else {
                                "[i Details]"
                            },
                            Action::Key(KeyCode::Char('i')),
                        ),
                        (
                            if self.app.diagnostics_frozen.is_some() {
                                "[p Unfreeze]"
                            } else {
                                "[p Freeze]"
                            },
                            Action::Key(KeyCode::Char('p')),
                        ),
                        ("[Up]", Action::Key(KeyCode::Up)),
                        ("[Down]", Action::Key(KeyCode::Down)),
                        ("[Change camera]", Action::Reselect),
                    ],
                );
            }
            Screen::Camera | Screen::Position => self.render_setup(frame, content, controls),
        }
        if let Some(status) = status {
            frame.render_widget(
                Paragraph::new(status.as_str()).style(Style::default().fg(Color::Yellow)),
                rows[2],
            );
        }
        if self.quit_state != QuitState::None {
            self.hits.clear();
            let modal = centered(self.area, 66, 7);
            frame.render_widget(Clear, modal);
            let block = Block::default()
                .borders(Borders::ALL)
                .title(" Quit DeskEye? ");
            let inner = block.inner(modal);
            frame.render_widget(block, modal);
            let modal_rows =
                Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(inner);
            frame.render_widget(Paragraph::new(if self.quit_state == QuitState::Waiting { "Waiting for settings to be saved and applied.\nCancel keeps DeskEye running." }
                else if self.app.pending_config.is_some() { "A settings change is pending. Save waits for its result.\nDiscard is unavailable until the result arrives." }
                else { "You have unsaved settings.\nSave, discard the draft, or cancel quitting." }), modal_rows[0]);
            if self.app.pending_config.is_some() {
                self.controls(
                    frame,
                    modal_rows[1],
                    &[
                        ("[s Save / wait]", Action::QuitSave),
                        ("[c Cancel]", Action::QuitCancel),
                    ],
                );
            } else {
                self.controls(
                    frame,
                    modal_rows[1],
                    &[
                        ("[s Save]", Action::QuitSave),
                        ("[d Discard]", Action::QuitDiscard),
                        ("[c Cancel]", Action::QuitCancel),
                    ],
                );
            }
        }
        self.hits
            .retain(|(rect, _)| !rect.is_empty() && rect.intersection(self.area) == *rect);
    }

    fn render_setup(&mut self, frame: &mut Frame<'_>, content: Rect, controls: Rect) {
        let camera = self.app.screen == Screen::Camera;
        let area = centered(content, 72, if camera { 18 } else { 10 });
        let block = Block::default().borders(Borders::ALL).title(if camera {
            " DeskEye · Camera "
        } else {
            " DeskEye · Starting position "
        });
        let inner = block.inner(area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(if camera {
                "Choose the camera mounted on your desk"
            } else {
                "What position is your desk in right now?"
            }),
            Rect::new(inner.x, inner.y, inner.width, inner.height.min(1)),
        );
        let choices = Rect::new(
            inner.x,
            inner.y.saturating_add(2),
            inner.width,
            inner.height.saturating_sub(2),
        )
        .intersection(inner);
        if camera {
            let visible = usize::from(choices.height);
            let first = self
                .app
                .selected_camera
                .saturating_sub(visible.saturating_sub(1));
            for (offset, (index, device)) in self
                .app
                .cameras
                .iter()
                .enumerate()
                .skip(first)
                .take(visible)
                .enumerate()
            {
                let rect = Rect::new(choices.x, choices.y + offset as u16, choices.width, 1);
                frame.render_widget(
                    Paragraph::new(format!(
                        "{}{}",
                        if index == self.app.selected_camera {
                            "❯ "
                        } else {
                            "  "
                        },
                        device.label()
                    ))
                    .style(Style::default().fg(Color::Cyan)),
                    rect,
                );
                self.hits.push((rect, Action::Camera(index)));
            }
            self.controls(
                frame,
                controls,
                &[
                    ("[Enter Select camera]", Action::Key(KeyCode::Enter)),
                    ("[r Rescan]", Action::Reselect),
                ],
            );
        } else {
            for (index, position) in [DeskPosition::Sitting, DeskPosition::Standing]
                .into_iter()
                .enumerate()
                .take(usize::from(choices.height))
            {
                let rect = Rect::new(choices.x, choices.y + index as u16, choices.width, 1);
                frame.render_widget(
                    Paragraph::new(format!(
                        "{}{}",
                        if position == self.app.selected_position {
                            "❯ "
                        } else {
                            "  "
                        },
                        position.as_str()
                    ))
                    .style(Style::default().fg(position_color(position))),
                    rect,
                );
                self.hits.push((rect, Action::Position(position)));
            }
            self.controls(
                frame,
                controls,
                &[
                    ("[Enter Confirm position]", Action::Key(KeyCode::Enter)),
                    ("[Change camera]", Action::Reselect),
                ],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::history::HistoryStatus;
    use crate::{
        history::DailySummary,
        monitor::{HistoryLoadError, HistorySnapshot, commands::RuntimeCommand},
        osal::camera::CameraDevice,
    };
    use chrono::Local;
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::mpsc::{self, Receiver};

    fn fixture(embedded: bool) -> (LiveUi, CommandClient, Receiver<RuntimeCommand>) {
        let (sender, received) = mpsc::channel();
        (
            LiveUi::new(
                AppConfig::default(),
                if embedded {
                    UiHost::Embedded
                } else {
                    UiHost::Standalone
                },
            ),
            CommandClient(sender),
            received,
        )
    }
    fn discovery() -> CameraDiscovery {
        CameraDiscovery {
            devices: vec![
                CameraDevice {
                    index: 4,
                    name: Some("Desk camera".into()),
                },
                CameraDevice {
                    index: 9,
                    name: None,
                },
            ],
            error: None,
        }
    }
    fn running(ui: &mut LiveUi, commands: &CommandClient) {
        ui.initialize(
            ui.app.config.clone(),
            MonitorState {
                camera_index: Some(4),
                camera_connected: true,
                position: Some(DeskPosition::Standing),
                ..Default::default()
            },
            discovery(),
            commands,
        );
    }
    fn key(ui: &mut LiveUi, commands: &CommandClient, code: KeyCode) {
        ui.key(KeyEvent::new(code, KeyModifiers::NONE), commands);
    }
    fn draw(ui: &mut LiveUi, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| ui.render(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn click(ui: &mut LiveUi, commands: &CommandClient, action_test: impl Fn(Action) -> bool) {
        let rect = ui
            .hits
            .iter()
            .find(|(_, action)| action_test(*action))
            .unwrap()
            .0;
        ui.mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rect.x,
                row: rect.y,
                modifiers: KeyModifiers::NONE,
            },
            commands,
        );
    }
    fn settings(ui: &mut LiveUi, commands: &CommandClient) {
        ui.open_page(Page::Settings, commands);
        ui.app.settings_tab = SettingsTab::Detection;
    }
    fn ack(ui: &mut LiveUi, commands: &CommandClient, accepted: bool) {
        let pending = ui.app.pending_config.as_ref().unwrap().clone();
        ui.runtime_event(
            if accepted {
                RuntimeEvent::ConfigurationApplied {
                    request_id: pending.request_id,
                    config: pending.submitted,
                }
            } else {
                RuntimeEvent::ConfigurationRejected {
                    request_id: pending.request_id,
                    config: pending.submitted,
                    message: "Disk is full".into(),
                }
            },
            commands,
        );
    }
    fn request_dirty_quit(ui: &mut LiveUi) {
        ui.request_quit();
        assert_eq!(ui.effects.pop_front(), Some(Effect::QuitPending));
    }

    #[test]
    fn reconnect_bootstrap_uses_parent_position_without_resetting_camera() {
        let (mut ui, commands, received) = fixture(true);
        ui.open_page(Page::Diagnostics, &commands);
        running(&mut ui, &commands);
        assert_eq!(ui.app.screen, Screen::Diagnostics);
        assert_eq!(ui.app.state.position, Some(DeskPosition::Standing));
        assert!(!ui.app.auto_select_saved_camera);
        ui.runtime_event(RuntimeEvent::CamerasDiscovered(discovery()), &commands);
        assert_eq!(ui.app.screen, Screen::Diagnostics);
        assert!(
            received
                .try_iter()
                .all(|command| matches!(command, RuntimeCommand::LoadHistory(_)))
        );
    }

    #[test]
    fn host_warnings_are_visible_and_clear_without_mutating_monitor_state() {
        let (mut ui, commands, _received) = fixture(true);
        running(&mut ui, &commands);
        ui.warning(Some("Panel unavailable".into()));
        assert!(draw(&mut ui, 96, 30).contains("Panel unavailable"));
        ui.warning(None);
        assert!(!draw(&mut ui, 96, 30).contains("Panel unavailable"));
        assert_eq!(ui.app.state.position, Some(DeskPosition::Standing));
    }

    #[test]
    fn a_missing_tray_does_not_mask_camera_errors() {
        let (mut ui, commands, _received) = fixture(true);
        running(&mut ui, &commands);
        ui.warning(Some("Panel unavailable".into()));
        ui.app.error = Some("Camera discovery failed".into());
        let text = draw(&mut ui, 96, 30);
        assert!(text.contains("Camera discovery failed"));
        assert!(text.contains("Panel unavailable"));
    }

    #[test]
    fn bootstrap_setup_depends_only_on_known_state() {
        for (camera, position, screen) in [
            (None, None, Screen::Camera),
            (Some(4), None, Screen::Position),
            (Some(4), Some(DeskPosition::Sitting), Screen::Dashboard),
        ] {
            let (mut ui, commands, _) = fixture(true);
            ui.initialize(
                AppConfig::default(),
                MonitorState {
                    camera_index: camera,
                    position,
                    ..Default::default()
                },
                discovery(),
                &commands,
            );
            assert_eq!(ui.app.screen, screen);
            assert_eq!(ui.app.state.position, position);
        }
    }

    #[test]
    fn saved_camera_waits_for_discovery_and_is_applied_once() {
        let (mut ui, commands, received) = fixture(true);
        let mut config = ui.app.config.clone();
        config.camera.device_index = Some(4);
        ui.initialize(
            config,
            MonitorState::default(),
            CameraDiscovery {
                devices: vec![],
                error: None,
            },
            &commands,
        );
        assert!(
            received
                .try_iter()
                .all(|command| matches!(command, RuntimeCommand::LoadHistory(_)))
        );
        ui.runtime_event(RuntimeEvent::CamerasDiscovered(discovery()), &commands);
        assert!(matches!(
            received.try_recv().unwrap(),
            RuntimeCommand::ApplyConfig { .. }
        ));
        ack(&mut ui, &commands, true);
        ui.runtime_event(RuntimeEvent::CamerasDiscovered(discovery()), &commands);
        assert!(received.try_recv().is_err());
        assert_eq!(ui.app.screen, Screen::Position);
    }

    #[test]
    fn explicit_recovery_never_autoreselects_saved_camera() {
        let (mut ui, commands, received) = fixture(true);
        running(&mut ui, &commands);
        ui.app.config.camera.device_index = Some(4);
        key(&mut ui, &commands, KeyCode::Char('r'));
        received.try_iter().for_each(drop);
        ui.runtime_event(RuntimeEvent::CamerasDiscovered(discovery()), &commands);
        assert_eq!(ui.app.screen, Screen::Camera);
        assert!(received.try_recv().is_err());
        key(&mut ui, &commands, KeyCode::Down);
        key(&mut ui, &commands, KeyCode::Enter);
        assert!(
            matches!(received.try_recv().unwrap(), RuntimeCommand::ApplyConfig { config, .. } if config.camera.device_index == Some(9))
        );
        ack(&mut ui, &commands, true);
        key(&mut ui, &commands, KeyCode::Down);
        key(&mut ui, &commands, KeyCode::Enter);
        assert!(matches!(
            received.try_recv().unwrap(),
            RuntimeCommand::SetInitialPosition(DeskPosition::Standing)
        ));
    }

    #[test]
    fn camera_failure_returns_position_setup_to_reselection() {
        let (mut ui, commands, _received) = fixture(true);
        ui.app.screen = Screen::Position;
        let mut state = MonitorState {
            camera_index: Some(4),
            ..Default::default()
        };
        state.warnings.camera = Some("Camera disconnected".into());
        ui.runtime_event(RuntimeEvent::StateChanged(Box::new(state)), &commands);
        assert_eq!(ui.app.screen, Screen::Camera);
        assert!(draw(&mut ui, 96, 30).contains("Camera disconnected"));
    }

    #[test]
    fn settings_numbers_and_f_keys_preserve_active_editor_and_draft() {
        let (mut ui, commands, _received) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        key(&mut ui, &commands, KeyCode::Char('7'));
        key(&mut ui, &commands, KeyCode::F(2));
        assert_eq!(ui.app.screen, Screen::History);
        key(&mut ui, &commands, KeyCode::F(4));
        assert_eq!(ui.app.numeric_input.as_deref(), Some("7"));
        assert_eq!(ui.app.settings_tab, SettingsTab::Detection);
        key(&mut ui, &commands, KeyCode::Char('s'));
        assert_eq!(
            ui.app
                .pending_config
                .as_ref()
                .unwrap()
                .submitted
                .detection
                .minimum_motion_duration,
            7
        );
    }

    #[test]
    fn mouse_save_commits_typing_and_waits_for_matching_ack() {
        let (mut ui, commands, received) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        let original = ui.app.config.clone();
        key(&mut ui, &commands, KeyCode::Char('8'));
        draw(&mut ui, 96, 30);
        click(&mut ui, &commands, |action| {
            matches!(action, Action::Key(KeyCode::Char('s')))
        });
        assert_eq!(ui.app.config, original);
        assert!(
            received
                .try_iter()
                .any(|command| matches!(command, RuntimeCommand::ApplyConfig { .. }))
        );
        let pending = ui.app.pending_config.as_ref().unwrap().clone();
        ui.runtime_event(
            RuntimeEvent::ConfigurationApplied {
                request_id: pending.request_id + 1,
                config: pending.submitted.clone(),
            },
            &commands,
        );
        assert!(ui.app.pending_config.is_some());
        ack(&mut ui, &commands, true);
        assert_eq!(ui.app.config.detection.minimum_motion_duration, 8);
    }

    #[test]
    fn invalid_typed_save_never_submits_previous_value() {
        for input in ["", "0", "61", "18446744073709551616"] {
            let (mut ui, commands, received) = fixture(true);
            running(&mut ui, &commands);
            settings(&mut ui, &commands);
            received.try_iter().for_each(drop);
            ui.app.numeric_input = Some(input.into());
            draw(&mut ui, 80, 26);
            click(&mut ui, &commands, |action| {
                matches!(action, Action::Key(KeyCode::Char('s')))
            });
            assert_eq!(ui.app.numeric_input.as_deref(), Some(input));
            assert!(ui.app.error.is_some());
            assert!(ui.app.pending_config.is_none());
            assert!(received.try_recv().is_err());
        }
    }

    #[test]
    fn pending_save_blocks_edit_discard_navigation_and_duplicate_requests() {
        let (mut ui, commands, received) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        key(&mut ui, &commands, KeyCode::Char('+'));
        key(&mut ui, &commands, KeyCode::Char('s'));
        let draft = ui.app.settings_draft.clone();
        received.try_iter().for_each(drop);
        for code in [
            KeyCode::F(1),
            KeyCode::Esc,
            KeyCode::Char('+'),
            KeyCode::Char('s'),
        ] {
            key(&mut ui, &commands, code);
        }
        assert_eq!(ui.app.settings_draft, draft);
        assert_eq!(ui.app.screen, Screen::Config);
        assert!(received.try_recv().is_err());
        request_dirty_quit(&mut ui);
        key(&mut ui, &commands, KeyCode::Char('d'));
        assert!(ui.effects.is_empty());
        assert!(ui.app.pending_config.is_some());
        key(&mut ui, &commands, KeyCode::Char('c'));
        assert_eq!(ui.effects.pop_front(), Some(Effect::CancelQuit));
        assert_eq!(ui.quit_state, QuitState::None);
    }

    #[test]
    fn quit_save_waits_for_ack_and_rejection_leaves_editable_draft() {
        for accepted in [true, false] {
            let (mut ui, commands, _received) = fixture(true);
            running(&mut ui, &commands);
            settings(&mut ui, &commands);
            key(&mut ui, &commands, KeyCode::Char('9'));
            request_dirty_quit(&mut ui);
            key(&mut ui, &commands, KeyCode::Char('s'));
            assert_eq!(ui.quit_state, QuitState::Waiting);
            assert!(ui.effects.is_empty());
            ack(&mut ui, &commands, accepted);
            if accepted {
                assert_eq!(ui.effects.pop_front(), Some(Effect::Quit));
            } else {
                assert_eq!(ui.effects.pop_front(), Some(Effect::CancelQuit));
                assert!(ui.effects.is_empty());
                assert!(ui.app.pending_config.is_none());
                assert_eq!(ui.app.screen, Screen::Config);
                assert_eq!(ui.app.error.as_deref(), Some("Disk is full"));
                key(&mut ui, &commands, KeyCode::Char('+'));
                assert_eq!(
                    ui.app
                        .settings_draft
                        .as_ref()
                        .unwrap()
                        .detection
                        .minimum_motion_duration,
                    10
                );
            }
        }
    }

    #[test]
    fn quit_cancel_discard_clean_and_invalid_save_are_distinct() {
        let (mut ui, commands, _received) = fixture(true);
        running(&mut ui, &commands);
        ui.request_quit();
        assert_eq!(ui.effects.pop_front(), Some(Effect::Quit));
        settings(&mut ui, &commands);
        key(&mut ui, &commands, KeyCode::Char('+'));
        let draft = ui.app.settings_draft.clone();
        request_dirty_quit(&mut ui);
        key(&mut ui, &commands, KeyCode::Esc);
        assert_eq!(ui.effects.pop_front(), Some(Effect::CancelQuit));
        assert_eq!(ui.app.settings_draft, draft);
        assert!(ui.effects.is_empty());
        ui.app.numeric_input = Some("999".into());
        request_dirty_quit(&mut ui);
        key(&mut ui, &commands, KeyCode::Char('s'));
        assert_eq!(ui.effects.pop_front(), Some(Effect::CancelQuit));
        assert_eq!(ui.quit_state, QuitState::None);
        assert!(ui.app.error.is_some());
        assert!(ui.effects.is_empty());
        request_dirty_quit(&mut ui);
        key(&mut ui, &commands, KeyCode::Char('d'));
        assert!(ui.app.settings_draft.is_none());
        assert_eq!(ui.effects.pop_front(), Some(Effect::Quit));
    }

    #[test]
    fn cancel_quit_during_pending_save_does_not_cancel_the_save() {
        let (mut ui, commands, _received) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        key(&mut ui, &commands, KeyCode::Char('+'));
        request_dirty_quit(&mut ui);
        key(&mut ui, &commands, KeyCode::Char('s'));
        key(&mut ui, &commands, KeyCode::Esc);
        ack(&mut ui, &commands, true);
        assert_eq!(ui.effects.pop_front(), Some(Effect::CancelQuit));
        assert!(ui.effects.is_empty());
        assert!(ui.app.pending_config.is_none());
    }

    #[test]
    fn external_configuration_does_not_overwrite_dirty_or_pending_drafts() {
        let (mut ui, commands, _received) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        key(&mut ui, &commands, KeyCode::Char('+'));
        let draft = ui.app.settings_draft.clone();
        let mut external = ui.app.config.clone();
        external.activity.poll_interval = 3;
        ui.configuration(external.clone());
        assert_eq!(ui.app.settings_draft, draft);
        assert_eq!(ui.app.config, external);
    }

    #[test]
    fn transport_failures_release_pending_settings_and_quit_intent() {
        let (mut ui, commands, _received) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        key(&mut ui, &commands, KeyCode::Char('+'));
        request_dirty_quit(&mut ui);
        key(&mut ui, &commands, KeyCode::Char('s'));
        ui.transport_failure("Desktop command failed".into());
        assert_eq!(ui.effects.pop_front(), Some(Effect::CancelQuit));
        assert!(ui.app.pending_config.is_none());
        assert!(ui.app.settings_draft.is_some());
        assert_eq!(ui.quit_state, QuitState::None);
        assert!(ui.effects.is_empty());
    }

    #[test]
    fn hide_never_sends_shutdown_or_discards_pending_drafts() {
        let (mut ui, commands, received) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        key(&mut ui, &commands, KeyCode::Char('+'));
        key(&mut ui, &commands, KeyCode::Char('s'));
        received.try_iter().for_each(drop);
        key(&mut ui, &commands, KeyCode::Char('q'));
        assert_eq!(ui.effects.pop_front(), Some(Effect::Hide));
        ui.key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &commands,
        );
        assert_eq!(ui.effects.pop_front(), Some(Effect::Hide));
        assert!(ui.app.pending_config.is_some());
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn standalone_navigation_waits_until_camera_and_position_setup_are_complete() {
        for screen in [Screen::Camera, Screen::Position] {
            for (number, destination) in [
                (1, Screen::Dashboard),
                (2, Screen::History),
                (3, Screen::Diagnostics),
                (4, Screen::Config),
            ] {
                let (mut ui, commands, _received) = fixture(false);
                ui.app.screen = screen;
                ui.app.state.camera_index = (screen == Screen::Position).then_some(4);
                key(&mut ui, &commands, KeyCode::F(number));
                assert_eq!(ui.app.screen, screen);
                assert!(ui.app.settings_draft.is_none());

                ui.runtime_event(
                    RuntimeEvent::StateChanged(Box::new(MonitorState {
                        camera_index: Some(4),
                        position: Some(DeskPosition::Standing),
                        ..Default::default()
                    })),
                    &commands,
                );
                assert_eq!(ui.app.screen, destination);
            }
        }
    }

    #[test]
    fn standalone_exit_keys_work_while_settings_are_pending() {
        for exit in [
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let (mut ui, commands, _received) = fixture(false);
            running(&mut ui, &commands);
            settings(&mut ui, &commands);
            key(&mut ui, &commands, KeyCode::Char('+'));
            key(&mut ui, &commands, KeyCode::Char('s'));
            assert!(ui.app.pending_config.is_some());

            ui.key(exit, &commands);
            assert_eq!(ui.effects.pop_front(), Some(Effect::Quit));
            assert!(ui.app.pending_config.is_some());
            assert_eq!(ui.quit_state, QuitState::None);
        }
    }

    #[test]
    fn stopped_runtime_exits_standalone_but_reports_embedded_failure() {
        for host in [UiHost::Standalone, UiHost::Embedded] {
            let (mut ui, commands, _received) = fixture(host == UiHost::Embedded);
            ui.runtime_event(RuntimeEvent::Stopped, &commands);
            match host {
                UiHost::Standalone => {
                    assert_eq!(ui.effects.pop_front(), Some(Effect::Quit));
                    assert!(ui.app.error.is_none());
                }
                UiHost::Embedded => {
                    assert!(ui.effects.is_empty());
                    assert_eq!(ui.app.error.as_deref(), Some("Monitor runtime stopped"));
                }
            }
        }
    }

    #[test]
    fn standalone_quit_shortcut_does_not_open_an_invisible_confirmation() {
        let (mut ui, commands, _received) = fixture(false);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        ui.app
            .settings_draft
            .as_mut()
            .unwrap()
            .camera
            .processing_fps = 4;
        ui.key(
            KeyEvent::new(
                KeyCode::Char('q'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            &commands,
        );
        assert_eq!(ui.effects.pop_front(), Some(Effect::Quit));
        assert_eq!(ui.quit_state, QuitState::None);
    }

    #[test]
    fn normal_escape_hides_embedded_but_standalone_exits() {
        for embedded in [true, false] {
            let (mut ui, commands, received) = fixture(embedded);
            running(&mut ui, &commands);
            key(&mut ui, &commands, KeyCode::Esc);
            assert_eq!(
                ui.effects.pop_front(),
                Some(if embedded { Effect::Hide } else { Effect::Quit })
            );
            assert!(
                received
                    .try_iter()
                    .all(|command| !matches!(command, RuntimeCommand::Shutdown))
            );
        }
    }

    #[test]
    fn page_actions_and_navigation_have_a_blank_non_clickable_row_between_them() {
        for embedded in [true, false] {
            for warning in [None, Some("Panel unavailable".into())] {
                for (width, height) in [(112, 36), (80, 26), (40, 12), (20, 6)] {
                    let (mut ui, commands, _received) = fixture(embedded);
                    running(&mut ui, &commands);
                    ui.warning(warning.clone());
                    for page in [
                        Page::Dashboard,
                        Page::History,
                        Page::Diagnostics,
                        Page::Settings,
                    ] {
                        ui.open_page(page, &commands);
                        let text = draw(&mut ui, width, height);
                        let navigation = ui
                            .hits
                            .iter()
                            .find(|(_, action)| matches!(action, Action::Page(Page::Dashboard)))
                            .unwrap()
                            .0;
                        let gap_row = navigation.y - 1;
                        assert!(
                            text.lines()
                                .nth(gap_row as usize)
                                .unwrap()
                                .trim()
                                .is_empty()
                        );
                        for (rect, action) in &ui.hits {
                            assert!(
                                rect.y > gap_row || rect.bottom() <= gap_row,
                                "clickable region occupies the spacer: {action:?} at {rect:?}"
                            );
                            if !matches!(action, Action::Page(_) | Action::Hide | Action::Quit) {
                                assert!(
                                    rect.bottom() <= gap_row,
                                    "page action is too close to navigation: {action:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn clicks_in_the_navigation_gap_cannot_request_or_confirm_history_deletion() {
        for embedded in [true, false] {
            for confirming in [true, false] {
                for warning in [None, Some("Panel unavailable".into())] {
                    for (width, height) in [(112, 36), (80, 26), (40, 12), (20, 6)] {
                        let (mut ui, commands, received) = fixture(embedded);
                        running(&mut ui, &commands);
                        let today = Local::now().date_naive();
                        ui.app.history_dates = vec![today];
                        ui.open_page(Page::History, &commands);
                        ui.app.clear_history_confirmation = confirming;
                        ui.warning(warning.clone());
                        draw(&mut ui, width, height);
                        let navigation = ui
                            .hits
                            .iter()
                            .find(|(_, action)| matches!(action, Action::Page(Page::Dashboard)))
                            .unwrap()
                            .0;
                        received.try_iter().for_each(drop);
                        for column in 0..width {
                            ui.mouse(
                                MouseEvent {
                                    kind: MouseEventKind::Down(MouseButton::Left),
                                    column,
                                    row: navigation.y - 1,
                                    modifiers: KeyModifiers::NONE,
                                },
                                &commands,
                            );
                            assert_eq!(ui.app.screen, Screen::History);
                            assert_eq!(ui.app.clear_history_confirmation, confirming);
                            assert!(received.try_recv().is_err());
                            assert!(ui.effects.is_empty());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn all_live_views_render_compact_without_sample_data_or_technical_live_status() {
        for (width, height) in [(112, 36), (96, 30), (80, 26), (40, 12), (20, 6), (1, 1)] {
            let (mut ui, commands, _) = fixture(true);
            running(&mut ui, &commands);
            for page in [
                Page::Dashboard,
                Page::History,
                Page::Diagnostics,
                Page::Settings,
            ] {
                ui.open_page(page, &commands);
                let text = draw(&mut ui, width, height);
                assert!(!text.contains("Sample data"));
                assert!(!text.contains("Save sample"));
                if page == Page::Dashboard {
                    if width >= 80 {
                        assert!(text.contains("SESSION AVERAGES"));
                    }
                    assert!(!text.contains("LIVE STATUS"));
                }
                if page == Page::Diagnostics {
                    assert!(!text.contains("CAPTURE HEALTH"));
                }
                assert!(
                    ui.hits
                        .iter()
                        .all(|(rect, _)| rect.intersection(ui.area) == *rect)
                );
            }
        }
    }

    #[test]
    fn long_camera_names_do_not_overwrite_the_adjustment_button_spacing() {
        let (mut ui, commands, _received) = fixture(true);
        running(&mut ui, &commands);
        ui.app.config.camera.device_index = Some(4);
        ui.app.cameras[0].name = Some("a".repeat(200));
        ui.open_page(Page::Settings, &commands);
        let text = draw(&mut ui, 80, 26);
        let minus = ui
            .hits
            .iter()
            .find(|(_, action)| matches!(action, Action::Adjust(0, false)))
            .unwrap()
            .0;
        let row: Vec<_> = text
            .lines()
            .nth(minus.y as usize)
            .unwrap()
            .chars()
            .collect();
        assert_eq!(
            &row[minus.x as usize..minus.x as usize + 3],
            &['[', '-', ']']
        );
        assert_eq!(row[minus.x as usize + 3], ' ');
    }

    #[test]
    fn resized_settings_hit_geometry_matches_render_and_ignores_old_targets() {
        let (mut ui, commands, _) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        draw(&mut ui, 112, 36);
        let old = ui
            .hits
            .iter()
            .find(|(_, action)| matches!(action, Action::Tab(SettingsTab::User)))
            .unwrap()
            .0;
        let text = draw(&mut ui, 80, 26);
        let resized = ui
            .hits
            .iter()
            .find(|(_, action)| matches!(action, Action::Tab(SettingsTab::User)))
            .unwrap()
            .0;
        assert_ne!(old.y, resized.y);
        assert!(
            text.lines()
                .nth(resized.y as usize)
                .unwrap()
                .contains("User")
        );
        click(&mut ui, &commands, |action| {
            matches!(action, Action::Tab(SettingsTab::User))
        });
        assert_eq!(ui.app.settings_tab, SettingsTab::User);
        assert!(ui.hits.is_empty());
        draw(&mut ui, 80, 26);
        click(&mut ui, &commands, |action| {
            matches!(action, Action::Adjust(1, true))
        });
        assert_eq!(
            ui.app
                .settings_draft
                .as_ref()
                .unwrap()
                .user
                .daily_standing_goal_minutes,
            65
        );
    }

    #[test]
    fn diagnostic_freeze_is_display_only() {
        let (mut ui, commands, received) = fixture(true);
        running(&mut ui, &commands);
        ui.open_page(Page::Diagnostics, &commands);
        ui.app.state.capture.frames_received = 17;
        key(&mut ui, &commands, KeyCode::Char('p'));
        ui.app.state.capture.frames_received = 99;
        assert_eq!(
            ui.app
                .diagnostics_frozen
                .as_ref()
                .unwrap()
                .0
                .capture
                .frames_received,
            17
        );
        assert!(ui.effects.is_empty());
        key(&mut ui, &commands, KeyCode::Char('i'));
        assert!(ui.app.diagnostics_details);
        assert!(
            received
                .try_iter()
                .all(|command| matches!(command, RuntimeCommand::LoadHistory(_)))
        );
    }

    #[test]
    fn diagnostics_has_no_copy_control_or_shortcut() {
        for embedded in [true, false] {
            let (mut ui, commands, received) = fixture(embedded);
            running(&mut ui, &commands);
            ui.open_page(Page::Diagnostics, &commands);
            received.try_iter().for_each(drop);
            let message = ui.app.message.clone();
            key(&mut ui, &commands, KeyCode::Char('y'));
            assert!(ui.effects.is_empty());
            assert!(received.try_recv().is_err());
            assert_eq!(ui.app.message, message);
            let text = draw(&mut ui, 112, 36);
            assert!(!text.contains("Copy"));
            assert!(!text.contains("copied"));
        }
    }

    #[test]
    fn history_selection_and_stale_replies_are_date_safe() {
        let (mut ui, commands, received) = fixture(true);
        running(&mut ui, &commands);
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Days::new(1);
        let summary = |date| DailySummary {
            date,
            standing_seconds: 120,
            ..Default::default()
        };
        let snapshot = HistorySnapshot {
            today: summary(today),
            dates: vec![today, yesterday],
            summaries: vec![summary(today), summary(yesterday)],
            achievements: vec![],
            selected: Some(summary(today)),
        };
        ui.runtime_event(RuntimeEvent::HistoryLoaded(Ok(snapshot.clone())), &commands);
        ui.open_page(Page::History, &commands);
        draw(&mut ui, 96, 30);
        received.try_iter().for_each(drop);
        click(&mut ui, &commands, |action| {
            matches!(action, Action::Day(1))
        });
        assert!(
            matches!(received.try_recv().unwrap(), RuntimeCommand::LoadHistory(Some(date)) if date == yesterday)
        );
        ui.runtime_event(RuntimeEvent::HistoryLoaded(Ok(snapshot)), &commands);
        assert_eq!(ui.app.history_selected, 1);
        assert_eq!(ui.app.selected_summary.unwrap().date, yesterday);
        ui.runtime_event(
            RuntimeEvent::HistoryLoaded(Err(HistoryLoadError::Failed("Busy".into()))),
            &commands,
        );
        assert_eq!(ui.app.history_dates.len(), 2);
        assert!(matches!(ui.app.history_status, HistoryStatus::Stale(_)));
        key(&mut ui, &commands, KeyCode::Char('x'));
        assert!(ui.app.clear_history_confirmation);
        assert!(received.try_recv().is_err());
        key(&mut ui, &commands, KeyCode::Char('y'));
        assert!(matches!(
            received.try_recv().unwrap(),
            RuntimeCommand::ClearHistory
        ));
    }

    #[test]
    fn mouse_wheel_bounds_and_modal_hit_regions_are_safe() {
        let (mut ui, commands, _) = fixture(true);
        running(&mut ui, &commands);
        settings(&mut ui, &commands);
        key(&mut ui, &commands, KeyCode::Char('+'));
        request_dirty_quit(&mut ui);
        draw(&mut ui, 96, 30);
        assert!(ui.hits.iter().all(|(_, action)| matches!(
            action,
            Action::QuitSave | Action::QuitDiscard | Action::QuitCancel
        )));
        ui.mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 1000,
                row: 1000,
                modifiers: KeyModifiers::NONE,
            },
            &commands,
        );
        assert_eq!(ui.quit_state, QuitState::Confirm);
        click(&mut ui, &commands, |action| {
            matches!(action, Action::QuitCancel)
        });
        assert_eq!(ui.quit_state, QuitState::None);
    }
}
