//! Sample backend for the production controller. No monitor, camera, notifier,
//! settings store, or history database is constructed by this preview.

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use chrono::{Local, NaiveDate};
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Frame;

use super::{
    CommandClient, Screen,
    interactions::{Effect, LiveUi},
    terminal::TerminalSession,
};
use crate::{
    config::AppConfig,
    detection::{MotionEvidence, MotionReason},
    domain::{DeskPosition, MotionObservation, MotionStatus},
    history::{DailySummary, StandingGoalAchievement},
    monitor::{
        CameraDiscovery, CaptureDiagnostics, HistorySnapshot, MonitorState, ObservationSample,
        RuntimeEvent, commands::RuntimeCommand,
    },
    osal::camera::CameraDevice,
};

struct Preview {
    ui: LiveUi,
    commands: CommandClient,
    requests: Receiver<RuntimeCommand>,
    summaries: Vec<DailySummary>,
    achievements: Vec<StandingGoalAchievement>,
}

impl Preview {
    fn new(standing: bool) -> Self {
        let now = Instant::now();
        let mut config = AppConfig::default();
        config.camera.device_index = Some(0);
        config.user.daily_standing_goal_minutes = 90;
        let evidence = sample_evidence();
        let state = MonitorState {
            camera_index: Some(0),
            camera_connected: true,
            position: Some(if standing {
                DeskPosition::Standing
            } else {
                DeskPosition::Sitting
            }),
            position_since: now.checked_sub(Duration::from_secs(26 * 60 + 42)),
            latest_motion: Some(evidence),
            capture: CaptureDiagnostics {
                configured_fps: 2,
                measured_fps: Some(2.0),
                last_frame_received_at: Some(now),
                frame_dimensions: Some((1280, 720)),
                last_read_duration: Some(Duration::from_millis(8)),
                last_analysis_duration: Some(Duration::from_millis(12)),
                frames_received: 3_204,
                frames_processed: 3_204,
                ..Default::default()
            },
            recent_observations: (0..60)
                .rev()
                .map(|index| ObservationSample {
                    received_at: now - Duration::from_millis(index * 500),
                    frame_interval: Some(Duration::from_millis(500)),
                    evidence,
                    status: MotionStatus::Observing,
                    transition: Default::default(),
                })
                .collect(),
            ..Default::default()
        };
        let today = Local::now().date_naive();
        let summaries: Vec<_> = (0..14)
            .map(|day| DailySummary {
                date: today - chrono::Days::new(day),
                sitting_seconds: if day == 0 {
                    144 * 60
                } else {
                    (180 + day % 5 * 13) * 60
                },
                standing_seconds: if day == 0 {
                    48 * 60
                } else {
                    (60 + day % 4 * 20) * 60
                },
                sitting_sessions: 4 + day % 3,
                standing_sessions: 3 + day % 3,
            })
            .collect();
        let achievements = summaries
            .iter()
            .filter(|day| day.standing_seconds >= 90 * 60)
            .map(|day| StandingGoalAchievement {
                date: day.date,
                goal_minutes: 90,
                achieved_at_unix: day
                    .date
                    .and_hms_opt(14, 35, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp(),
            })
            .collect();
        let (sender, requests) = mpsc::channel();
        let commands = CommandClient(sender);
        let mut ui = LiveUi::new(config.clone(), true);
        ui.initialize(config, state, cameras(), &commands);
        let mut preview = Self {
            ui,
            commands,
            requests,
            summaries,
            achievements,
        };
        preview.respond();
        preview
    }

    fn history(&mut self, selected: Option<NaiveDate>) {
        let today = Local::now().date_naive();
        let summary = |date| self.summaries.iter().copied().find(|day| day.date == date);
        let snapshot = HistorySnapshot {
            today: summary(today).unwrap_or(DailySummary {
                date: today,
                ..Default::default()
            }),
            dates: self.summaries.iter().map(|day| day.date).collect(),
            summaries: self.summaries.clone(),
            achievements: self.achievements.clone(),
            selected: selected.and_then(summary),
        };
        self.ui
            .runtime_event(RuntimeEvent::HistoryLoaded(Ok(snapshot)), &self.commands);
    }

    /// Only the backend is fake: commands and acknowledgements take the same
    /// path through LiveUi as they do in the real desktop helper.
    fn respond(&mut self) {
        while let Ok(command) = self.requests.try_recv() {
            match command {
                RuntimeCommand::LoadHistory(selected) => self.history(selected),
                RuntimeCommand::ClearHistory => {
                    self.summaries.clear();
                    self.achievements.clear();
                    self.history(None);
                }
                RuntimeCommand::ApplyConfig { request_id, config } => {
                    if let Err(message) = config.validate() {
                        self.ui.runtime_event(
                            RuntimeEvent::ConfigurationRejected {
                                request_id,
                                config,
                                message,
                            },
                            &self.commands,
                        );
                        continue;
                    }
                    let mut state = self.ui.app.state.clone();
                    if state.camera_index != config.camera.device_index {
                        state.camera_index = config.camera.device_index;
                        state.position = None;
                        state.position_since = None;
                    }
                    state.capture.configured_fps = config.camera.processing_fps;
                    self.ui.runtime_event(
                        RuntimeEvent::ConfigurationApplied { request_id, config },
                        &self.commands,
                    );
                    self.ui
                        .runtime_event(RuntimeEvent::StateChanged(Box::new(state)), &self.commands);
                }
                RuntimeCommand::DiscoverCameras => self
                    .ui
                    .runtime_event(RuntimeEvent::CamerasDiscovered(cameras()), &self.commands),
                RuntimeCommand::SetInitialPosition(position) => self.position(position),
                RuntimeCommand::FlipPosition => {
                    if let Some(position) = self.ui.app.state.position {
                        self.position(position.opposite());
                    }
                }
                RuntimeCommand::SnoozeReminder { .. } | RuntimeCommand::Shutdown => {}
            }
        }
    }

    fn position(&mut self, position: DeskPosition) {
        let mut state = self.ui.app.state.clone();
        state.position = Some(position);
        state.position_since = Some(Instant::now());
        self.ui
            .runtime_event(RuntimeEvent::StateChanged(Box::new(state)), &self.commands);
    }

    fn key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Char(' ') && self.ui.app.screen != Screen::Config {
            let _ = self.commands.send(RuntimeCommand::FlipPosition);
        } else {
            self.ui.key(key, &self.commands);
        }
        self.respond();
    }

