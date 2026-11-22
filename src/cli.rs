//! Terminal interface for interactive live monitoring.

use std::{
    error::Error,
    fmt::Display,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

use crate::{
    config,
    monitor::{CalibrationInfo, DeskPosition, MonitorState, PositionEstimate},
    runtime::{
        MonitorRuntime, MonitoringMode, Operation, RuntimeCommand, RuntimeConfig, RuntimeEvent,
        SamplingKind,
    },
};
use crossterm::{
    cursor::{Hide, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use deskeye_engine::AnalysisConfig;
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    symbols::Marker,
    text::{Line, Span},
    widgets::{
        Block, Borders, List, ListItem, Paragraph,
        canvas::{Canvas, Circle, Context, Line as CanvasLine},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UserAction {
    Sample,
    ForcePosition,
    ToggleReport,
    Configure,
    ScrollReportUp,
    ScrollReportDown,
    Back,
    Quit,
    Ignore,
}

pub fn run_interactive(
    mut config: RuntimeConfig,
    config_path: PathBuf,
) -> Result<(), Box<dyn Error>> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "the live dashboard requires a terminal on stdin and stdout",
        )
        .into());
    }

    // OpenCV writes backend warnings directly to the terminal, bypassing the
    // dashboard and corrupting its display. Camera failures are reported in
    // the dashboard status instead.
    opencv::core::set_log_level(opencv::core::LogLevel::LOG_LEVEL_SILENT)?;

    let devices = crate::camera::available_devices()?;
    if devices.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no available V4L2 camera devices were found",
        )
        .into());
    }
    config.device_index = select_camera(&devices, config.device_index)?;
    config::save(&config_path, &config)?;

    let mut runtime = MonitorRuntime::start_with_config(config.clone())?;
    let mut active_config = config;
    let mut terminal = None;
    let mut dashboard = Dashboard::default();
    let mut last_elapsed_redraw = Instant::now();
    loop {
        loop {
            match runtime.try_recv() {
                Ok(event) => {
                    if !handle_runtime_event(
                        event,
                        &mut runtime,
                        &mut terminal,
                        &mut dashboard,
                        &mut active_config,
                        &config_path,
                    )? {
                        return Ok(());
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "monitor runtime stopped unexpectedly",
                    )
                    .into());
                }
            }
        }

        if terminal.is_some() && last_elapsed_redraw.elapsed() >= Duration::from_secs(1) {
            redraw_dashboard(&mut terminal, &dashboard)?;
            last_elapsed_redraw = Instant::now();
        }

        if terminal.is_some() {
            if event::poll(Duration::from_millis(50))? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        if dashboard.settings.is_some() {
                            handle_settings_key(
                                key,
                                &mut dashboard,
                                &mut runtime,
                                &mut active_config,
                                &config_path,
                            )?;
                            redraw_dashboard(&mut terminal, &dashboard)?;
                            continue;
                        }
                        match user_action(key, dashboard.show_report) {
                            UserAction::Quit => {
                                terminal.take();
                                runtime.stop();
                                return Ok(());
                            }
                            UserAction::Back => {
                                if dashboard.show_report {
                                    dashboard.show_report = false;
                                    runtime.send(RuntimeCommand::ResumeMonitoring)?;
                                    redraw_dashboard(&mut terminal, &dashboard)?;
                                } else {
                                    terminal.take();
                                    runtime.stop();
                                    return Ok(());
                                }
                            }
                            UserAction::ToggleReport => {
                                dashboard.show_report = !dashboard.show_report;
                                dashboard.report_scroll = 0;
                                runtime.send(if dashboard.show_report {
                                    RuntimeCommand::PauseMonitoring
                                } else {
                                    RuntimeCommand::ResumeMonitoring
                                })?;
                                redraw_dashboard(&mut terminal, &dashboard)?;
                            }
                            UserAction::Configure => {
                                if dashboard.show_report {
                                    runtime.send(RuntimeCommand::ResumeMonitoring)?;
                                }
                                dashboard.show_report = false;
                                dashboard.settings = Some(SettingsMenu::new(
                                    active_config.clone(),
                                    config_path.clone(),
                                ));
                                redraw_dashboard(&mut terminal, &dashboard)?;
                            }
                            UserAction::ScrollReportUp => {
                                dashboard.report_scroll = dashboard.report_scroll.saturating_sub(1);
                                redraw_dashboard(&mut terminal, &dashboard)?;
                            }
                            UserAction::ScrollReportDown => {
                                dashboard.report_scroll = dashboard.report_scroll.saturating_add(1);
                                redraw_dashboard(&mut terminal, &dashboard)?;
                            }
                            UserAction::Sample => {
                                dashboard.show_report = false;
                                dashboard.status = "Capturing a manual sample…".to_owned();
                                redraw_dashboard(&mut terminal, &dashboard)?;
                                runtime.send(RuntimeCommand::SampleNow)?;
                            }
                            UserAction::ForcePosition => {
                                dashboard.status = "Forcing current position…".to_owned();
                                redraw_dashboard(&mut terminal, &dashboard)?;
                                runtime.send(RuntimeCommand::ForceCurrentPosition)?;
                            }
                            UserAction::Ignore => {}
                        }
                    }
                    Event::Resize(_, _) => redraw_dashboard(&mut terminal, &dashboard)?,
                    _ => {}
                }
            }
        } else {
            match runtime.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => {
                    if !handle_runtime_event(
                        event,
                        &mut runtime,
                        &mut terminal,
                        &mut dashboard,
                        &mut active_config,
                        &config_path,
                    )? {
                        return Ok(());
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "monitor runtime stopped unexpectedly",
                    )
                    .into());
                }
            }
        }
    }
}

fn select_camera(devices: &[i32], saved_device: i32) -> io::Result<i32> {
    let mut selected = preferred_camera_index(devices, saved_device);
    let mut terminal = TerminalGuard::enable()?;
    loop {
        terminal.terminal.draw(|frame| {
            let area = frame.area();
            let chunks = Layout::vertical([Constraint::Length(3), Constraint::Min(3)]).split(area);
            frame.render_widget(
                Paragraph::new("Select the camera for DeskEye · ↑/↓ move · Enter select"),
                chunks[0],
            );
            let items = devices.iter().enumerate().map(|(index, device)| {
                let marker = if index == selected { "▶ " } else { "  " };
                let saved = if *device == saved_device {
                    " (saved)"
                } else {
                    ""
                };
                ListItem::new(format!("{marker}/dev/video{device}{saved}"))
            });
            frame.render_widget(
                List::new(items)
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title("Available cameras"),
                    )
                    .highlight_style(
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                chunks[1],
            );
        })?;
        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            match key.code {
                KeyCode::Up => selected = selected.saturating_sub(1),
                KeyCode::Down => selected = (selected + 1).min(devices.len() - 1),
                KeyCode::Enter => return Ok(devices[selected]),
                KeyCode::Esc | KeyCode::Char('q') => {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "camera selection cancelled",
                    ));
                }
                _ => {}
            }
        }
    }
}

fn preferred_camera_index(devices: &[i32], saved_device: i32) -> usize {
    devices
        .iter()
        .position(|device| *device == saved_device)
        .unwrap_or(0)
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
}

impl TerminalGuard {
    fn enable() -> io::Result<Self> {
        enable_raw_mode()?;
        if let Err(error) = crossterm::execute!(io::stdout(), EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        match Terminal::new(CrosstermBackend::new(io::stdout())) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(error) => {
                let _ = crossterm::execute!(io::stdout(), Show, LeaveAlternateScreen);
                let _ = disable_raw_mode();
                Err(error)
            }
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = self.terminal.show_cursor();
        let _ = crossterm::execute!(io::stdout(), Show, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}

fn handle_runtime_event(
    event: RuntimeEvent,
    runtime: &mut MonitorRuntime,
    terminal: &mut Option<TerminalGuard>,
    dashboard: &mut Dashboard,
    active_config: &mut RuntimeConfig,
    config_path: &std::path::Path,
) -> Result<bool, Box<dyn Error>> {
    match event {
        RuntimeEvent::CalibrationRequired => {
            terminal.take();
            loop {
                match select_position()? {
                    PositionSelection::Position(position) => {
                        runtime.send(RuntimeCommand::Calibrate(position))?;
                        break;
                    }
                    PositionSelection::Configure => {
                        run_settings_prompt(runtime, active_config, config_path)?;
                    }
                }
            }
        }
        RuntimeEvent::SamplingStarted { kind } => {
            match kind {
                SamplingKind::Calibration => terminal_line("Capturing the calibration sample...")?,
                SamplingKind::Manual => dashboard.status = "Capturing a manual sample…".to_owned(),
                SamplingKind::Scheduled => {
                    dashboard.status = "Capturing the scheduled sample…".to_owned()
                }
            }
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            }
        }
        RuntimeEvent::CalibrationCompleted { info, state } => {
            print_calibration(&info);
            dashboard.update_state(&state);
            dashboard.status = ready_status();
            if terminal.is_none() {
                *terminal = Some(TerminalGuard::enable()?);
            }
            redraw_dashboard(terminal, dashboard)?;
        }
        RuntimeEvent::EstimateUpdated { estimate, state } => {
            dashboard.update_state(&state);
            let confident =
                estimate.has_confident_position(active_config.minimum_position_confidence_percent);
            dashboard.estimate = Some(estimate);
            dashboard.status = if !confident {
                format!(
                    "Position uncertain · retaining {} · monitoring continues",
                    state
                        .last_known_position
                        .map(DeskPosition::as_str)
                        .unwrap_or("unknown")
                )
            } else {
                state.reference_update_status.clone().unwrap_or_else(|| {
                    match state.pending_position_confirmation {
                        Some(position) => format!(
                            "{} reference candidate · awaiting stable match",
                            position.as_str()
                        ),
                        None => ready_status(),
                    }
                })
            };
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            }
        }
        RuntimeEvent::MotionStatus { status } => {
            dashboard.status = status;
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            }
        }
        RuntimeEvent::PositionForced { position, state } => {
            dashboard.update_state(&state);
            dashboard.estimate = None;
            dashboard.status = format!("Position forced to {}", position.as_str());
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            }
        }
        RuntimeEvent::OperationFailed {
            operation,
            message,
            state,
        } => {
            dashboard.update_state(&state);
            let action = match operation {
                Operation::Calibration => "Calibration failed",
                Operation::Sampling => {
                    "Sampling failed; calibration and last known position are unchanged"
                }
            };
            dashboard.status = format!("{action}: {}", single_line(&message));
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            } else {
                terminal_error_line(format_args!("{}", dashboard.status))?;
            }
        }
        RuntimeEvent::CaptureFailed {
            operation: _,
            state,
        } => {
            dashboard.update_state(&state);
            dashboard.status = state
                .reference_update_status
                .clone()
                .unwrap_or_else(ready_status);
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            }
        }
        RuntimeEvent::ActivityChanged { active } => {
            dashboard.position_timer_paused = !active;
            dashboard.position_established_at = if active && dashboard.position.is_some() {
                Some(SystemTime::now())
            } else {
                None
            };
            dashboard.status = if active {
                ready_status()
            } else {
                "Idle · position timer reset; activity will restart it".to_owned()
            };
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            }
        }
        RuntimeEvent::ActivityUnavailable { message } => {
            dashboard.activity_warning = Some(single_line(&message));
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            } else {
                terminal_error_line(format_args!("Activity tracking unavailable: {message}"))?;
            }
        }
        RuntimeEvent::ConfigurationApplied { camera_changed } => {
            dashboard.status = if camera_changed {
                "Configuration applied · camera changed; calibrate the new camera".to_owned()
            } else {
                "Configuration saved and applied".to_owned()
            };
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            }
        }
        RuntimeEvent::ConfigurationRejected { message } => {
            dashboard.status = format!("Configuration rejected: {}", single_line(&message));
            if terminal.is_some() {
                redraw_dashboard(terminal, dashboard)?;
            }
        }
        RuntimeEvent::Stopped => return Ok(false),
    }
    Ok(true)
}

