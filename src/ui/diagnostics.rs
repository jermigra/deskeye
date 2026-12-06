use std::time::{Duration, Instant};

use deskeye_engine::MotionSource;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Gauge, Paragraph, Row, Table},
};

use crate::{
    detection::MotionReason,
    domain::{MotionDirection, MotionObservation, MotionStatus, TransitionReason},
    monitor::{MonitorState, OBSERVATION_HISTORY_WINDOW},
};

use super::theme;

pub struct RenderOptions<'a> {
    pub display_time: Instant,
    pub frozen: bool,
    pub details: bool,
    pub scroll: usize,
    pub motion_target: Duration,
    pub stable_target: Duration,
    pub footer_hint: Option<&'a str>,
}

pub fn render(frame: &mut Frame<'_>, area: Rect, state: &MonitorState, options: RenderOptions<'_>) {
    if area.is_empty() {
        return;
    }
    let RenderOptions {
        display_time,
        frozen,
        details,
        scroll,
        motion_target,
        stable_target,
        footer_hint,
    } = options;

    let chunks = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(2),
    ])
    .split(area);
    render_header(frame, chunks[0], frozen);

    let content = chunks[1];
    let stacked_gauges = content.width < 84;
    let summary_height = 1 + if stacked_gauges { 2 } else { 1 };
    let history_reserve = content.height.saturating_sub(summary_height).min(3);
    let warning_height = (state.warnings.entries().len() as u16).min(
        content
            .height
            .saturating_sub(summary_height + history_reserve),
    );
    let detail_height = if details {
        let desired = if content.width >= 96 { 9 } else { 14 };
        desired.min(
            content
                .height
                .saturating_sub(summary_height + history_reserve + warning_height),
        )
    } else {
        0
    };
    let sections = Layout::vertical([
        Constraint::Length(summary_height),
        Constraint::Length(detail_height),
        Constraint::Length(warning_height),
        Constraint::Min(1),
    ])
    .split(content);

    render_status(
        frame,
        Rect::new(
            sections[0].x,
            sections[0].y,
            sections[0].width,
            sections[0].height.min(1),
        ),
        state,
    );
    render_gauges(
        frame,
        Rect::new(
            sections[0].x,
            sections[0].y.saturating_add(1),
            sections[0].width,
            sections[0].height.saturating_sub(1),
        ),
        state,
        motion_target,
        stable_target,
        stacked_gauges,
    );
    if details {
        render_details(frame, sections[1], state, display_time);
    }
    render_warnings(frame, sections[2], state);
    render_history(frame, sections[3], state, display_time, scroll);
    render_footer(frame, chunks[2], footer_hint);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, frozen: bool) {
    if area.is_empty() {
        return;
    }
    let top = Rect::new(area.x, area.y, area.width, 1);
    let columns = Layout::horizontal([Constraint::Min(1), Constraint::Length(16)]).split(top);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "DeskEye",
                Style::default()
                    .fg(theme::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ·  DIAGNOSTICS", Style::default().fg(theme::MUTED)),
        ])),
        columns[0],
    );
    let (label, color) = if frozen {
        ("● FROZEN", theme::AMBER)
    } else {
        ("● LIVE", theme::GREEN)
    };
    frame.render_widget(
        Paragraph::new(label)
            .alignment(Alignment::Right)
            .style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
        columns[1],
    );
    theme::rule(
        frame,
        Rect::new(area.x, area.y.saturating_add(1), area.width, 1),
    );
}

