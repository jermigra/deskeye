use std::time::Instant;

use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Gauge, Paragraph},
};

use super::theme;
use crate::{
    domain::{DeskPosition, MotionStatus},
    history::DailySummary,
    runtime::{ActivityStatus, MonitorState},
};

use super::history::HistoryStatus;

use theme::{AMBER as COLOR_AMBER, CYAN as COLOR_CYAN, GREEN as COLOR_GREEN};
use theme::{MUTED as COLOR_MUTED, RULE as COLOR_RULE, TEXT as COLOR_TEXT};

pub(super) struct RenderOptions<'a> {
    pub footer_hint: Option<&'a str>,
    pub history_status: Option<&'a HistoryStatus>,
}

pub fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    today_summary: Option<DailySummary>,
    displayed_motion_status: MotionStatus,
    standing_goal_minutes: u64,
    footer_hint: Option<&str>,
) {
    render_with_history_status(
        frame,
        area,
        state,
        today_summary,
        displayed_motion_status,
        standing_goal_minutes,
        RenderOptions {
            footer_hint,
            history_status: None,
        },
    );
}

pub(super) fn render_with_history_status(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    today_summary: Option<DailySummary>,
    displayed_motion_status: MotionStatus,
    standing_goal_minutes: u64,
    options: RenderOptions<'_>,
) {
    let RenderOptions {
        footer_hint,
        history_status,
    } = options;
    if area.is_empty() {
        return;
    }

    let header_height = 3u16
        .saturating_add(state.warnings.entries().len() as u16)
        .min(area.height);
    let chunks = Layout::vertical([
        Constraint::Length(header_height),
        Constraint::Min(1),
        Constraint::Length(2),
    ])
    .split(area);
    render_header(frame, chunks[0], state);
    let content = chunks[1];
    if content.width >= 96 && content.height >= 16 {
        let columns = Layout::horizontal([Constraint::Percentage(64), Constraint::Percentage(36)])
            .split(content);
        render_scene(frame, inset(columns[0], 1, 0), state);
        let activity_area = inset(columns[1], 1, 0);
        render_activity(
            frame,
            below_scene_heading(activity_area),
            state,
            today_summary,
            displayed_motion_status,
            standing_goal_minutes,
            history_status,
        );
    } else {
        let rows = Layout::vertical([Constraint::Percentage(65), Constraint::Percentage(35)])
            .split(content);
        render_scene(frame, inset(rows[0], 1, 0), state);
        render_compact_activity(
            frame,
            inset(rows[1], 1, 0),
            state,
            today_summary,
            displayed_motion_status,
            standing_goal_minutes,
            history_status,
        );
    }
    render_footer(frame, chunks[2], footer_hint);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &MonitorState) {
    if area.is_empty() {
        return;
    }
    let top = Rect::new(area.x, area.y, area.width, 1);
    let brand = Layout::horizontal([Constraint::Min(1), Constraint::Length(22)]).split(top);
    frame.render_widget(
        Paragraph::new(Line::from(vec![Span::styled(
            "DeskEye",
            Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD),
        )])),
        brand[0],
    );
    let (indicator, color) = if state.camera_index.is_some() && !state.camera_connected {
        ("○ CAMERA OFFLINE", COLOR_AMBER)
    } else {
        ("● MONITORING", COLOR_GREEN)
    };
    frame.render_widget(
        Paragraph::new(indicator)
            .alignment(Alignment::Right)
            .style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
        brand[1],
    );

    render_rule(
        frame,
        Rect::new(area.x, area.y.saturating_add(1), area.width, 1),
    );
    let mut y = area.y.saturating_add(2);
    let entries = state.warnings.entries();
    if entries.is_empty() && state.sitting_reminder_active && area.height >= 3 {
        frame.render_widget(
            Paragraph::new("TIME TO STAND · Raise your desk and stretch").style(
                Style::default()
                    .fg(COLOR_AMBER)
                    .add_modifier(Modifier::BOLD),
            ),
            Rect::new(area.x, y, area.width, 1),
        );
    } else {
        for (category, message) in entries {
            if y >= area.bottom() {
                break;
            }
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        format!("{category} · "),
                        Style::default()
                            .fg(COLOR_AMBER)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(message, Style::default().fg(COLOR_AMBER)),
                ])),
                Rect::new(area.x, y, area.width, 1),
            );
            y = y.saturating_add(1);
        }
    }
}