enum PositionSelection {
    Position(DeskPosition),
    Configure,
}

fn select_position() -> io::Result<PositionSelection> {
    select_position_with_default(DeskPosition::Sitting)
}

fn select_position_with_default(default: DeskPosition) -> io::Result<PositionSelection> {
    let mut terminal = TerminalGuard::enable()?;
    let mut selected = default;
    loop {
        terminal.terminal.draw(|frame| {
            let choices = [DeskPosition::Sitting, DeskPosition::Standing]
                .into_iter()
                .map(|position| position_choice_line(position, selected));
            let mut lines = vec![
                Line::from("Use ↑ / ↓ to choose your current desk position."),
                Line::from(""),
            ];
            lines.extend(choices);
            lines.extend([
                Line::from(""),
                Line::from("Enter: confirm · c: configure · Esc: quit"),
            ]);
            let selector = Paragraph::new(lines)
                .alignment(ratatui::layout::Alignment::Center)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Current desk position "),
                );
            frame.render_widget(selector, frame.area());
        })?;

        if !event::poll(Duration::from_millis(100))? {
            continue;
        }

        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }

        match key.code {
            KeyCode::Up | KeyCode::Left | KeyCode::Down | KeyCode::Right => {
                selected = next_position_selection(selected, key.code);
            }
            KeyCode::Enter => return Ok(PositionSelection::Position(selected)),
            KeyCode::Char('c' | 'C') => return Ok(PositionSelection::Configure),
            KeyCode::Esc => {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "desk-position selection cancelled",
                ));
            }
            _ => {}
        }
    }
}

fn next_position_selection(selected: DeskPosition, key: KeyCode) -> DeskPosition {
    match key {
        KeyCode::Up | KeyCode::Left | KeyCode::Down | KeyCode::Right => match selected {
            DeskPosition::Sitting => DeskPosition::Standing,
            DeskPosition::Standing => DeskPosition::Sitting,
        },
        _ => selected,
    }
}

fn position_choice_line(position: DeskPosition, selected: DeskPosition) -> Line<'static> {
    let (marker, style) = if position == selected {
        (
            "❯ ✓ ",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        ("    ", Style::default().fg(Color::DarkGray))
    };
    Line::from(vec![
        Span::styled(marker, style),
        Span::styled(position.as_str(), style),
    ])
}

fn print_calibration(info: &CalibrationInfo) {
    println!(
        "Calibration captured for {}: {} reference frames in {:.2} seconds ({}x{}); frames are held in memory.",
        info.position.as_str(),
        info.frame_count,
        info.capture_elapsed.as_secs_f64(),
        info.width,
        info.height,
    );
}

#[derive(Default)]
struct Dashboard {
    position: Option<DeskPosition>,
    position_established_at: Option<SystemTime>,
    sitting_reference_captured_at: Option<SystemTime>,
    standing_reference_captured_at: Option<SystemTime>,
    pending_position_confirmation: Option<DeskPosition>,
    pending_position_confirmation_batches: usize,
    reference_update_status: Option<String>,
    estimate: Option<PositionEstimate>,
    last_successful_capture_at: Option<SystemTime>,
    last_capture_error: Option<String>,
    activity_warning: Option<String>,
    position_timer_paused: bool,
    status: String,
    show_report: bool,
    report_scroll: u16,
    settings: Option<SettingsMenu>,
}

#[derive(Clone, Debug)]
struct SettingsMenu {
    original: RuntimeConfig,
    draft: RuntimeConfig,
    config_path: PathBuf,
    category: SettingsCategory,
    selected: usize,
    message: Option<String>,
    editing: Option<String>,
    confirmation: Option<SettingsConfirmation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsConfirmation {
    Discard,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsCategory {
    General,
    Periodic,
    Hybrid,
    ImageMatching,
}

impl SettingsMenu {
    fn new(draft: RuntimeConfig, config_path: PathBuf) -> Self {
        Self {
            original: draft.clone(),
            draft,
            config_path,
            category: SettingsCategory::General,
            selected: 0,
            message: None,
            editing: None,
            confirmation: None,
        }
    }
}

impl Dashboard {
    fn update_state(&mut self, state: &MonitorState) {
        self.position = state.last_known_position;
        self.position_established_at = state.position_established_at;
        self.sitting_reference_captured_at = state.sitting_reference_captured_at;
        self.standing_reference_captured_at = state.standing_reference_captured_at;
        self.pending_position_confirmation = state.pending_position_confirmation;
        self.pending_position_confirmation_batches = state.pending_position_confirmation_batches;
        self.reference_update_status = state.reference_update_status.clone();
        self.last_successful_capture_at = state.last_successful_capture_at;
        self.last_capture_error = state.last_capture_error.clone();
    }
}

fn redraw_dashboard(terminal: &mut Option<TerminalGuard>, dashboard: &Dashboard) -> io::Result<()> {
    if let Some(terminal) = terminal {
        draw_dashboard(terminal, dashboard)?;
    }
    Ok(())
}

const GENERAL_SETTINGS_COUNT: usize = 5;
const PERIODIC_SETTINGS_COUNT: usize = 1;
const HYBRID_SETTINGS_COUNT: usize = 2;
const IMAGE_MATCHING_SETTINGS_COUNT: usize = 24;

fn settings_values(
    config: &RuntimeConfig,
    category: SettingsCategory,
) -> Vec<(&'static str, String)> {
    match category {
        SettingsCategory::General => vec![
            (
                "Activity poll interval (milliseconds)",
                config.activity_poll_interval.as_millis().to_string(),
            ),
            (
                "Inactivity timeout (seconds)",
                config.inactivity_timeout.as_secs().to_string(),
            ),
            (
                "Capture duration (milliseconds)",
                config.capture_duration.as_millis().to_string(),
            ),
            ("Capture sample count", config.sample_count.to_string()),
            (
                "Monitoring mode",
                match config.monitoring_mode {
                    MonitoringMode::Periodic => "Periodic (camera off between samples)".to_owned(),
                    MonitoringMode::Hybrid => "Hybrid (continuous camera tracking)".to_owned(),
                },
            ),
        ],
        SettingsCategory::Periodic => vec![(
            "Sample interval (seconds)",
            config.sample_interval.as_secs().to_string(),
        )],
        SettingsCategory::Hybrid => vec![
            ("Tracking FPS", config.tracking_fps.to_string()),
            (
                "Settle duration (seconds)",
                config.settle_duration.as_secs().to_string(),
            ),
        ],
        SettingsCategory::ImageMatching => {
            let algorithm = config.analysis;
            let mut values = vec![
                (
                    "Minimum position confidence (percent)",
                    format!("{:.1}", config.minimum_position_confidence_percent),
                ),
                (
                    "Minimum reference confidence (percent)",
                    format!("{:.1}", config.minimum_reference_confidence_percent),
                ),
                (
                    "Minimum reference agreement (percent)",
                    format!("{:.1}", config.minimum_reference_agreement_percent),
                ),
                ("Base tile columns", algorithm.base_tile_columns.to_string()),
                ("Base tile rows", algorithm.base_tile_rows.to_string()),
                (
                    "Tile stride divisor",
                    algorithm.tile_stride_divisor.to_string(),
                ),
                (
                    "Profile strips per tile",
                    algorithm.profile_strips_per_tile.to_string(),
                ),
                (
                    "Maximum profile shift (fraction)",
                    format!("{:.2}", algorithm.max_profile_shift_fraction),
                ),
                (
                    "Minimum profile overlap (fraction)",
                    format!("{:.2}", algorithm.min_profile_overlap_fraction),
                ),
                (
                    "Profile overlap score exponent",
                    format!("{:.2}", algorithm.profile_overlap_score_exponent),
                ),
                (
                    "Subpixel offset limit (pixels)",
                    format!("{:.2}", algorithm.subpixel_offset_limit),
                ),
                (
                    "Center region half-width (fraction)",
                    format!("{:.2}", algorithm.center_region_half_width_fraction),
                ),
                (
                    "Side region weight",
                    format!("{:.2}", algorithm.side_region_weight),
                ),
                (
                    "Center region weight",
                    format!("{:.2}", algorithm.center_region_weight),
                ),
                (
                    "Top tile weight",
                    format!("{:.2}", algorithm.top_tile_weight),
                ),
                (
                    "Middle tile weight",
                    format!("{:.2}", algorithm.middle_tile_weight),
                ),
                (
                    "Bottom tile weight",
                    format!("{:.3}", algorithm.bottom_tile_weight),
                ),
                (
                    "Maximum horizontal dx (fraction)",
                    format!("{:.3}", algorithm.max_horizontal_dx_fraction),
                ),
                (
                    "Horizontal dx weight floor",
                    format!("{:.2}", algorithm.dx_weight_floor),
                ),
                (
                    "Full profile response",
                    format!("{:.2}", algorithm.profile_full_weight_response),
                ),
                (
                    "Minimum nonzero shift (pixels)",
                    format!("{:.2}", algorithm.min_nonzero_vertical_shift_px),
                ),
                (
                    "Near-zero estimate weight",
                    format!("{:.2}", algorithm.near_zero_dy_estimate_weight),
                ),
                (
                    "Meaningful shift threshold (pixels)",
                    format!("{:.2}", algorithm.min_meaningful_vertical_shift_px),
                ),
                (
                    "Magnitude spread confidence penalty",
                    format!("{:.2}", algorithm.max_magnitude_spread_confidence_penalty),
                ),
            ];
            values.shrink_to_fit();
            values
        }
    }
}

fn handle_settings_key(
    key: KeyEvent,
    dashboard: &mut Dashboard,
    runtime: &mut MonitorRuntime,
    active_config: &mut RuntimeConfig,
    config_path: &std::path::Path,
) -> Result<(), Box<dyn Error>> {
    let Some(settings) = dashboard.settings.as_mut() else {
        return Ok(());
    };
    if let Some(confirmation) = settings.confirmation {
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => match confirmation {
                SettingsConfirmation::Discard => dashboard.settings = None,
                SettingsConfirmation::Reset => {
                    settings.draft = RuntimeConfig::default();
                    settings.confirmation = None;
                    settings.message = Some("Defaults staged. Save to apply them.".to_owned());
                }
            },
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                settings.confirmation = None;
                settings.message = None;
            }
            _ => {}
        }
        return Ok(());
    }
    if let Some(buffer) = settings.editing.as_mut() {
        match key.code {
            KeyCode::Esc => {
                settings.editing = None;
                settings.message = None;
            }
            KeyCode::Enter => {
                let value = buffer.clone();
                let mut candidate = settings.draft.clone();
                match set_setting_from_input(
                    &mut candidate,
                    settings.category,
                    settings.selected,
                    &value,
                ) {
                    Ok(()) => {
                        settings.draft = candidate;
                        settings.editing = None;
                        settings.message = None;
                    }
                    Err(error) => settings.message = Some(error),
                }
            }
            KeyCode::Backspace => {
                buffer.pop();
                settings.message = None;
            }
            KeyCode::Char(character)
                if character.is_ascii_digit() || matches!(character, '.' | '-') =>
            {
                buffer.push(character);
                settings.message = None;
            }
            _ => {}
        }
        return Ok(());
    }
    match key.code {
        KeyCode::Esc => {
            if settings.draft != settings.original {
                settings.confirmation = Some(SettingsConfirmation::Discard);
            } else {
                dashboard.settings = None;
            }
        }
        KeyCode::Tab => {
            settings.category = match settings.category {
                SettingsCategory::General => SettingsCategory::Periodic,
                SettingsCategory::Periodic => SettingsCategory::Hybrid,
                SettingsCategory::Hybrid => SettingsCategory::ImageMatching,
                SettingsCategory::ImageMatching => SettingsCategory::General,
            };
            settings.selected = 0;
            settings.message = None;
        }
        KeyCode::Up => {
            settings.selected = settings.selected.saturating_sub(1);
            settings.message = None;
        }
        KeyCode::Down => {
            settings.selected = (settings.selected + 1).min(settings_count(settings.category) - 1);
            settings.message = None;
        }
        KeyCode::Left | KeyCode::Char('-') => {
            adjust_setting(
                &mut settings.draft,
                settings.category,
                settings.selected,
                false,
            );
            settings.message = None;
        }
        KeyCode::Right | KeyCode::Char('+') | KeyCode::Char('=') => {
            adjust_setting(
                &mut settings.draft,
                settings.category,
                settings.selected,
                true,
            );
            settings.message = None;
        }
        KeyCode::Enter => {
            settings.editing = Some(
                settings_values(&settings.draft, settings.category)[settings.selected]
                    .1
                    .clone(),
            );
            settings.message =
                Some("Type a value, then Enter to apply it; Esc cancels.".to_owned());
        }
        KeyCode::Char('d' | 'D') => {
            settings.confirmation = Some(SettingsConfirmation::Reset);
        }
        KeyCode::Char('s' | 'S') => {
            let updated = settings.draft.clone();
            if let Err(error) = updated.validate() {
                settings.message = Some(format!("Invalid configuration: {error}"));
                return Ok(());
            }
            if let Err(error) = config::save(config_path, &updated) {
                settings.message = Some(format!("Could not write configuration: {error}"));
                return Ok(());
            }
            runtime.send(RuntimeCommand::UpdateConfig(Box::new(updated.clone())))?;
            *active_config = updated;
            dashboard.settings = None;
            dashboard.status = "Configuration saved; applying changes…".to_owned();
        }
        _ => {}
    }
    Ok(())
}