fn render_capture(frame: &mut Frame<'_>, area: Rect, state: &MonitorState, now: Instant) {
    if area.is_empty() {
        return;
    }
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);
    theme::heading(frame, rows[0], "CAPTURE HEALTH");

    let capture = &state.capture;
    let connection = match (state.camera_index, state.camera_connected) {
        (None, _) => ("Not selected", theme::MUTED),
        (Some(_), true) => ("Connected", theme::GREEN),
        (Some(_), false) => ("Disconnected", theme::AMBER),
    };
    let dimensions = capture
        .frame_dimensions
        .map(|(width, height)| format!("{width}×{height}"))
        .unwrap_or_else(|| "—".to_owned());
    let measured_fps = capture
        .measured_frame_interval
        .filter(|interval| !interval.is_zero())
        .map(|interval| format!("{:.1}", 1.0 / interval.as_secs_f64()))
        .unwrap_or_else(|| "—".to_owned());
    render_line(
        frame,
        rows[1],
        vec![
            Span::styled(connection.0, Style::default().fg(connection.1)),
            Span::styled(
                format!(
                    "  ·  {measured_fps}/{} FPS  ·  {dimensions}",
                    capture.configured_fps
                ),
                Style::default().fg(theme::TEXT),
            ),
        ],
    );

    let received_age = capture
        .last_frame_received_at
        .map(|received| relative_age(now.saturating_duration_since(received)))
        .unwrap_or_else(|| "never".to_owned());
    render_plain(
        frame,
        rows[2],
        &format!(
            "Rx {received_age}  ·  read {}  ·  analyze {}",
            duration_ms(capture.last_read_duration),
            duration_ms(capture.last_analysis_duration),
        ),
        theme::TEXT,
    );
    render_plain(
        frame,
        rows[3],
        &format!(
            "Frames {} in  ·  {} processed  ·  {} replaced",
            capture.frames_received, capture.frames_processed, capture.dropped_frame_updates
        ),
        theme::TEXT,
    );
    render_plain(
        frame,
        rows[4],
        &format!(
            "Recovery {} reconnects  ·  {} resets  ·  {} skipped",
            capture.reconnects, capture.tracking_resets, capture.dropped_state_snapshots
        ),
        theme::MUTED,
    );
}

fn render_status(frame: &mut Frame<'_>, area: Rect, state: &MonitorState) {
    if area.is_empty() {
        return;
    }
    let (connection, color) = match (state.camera_index, state.camera_connected) {
        (None, _) => ("Camera not selected", theme::MUTED),
        (Some(_), true) => ("Camera connected", theme::TEXT),
        (Some(_), false) => ("Camera disconnected", theme::AMBER),
    };
    let fps = state
        .capture
        .measured_frame_interval
        .filter(|interval| !interval.is_zero())
        .map(|interval| format!("{:.1} FPS", 1.0 / interval.as_secs_f64()))
        .unwrap_or_else(|| "— FPS".to_owned());
    let activity = if let Some(direction) = state.transition_progress.candidate_direction {
        if !state.transition_progress.stability_elapsed.is_zero() {
            format!("Confirming {}", candidate_verb(direction))
        } else {
            candidate_label(direction).to_owned()
        }
    } else {
        match state.latest_motion.map(|evidence| evidence.observation) {
            None => "Waiting for sample".to_owned(),
            Some(MotionObservation::Direction(_)) => "Motion detected".to_owned(),
            Some(MotionObservation::Stable) => "Scene stable".to_owned(),
            Some(MotionObservation::Insufficient) => "Evidence uncertain".to_owned(),
        }
    };
    render_plain(
        frame,
        area,
        &format!("{connection}  ·  {fps}  ·  {activity}"),
        color,
    );
}

fn render_gauges(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    motion_target: Duration,
    stable_target: Duration,
    stacked: bool,
) {
    if area.is_empty() {
        return;
    }
    let progress = state.transition_progress;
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
    let gauge_areas = if stacked {
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).split(area)
    } else {
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(area)
    };
    frame.render_widget(
        Gauge::default()
            .ratio(duration_ratio(progress.motion_elapsed, motion_target))
            .label(motion_label)
            .gauge_style(Style::default().fg(theme::CYAN).bg(theme::RULE))
            .use_unicode(true),
        gauge_areas[0],
    );
    frame.render_widget(
        Gauge::default()
            .ratio(duration_ratio(progress.stability_elapsed, stable_target))
            .label(stable_label)
            .gauge_style(Style::default().fg(theme::GREEN).bg(theme::RULE))
            .use_unicode(true),
        gauge_areas[1],
    );
}

fn render_details(frame: &mut Frame<'_>, area: Rect, state: &MonitorState, now: Instant) {
    if area.is_empty() {
        return;
    }
    if area.width >= 96 {
        let sections = Layout::vertical([Constraint::Length(6), Constraint::Min(0)]).split(area);
        let columns = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(sections[0]);
        render_capture(frame, inset(columns[0], 1), state, now);
        render_evidence(frame, inset(columns[1], 1), state);
        render_transition(frame, sections[1], state);
    } else {
        let sections = Layout::vertical([
            Constraint::Length(5),
            Constraint::Length(6),
            Constraint::Min(0),
        ])
        .split(area);
        render_capture(frame, sections[0], state, now);
        render_evidence(frame, sections[1], state);
        render_transition(frame, sections[2], state);
    }
}