fn render_scene(frame: &mut Frame<'_>, area: Rect, state: &MonitorState) {
    if area.is_empty() {
        return;
    }
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .split(area);
    frame.render_widget(
        Paragraph::new("YOUR DESK").style(Style::default().fg(COLOR_MUTED)),
        rows[0],
    );

    let (position, color) = match state.position {
        Some(DeskPosition::Sitting) => ("SITTING", COLOR_CYAN),
        Some(DeskPosition::Standing) => ("STANDING", COLOR_GREEN),
        None => ("POSITION NOT SET", COLOR_AMBER),
    };
    let elapsed = if state.timer_paused {
        "PAUSED".to_owned()
    } else {
        super::app::format_elapsed(state.position_elapsed(Instant::now()))
    };
    let position_line =
        Layout::horizontal([Constraint::Min(1), Constraint::Length(14)]).split(rows[1]);
    frame.render_widget(
        Paragraph::new(position).style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
        position_line[0],
    );
    frame.render_widget(
        Paragraph::new(elapsed)
            .alignment(Alignment::Right)
            .style(Style::default().fg(COLOR_TEXT)),
        position_line[1],
    );
    render_rule(frame, rows[2]);
    super::widgets::render_posture(
        frame,
        rows[3],
        state.position,
        state.activity == ActivityStatus::Active,
    );
}

fn render_activity(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    summary: Option<DailySummary>,
    displayed_motion_status: MotionStatus,
    standing_goal_minutes: u64,
    history_status: Option<&HistoryStatus>,
) {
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
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .split(area);
    section_heading(frame, rows[0], "TODAY");
    render_metric(
        frame,
        rows[1],
        "Sitting",
        summary.map(|item| item.sitting_seconds),
        COLOR_CYAN,
    );
    render_metric(
        frame,
        rows[2],
        "Standing",
        summary.map(|item| item.standing_seconds),
        COLOR_GREEN,
    );
    render_gauge(frame, rows[3], summary, standing_goal_minutes);
    render_goal_progress(frame, rows[4], summary, standing_goal_minutes);
    if let Some(history_status) = history_status {
        render_text(
            frame,
            rows[5],
            &history_status.dashboard_label(),
            Style::default().fg(if history_status.is_degraded() {
                COLOR_AMBER
            } else {
                COLOR_MUTED
            }),
        );
    }
    section_heading(frame, rows[6], "SESSION AVERAGES");
    render_optional_metric(
        frame,
        rows[7],
        "Sitting",
        summary.and_then(DailySummary::average_sitting_seconds),
        COLOR_CYAN,
    );
    render_optional_metric(
        frame,
        rows[8],
        "Standing",
        summary.and_then(DailySummary::average_standing_seconds),
        COLOR_GREEN,
    );
    section_heading(frame, rows[10], "LIVE STATUS");
    render_activity_state(frame, rows[11], &state.activity);
    render_labeled_status(
        frame,
        rows[12],
        "Motion",
        &live_motion_status_label(state, displayed_motion_status),
        Style::default().fg(COLOR_TEXT),
    );
}