fn set_setting_from_input(
    target: &mut RuntimeConfig,
    category: SettingsCategory,
    selected: usize,
    input: &str,
) -> Result<(), String> {
    let invalid = || "Enter a valid number within the setting's allowed range.".to_owned();
    let mut config = target.clone();
    match category {
        SettingsCategory::General => match selected {
            0 => {
                config.activity_poll_interval =
                    Duration::from_millis(input.parse().map_err(|_| invalid())?)
            }
            1 => {
                config.inactivity_timeout =
                    Duration::from_secs(input.parse().map_err(|_| invalid())?)
            }
            2 => {
                config.capture_duration =
                    Duration::from_millis(input.parse().map_err(|_| invalid())?)
            }
            3 => config.sample_count = input.parse().map_err(|_| invalid())?,
            4 => return Err("Use Left/Right to change monitoring mode.".to_owned()),
            _ => return Err(invalid()),
        },
        SettingsCategory::Periodic => {
            if selected != 0 {
                return Err(invalid());
            }
            config.sample_interval = Duration::from_secs(input.parse().map_err(|_| invalid())?);
        }
        SettingsCategory::Hybrid => match selected {
            0 => config.tracking_fps = input.parse().map_err(|_| invalid())?,
            1 => {
                config.settle_duration = Duration::from_secs(input.parse().map_err(|_| invalid())?)
            }
            _ => return Err(invalid()),
        },
        SettingsCategory::ImageMatching => {
            if selected < 3 {
                match selected {
                    0 => {
                        config.minimum_position_confidence_percent =
                            input.parse().map_err(|_| invalid())?
                    }
                    1 => {
                        config.minimum_reference_confidence_percent =
                            input.parse().map_err(|_| invalid())?
                    }
                    2 => {
                        config.minimum_reference_agreement_percent =
                            input.parse().map_err(|_| invalid())?
                    }
                    _ => unreachable!(),
                }
            } else {
                let selected = selected - 3;
                let algorithm = &mut config.analysis;
                match selected {
                    0 => algorithm.base_tile_columns = input.parse().map_err(|_| invalid())?,
                    1 => algorithm.base_tile_rows = input.parse().map_err(|_| invalid())?,
                    2 => algorithm.tile_stride_divisor = input.parse().map_err(|_| invalid())?,
                    3 => {
                        algorithm.profile_strips_per_tile = input.parse().map_err(|_| invalid())?
                    }
                    4 => {
                        algorithm.max_profile_shift_fraction =
                            input.parse().map_err(|_| invalid())?
                    }
                    5 => {
                        algorithm.min_profile_overlap_fraction =
                            input.parse().map_err(|_| invalid())?
                    }
                    6 => {
                        algorithm.profile_overlap_score_exponent =
                            input.parse().map_err(|_| invalid())?
                    }
                    7 => algorithm.subpixel_offset_limit = input.parse().map_err(|_| invalid())?,
                    8 => {
                        algorithm.center_region_half_width_fraction =
                            input.parse().map_err(|_| invalid())?
                    }
                    9 => algorithm.side_region_weight = input.parse().map_err(|_| invalid())?,
                    10 => algorithm.center_region_weight = input.parse().map_err(|_| invalid())?,
                    11 => algorithm.top_tile_weight = input.parse().map_err(|_| invalid())?,
                    12 => algorithm.middle_tile_weight = input.parse().map_err(|_| invalid())?,
                    13 => algorithm.bottom_tile_weight = input.parse().map_err(|_| invalid())?,
                    14 => {
                        algorithm.max_horizontal_dx_fraction =
                            input.parse().map_err(|_| invalid())?
                    }
                    15 => algorithm.dx_weight_floor = input.parse().map_err(|_| invalid())?,
                    16 => {
                        algorithm.profile_full_weight_response =
                            input.parse().map_err(|_| invalid())?
                    }
                    17 => {
                        algorithm.min_nonzero_vertical_shift_px =
                            input.parse().map_err(|_| invalid())?
                    }
                    18 => {
                        algorithm.near_zero_dy_estimate_weight =
                            input.parse().map_err(|_| invalid())?
                    }
                    19 => {
                        algorithm.min_meaningful_vertical_shift_px =
                            input.parse().map_err(|_| invalid())?
                    }
                    20 => {
                        algorithm.max_magnitude_spread_confidence_penalty =
                            input.parse().map_err(|_| invalid())?
                    }
                    _ => return Err(invalid()),
                }
            }
        }
    }
    config.validate().map_err(|error| error.to_string())?;
    *target = config;
    Ok(())
}

fn run_settings_prompt(
    runtime: &mut MonitorRuntime,
    active_config: &mut RuntimeConfig,
    config_path: &std::path::Path,
) -> Result<(), Box<dyn Error>> {
    let mut dashboard = Dashboard {
        settings: Some(SettingsMenu::new(
            active_config.clone(),
            config_path.to_owned(),
        )),
        ..Dashboard::default()
    };
    let mut terminal = Some(TerminalGuard::enable()?);
    while dashboard.settings.is_some() {
        redraw_dashboard(&mut terminal, &dashboard)?;
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            handle_settings_key(key, &mut dashboard, runtime, active_config, config_path)?;
        }
    }
    terminal.take();
    Ok(())
}

fn settings_count(category: SettingsCategory) -> usize {
    match category {
        SettingsCategory::General => GENERAL_SETTINGS_COUNT,
        SettingsCategory::Periodic => PERIODIC_SETTINGS_COUNT,
        SettingsCategory::Hybrid => HYBRID_SETTINGS_COUNT,
        SettingsCategory::ImageMatching => IMAGE_MATCHING_SETTINGS_COUNT,
    }
}

fn setting_group(category: SettingsCategory, index: usize) -> &'static str {
    match category {
        SettingsCategory::General => match index {
            0..=1 => "Activity",
            2..=3 => "Capture",
            _ => "Mode",
        },
        SettingsCategory::Periodic => "Periodic sampling",
        SettingsCategory::Hybrid => "Optical-flow tracking",
        SettingsCategory::ImageMatching => match index {
            0..=2 => "Endpoint matching",
            3..=5 => "Tile layout",
            6..=11 => "Profile matching",
            12..=16 => "Vote weighting",
            17..=21 => "Evidence quality",
            _ => "Confidence",
        },
    }
}

fn setting_details(
    category: SettingsCategory,
    index: usize,
) -> (&'static str, &'static str, &'static str) {
    match category {
        SettingsCategory::General => match index {
            0 => (
                "Activity poll interval",
                "How often user activity is checked.",
                "Applies to both modes · Default 1000 ms",
            ),
            1 => (
                "Inactivity timeout",
                "Pauses the position timer, not automatic sampling.",
                "Applies to both modes · Default 300 s",
            ),
            2 => (
                "Capture duration",
                "Duration of image capture windows used for matching.",
                "Applies to both modes · Default 2000 ms",
            ),
            3 => (
                "Capture sample count",
                "Number of frames captured per sample.",
                "Applies to both modes · Default 10 · Range 1–60",
            ),
            _ => (
                "Monitoring mode",
                "Periodic takes scheduled snapshots; Hybrid keeps the camera open for optical flow.",
                "Shared mode selector · Left/Right to switch",
            ),
        },
        SettingsCategory::Periodic => (
            "Sample interval",
            "Time between automatic snapshot samples. Inactivity does not stop these samples.",
            "Applies in Periodic mode · Default 120 s · Minimum 10 s",
        ),
        SettingsCategory::Hybrid => match index {
            0 => (
                "Tracking FPS",
                "How often Hybrid processes a frame; this is not the camera's guaranteed capture rate.",
                "Applies in Hybrid mode · Default 2 · Range 1–10",
            ),
            _ => (
                "Settle duration",
                "Quiet duration required before image matching evaluates a stable endpoint.",
                "Applies in Hybrid mode · Default 3 s · Range 1–30 s",
            ),
        },
        SettingsCategory::ImageMatching if index == 0 => (
            "Minimum position confidence",
            "Confidence required to update the confirmed position.",
            "Applies to image matching in both modes · Default 60%",
        ),
        SettingsCategory::ImageMatching if index == 1 => (
            "Minimum reference confidence",
            "Confidence required before learning or refreshing a reference.",
            "Applies to image matching in both modes · Default 70%",
        ),
        SettingsCategory::ImageMatching if index == 2 => (
            "Minimum reference agreement",
            "Share of pair comparisons that must agree before a reference update.",
            "Applies to image matching in both modes · Default 90%",
        ),
        SettingsCategory::ImageMatching => match index - 3 {
            0 => (
                "Base tile columns",
                "Horizontal subdivisions used to construct analysis tiles.",
                "Default 4 · Range 1–32",
            ),
            1 => (
                "Base tile rows",
                "Vertical subdivisions used to construct analysis tiles.",
                "Default 2 · Range 1–32",
            ),
            2 => (
                "Tile stride divisor",
                "Larger values create more overlapping tiles and increase analysis cost.",
                "Default 2 · Range 1–64",
            ),
            3 => (
                "Profile strips per tile",
                "Independent vertical profiles sampled across each tile.",
                "Default 4 · Range 1–64",
            ),
            4 => (
                "Maximum profile shift",
                "Largest shift searched as a fraction of profile height.",
                "Default 0.5 · Range 0–1",
            ),
            5 => (
                "Minimum profile overlap",
                "Minimum shared profile length for a valid match.",
                "Default 0.5 · Range >0–1",
            ),
            6 => (
                "Overlap score exponent",
                "How strongly short-overlap matches are penalized.",
                "Default 1 · Range 0–8",
            ),
            7 => (
                "Subpixel offset limit",
                "Maximum fractional-pixel refinement around a match.",
                "Default 0.5 px · Range 0–0.5",
            ),
            8 => (
                "Center region half-width",
                "Width of the central image region used for location weighting.",
                "Default 0.1 · Range 0–0.5",
            ),
            9 => (
                "Side region weight",
                "Relative vote weight assigned to tiles on the sides.",
                "Default 1 · Range 0–100",
            ),
            10 => (
                "Center region weight",
                "Relative vote weight assigned to center tiles.",
                "Default 0.25 · Range 0–100",
            ),
            11 => (
                "Top tile weight",
                "Relative vote weight assigned to top-row tiles.",
                "Default 1 · Range 0–100",
            ),
            12 => (
                "Middle tile weight",
                "Relative vote weight assigned to middle-row tiles.",
                "Default 0.2 · Range 0–100",
            ),
            13 => (
                "Bottom tile weight",
                "Relative vote weight assigned to bottom-row tiles.",
                "Default 0.025 · Range 0–100",
            ),
            14 => (
                "Maximum horizontal motion",
                "Horizontal motion limit as a fraction of tile width.",
                "Default 0.04 · Range >0–1",
            ),
            15 => (
                "Horizontal motion weight floor",
                "Lowest vote multiplier for horizontal motion.",
                "Default 0.03 · Range 0–1",
            ),
            16 => (
                "Full profile response",
                "Profile response at which evidence reaches full weight.",
                "Default 0.55 · Range >0–1",
            ),
            17 => (
                "Minimum nonzero shift",
                "Shifts below this threshold receive reduced estimate weight.",
                "Default 3 px · Range >0",
            ),
            18 => (
                "Near-zero estimate weight",
                "Weight applied to near-zero shifts.",
                "Default 0.5 · Range 0–1",
            ),
            19 => (
                "Meaningful shift threshold",
                "Minimum displacement classified as a real vertical change.",
                "Default 3 px · Range >0",
            ),
            _ => (
                "Magnitude spread penalty",
                "Maximum confidence reduction for disagreement in shift magnitudes.",
                "Default 0.1 · Range 0–1",
            ),
        },
    }
}