fn render_warnings(frame: &mut Frame<'_>, area: Rect, state: &MonitorState) {
    if area.is_empty() {
        return;
    }
    for (index, (category, message)) in state
        .warnings
        .entries()
        .into_iter()
        .take(area.height as usize)
        .enumerate()
    {
        let row = Rect::new(area.x, area.y.saturating_add(index as u16), area.width, 1);
        render_line(
            frame,
            row,
            vec![
                Span::styled(
                    format!("{category} warning  "),
                    Style::default()
                        .fg(theme::AMBER)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(message, Style::default().fg(theme::AMBER)),
            ],
        );
    }
}

fn render_evidence(frame: &mut Frame<'_>, area: Rect, state: &MonitorState) {
    if area.is_empty() {
        return;
    }
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);
    theme::heading(frame, rows[0], "MOTION EVIDENCE");

    let Some(evidence) = state.latest_motion else {
        render_plain(
            frame,
            rows[1],
            "Waiting for first motion sample",
            theme::MUTED,
        );
        render_plain(frame, rows[2], "Shift —  ·  LK —  ·  phase —", theme::MUTED);
        render_plain(
            frame,
            rows[3],
            "LK — tracks  ·  — regions  ·  direction —",
            theme::MUTED,
        );
        render_plain(
            frame,
            rows[4],
            "Phase — regions  ·  — consensus  ·  agreement —",
            theme::MUTED,
        );
        render_plain(
            frame,
            rows[5],
            "Rejected FB —  ·  error —  ·  round-trip —  ·  limits —",
            theme::MUTED,
        );
        return;
    };

    let (title, style) = evidence_title(evidence.reason, evidence.observation);
    render_line(
        frame,
        rows[1],
        vec![
            Span::styled(title, style),
            Span::styled(
                format!(
                    "  ·  {}",
                    source_label(evidence.source, evidence.phase_frame_span)
                ),
                Style::default().fg(theme::MUTED),
            ),
        ],
    );
    render_plain(
        frame,
        rows[2],
        &format!(
            "Shift {}  ·  LK {}  ·  phase {} / {}",
            format_shift(evidence.vertical_shift),
            format_shift(evidence.sparse_vertical_shift),
            format_shift(evidence.phase_vertical_shift),
            format_number(evidence.phase_response),
        ),
        theme::TEXT,
    );
    render_plain(
        frame,
        rows[3],
        &format!(
            "LK {} tracks / {} regions  ·  direction {}",
            evidence.valid_tracks,
            evidence.supporting_regions,
            format_percent(evidence.sparse_direction_agreement),
        ),
        theme::TEXT,
    );
    render_plain(
        frame,
        rows[4],
        &format!(
            "Phase {} regions / {} consensus  ·  agreement {}",
            evidence.phase_regions,
            evidence.phase_consensus_regions,
            format_percent(evidence.phase_agreement),
        ),
        theme::TEXT,
    );
    render_plain(
        frame,
        rows[5],
        &format!(
            "Rejected FB {}  ·  error {}  ·  round-trip {}  ·  limits {}",
            evidence.rejected.forward_backward,
            evidence.rejected.track_error,
            evidence.rejected.round_trip,
            evidence.rejected.horizontal_displacement + evidence.rejected.vertical_displacement,
        ),
        theme::MUTED,
    );
}

fn render_transition(frame: &mut Frame<'_>, area: Rect, state: &MonitorState) {
    if area.is_empty() {
        return;
    }
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).split(area);

    let progress = state.transition_progress;
    let candidate = progress
        .candidate_direction
        .map(candidate_label)
        .unwrap_or("No candidate");
    render_line(
        frame,
        rows[0],
        vec![
            Span::styled(
                "TRANSITION",
                Style::default()
                    .fg(theme::MUTED)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  ·  {candidate}"),
                Style::default().fg(theme::TEXT),
            ),
        ],
    );
    render_plain(
        frame,
        rows[1],
        &format!(
            "{}  ·  uncertain {:.1}s",
            transition_reason_label(progress.last_reason),
            progress.uncertain_elapsed.as_secs_f64(),
        ),
        theme::TEXT,
    );
}