fn render_compact_activity(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    summary: Option<DailySummary>,
    displayed_motion_status: MotionStatus,
    standing_goal_minutes: u64,
    history_status: Option<&HistoryStatus>,
) {
    if area.is_empty() {
        return;
    }
    let mut y = area.y;
    section_heading(frame, row(area, y), "TODAY");
    y = y.saturating_add(1);
    let totals = match (summary, history_status) {
        (None, Some(HistoryStatus::Loading)) => "Loading today’s totals".to_owned(),
        (None, Some(status)) if status.is_degraded() => "Today’s totals unavailable".to_owned(),
        (None, _) => "No tracked data yet".to_owned(),
        (Some(item), _) => format!(
            "SIT {}   STAND {}",
            super::app::format_duration(item.sitting_seconds),
            super::app::format_duration(item.standing_seconds),
        ),
    };
    let totals = match history_status {
        Some(status) => format!("{totals} · {}", status.dashboard_label()),
        None => totals,
    };
    render_text(
        frame,
        row(area, y),
        &totals,
        Style::default().fg(if history_status.is_some_and(HistoryStatus::is_degraded) {
            COLOR_AMBER
        } else {
            COLOR_TEXT
        }),
    );
    y = y.saturating_add(1);
    render_gauge(frame, row(area, y), summary, standing_goal_minutes);
    y = y.saturating_add(1);
    render_goal_progress(frame, row(area, y), summary, standing_goal_minutes);
    y = y.saturating_add(1);
    let averages = summary.map_or_else(
        || "Average sessions  —".to_owned(),
        |item| {
            format!(
                "AVG  {} sit · {} stand",
                super::app::format_optional_duration(item.average_sitting_seconds()),
                super::app::format_optional_duration(item.average_standing_seconds()),
            )
        },
    );
    render_text(
        frame,
        row(area, y),
        &averages,
        Style::default().fg(COLOR_MUTED),
    );
    y = y.saturating_add(1);
    render_text(
        frame,
        row(area, y),
        "LIVE STATUS",
        Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD),
    );
    y = y.saturating_add(1);
    render_text(
        frame,
        row(area, y),
        &format!(
            "Activity: {} · Motion: {}",
            activity_status_label(&state.activity),
            live_motion_status_label(state, displayed_motion_status)
        ),
        activity_style(&state.activity),
    );
}

fn render_metric(
    frame: &mut Frame<'_>,
    area: Rect,
    label: &str,
    seconds: Option<u64>,
    color: Color,
) {
    let columns = Layout::horizontal([Constraint::Min(1), Constraint::Length(12)]).split(area);
    render_text(frame, columns[0], label, Style::default().fg(COLOR_TEXT));
    render_text(
        frame,
        columns[1],
        &seconds.map_or_else(|| "—".to_owned(), super::app::format_duration),
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    );
}

fn render_optional_metric(
    frame: &mut Frame<'_>,
    area: Rect,
    label: &str,
    seconds: Option<u64>,
    color: Color,
) {
    let columns = Layout::horizontal([Constraint::Min(1), Constraint::Length(12)]).split(area);
    render_text(frame, columns[0], label, Style::default().fg(COLOR_MUTED));
    render_text(
        frame,
        columns[1],
        &super::app::format_optional_duration(seconds),
        Style::default().fg(color),
    );
}

fn render_gauge(
    frame: &mut Frame<'_>,
    area: Rect,
    summary: Option<DailySummary>,
    standing_goal_minutes: u64,
) {
    if standing_goal_minutes == 0 || summary.is_none() {
        return;
    }
    let ratio =
        goal_progress(summary, standing_goal_minutes).map_or(0.0, |progress| progress.ratio);
    frame.render_widget(
        Gauge::default()
            .ratio(ratio)
            .label(" ")
            .gauge_style(Style::default().fg(COLOR_GREEN).bg(COLOR_RULE))
            .use_unicode(true),
        area,
    );
}