fn setting_applies(category: SettingsCategory) -> &'static str {
    match category {
        SettingsCategory::General | SettingsCategory::ImageMatching => {
            "Applies to image matching/settings in both modes; optical flow is separate."
        }
        SettingsCategory::Periodic => "Applies only in Periodic mode.",
        SettingsCategory::Hybrid => "Applies only in Hybrid mode.",
    }
}

fn adjust_setting(
    config: &mut RuntimeConfig,
    category: SettingsCategory,
    selected: usize,
    increase: bool,
) {
    match category {
        SettingsCategory::General => match selected {
            0 => {
                config.activity_poll_interval = Duration::from_millis(adjust_u64(
                    config.activity_poll_interval.as_millis() as u64,
                    increase,
                    100,
                    100,
                ))
            }
            1 => {
                config.inactivity_timeout = Duration::from_secs(adjust_u64(
                    config.inactivity_timeout.as_secs(),
                    increase,
                    30,
                    30,
                ))
            }
            2 => {
                config.capture_duration = Duration::from_millis(adjust_u64(
                    config.capture_duration.as_millis() as u64,
                    increase,
                    100,
                    100,
                ))
            }
            3 => {
                config.sample_count = if increase {
                    config.sample_count.saturating_add(1).min(60)
                } else {
                    config.sample_count.saturating_sub(1).max(1)
                }
            }
            4 => {
                config.monitoring_mode = match config.monitoring_mode {
                    MonitoringMode::Periodic => MonitoringMode::Hybrid,
                    MonitoringMode::Hybrid => MonitoringMode::Periodic,
                }
            }
            _ => {}
        },
        SettingsCategory::Periodic => {
            config.sample_interval = Duration::from_secs(adjust_u64(
                config.sample_interval.as_secs(),
                increase,
                10,
                10,
            ))
        }
        SettingsCategory::Hybrid => match selected {
            0 => {
                config.tracking_fps = if increase {
                    config.tracking_fps.saturating_add(1).min(10)
                } else {
                    config.tracking_fps.saturating_sub(1).max(1)
                }
            }
            1 => {
                config.settle_duration = Duration::from_secs(if increase {
                    config.settle_duration.as_secs().saturating_add(1).min(30)
                } else {
                    config.settle_duration.as_secs().saturating_sub(1).max(1)
                })
            }
            _ => {}
        },
        SettingsCategory::ImageMatching => match selected {
            0 => {
                config.minimum_position_confidence_percent = adjust_f64(
                    config.minimum_position_confidence_percent,
                    increase,
                    5.0,
                    0.0,
                    100.0,
                )
            }
            1 => {
                config.minimum_reference_confidence_percent = adjust_f64(
                    config.minimum_reference_confidence_percent,
                    increase,
                    5.0,
                    0.0,
                    100.0,
                )
            }
            2 => {
                config.minimum_reference_agreement_percent = adjust_f64(
                    config.minimum_reference_agreement_percent,
                    increase,
                    5.0,
                    0.0,
                    100.0,
                )
            }
            _ => adjust_algorithm_setting(&mut config.analysis, selected - 3, increase),
        },
    }
}

fn adjust_u64(value: u64, increase: bool, step: u64, minimum: u64) -> u64 {
    if increase {
        value.saturating_add(step)
    } else {
        value.saturating_sub(step).max(minimum)
    }
}

fn adjust_f64(value: f64, increase: bool, step: f64, minimum: f64, maximum: f64) -> f64 {
    if increase {
        (value + step).min(maximum)
    } else {
        (value - step).max(minimum)
    }
}

fn adjust_algorithm_setting(config: &mut AnalysisConfig, selected: usize, increase: bool) {
    let adjust_int = |value: &mut i32, min: i32, max: i32| {
        *value = if increase {
            value.saturating_add(1).min(max)
        } else {
            value.saturating_sub(1).max(min)
        };
    };
    let adjust_usize = |value: &mut usize, max: usize| {
        *value = if increase {
            value.saturating_add(1).min(max)
        } else {
            value.saturating_sub(1).max(1)
        };
    };
    let adjust_float = |value: &mut f64, step: f64, min: f64, max: f64| {
        *value = if increase {
            (*value + step).min(max)
        } else {
            (*value - step).max(min)
        };
    };
    match selected {
        0 => adjust_int(&mut config.base_tile_columns, 1, 32),
        1 => adjust_int(&mut config.base_tile_rows, 1, 32),
        2 => adjust_int(&mut config.tile_stride_divisor, 1, 64),
        3 => adjust_usize(&mut config.profile_strips_per_tile, 64),
        4 => adjust_float(&mut config.max_profile_shift_fraction, 0.01, 0.0, 1.0),
        5 => adjust_float(&mut config.min_profile_overlap_fraction, 0.01, 0.01, 1.0),
        6 => adjust_float(&mut config.profile_overlap_score_exponent, 0.1, 0.0, 8.0),
        7 => adjust_float(&mut config.subpixel_offset_limit, 0.01, 0.0, 0.5),
        8 => adjust_float(
            &mut config.center_region_half_width_fraction,
            0.01,
            0.0,
            0.5,
        ),
        9 => adjust_float(&mut config.side_region_weight, 0.05, 0.0, 100.0),
        10 => adjust_float(&mut config.center_region_weight, 0.05, 0.0, 100.0),
        11 => adjust_float(&mut config.top_tile_weight, 0.05, 0.0, 100.0),
        12 => adjust_float(&mut config.middle_tile_weight, 0.05, 0.0, 100.0),
        13 => adjust_float(&mut config.bottom_tile_weight, 0.005, 0.0, 100.0),
        14 => adjust_float(&mut config.max_horizontal_dx_fraction, 0.001, 0.001, 1.0),
        15 => adjust_float(&mut config.dx_weight_floor, 0.01, 0.0, 1.0),
        16 => adjust_float(&mut config.profile_full_weight_response, 0.01, 0.01, 1.0),
        17 => adjust_float(
            &mut config.min_nonzero_vertical_shift_px,
            0.25,
            0.25,
            100_000.0,
        ),
        18 => adjust_float(&mut config.near_zero_dy_estimate_weight, 0.01, 0.0, 1.0),
        19 => adjust_float(
            &mut config.min_meaningful_vertical_shift_px,
            0.25,
            0.25,
            100_000.0,
        ),
        20 => adjust_float(
            &mut config.max_magnitude_spread_confidence_penalty,
            0.01,
            0.0,
            1.0,
        ),
        _ => {}
    }
}

fn render_settings(frame: &mut Frame<'_>, settings: &SettingsMenu) {
    let values = settings_values(&settings.draft, settings.category);
    let area = frame.area();
    let dirty = settings.draft != settings.original;
    let mode = match settings.draft.monitoring_mode {
        MonitoringMode::Periodic => "Periodic",
        MonitoringMode::Hybrid => "Hybrid",
    };
    let tabs = [
        (SettingsCategory::General, "General"),
        (SettingsCategory::Periodic, "Periodic"),
        (SettingsCategory::Hybrid, "Hybrid"),
        (SettingsCategory::ImageMatching, "Image matching"),
    ];
    let tab_line = || {
        let mut spans = Vec::new();
        for (index, (category, name)) in tabs.iter().enumerate() {
            if index > 0 {
                spans.push(Span::raw("  "));
            }
            let applies = match category {
                SettingsCategory::Periodic => {
                    Some(settings.draft.monitoring_mode == MonitoringMode::Periodic)
                }
                SettingsCategory::Hybrid => {
                    Some(settings.draft.monitoring_mode == MonitoringMode::Hybrid)
                }
                _ => None,
            };
            let text = match applies {
                Some(true) => format!("{name} [active]"),
                Some(false) => format!("{name} [inactive]"),
                None => (*name).to_owned(),
            };
            let style = if settings.category == *category {
                category_style(true)
            } else if applies == Some(false) {
                Style::default().fg(Color::DarkGray)
            } else {
                Style::default()
            };
            spans.push(Span::styled(text, style));
        }
        spans.push(Span::raw(format!("   Mode in draft: {mode}")));
        spans
    };
    if area.height < 12 || area.width < 48 {
        let selected_value = settings
            .editing
            .as_deref()
            .unwrap_or(&values[settings.selected].1);
        let mut compact = vec![Line::from(tab_line())];
        compact.push(Line::from(format!(
            "{}/{}  ↑↓ select · ←→ adjust",
            settings.selected + 1,
            values.len()
        )));
        compact.push(Line::from(format!(
            "{}: {selected_value}",
            values[settings.selected].0
        )));
        compact.push(Line::from(setting_applies(settings.category)));
        compact.push(Line::from(
            settings
                .message
                .as_deref()
                .unwrap_or("Enter edit · s save · d reset · Esc cancel"),
        ));
        compact.push(Line::from(settings.config_path.display().to_string()));
        if settings.confirmation.is_some() {
            compact.push(Line::from("Confirm? y = yes · n / Esc = no"));
        }
        frame.render_widget(
            Paragraph::new(compact)
                .block(Block::default().borders(Borders::ALL).title(" Settings ")),
            area,
        );
        return;
    }

    let sections = Layout::vertical([
        Constraint::Length(4),
        Constraint::Min(4),
        Constraint::Length(6),
        Constraint::Length(4),
    ])
    .split(area);
    let tabs = Paragraph::new(vec![
        Line::from(tab_line()),
        Line::from(if dirty {
            "● Unsaved changes"
        } else {
            "All changes saved"
        }),
    ])
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Configuration "),
    );
    frame.render_widget(tabs, sections[0]);

    let list_height = sections[1].height.saturating_sub(2) as usize;
    let list_start = settings
        .selected
        .saturating_sub(list_height.saturating_sub(1));
    let items = values
        .iter()
        .enumerate()
        .skip(list_start)
        .take(list_height)
        .map(|(index, (name, value))| {
            let shown_value = if index == settings.selected {
                settings.editing.as_deref().unwrap_or(value)
            } else {
                value
            };
            let marker = if index == settings.selected {
                "▸"
            } else {
                " "
            };
            let group = setting_group(settings.category, index);
            let text = if area.width < 80 {
                format!("{marker} [{group}] {name}: [ {shown_value} ]")
            } else {
                format!("{marker} {group:<20} {name:<38} [ {shown_value} ]")
            };
            let style = if index == settings.selected {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            ListItem::new(text).style(style)
        })
        .collect::<Vec<_>>();
    frame.render_widget(
        List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Settings · ↑/↓ navigate · ←/→ adjust · Enter edit "),
        ),
        sections[1],
    );

    let (title, description, range) = setting_details(settings.category, settings.selected);
    let detail = Paragraph::new(vec![
        Line::from(Span::styled(
            title,
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(description),
        Line::from(range),
        Line::from(setting_applies(settings.category)),
    ])
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Setting details "),
    );
    frame.render_widget(detail, sections[2]);

    let footer_message = if let Some(confirmation) = settings.confirmation {
        match confirmation {
            SettingsConfirmation::Discard => {
                "Discard unsaved changes?  y: discard · n: keep editing"
            }
            SettingsConfirmation::Reset => {
                "Reset this configuration to defaults?  y: reset · n: keep editing"
            }
        }
    } else if let Some(message) = settings.message.as_deref() {
        message
    } else if settings.editing.is_some() {
        "Type number · Enter apply · Esc cancel"
    } else {
        "s Save & Apply · d Reset defaults · Esc Cancel"
    };
    let footer = Paragraph::new(vec![
        Line::from(footer_message),
        Line::from(format!("File: {}", settings.config_path.display())),
    ])
    .style(if settings.message.is_some() {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default()
    })
    .block(Block::default().borders(Borders::ALL));
    frame.render_widget(footer, sections[3]);
}