fn render_history(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    display_time: Instant,
    scroll: usize,
) {
    if area.is_empty() {
        return;
    }
    let samples = state
        .recent_observations
        .iter()
        .filter(|sample| {
            display_time.saturating_duration_since(sample.received_at) <= OBSERVATION_HISTORY_WINDOW
        })
        .collect::<Vec<_>>();
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .split(area);
    let title = Layout::horizontal([Constraint::Min(1), Constraint::Length(42)]).split(rows[0]);
    theme::heading(frame, title[0], "RECENT CAPTURES");
    frame.render_widget(
        Paragraph::new(format!(
            "Last 30s  ·  {} samples  ·  newest first",
            samples.len()
        ))
        .alignment(Alignment::Right)
        .style(Style::default().fg(theme::MUTED)),
        title[1],
    );
    theme::rule(frame, rows[1]);

    let table_area = rows[2];
    let visible_rows = table_area.height.saturating_sub(1) as usize;
    let offset = scroll.min(samples.len().saturating_sub(visible_rows));
    let entries = samples
        .iter()
        .rev()
        .skip(offset)
        .take(visible_rows)
        .map(|sample| {
            let evidence = sample.evidence;
            let row_style = match evidence.observation {
                MotionObservation::Direction(_) => Style::default().fg(theme::CYAN),
                MotionObservation::Stable => Style::default().fg(theme::GREEN),
                MotionObservation::Insufficient => Style::default().fg(theme::MUTED),
            };
            Row::new(vec![
                Cell::from(relative_age(
                    display_time.saturating_duration_since(sample.received_at),
                )),
                Cell::from(observation_label(evidence.observation)),
                Cell::from(format_shift(evidence.vertical_shift)),
                Cell::from(format!(
                    "{} tracks / {} regions",
                    evidence.valid_tracks, evidence.supporting_regions
                )),
                Cell::from(sample_status_label(sample.status)),
            ])
            .style(row_style)
        })
        .collect::<Vec<_>>();
    let header = Row::new(["AGE", "OBSERVATION", "SHIFT", "SUPPORT", "STATE"]).style(
        Style::default()
            .fg(theme::MUTED)
            .add_modifier(Modifier::BOLD),
    );
    let widths = if table_area.width >= 96 {
        [
            Constraint::Length(8),
            Constraint::Length(18),
            Constraint::Length(10),
            Constraint::Length(22),
            Constraint::Min(12),
        ]
    } else {
        [
            Constraint::Length(7),
            Constraint::Length(13),
            Constraint::Length(9),
            Constraint::Length(16),
            Constraint::Min(10),
        ]
    };
    frame.render_widget(
        Table::new(entries, widths)
            .header(header)
            .column_spacing(1)
            .row_highlight_style(Style::default().add_modifier(Modifier::BOLD)),
        table_area,
    );
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, footer_hint: Option<&str>) {
    if area.is_empty() {
        return;
    }
    theme::rule(frame, Rect::new(area.x, area.y, area.width, 1));
    let hint = footer_hint.unwrap_or(if area.width >= 96 {
        "p freeze  ·  i details  ·  ↑/↓ scroll  ·  PgUp/PgDn page  ·  d/Esc back  ·  q quit"
    } else {
        "p freeze · i details · arrows/PgUp/PgDn · d/Esc back · q quit"
    });
    theme::text(
        frame,
        Rect::new(
            area.x,
            area.y.saturating_add(1),
            area.width,
            area.height.saturating_sub(1),
        ),
        hint,
        Style::default().fg(theme::MUTED),
    );
}

fn render_plain(frame: &mut Frame<'_>, area: Rect, value: &str, color: Color) {
    theme::text(frame, area, value, Style::default().fg(color));
}

fn render_line(frame: &mut Frame<'_>, area: Rect, spans: Vec<Span<'_>>) {
    if !area.is_empty() {
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }
}

fn inset(area: Rect, horizontal: u16) -> Rect {
    Rect::new(
        area.x.saturating_add(horizontal),
        area.y,
        area.width.saturating_sub(horizontal.saturating_mul(2)),
        area.height,
    )
}