    fn mouse(&mut self, mouse: MouseEvent) {
        self.ui.mouse(mouse, &self.commands);
        self.respond();
    }

    fn render(&mut self, frame: &mut Frame<'_>) {
        self.ui.render(frame, frame.area());
    }
}

/// Run inside the example's PTY using the same terminal guard and input mapping
/// as the app. The control socket only reports preview-window actions/counters.
pub fn run_terminal(mut control: UnixStream, standing: bool) -> io::Result<()> {
    control.set_nonblocking(true)?;
    let mut terminal = TerminalSession::enter_with_mouse(true)?;
    let mut preview = Preview::new(standing);
    loop {
        let mut byte = [0];
        match control.read(&mut byte) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
        terminal.terminal.draw(|frame| preview.render(frame))?;
        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => preview.key(key),
                Event::Mouse(mouse) => {
                    let marker = match mouse.kind {
                        MouseEventKind::Down(MouseButton::Left) => Some(b'm'),
                        MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => Some(b'w'),
                        _ => None,
                    };
                    if let Some(marker) = marker {
                        let _ = control.write(&[marker]);
                    }
                    preview.mouse(mouse);
                }
                Event::Resize(_, _) => preview.ui.invalidate_hits(),
                _ => {}
            }
        }
        while let Some(effect) = preview.ui.effects.pop_front() {
            match effect {
                Effect::Hide => control.write_all(b"h")?,
                Effect::Quit => control.write_all(b"q")?,
                Effect::QuitPending | Effect::CancelQuit => {}
            }
        }
    }
}

fn cameras() -> CameraDiscovery {
    CameraDiscovery {
        devices: vec![
            CameraDevice {
                index: 0,
                name: Some("Sample desk camera".into()),
            },
            CameraDevice {
                index: 1,
                name: Some("Sample external camera".into()),
            },
        ],
        error: None,
    }
}