fn draw_dashboard(terminal: &mut TerminalGuard, dashboard: &Dashboard) -> io::Result<()> {
    terminal
        .terminal
        .draw(|frame| {
            if let Some(settings) = &dashboard.settings {
                render_settings(frame, settings);
                return;
            }
            if dashboard.show_report {
                let report_lines = dashboard_report_lines(dashboard);
                let visible_height = frame.area().height.saturating_sub(2) as usize;
                let max_scroll = report_lines.len().saturating_sub(visible_height) as u16;
                let report = Paragraph::new(report_lines.join("\n"))
                    .scroll((dashboard.report_scroll.min(max_scroll), 0))
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(" Last analysis report "),
                    );
                frame.render_widget(report, frame.area());
                return;
            }

            let areas = Layout::vertical([
                Constraint::Length(6),
                Constraint::Min(5),
                Constraint::Length(7),
            ])
            .split(frame.area());

            let position = dashboard
                .position
                .map(DeskPosition::as_str)
                .unwrap_or("unknown");
            let position_color = match dashboard.position {
                Some(DeskPosition::Sitting) => Color::Cyan,
                Some(DeskPosition::Standing) => Color::Green,
                None => Color::Yellow,
            };
            let header = Block::default()
                .borders(Borders::ALL)
                .title(Line::from(vec![
                    Span::raw(" DESKEYE · "),
                    Span::styled(
                        position.to_ascii_uppercase(),
                        Style::default()
                            .fg(position_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
            let info = Paragraph::new(dashboard_info_lines(dashboard).join("\n")).block(header);
            frame.render_widget(info, areas[0]);

            let art_block = Block::default().borders(Borders::ALL).title(" Posture ");
            let art_inner = art_block.inner(areas[1]);
            frame.render_widget(art_block, areas[1]);
            let timer = dashboard_timer_label(dashboard, SystemTime::now());
            let timer_height = u16::from(timer.is_some()).min(art_inner.height);
            let drawing_area = Rect::new(
                art_inner.x,
                art_inner.y + timer_height,
                art_inner.width,
                art_inner.height.saturating_sub(timer_height),
            );
            if let Some(timer) = timer {
                let timer_header = Paragraph::new(timer)
                    .alignment(ratatui::layout::Alignment::Center)
                    .style(
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    );
                frame.render_widget(
                    timer_header,
                    Rect::new(
                        art_inner.x,
                        art_inner.y,
                        art_inner.width,
                        1.min(art_inner.height),
                    ),
                );
            }
            render_posture_with_activity(
                frame,
                drawing_area,
                dashboard.position,
                !dashboard.position_timer_paused,
            );

            let status_line = dashboard_status_line(dashboard);
            let status_line =
                if dashboard.last_capture_error.is_some() || dashboard.activity_warning.is_some() {
                    Line::from(Span::styled(
                        status_line,
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ))
                } else {
                    Line::from(status_line)
                };
            let last_success_line = format!(
                "Last successful capture: {}",
                format_capture_timestamp(dashboard.last_successful_capture_at)
            );
            let sitting_reference_age_line = format!(
                "Sitting reference age: {}",
                format_elapsed_since(dashboard.sitting_reference_captured_at, SystemTime::now())
            );
            let standing_reference_age_line = format!(
                "Standing reference age: {}",
                format_elapsed_since(dashboard.standing_reference_captured_at, SystemTime::now())
            );
            let footer = Paragraph::new(vec![
                status_line,
                Line::from(last_success_line),
                Line::from(sitting_reference_age_line),
                Line::from(standing_reference_age_line),
                Line::from("Any key: sample   ·   f: flip   ·   r: report   ·   c: config   ·   q / Esc / Ctrl+C: quit"),
            ])
            .block(Block::default().borders(Borders::ALL).title(" Status "));
            frame.render_widget(footer, areas[2]);
        })
        .map(|_| ())
}

fn category_style(active: bool) -> Style {
    if active {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    }
}

fn format_capture_timestamp(captured_at: Option<SystemTime>) -> String {
    let Some(captured_at) = captured_at else {
        return "never".to_owned();
    };
    let Ok(seconds) = captured_at.duration_since(SystemTime::UNIX_EPOCH) else {
        return "unknown".to_owned();
    };
    let Ok(seconds) = i64::try_from(seconds.as_secs()) else {
        return "unknown".to_owned();
    };

    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let shifted_days = days + 719_468;
    let era = shifted_days.div_euclid(146_097);
    let day_of_era = shifted_days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }

    let hour = day_seconds / 3_600;
    let minute = day_seconds % 3_600 / 60;
    let second = day_seconds % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

fn format_elapsed_since(captured_at: Option<SystemTime>, now: SystemTime) -> String {
    let Some(captured_at) = captured_at else {
        return "never".to_owned();
    };
    let Ok(elapsed) = now.duration_since(captured_at) else {
        return "unknown".to_owned();
    };
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else if seconds < 86_400 {
        format!("{}h {}m", seconds / 3_600, seconds % 3_600 / 60)
    } else {
        format!("{}d {}h", seconds / 86_400, seconds % 86_400 / 3_600)
    }
}

fn dashboard_status_line(dashboard: &Dashboard) -> String {
    if let Some(warning) = dashboard.activity_warning.as_deref() {
        return format!("WARNING · activity tracking unavailable: {warning}");
    }
    dashboard
        .last_capture_error
        .as_deref()
        .map(|error| format!("WARNING · last capture failed: {}", single_line(error)))
        .unwrap_or_else(|| dashboard.status.clone())
}

fn dashboard_info_lines(dashboard: &Dashboard) -> Vec<String> {
    if let Some(estimate) = &dashboard.estimate {
        let result = estimate
            .position
            .map(DeskPosition::as_str)
            .unwrap_or("uncertain");
        vec![
            format!("Estimate: {result}"),
            format!(
                "Votes: sitting {} · standing {} · unavailable {} / {}",
                estimate.sitting_votes,
                estimate.standing_votes,
                estimate.unavailable_pairs,
                estimate.total_pairs,
            ),
            format!(
                "Shift: {} px · confidence: {}",
                format_optional(estimate.median_dy, 2),
                format_optional(estimate.median_confidence, 3),
            ),
        ]
    } else {
        vec![
            "Estimate: waiting for first sample".to_owned(),
            "Votes: unavailable".to_owned(),
            "Shift / confidence: unavailable".to_owned(),
        ]
    }
}

fn dashboard_report_lines(dashboard: &Dashboard) -> Vec<String> {
    let Some(estimate) = &dashboard.estimate else {
        return vec![
            "No analysis has completed yet.".to_owned(),
            String::new(),
            "Monitoring is paused while viewing this report.".to_owned(),
            String::new(),
            "Press Esc or r to return to the dashboard.".to_owned(),
        ];
    };

    let result = estimate
        .position
        .map(DeskPosition::as_str)
        .unwrap_or("uncertain");
    let mut lines = vec![
        format!("Result: {result}"),
        format!("Pair measurements: {}", estimate.total_pairs),
        format!("Sitting votes: {}", estimate.sitting_votes),
        format!("Standing votes: {}", estimate.standing_votes),
        format!("Unavailable pairs: {}", estimate.unavailable_pairs),
        format!(
            "Median vertical shift: {} px",
            format_optional(estimate.median_dy, 2)
        ),
        format!(
            "Median confidence: {}",
            format_optional(estimate.median_confidence, 3)
        ),
        format!(
            "Total impact: Standing {} · Sitting {} · unavailable {}",
            format_percent(impact_total(estimate, Some(DeskPosition::Standing))),
            format_percent(impact_total(estimate, Some(DeskPosition::Sitting))),
            format_percent(impact_total(estimate, None)),
        ),
        String::new(),
        "Pair results (highest confidence first)".to_owned(),
    ];
    let mut pair_order: Vec<_> = estimate.pair_results.iter().enumerate().collect();
    pair_order.sort_by(|(_, left), (_, right)| {
        match (left.confidence.is_finite(), right.confidence.is_finite()) {
            (true, true) => right.confidence.total_cmp(&left.confidence),
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            (false, false) => std::cmp::Ordering::Equal,
        }
    });
    let rows: Vec<_> = pair_order
        .into_iter()
        .map(|(index, pair)| {
            [
                (index + 1).to_string(),
                pair.reference_position
                    .map(DeskPosition::as_str)
                    .unwrap_or("n/a")
                    .to_owned(),
                pair.reference_frame_index
                    .map(|frame| (frame + 1).to_string())
                    .unwrap_or_else(|| "n/a".to_owned()),
                pair.comparison_frame_index
                    .map(|frame| (frame + 1).to_string())
                    .unwrap_or_else(|| "n/a".to_owned()),
                pair.position
                    .map(DeskPosition::as_str)
                    .unwrap_or("unavailable")
                    .to_owned(),
                if pair.confidence.is_finite() {
                    format!("{:.3}", pair.confidence)
                } else {
                    "n/a".to_owned()
                },
                pair.impact_ratio_percent
                    .filter(|value| value.is_finite())
                    .map(|ratio| format!("{ratio:.1}%"))
                    .unwrap_or_else(|| "n/a".to_owned()),
                pair.dy
                    .filter(|value| value.is_finite())
                    .map(|dy| format!("{dy:.2}"))
                    .unwrap_or_else(|| "n/a".to_owned()),
            ]
        })
        .collect();
    let headers = [
        "Pair",
        "Reference",
        "Ref frame",
        "Sample frame",
        "Result",
        "Confidence",
        "Impact",
        "dy (px)",
    ]
    .map(str::to_owned);
    let mut widths: [usize; 8] = std::array::from_fn(|index| headers[index].len());
    for row in &rows {
        for (width, value) in widths.iter_mut().zip(row) {
            *width = (*width).max(value.len());
        }
    }
    let format_row = |row: &[String; 8]| {
        format!(
            "{:>pair_width$} | {:<reference_width$} | {:>reference_frame_width$} | {:>sample_frame_width$} | {:<result_width$} | {:>confidence_width$} | {:>impact_width$} | {:>dy_width$}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            row[5],
            row[6],
            row[7],
            pair_width = widths[0],
            reference_width = widths[1],
            reference_frame_width = widths[2],
            sample_frame_width = widths[3],
            result_width = widths[4],
            confidence_width = widths[5],
            impact_width = widths[6],
            dy_width = widths[7],
        )
    };
    lines.push(format_row(&headers));
    lines.push(
        widths
            .iter()
            .map(|width| "-".repeat(*width))
            .collect::<Vec<_>>()
            .join("-+-"),
    );
    lines.extend(rows.iter().map(format_row));
    lines.extend([
        String::new(),
        "Impact ratio is this pair's share of total confidence across the sample; shares sum to 100%.".to_owned(),
        "Unavailable pairs have no positional vote, but their confidence share is still shown.".to_owned(),
        "Monitoring is paused while viewing this report.".to_owned(),
        "↑/↓: scroll · Esc or r: dashboard · q: quit".to_owned(),
    ]);
    lines
}

fn impact_total(estimate: &PositionEstimate, position: Option<DeskPosition>) -> Option<f64> {
    estimate
        .pair_results
        .iter()
        .filter(|pair| pair.position == position)
        .filter_map(|pair| pair.impact_ratio_percent)
        .reduce(|total, impact| total + impact)
}

fn format_percent(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.1}%"))
        .unwrap_or_else(|| "unavailable".to_owned())
}

fn dashboard_timer_label(dashboard: &Dashboard, now: SystemTime) -> Option<String> {
    if dashboard.position_timer_paused && dashboard.position.is_some() {
        return Some("IDLE · 0 MIN".to_owned());
    }
    let established_at = dashboard.position_established_at?;
    dashboard.position?;
    let minutes = now
        .duration_since(established_at)
        .unwrap_or_default()
        .as_secs()
        / 60;
    Some(if minutes == 0 {
        "<1 MIN".to_owned()
    } else {
        format!("{minutes} MIN")
    })
}

const POSTURE_FLOOR_Y: f64 = 6.0;
const EYE_SCALE: f64 = 0.85;
const FLAME_OUTLINE: [(f64, f64); 11] = [
    (0.0, -5.0),
    (-8.0, 0.0),
    (-9.0, 5.0),
    (-5.0, 3.0),
    (-5.0, 7.0),
    (0.0, 5.0),
    (4.0, 8.0),
    (5.0, 3.0),
    (9.0, 5.0),
    (8.0, 0.0),
    (0.0, -5.0),
];

struct PostureGeometry {
    desktop_y: f64,
    head_y: f64,
    hip_y: f64,
    visible_back_bottom_y: f64,
}

impl PostureGeometry {
    fn new(position: DeskPosition) -> Self {
        match position {
            DeskPosition::Sitting => Self {
                desktop_y: 36.0,
                head_y: 54.0,
                hip_y: 28.0,
                // The chair back hides the lower part of the seated torso.
                visible_back_bottom_y: 41.0,
            },
            DeskPosition::Standing => Self {
                desktop_y: 50.0,
                head_y: 68.0,
                hip_y: 36.0,
                visible_back_bottom_y: 36.0,
            },
        }
    }

    fn eye_center(&self) -> (f64, f64) {
        (70.0, self.desktop_y + 10.0)
    }

    fn eye_point(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (center_x, center_y) = self.eye_center();
        (center_x + x * EYE_SCALE, center_y + y * EYE_SCALE)
    }

    fn eye_fixture(&self, side: f64) -> [(f64, f64); 3] {
        let (x, _) = self.eye_center();
        [
            (x, self.desktop_y),
            self.eye_point((0.0, -7.0)),
            self.eye_point((side * 6.0, 0.0)),
        ]
    }

    fn pupil_outline(&self) -> [(f64, f64); 25] {
        std::array::from_fn(|index| {
            let angle = (index % 24) as f64 * std::f64::consts::TAU / 24.0;
            self.eye_point((0.7 * angle.cos(), 2.4 * angle.sin()))
        })
    }

    fn back_outline(&self) -> [(f64, f64); 8] {
        [
            (48.0, self.head_y - 5.0),
            (48.0, self.head_y - 9.0),
            (39.0, self.head_y - 11.0),
            (42.0, self.visible_back_bottom_y),
            (58.0, self.visible_back_bottom_y),
            (61.0, self.head_y - 11.0),
            (52.0, self.head_y - 9.0),
            (52.0, self.head_y - 5.0),
        ]
    }
}

fn posture_bounds(area: Rect) -> ([f64; 2], [f64; 2]) {
    // Braille has 2×4 dots per cell. Expand the viewport, not the scene,
    // to keep circles round on terminals with roughly 1:2 character cells.
    let dot_width = (f64::from(area.width) * 2.0 - 1.0).max(1.0);
    let dot_height = (f64::from(area.height) * 4.0 - 1.0).max(1.0);
    let aspect = dot_width / dot_height;
    let width = 100.0_f64.max(80.0 * aspect);
    let height = 80.0_f64.max(100.0 / aspect);
    (
        [50.0 - width / 2.0, 50.0 + width / 2.0],
        [40.0 - height / 2.0, 40.0 + height / 2.0],
    )
}

fn render_posture_with_activity(
    frame: &mut ratatui::Frame,
    area: Rect,
    position: Option<DeskPosition>,
    user_active: bool,
) {
    if area.is_empty() {
        return;
    }
    let canvas_area = if position.is_none() {
        let label_area = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        frame.render_widget(
            Paragraph::new("awaiting estimate")
                .alignment(ratatui::layout::Alignment::Center)
                .style(Style::default().fg(Color::Yellow)),
            label_area,
        );
        Rect::new(area.x, area.y, area.width, area.height - 1)
    } else {
        area
    };
    if canvas_area.is_empty() {
        return;
    }
    let (x_bounds, y_bounds) = posture_bounds(canvas_area);
    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .x_bounds(x_bounds)
        .y_bounds(y_bounds)
        .paint(|ctx| match position {
            Some(position) => paint_posture(ctx, position, user_active),
            None => {
                ctx.draw(&Circle {
                    x: 50.0,
                    y: 40.0,
                    radius: 16.0,
                    color: Color::Yellow,
                });
                draw_path(
                    ctx,
                    &[
                        (44.0, 46.0),
                        (47.0, 50.0),
                        (53.0, 50.0),
                        (56.0, 46.0),
                        (56.0, 43.0),
                        (50.0, 38.0),
                        (50.0, 35.0),
                    ],
                    Color::Yellow,
                );
                ctx.draw(&Circle {
                    x: 50.0,
                    y: 30.0,
                    radius: 1.0,
                    color: Color::Yellow,
                });
            }
        });
    frame.render_widget(canvas, canvas_area);
}

fn draw_path(ctx: &mut Context<'_>, points: &[(f64, f64)], color: Color) {
    for segment in points.windows(2) {
        ctx.draw(&CanvasLine {
            x1: segment[0].0,
            y1: segment[0].1,
            x2: segment[1].0,
            y2: segment[1].1,
            color,
        });
    }
}

fn paint_posture(ctx: &mut Context<'_>, position: DeskPosition, user_active: bool) {
    let pose = PostureGeometry::new(position);
    let person_color = match position {
        DeskPosition::Sitting => Color::Cyan,
        DeskPosition::Standing => Color::Green,
    };
    draw_path(
        ctx,
        &[(10.0, POSTURE_FLOOR_Y), (94.0, POSTURE_FLOOR_Y)],
        Color::DarkGray,
    );
    if user_active {
        // The desk is behind the person; leave the middle of its edge occluded.
        for side in [-1.0, 1.0] {
            draw_path(
                ctx,
                &[
                    (50.0 + side * 10.0, pose.desktop_y),
                    (50.0 + side * 34.0, pose.desktop_y),
                    (50.0 + side * 34.0, pose.desktop_y - 2.0),
                    (50.0 + side * 10.0, pose.desktop_y - 2.0),
                ],
                Color::Gray,
            );
        }
    } else {
        draw_path(
            ctx,
            &[
                (16.0, pose.desktop_y),
                (84.0, pose.desktop_y),
                (84.0, pose.desktop_y - 2.0),
                (16.0, pose.desktop_y - 2.0),
                (16.0, pose.desktop_y),
            ],
            Color::Gray,
        );
    }
    for x in [22.0, 78.0] {
        draw_path(
            ctx,
            &[(x, pose.desktop_y - 2.0), (x, POSTURE_FLOOR_Y)],
            Color::Gray,
        );
        draw_path(
            ctx,
            &[(x - 4.0, POSTURE_FLOOR_Y), (x + 4.0, POSTURE_FLOOR_Y)],
            Color::Gray,
        );
    }
    ctx.layer();

    if user_active {
        // No facial features: the viewer sees the back of the head and shoulders.
        ctx.draw(&Circle {
            x: 50.0,
            y: pose.head_y,
            radius: 5.0,
            color: person_color,
        });
        draw_path(ctx, &pose.back_outline(), person_color);
        let leg_top_y = match position {
            DeskPosition::Sitting => 26.0,
            DeskPosition::Standing => pose.hip_y,
        };
        for side in [-1.0, 1.0] {
            draw_path(
                ctx,
                &[
                    (50.0 + side * 11.0, pose.head_y - 11.0),
                    (50.0 + side * 16.0, pose.desktop_y + 2.0),
                    (50.0 + side * 8.0, pose.desktop_y + 2.0),
                ],
                person_color,
            );
            draw_path(
                ctx,
                &[
                    (50.0 + side * 6.0, leg_top_y),
                    (50.0 + side * 8.0, POSTURE_FLOOR_Y),
                    (50.0 + side * 14.0, POSTURE_FLOOR_Y),
                ],
                person_color,
            );
        }
    }
    ctx.layer();
    if position == DeskPosition::Sitting {
        // Foreground chair back makes the seated pose read as a rear view.
        draw_path(
            ctx,
            &[
                (39.0, 26.0),
                (39.0, 37.0),
                (42.0, 40.0),
                (58.0, 40.0),
                (61.0, 37.0),
                (61.0, 26.0),
                (39.0, 26.0),
            ],
            Color::Gray,
        );
        draw_path(
            ctx,
            &[(50.0, 26.0), (50.0, POSTURE_FLOOR_Y)],
            Color::DarkGray,
        );
        draw_path(
            ctx,
            &[(38.0, POSTURE_FLOOR_Y), (62.0, POSTURE_FLOOR_Y)],
            Color::DarkGray,
        );
    }
    ctx.layer();

    for side in [-1.0, 1.0] {
        draw_path(ctx, &pose.eye_fixture(side), Color::Gray);
    }
    ctx.layer();
    let flame = FLAME_OUTLINE.map(|point| pose.eye_point(point));
    draw_path(ctx, &flame, Color::Rgb(255, 90, 35));
    ctx.layer();
    let eye = [
        (-6.0, 0.0),
        (-3.0, 3.0),
        (3.0, 3.0),
        (6.0, 0.0),
        (3.0, -3.0),
        (-3.0, -3.0),
        (-6.0, 0.0),
    ];
    let eye = eye.map(|point| pose.eye_point(point));
    draw_path(ctx, &eye, Color::Rgb(255, 179, 35));
    draw_path(ctx, &pose.pupil_outline(), Color::Rgb(255, 179, 35));
}

fn single_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn terminal_line(message: impl Display) -> io::Result<()> {
    let stdout = io::stdout();
    write_terminal_line(stdout.lock(), message)
}

fn terminal_error_line(message: impl Display) -> io::Result<()> {
    let stderr = io::stderr();
    write_terminal_line(stderr.lock(), message)
}

fn write_terminal_line(mut writer: impl Write, message: impl Display) -> io::Result<()> {
    write!(writer, "{message}\r\n")?;
    writer.flush()
}

fn format_optional(value: Option<f64>, precision: usize) -> String {
    value
        .map(|value| format!("{value:.precision$}"))
        .unwrap_or_else(|| "unavailable".to_owned())
}

fn user_action(key: KeyEvent, report_open: bool) -> UserAction {
    if matches!(key.code, KeyCode::Esc) {
        UserAction::Back
    } else if matches!(key.code, KeyCode::Char('q' | 'Q'))
        || (matches!(key.code, KeyCode::Char('c' | 'C'))
            && key.modifiers.contains(KeyModifiers::CONTROL))
    {
        UserAction::Quit
    } else if matches!(key.code, KeyCode::Char('r' | 'R')) {
        UserAction::ToggleReport
    } else if matches!(key.code, KeyCode::Char('c' | 'C')) {
        UserAction::Configure
    } else if !report_open && matches!(key.code, KeyCode::Char('f' | 'F')) {
        UserAction::ForcePosition
    } else if report_open && matches!(key.code, KeyCode::Up) {
        UserAction::ScrollReportUp
    } else if report_open && matches!(key.code, KeyCode::Down) {
        UserAction::ScrollReportDown
    } else if report_open {
        UserAction::Ignore
    } else {
        match key.code {
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::Backspace
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Insert
            | KeyCode::Delete
            | KeyCode::F(_) => UserAction::Sample,
            _ => UserAction::Ignore,
        }
    }
}

fn ready_status() -> String {
    "Ready · any key: sample · f: flip · c: configuration · q / Esc / Ctrl+C: quit".to_owned()
}

#[cfg(test)]
mod tests {
    use super::{
        Dashboard, EYE_SCALE, FLAME_OUTLINE, POSTURE_FLOOR_Y, PostureGeometry, SettingsCategory,
        SettingsMenu, UserAction, adjust_setting, dashboard_info_lines, dashboard_report_lines,
        dashboard_timer_label, format_capture_timestamp, format_elapsed_since,
        next_position_selection, position_choice_line, posture_bounds, preferred_camera_index,
        render_posture_with_activity, render_settings, set_setting_from_input, settings_values,
        user_action, write_terminal_line,
    };
    use crate::{
        monitor::{DeskPosition, PairResult, PositionEstimate},
        runtime::RuntimeConfig,
    };
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Rect, style::Color};
    use std::time::{Duration, SystemTime};

    #[test]
    fn camera_selector_prefers_saved_device_and_falls_back_when_unavailable() {
        assert_eq!(preferred_camera_index(&[0, 2, 4], 2), 1);
        assert_eq!(preferred_camera_index(&[0, 2, 4], 3), 0);
    }

    #[test]
    fn position_selector_moves_with_arrows_and_marks_the_selection() {
        assert_eq!(
            next_position_selection(DeskPosition::Sitting, KeyCode::Down),
            DeskPosition::Standing
        );
        assert_eq!(
            next_position_selection(DeskPosition::Standing, KeyCode::Up),
            DeskPosition::Sitting
        );
        assert_eq!(
            next_position_selection(DeskPosition::Sitting, KeyCode::Enter),
            DeskPosition::Sitting
        );
        assert!(
            position_choice_line(DeskPosition::Standing, DeskPosition::Standing)
                .spans
                .iter()
                .any(|span| span.content.contains('✓'))
        );
    }

    #[test]
    fn any_regular_key_requests_sampling_but_quit_keys_exit() {
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE), false),
            UserAction::Sample
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), false),
            UserAction::Back
        );
        assert_eq!(
            user_action(
                KeyEvent::new(KeyCode::Char('C'), KeyModifiers::CONTROL),
                false
            ),
            UserAction::Quit
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE), false),
            UserAction::ToggleReport
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE), false),
            UserAction::Configure
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE), false),
            UserAction::ForcePosition
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::NONE), false),
            UserAction::ForcePosition
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE), false),
            UserAction::Sample
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), true),
            UserAction::ScrollReportDown
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE), true),
            UserAction::Ignore
        );
        assert_eq!(
            user_action(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE), true),
            UserAction::Ignore
        );
    }

    #[test]
    fn configuration_menu_edits_values_with_safe_lower_bounds() {
        let mut config = RuntimeConfig::default();
        for selected in 0..super::GENERAL_SETTINGS_COUNT {
            adjust_setting(&mut config, SettingsCategory::General, selected, false);
            assert!(config.validate().is_ok());
        }
        assert_eq!(config.sample_interval, Duration::from_secs(120));
        assert_eq!(config.activity_poll_interval, Duration::from_millis(900));
        assert_eq!(config.inactivity_timeout, Duration::from_secs(270));
        assert_eq!(config.capture_duration, Duration::from_millis(1_900));
        assert_eq!(config.sample_count, 9);
        assert_eq!(config.minimum_position_confidence_percent, 60.0);
        assert_eq!(config.tracking_fps, 2);
        assert_eq!(config.settle_duration, Duration::from_secs(3));
        adjust_setting(&mut config, SettingsCategory::Periodic, 0, false);
        assert_eq!(config.sample_interval, Duration::from_secs(110));
        adjust_setting(&mut config, SettingsCategory::Hybrid, 0, false);
        assert_eq!(config.tracking_fps, 1);

        for selected in 0..super::GENERAL_SETTINGS_COUNT {
            adjust_setting(&mut config, SettingsCategory::General, selected, false);
        }
        assert!(config.validate().is_ok());
        assert_eq!(
            settings_values(&config, SettingsCategory::General).len(),
            super::GENERAL_SETTINGS_COUNT
        );

        for selected in 0..super::IMAGE_MATCHING_SETTINGS_COUNT {
            adjust_setting(
                &mut config,
                SettingsCategory::ImageMatching,
                selected,
                false,
            );
            assert!(config.validate().is_ok(), "algorithm setting {selected}");
        }
        assert_eq!(
            settings_values(&config, SettingsCategory::ImageMatching).len(),
            super::IMAGE_MATCHING_SETTINGS_COUNT
        );
    }

    #[test]
    fn settings_screen_renders_tabs_groups_details_and_fixed_actions() {
        let menu = SettingsMenu::new(RuntimeConfig::default(), "/tmp/deskeye.toml".into());
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();

        terminal
            .draw(|frame| render_settings(frame, &menu))
            .unwrap();

        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        for expected in [
            "General",
            "Periodic",
            "Periodic [active]",
            "Hybrid [inactive]",
            "Image matching",
            "Mode in draft",
            "Setting details",
            "Save & Apply",
            "/tmp/deskeye.toml",
        ] {
            assert!(
                rendered.contains(expected),
                "missing {expected:?} in settings screen"
            );
        }
    }

    #[test]
    fn settings_screen_uses_compact_layout_for_small_terminals() {
        let menu = SettingsMenu::new(RuntimeConfig::default(), "/tmp/config.toml".into());
        let mut terminal = Terminal::new(TestBackend::new(40, 8)).unwrap();

        terminal
            .draw(|frame| render_settings(frame, &menu))
            .unwrap();

        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(rendered.contains("Settings"));
        assert!(rendered.contains("General"));
    }

    #[test]
    fn direct_numeric_entry_validates_and_applies_values() {
        let mut config = RuntimeConfig::default();
        set_setting_from_input(&mut config, SettingsCategory::Periodic, 0, "240").unwrap();
        assert_eq!(config.sample_interval, Duration::from_secs(240));
        set_setting_from_input(&mut config, SettingsCategory::Hybrid, 0, "4").unwrap();
        assert_eq!(config.tracking_fps, 4);
        set_setting_from_input(&mut config, SettingsCategory::ImageMatching, 22, "4.5").unwrap();
        assert_eq!(config.analysis.min_meaningful_vertical_shift_px, 4.5);
        assert!(
            set_setting_from_input(&mut config, SettingsCategory::ImageMatching, 22, "0").is_err()
        );
        assert_eq!(config.analysis.min_meaningful_vertical_shift_px, 4.5);
    }

    #[test]
    fn report_shows_last_analysis_details_or_explains_when_unavailable() {
        let dashboard = Dashboard {
            estimate: Some(PositionEstimate {
                position: Some(DeskPosition::Standing),
                pair_results: vec![
                    PairResult {
                        reference_position: Some(DeskPosition::Sitting),
                        reference_frame_index: Some(0),
                        comparison_frame_index: Some(0),
                        position: Some(DeskPosition::Sitting),
                        dy: Some(-0.25),
                        confidence: 0.4,
                        impact_ratio_percent: Some(26.7),
                    },
                    PairResult {
                        reference_position: Some(DeskPosition::Standing),
                        reference_frame_index: Some(1),
                        comparison_frame_index: Some(0),
                        position: Some(DeskPosition::Standing),
                        dy: Some(123456.5),
                        confidence: 0.9,
                        impact_ratio_percent: Some(60.0),
                    },
                    PairResult {
                        reference_position: None,
                        reference_frame_index: None,
                        comparison_frame_index: None,
                        position: None,
                        dy: None,
                        confidence: 0.2,
                        impact_ratio_percent: Some(13.3),
                    },
                ],
                sitting_votes: 2,
                standing_votes: 3,
                unavailable_pairs: 1,
                total_pairs: 6,
                median_dy: Some(1.25),
                median_confidence: Some(0.75),
            }),
            ..Dashboard::default()
        };
        let report = dashboard_report_lines(&dashboard).join("\n");
        assert!(report.contains("Result: standing"));
        assert!(report.contains("Pair measurements: 6"));
        assert!(report.contains("Median vertical shift: 1.25 px"));
        assert!(report.contains("Median confidence: 0.750"));
        assert!(
            report.contains("Total impact: Standing 60.0% · Sitting 26.7% · unavailable 13.3%")
        );
        let table: Vec<_> = report.lines().filter(|line| line.contains(" | ")).collect();
        let cells: Vec<Vec<_>> = table
            .iter()
            .map(|line| line.split('|').map(str::trim).collect())
            .collect();
        assert_eq!(
            cells[0],
            [
                "Pair",
                "Reference",
                "Ref frame",
                "Sample frame",
                "Result",
                "Confidence",
                "Impact",
                "dy (px)"
            ]
        );
        assert_eq!(
            cells[1],
            [
                "2",
                "standing",
                "2",
                "1",
                "standing",
                "0.900",
                "60.0%",
                "123456.50"
            ]
        );
        assert_eq!(
            cells[2],
            [
                "1", "sitting", "1", "1", "sitting", "0.400", "26.7%", "-0.25"
            ]
        );
        assert_eq!(
            cells[3],
            [
                "3",
                "n/a",
                "n/a",
                "n/a",
                "unavailable",
                "0.200",
                "13.3%",
                "n/a"
            ]
        );
        let separators = |line: &str| {
            line.match_indices('|')
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        };
        for row in &table[1..] {
            assert_eq!(row.len(), table[0].len());
            assert_eq!(separators(row), separators(table[0]));
        }
        assert!(report.contains("share of total confidence"));

        let mut invalid_dashboard = dashboard;
        let estimate = invalid_dashboard.estimate.as_mut().unwrap();
        estimate.pair_results.push(PairResult {
            reference_position: None,
            reference_frame_index: None,
            comparison_frame_index: None,
            position: None,
            dy: Some(f64::INFINITY),
            confidence: f64::NAN,
            impact_ratio_percent: None,
        });
        let invalid_report = dashboard_report_lines(&invalid_dashboard);
        let last_row = invalid_report
            .iter()
            .rfind(|line| line.contains(" | "))
            .unwrap();
        assert_eq!(
            last_row.split('|').map(str::trim).collect::<Vec<_>>(),
            ["4", "n/a", "n/a", "n/a", "unavailable", "n/a", "n/a", "n/a"]
        );

        let empty_report = dashboard_report_lines(&Dashboard::default()).join("\n");
        assert!(empty_report.contains("No analysis has completed yet."));
    }

    #[test]
    fn raw_terminal_output_uses_carriage_return_line_feed() {
        let mut output = Vec::new();

        write_terminal_line(&mut output, "sample complete").unwrap();

        assert_eq!(output, b"sample complete\r\n");
    }

    #[test]
    fn standing_desk_is_higher_than_sitting_desk_on_the_same_floor() {
        let sitting = PostureGeometry::new(DeskPosition::Sitting);
        let standing = PostureGeometry::new(DeskPosition::Standing);

        assert!(standing.desktop_y > sitting.desktop_y);
        assert!(standing.head_y > sitting.head_y);
        assert!(sitting.desktop_y > POSTURE_FLOOR_Y);
        assert!(standing.desktop_y > POSTURE_FLOOR_Y);
        let sitting = posture_buffer(Some(DeskPosition::Sitting));
        let standing = posture_buffer(Some(DeskPosition::Standing));
        let last_drawn_row = |buffer: &Buffer| {
            (0..buffer.area.height)
                .rev()
                .find(|&y| (0..buffer.area.width).any(|x| buffer[(x, y)].symbol() != " "))
        };
        assert_eq!(last_drawn_row(&sitting), last_drawn_row(&standing));
    }

    #[test]
    fn flame_eye_is_mounted_above_the_desktop_in_both_positions() {
        for position in [DeskPosition::Sitting, DeskPosition::Standing] {
            let pose = PostureGeometry::new(position);
            let (eye_x, _) = pose.eye_center();
            assert!((16.0..84.0).contains(&eye_x));
            for (x, y) in FLAME_OUTLINE {
                assert!((-5.0..=8.0).contains(&y));
                let (_, scaled_y) = pose.eye_point((x, y));
                assert!(scaled_y > pose.desktop_y);
                assert!(scaled_y < 80.0);
            }
            let buffer = posture_buffer(Some(position));
            for color in [Color::Rgb(255, 90, 35), Color::Rgb(255, 179, 35)] {
                assert!(
                    buffer
                        .content
                        .iter()
                        .any(|cell| cell.fg == color && cell.symbol() != " ")
                );
            }
        }
    }

    #[test]
    fn flame_eye_fixture_is_a_y_with_a_shared_stem_and_two_side_branches() {
        for position in [DeskPosition::Sitting, DeskPosition::Standing] {
            let pose = PostureGeometry::new(position);
            let (eye_x, eye_y) = pose.eye_center();
            let left = pose.eye_fixture(-1.0);
            let right = pose.eye_fixture(1.0);
            assert_eq!(left[..2], right[..2]);
            for side in [-1.0, 1.0] {
                let fixture = pose.eye_fixture(side);
                assert_eq!(fixture[0], (eye_x, pose.desktop_y));
                assert_eq!(fixture[1].0, eye_x);
                assert!(fixture[1].1 > pose.desktop_y && fixture[1].1 < eye_y);
                assert_eq!(fixture[2], pose.eye_point((side * 6.0, 0.0)));
                assert!((fixture[2].0 - eye_x) * side > 0.0);
            }
        }
    }

    #[test]
    fn flame_eye_shrinks_uniformly_in_both_positions() {
        for position in [DeskPosition::Sitting, DeskPosition::Standing] {
            let pose = PostureGeometry::new(position);
            let (eye_x, eye_y) = pose.eye_center();
            for (x, y) in FLAME_OUTLINE.into_iter().chain([(6.0, 0.0), (3.0, 3.0)]) {
                let (scaled_x, scaled_y) = pose.eye_point((x, y));
                assert!((scaled_x - eye_x - x * 0.85).abs() < 1e-9);
                assert!((scaled_y - eye_y - y * 0.85).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn flame_eye_pupil_is_a_closed_slim_oval_in_both_positions() {
        for position in [DeskPosition::Sitting, DeskPosition::Standing] {
            let pose = PostureGeometry::new(position);
            let (eye_x, eye_y) = pose.eye_center();
            let pupil = pose.pupil_outline();
            assert_eq!(pupil.first(), pupil.last());
            assert!(pupil.iter().any(|(x, _)| *x < eye_x - 0.5));
            assert!(pupil.iter().any(|(x, _)| *x > eye_x + 0.5));
            assert!(pupil.iter().any(|(_, y)| *y < eye_y - 2.0));
            assert!(pupil.iter().any(|(_, y)| *y > eye_y + 2.0));
            for (x, y) in pupil {
                assert!((x - eye_x).abs() <= 0.7 * EYE_SCALE + 1e-9);
                let ellipse = ((x - eye_x) / (0.7 * EYE_SCALE)).powi(2)
                    + ((y - eye_y) / (2.4 * EYE_SCALE)).powi(2);
                assert!((ellipse - 1.0).abs() < 1e-9);
            }
        }
    }

    fn posture_buffer(position: Option<DeskPosition>) -> Buffer {
        posture_buffer_with_activity(position, true)
    }

    fn posture_buffer_with_activity(position: Option<DeskPosition>, user_active: bool) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(80, 32)).unwrap();
        terminal
            .draw(|frame| render_posture_with_activity(frame, frame.area(), position, user_active))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn rear_view_has_two_shoulders_and_centers_the_person_at_the_desk() {
        for (position, color) in [
            (DeskPosition::Sitting, Color::Cyan),
            (DeskPosition::Standing, Color::Green),
        ] {
            let pose = PostureGeometry::new(position);
            let back = pose.back_outline();
            for (left, right) in back.iter().zip(back.iter().rev()) {
                assert_eq!(left.0 + right.0, 100.0);
                assert_eq!(left.1, right.1);
            }
            assert!(back[2].0 < 50.0 && back[5].0 > 50.0);

            let buffer = posture_buffer(Some(position));
            let person_columns: Vec<_> = (0..buffer.area.width)
                .filter(|&x| {
                    (0..buffer.area.height).any(|y| {
                        let cell = &buffer[(x, y)];
                        cell.fg == color && cell.symbol() != " "
                    })
                })
                .collect();
            let left = *person_columns.first().unwrap();
            let right = *person_columns.last().unwrap();
            assert!((i32::from(left + right) - i32::from(buffer.area.width - 1)).abs() <= 2);
        }
    }

    #[test]
    fn posture_drawings_use_distinct_colored_braille_poses_and_an_unknown_state() {
        let sitting = posture_buffer(Some(DeskPosition::Sitting));
        let standing = posture_buffer(Some(DeskPosition::Standing));
        assert_ne!(sitting, standing);
        for (buffer, color) in [(&sitting, Color::Cyan), (&standing, Color::Green)] {
            assert!(buffer.content.iter().any(|cell| {
                cell.fg == color
                    && cell
                        .symbol()
                        .chars()
                        .any(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch))
            }));
        }
        let unknown = posture_buffer(None);
        let text: String = unknown.content.iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("awaiting estimate"));
        assert!(
            !unknown
                .content
                .iter()
                .any(|cell| matches!(cell.fg, Color::Cyan | Color::Green))
        );
    }

    #[test]
    fn idle_posture_hides_person_but_keeps_chair_and_logo() {
        let sitting = posture_buffer_with_activity(Some(DeskPosition::Sitting), false);
        let standing = posture_buffer_with_activity(Some(DeskPosition::Standing), false);

        assert_ne!(sitting, standing);
        for buffer in [&sitting, &standing] {
            assert!(buffer.content.iter().any(|cell| {
                cell.fg == Color::Gray
                    && cell
                        .symbol()
                        .chars()
                        .any(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch))
            }));
            assert!(
                !buffer
                    .content
                    .iter()
                    .any(|cell| matches!(cell.fg, Color::Cyan | Color::Green))
            );
            assert!(buffer.content.iter().any(|cell| {
                matches!(cell.fg, Color::Rgb(255, 90, 35) | Color::Rgb(255, 179, 35))
            }));
        }
        assert!(sitting.content.iter().any(|cell| {
            cell.fg == Color::DarkGray
                && cell
                    .symbol()
                    .chars()
                    .any(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch))
        }));
    }

    #[test]
    fn posture_viewport_preserves_proportions_and_centers_the_whole_scene() {
        for (width, height) in [(80, 32), (160, 10), (10, 40), (1, 1)] {
            let (x, y) = posture_bounds(Rect::new(0, 0, width, height));
            assert!(x[0] <= 0.0 && x[1] >= 100.0);
            assert!(y[0] <= 0.0 && y[1] >= 80.0);
            assert!((x[0] + x[1] - 100.0).abs() < 1e-9);
            assert!((y[0] + y[1] - 80.0).abs() < 1e-9);
            let x_scale = (f64::from(width) * 2.0 - 1.0) / (x[1] - x[0]);
            let y_scale = (f64::from(height) * 4.0 - 1.0) / (y[1] - y[0]);
            assert!((x_scale - y_scale).abs() < 1e-9);
        }
    }

    #[test]
    fn posture_rendering_handles_tiny_and_empty_areas_without_drawing_outside_them() {
        for position in [
            None,
            Some(DeskPosition::Sitting),
            Some(DeskPosition::Standing),
        ] {
            for (width, height) in [(0, 0), (0, 2), (2, 0), (1, 1), (2, 2)] {
                let mut terminal = Terminal::new(TestBackend::new(4, 4)).unwrap();
                let area = Rect::new(1, 1, width, height);
                terminal
                    .draw(|frame| render_posture_with_activity(frame, area, position, true))
                    .unwrap();
                for y in 0..4 {
                    for x in 0..4 {
                        if x < area.x || x >= area.right() || y < area.y || y >= area.bottom() {
                            assert_eq!(terminal.backend().buffer()[(x, y)].symbol(), " ");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dashboard_shows_estimate_stats_and_preserves_pose_when_uncertain() {
        let dashboard = Dashboard {
            position: Some(DeskPosition::Standing),
            estimate: Some(PositionEstimate {
                position: None,
                pair_results: Vec::new(),
                sitting_votes: 2,
                standing_votes: 3,
                unavailable_pairs: 1,
                total_pairs: 6,
                median_dy: Some(1.25),
                median_confidence: Some(0.75),
            }),
            status: "uncertain sample".to_owned(),
            ..Dashboard::default()
        };
        let output = dashboard_info_lines(&dashboard).join("\n");

        assert!(output.contains("Estimate: uncertain"));
        assert!(output.contains("sitting 2 · standing 3 · unavailable 1 / 6"));
        assert!(output.contains("1.25 px"));
    }

    #[test]
    fn dashboard_timer_label_formats_elapsed_minutes() {
        let established_at = SystemTime::UNIX_EPOCH;
        let dashboard = Dashboard {
            position: Some(DeskPosition::Sitting),
            position_established_at: Some(established_at),
            ..Dashboard::default()
        };

        assert_eq!(
            dashboard_timer_label(&dashboard, established_at + Duration::from_secs(45 * 60)),
            Some("45 MIN".to_owned())
        );
        assert_eq!(
            dashboard_timer_label(&dashboard, established_at + Duration::from_secs(30)),
            Some("<1 MIN".to_owned())
        );
    }

    #[test]
    fn capture_status_reports_failure_and_last_success_timestamp() {
        let captured_at = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        assert_eq!(format_capture_timestamp(None), "never");
        assert_eq!(
            format_capture_timestamp(Some(SystemTime::UNIX_EPOCH)),
            "1970-01-01 00:00:00 UTC"
        );

        let dashboard = Dashboard {
            last_capture_error: Some("camera unavailable".to_owned()),
            last_successful_capture_at: Some(captured_at),
            ..Dashboard::default()
        };
        assert_eq!(
            super::dashboard_status_line(&dashboard),
            "WARNING · last capture failed: camera unavailable"
        );
        assert_eq!(
            format_capture_timestamp(dashboard.last_successful_capture_at),
            "1970-01-01 02:46:40 UTC"
        );
    }

    #[test]
    fn reference_capture_status_formats_elapsed_time() {
        let captured_at = SystemTime::UNIX_EPOCH;
        assert_eq!(format_elapsed_since(None, captured_at), "never");
        assert_eq!(
            format_elapsed_since(Some(captured_at), captured_at + Duration::from_secs(45)),
            "45s"
        );
        assert_eq!(
            format_elapsed_since(Some(captured_at), captured_at + Duration::from_secs(3_723)),
            "1h 2m"
        );
        assert_eq!(
            format_elapsed_since(Some(captured_at), captured_at - Duration::from_secs(1)),
            "unknown"
        );
    }
}