fn sample_status_label(status: MotionStatus) -> &'static str {
    match status {
        MotionStatus::Observing => "Observing",
        MotionStatus::InsufficientEvidence => "Uncertain",
        MotionStatus::WaitingForStability(_) => "Confirming",
        MotionStatus::Moving(direction) => match direction.resulting_position() {
            crate::domain::DeskPosition::Standing => "Rising",
            crate::domain::DeskPosition::Sitting => "Lowering",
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

fn candidate_label(direction: MotionDirection) -> &'static str {
    match direction {
        MotionDirection::Up => "Lowering candidate",
        MotionDirection::Down => "Rising candidate",
    }
}

fn candidate_verb(direction: MotionDirection) -> &'static str {
    match direction {
        MotionDirection::Up => "lowering",
        MotionDirection::Down => "rising",
    }
}

fn evidence_title(reason: MotionReason, observation: MotionObservation) -> (&'static str, Style) {
    match observation {
        MotionObservation::Direction(MotionDirection::Up) => (
            "Upward image motion",
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        MotionObservation::Direction(MotionDirection::Down) => (
            "Downward image motion",
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        MotionObservation::Stable => ("Scene appears stable", Style::default().fg(theme::GREEN)),
        MotionObservation::Insufficient => evidence_reason_title(reason),
    }
}

fn evidence_reason_title(reason: MotionReason) -> (&'static str, Style) {
    match reason {
        MotionReason::EngineMoving => (
            "Directional flow detected",
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        MotionReason::SupportedDirectionalShift => (
            "Supported directional shift",
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        MotionReason::EngineStationary => {
            ("Scene appears stable", Style::default().fg(theme::GREEN))
        }
        MotionReason::TooFewTracks => ("Insufficient tracks", Style::default().fg(theme::AMBER)),
        MotionReason::TooFewRegions => ("Weak spatial support", Style::default().fg(theme::AMBER)),
        MotionReason::AmbiguousFlow => ("Ambiguous flow", Style::default().fg(theme::AMBER)),
        MotionReason::PhaseCorrelation => (
            "Phase-consensus motion",
            Style::default()
                .fg(theme::CYAN)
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

fn relative_age(age: Duration) -> String {
    format!("−{:.1}s", age.as_secs_f64())
}

fn duration_ratio(elapsed: Duration, target: Duration) -> f64 {
    if target.is_zero() {
        0.0
    } else {
        (elapsed.as_secs_f64() / target.as_secs_f64()).clamp(0.0, 1.0)
    }
}

fn duration_ms(duration: Option<Duration>) -> String {
    duration
        .map(|duration| format!("{:.1}ms", duration.as_secs_f64() * 1000.0))
        .unwrap_or_else(|| "—".into())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        time::{Duration, Instant},
    };

    use deskeye_engine::{MotionSource, TrackRejections};

    use super::{RenderOptions, render};
    use crate::{
        detection::{MotionEvidence, MotionReason},
        domain::{
            MotionDirection, MotionObservation, MotionStatus, TransitionProgress, TransitionReason,
        },
        monitor::{CaptureDiagnostics, MonitorState, ObservationSample},
    };

    fn state() -> MonitorState {
        let now = Instant::now();
        let evidence = MotionEvidence {
            observation: MotionObservation::Direction(MotionDirection::Down),
            reason: MotionReason::SupportedDirectionalShift,
            raw_moving: Some(true),
            source: MotionSource::Combined,
            sparse_moving: Some(true),
            phase_moving: Some(true),
            vertical_shift: Some(1.4),
            sparse_vertical_shift: Some(0.8),
            phase_vertical_shift: Some(1.2),
            phase_response: Some(0.76),
            phase_frame_span: 3,
            adjacent_duration: Some(Duration::from_millis(500)),
            phase_duration: Some(Duration::from_millis(1500)),
            measurement_duration: Some(Duration::from_millis(1500)),
            phase_accumulated_duration: None,
            phase_regions: 6,
            phase_consensus_regions: 5,
            phase_agreement: Some(0.88),
            sparse_moving_fraction: Some(0.82),
            sparse_stationary_fraction: Some(0.08),
            sparse_direction_agreement: Some(0.84),
            valid_tracks: 42,
            supporting_regions: 6,
            spatial_coverage: 0.72,
            rejected: TrackRejections {
                forward_backward: 2,
                track_error: 1,
                round_trip: 1,
                horizontal_displacement: 0,
                vertical_displacement: 1,
            },
        };
        let sample = ObservationSample {
            received_at: now - Duration::from_millis(500),
            frame_interval: Some(Duration::from_millis(500)),
            evidence,
            status: MotionStatus::Moving(MotionDirection::Down),
            transition: TransitionProgress::default(),
        };
        MonitorState {
            camera_index: Some(0),
            camera_connected: true,
            latest_motion: Some(evidence),
            capture: CaptureDiagnostics {
                configured_fps: 2,
                measured_frame_interval: Some(Duration::from_millis(500)),
                last_frame_received_at: Some(now - Duration::from_millis(500)),
                frame_dimensions: Some((1280, 720)),
                last_read_duration: Some(Duration::from_millis(4)),
                last_analysis_duration: Some(Duration::from_millis(12)),
                frames_received: 9,
                frames_processed: 8,
                dropped_frame_updates: 1,
                reconnects: 2,
                tracking_resets: 3,
                dropped_state_snapshots: 4,
            },
            transition_progress: TransitionProgress {
                candidate_direction: Some(MotionDirection::Down),
                motion_elapsed: Duration::from_secs(2),
                stability_elapsed: Duration::from_millis(500),
                uncertain_elapsed: Duration::from_millis(300),
                last_reason: Some(TransitionReason::DirectionStarted),
            },
            recent_observations: VecDeque::from([sample]),
            ..MonitorState::default()
        }
    }

    fn draw(state: &MonitorState, width: u16, height: u16, frozen: bool, details: bool) -> String {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let display_time = Instant::now();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    frame.area(),
                    state,
                    RenderOptions {
                        display_time,
                        frozen,
                        details,
                        scroll: 0,
                        motion_target: Duration::from_secs(4),
                        stable_target: Duration::from_secs(3),
                        footer_hint: None,
                    },
                );
            })
            .unwrap();
        let area = terminal.backend().buffer().area;
        (area.top()..area.bottom())
            .map(|y| {
                let line = (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>();
                format!("{line}\n")
            })
            .collect()
    }

    #[test]
    fn diagnostics_default_to_status_gauges_and_recent_samples() {
        let rendered = draw(&state(), 120, 32, false, false);
        for expected in [
            "DIAGNOSTICS",
            "LIVE",
            "Camera connected",
            "2.0 FPS",
            "Confirming rising",
            "Motion  2.0 / 4s",
            "Confirm  0.5 / 3s",
            "RECENT CAPTURES",
            "Downward motion",
            "i details",
        ] {
            assert!(
                rendered.contains(expected),
                "missing {expected:?}:\n{rendered}"
            );
        }
        for hidden in ["CAPTURE HEALTH", "MOTION EVIDENCE", "Rejected FB 2"] {
            assert!(
                !rendered.contains(hidden),
                "unexpected {hidden:?}:\n{rendered}"
            );
        }
    }

    #[test]
    fn diagnostics_details_reveal_capture_motion_and_transition_data() {
        let rendered = draw(&state(), 120, 32, false, true);
        for expected in [
            "CAPTURE HEALTH",
            "Connected",
            "1280×720",
            "Frames 9 in",
            "MOTION EVIDENCE",
            "Downward image motion",
            "sparse + phase",
            "Phase 6 regions / 5 consensus",
            "Rejected FB 2",
            "TRANSITION",
            "uncertain 0.3s",
        ] {
            assert!(
                rendered.contains(expected),
                "missing {expected:?}:\n{rendered}"
            );
        }
    }

    #[test]
    fn frozen_disconnect_and_warning_are_visible_on_compact_layout() {
        let mut state = state();
        state.camera_connected = false;
        state.warnings.camera = Some("Reconnecting to desk camera".into());
        let rendered = draw(&state, 80, 24, true, false);
        for expected in [
            "FROZEN",
            "Camera disconnected",
            "Reconnecting to desk camera",
            "i details",
        ] {
            assert!(
                rendered.contains(expected),
                "missing {expected:?}:\n{rendered}"
            );
        }
    }

    #[test]
    fn diagnostics_render_without_panicking_at_small_terminal_sizes() {
        let state = MonitorState::default();
        assert!(draw(&state, 100, 30, false, false).contains("Camera not selected"));
        for (width, height) in [(100, 30), (80, 24), (60, 18), (40, 12), (1, 1)] {
            let _ = draw(&state, width, height, false, false);
            let _ = draw(&state, width, height, false, true);
        }
    }
}