fn sample_evidence() -> MotionEvidence {
    MotionEvidence {
        observation: MotionObservation::Stable,
        reason: MotionReason::EngineStationary,
        raw_moving: Some(false),
        source: deskeye_engine::MotionSource::SparseFlow,
        sparse_moving: Some(false),
        phase_moving: Some(false),
        vertical_shift: Some(0.02),
        sparse_vertical_shift: Some(0.02),
        phase_vertical_shift: Some(0.01),
        phase_response: Some(0.96),
        phase_frame_span: 1,
        adjacent_duration: Some(Duration::from_millis(500)),
        phase_duration: Some(Duration::from_millis(500)),
        measurement_duration: Some(Duration::from_millis(500)),
        phase_accumulated_duration: Some(Duration::from_millis(500)),
        phase_regions: 6,
        phase_consensus_regions: 6,
        phase_agreement: Some(1.0),
        sparse_moving_fraction: Some(0.01),
        sparse_stationary_fraction: Some(0.98),
        sparse_direction_agreement: Some(0.98),
        valid_tracks: 186,
        supporting_regions: 6,
        spatial_coverage: 0.82,
        rejected: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::{Terminal, backend::TestBackend};

    fn key(preview: &mut Preview, code: KeyCode) {
        preview.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn draw(preview: &mut Preview, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| preview.render(frame)).unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn fixtures_drive_the_real_controller_at_normal_and_tiny_sizes() {
        for (width, height) in [(112, 36), (80, 26), (20, 6), (1, 1)] {
            let mut preview = Preview::new(false);
            for (number, expected) in [
                (1, "TODAY"),
                (2, "RECENT DAYS"),
                (3, "RECENT CAPTURES"),
                (4, "Configuration"),
            ] {
                key(&mut preview, KeyCode::F(number));
                let text = draw(&mut preview, width, height);
                if width >= 80 {
                    assert!(text.contains(expected), "{text}");
                }
            }
        }
    }

    #[test]
    fn sample_settings_use_production_validation_and_acknowledgements() {
        let mut preview = Preview::new(false);
        let original = preview.ui.app.config.clone();
        key(&mut preview, KeyCode::F(4));
        key(&mut preview, KeyCode::Down);
        key(&mut preview, KeyCode::Char('0'));
        key(&mut preview, KeyCode::Char('s'));
        assert_eq!(preview.ui.app.config, original);
        assert!(preview.ui.app.error.is_some());
        key(&mut preview, KeyCode::Backspace);
        key(&mut preview, KeyCode::Char('4'));
        key(&mut preview, KeyCode::Char('s'));
        assert_eq!(preview.ui.app.config.camera.processing_fps, 4);
        assert_eq!(preview.ui.app.screen, Screen::Dashboard);
        assert!(preview.ui.app.pending_config.is_none());
        assert_eq!(Preview::new(false).ui.app.config, original);
    }

    #[test]
    fn sample_camera_changes_require_position_confirmation_like_the_live_app() {
        let mut preview = Preview::new(false);
        key(&mut preview, KeyCode::F(4));
        key(&mut preview, KeyCode::Char('+'));
        key(&mut preview, KeyCode::Char('s'));
        assert_eq!(preview.ui.app.screen, Screen::Position);
        assert_eq!(preview.ui.app.state.camera_index, Some(1));
        assert!(preview.ui.app.state.position.is_none());
        key(&mut preview, KeyCode::Enter);
        assert_eq!(preview.ui.app.state.position, Some(DeskPosition::Sitting));
    }

    #[test]
    fn clearing_sample_history_is_confirmed_and_isolated() {
        let mut preview = Preview::new(false);
        key(&mut preview, KeyCode::F(2));
        key(&mut preview, KeyCode::Char('x'));
        assert_eq!(preview.summaries.len(), 14);
        key(&mut preview, KeyCode::Char('y'));
        assert!(preview.summaries.is_empty());
        assert!(preview.ui.app.history_dates.is_empty());
        assert_eq!(Preview::new(false).summaries.len(), 14);
    }

    #[test]
    fn sample_shortcut_changes_position_but_never_intercepts_settings_input() {
        let mut preview = Preview::new(false);
        key(&mut preview, KeyCode::Char(' '));
        assert_eq!(preview.ui.app.state.position, Some(DeskPosition::Standing));
        key(&mut preview, KeyCode::F(4));
        key(&mut preview, KeyCode::Char(' '));
        assert_eq!(preview.ui.app.state.position, Some(DeskPosition::Standing));
        key(&mut preview, KeyCode::Char('q'));
        assert_eq!(preview.ui.effects.pop_front(), Some(Effect::Hide));
        assert!(!preview.ui.app.quit);
    }
}