fn render_goal_progress(
    frame: &mut Frame<'_>,
    area: Rect,
    summary: Option<DailySummary>,
    standing_goal_minutes: u64,
) {
    let text = match (summary, standing_goal_minutes) {
        (_, 0) => "Standing goal off".to_owned(),
        (None, _) => "Goal progress unavailable".to_owned(),
        (Some(_), goal) => goal_progress(summary, goal).map_or_else(
            || "Goal progress unavailable".to_owned(),
            |progress| {
                format!(
                    "{} / {} · {}% of goal",
                    super::app::format_duration(progress.standing_seconds),
                    super::app::format_duration(progress.goal_seconds),
                    progress.percent,
                )
            },
        ),
    };
    render_text(frame, area, &text, Style::default().fg(COLOR_MUTED));
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct GoalProgress {
    standing_seconds: u64,
    goal_seconds: u64,
    ratio: f64,
    percent: u8,
}

fn goal_progress(summary: Option<DailySummary>, goal_minutes: u64) -> Option<GoalProgress> {
    let summary = summary?;
    let goal_seconds = goal_minutes
        .checked_mul(60)
        .filter(|seconds| *seconds > 0)?;
    let ratio = (summary.standing_seconds as f64 / goal_seconds as f64).clamp(0.0, 1.0);
    Some(GoalProgress {
        standing_seconds: summary.standing_seconds,
        goal_seconds,
        ratio,
        percent: (ratio * 100.0).round() as u8,
    })
}

fn render_activity_state(frame: &mut Frame<'_>, area: Rect, status: &ActivityStatus) {
    render_labeled_status(
        frame,
        area,
        "Activity",
        activity_status_label(status),
        activity_style(status),
    );
}

fn render_labeled_status(
    frame: &mut Frame<'_>,
    area: Rect,
    label: &str,
    value: &str,
    value_style: Style,
) {
    let columns = Layout::horizontal([Constraint::Length(10), Constraint::Min(1)]).split(area);
    render_text(frame, columns[0], label, Style::default().fg(COLOR_MUTED));
    render_text(frame, columns[1], value, value_style);
}

fn section_heading(frame: &mut Frame<'_>, area: Rect, text: &str) {
    theme::heading(frame, area, text);
}

fn render_text(frame: &mut Frame<'_>, area: Rect, text: &str, style: Style) {
    theme::text(frame, area, text, style);
}

fn render_rule(frame: &mut Frame<'_>, area: Rect) {
    theme::rule(frame, area);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, footer_hint: Option<&str>) {
    let text = footer_hint.unwrap_or("f correct · h history · c settings · d diagnostics · q quit");
    theme::footer(frame, area, text);
}

fn live_motion_status_label(state: &MonitorState, displayed_status: MotionStatus) -> String {
    dashboard_status_label(state, displayed_status)
}

fn activity_status_label(status: &ActivityStatus) -> &'static str {
    match status {
        ActivityStatus::Active => "Active",
        ActivityStatus::Inactive => "Away · paused",
        ActivityStatus::Unavailable(_) => "Unavailable",
    }
}

fn activity_style(status: &ActivityStatus) -> Style {
    match status {
        ActivityStatus::Active => Style::default().fg(COLOR_GREEN),
        ActivityStatus::Inactive => Style::default().fg(COLOR_MUTED),
        ActivityStatus::Unavailable(_) => Style::default().fg(COLOR_AMBER),
    }
}

fn inset(area: Rect, horizontal: u16, vertical: u16) -> Rect {
    Rect::new(
        area.x.saturating_add(horizontal),
        area.y.saturating_add(vertical),
        area.width.saturating_sub(horizontal.saturating_mul(2)),
        area.height.saturating_sub(vertical.saturating_mul(2)),
    )
}

fn row(area: Rect, y: u16) -> Rect {
    if y >= area.bottom() {
        Rect::default()
    } else {
        Rect::new(area.x, y, area.width, 1)
    }
}

fn below_scene_heading(area: Rect) -> Rect {
    Rect::new(
        area.x,
        area.y.saturating_add(3),
        area.width,
        area.height.saturating_sub(3),
    )
}

pub(super) fn dashboard_status_label(
    state: &MonitorState,
    displayed_status: MotionStatus,
) -> String {
    if state.camera_index.is_some() && !state.camera_connected {
        "Camera disconnected".to_owned()
    } else {
        motion_status_label(displayed_status)
    }
}

pub(super) fn motion_status_label(status: MotionStatus) -> String {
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

#[cfg(test)]
mod tests {
    use super::{DailySummary, goal_progress};
    use chrono::NaiveDate;

    fn summary(standing_seconds: u64) -> DailySummary {
        DailySummary {
            date: NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
            standing_seconds,
            ..DailySummary::default()
        }
    }

    #[test]
    fn progress_bar_is_measured_against_the_configured_standing_goal() {
        let progress = goal_progress(Some(summary(24 * 60)), 60).unwrap();
        assert_eq!(progress.standing_seconds, 24 * 60);
        assert_eq!(progress.goal_seconds, 60 * 60);
        assert_eq!(progress.percent, 40);
        assert!((progress.ratio - 0.4).abs() < f64::EPSILON);
    }

    #[test]
    fn goal_progress_caps_at_one_hundred_percent_and_handles_unavailable_data() {
        let progress = goal_progress(Some(summary(90 * 60)), 60).unwrap();
        assert_eq!(progress.percent, 100);
        assert_eq!(progress.ratio, 1.0);
        assert!(goal_progress(Some(summary(0)), 0).is_none());
        assert!(goal_progress(None, 60).is_none());
    }
}
