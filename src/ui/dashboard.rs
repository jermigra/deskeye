use std::time::{Duration, Instant};

use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::theme;
use crate::{
    domain::{DeskPosition, MotionStatus},
    history::{DailySummary, StandingGoalAchievement},
    monitor::{ActivityStatus, MonitorState},
};

use super::history::HistoryStatus;

use theme::{AMBER as COLOR_AMBER, CYAN as COLOR_CYAN, GREEN as COLOR_GREEN};
use theme::{MUTED as COLOR_MUTED, RULE as COLOR_RULE, TEXT as COLOR_TEXT};

const SCENE_LAYOUT_MIN_WIDTH: u16 = 96;
const SCENE_LAYOUT_MIN_HEIGHT: u16 = 22;

pub(super) struct RenderOptions<'a> {
    pub footer_hint: Option<&'a str>,
    pub history_status: Option<&'a HistoryStatus>,
    pub goal_achievement: Option<StandingGoalAchievement>,
    pub goal_celebration_started_at: Option<Instant>,
    pub show_live_status: bool,
}

#[derive(Clone, Copy)]
struct GoalProgressOptions {
    summary: Option<DailySummary>,
    goal_minutes: u64,
    achievement: Option<StandingGoalAchievement>,
    celebration_started_at: Option<Instant>,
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
            goal_achievement: None,
            goal_celebration_started_at: None,
            show_live_status: true,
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
        goal_achievement,
        goal_celebration_started_at,
        show_live_status,
    } = options;
    let goal_options = GoalProgressOptions {
        summary: today_summary,
        goal_minutes: standing_goal_minutes,
        achievement: goal_achievement,
        celebration_started_at: goal_celebration_started_at,
    };
    if area.is_empty() {
        return;
    }

    let header_height = 3u16
        .saturating_add(state.warnings.entries().len() as u16)
        .min(area.height);
    let chunks = Layout::vertical([
        Constraint::Length(header_height),
        Constraint::Min(1),
        Constraint::Length(if footer_hint == Some("") { 0 } else { 2 }),
    ])
    .split(area);
    render_header(frame, chunks[0], state);
    let content = chunks[1];
    if content.width >= SCENE_LAYOUT_MIN_WIDTH && content.height >= SCENE_LAYOUT_MIN_HEIGHT {
        let columns = Layout::horizontal([Constraint::Percentage(64), Constraint::Percentage(36)])
            .split(content);
        render_scene(frame, inset(columns[0], 1, 0), state);
        let activity_area = inset(columns[1], 1, 0);
        render_activity(
            frame,
            below_scene_heading(activity_area),
            state,
            displayed_motion_status,
            goal_options,
            history_status,
            show_live_status,
        );
    } else {
        render_text_dashboard(
            frame,
            inset(content, 1, 0),
            state,
            displayed_motion_status,
            goal_options,
            history_status,
            show_live_status,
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
    displayed_motion_status: MotionStatus,
    goal_options: GoalProgressOptions,
    history_status: Option<&HistoryStatus>,
    show_live_status: bool,
) {
    if area.is_empty() {
        return;
    }
    let summary = goal_options.summary;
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
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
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
    render_goal_progress(frame, rows[4], rows[5], rows[6], goal_options);
    if let Some(history_status) = history_status {
        render_text(
            frame,
            rows[7],
            &history_status.dashboard_label(),
            Style::default().fg(if history_status.is_degraded() {
                COLOR_AMBER
            } else {
                COLOR_MUTED
            }),
        );
    }
    section_heading(frame, rows[9], "SESSION AVERAGES");
    render_optional_metric(
        frame,
        rows[10],
        "Sitting",
        summary.and_then(DailySummary::average_sitting_seconds),
        COLOR_CYAN,
    );
    render_optional_metric(
        frame,
        rows[11],
        "Standing",
        summary.and_then(DailySummary::average_standing_seconds),
        COLOR_GREEN,
    );
    if !show_live_status {
        return;
    }
    section_heading(frame, rows[13], "LIVE STATUS");
    render_activity_state(frame, rows[14], &state.activity);
    render_labeled_status(
        frame,
        rows[15],
        "Motion",
        &live_motion_status_label(state, displayed_motion_status),
        Style::default().fg(COLOR_TEXT),
    );
}

fn render_text_dashboard(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    displayed_motion_status: MotionStatus,
    goal_options: GoalProgressOptions,
    history_status: Option<&HistoryStatus>,
    show_live_status: bool,
) {
    if area.is_empty() {
        return;
    }
    let summary = goal_options.summary;
    let display = goal_display(goal_options);
    let spacious = area.width >= 68 && area.height >= 17;
    let mut y = area.y;

    section_heading(frame, row(area, y), "YOUR DESK");
    y = y.saturating_add(1);
    render_position_status(frame, row(area, y), state);
    y = y.saturating_add(1);
    render_rule(frame, row(area, y));
    y = y.saturating_add(1);
    if spacious {
        y = y.saturating_add(1);
    }

    section_heading(frame, row(area, y), "TODAY");
    y = y.saturating_add(1);
    render_dashboard_totals(
        frame,
        row(area, y),
        summary,
        history_status,
        area.width >= 68,
    );
    y = y.saturating_add(1);
    if let (Some(_), Some(history_status)) = (summary, history_status) {
        render_text(
            frame,
            row(area, y),
            &history_status.dashboard_label(),
            Style::default().fg(if history_status.is_degraded() {
                COLOR_AMBER
            } else {
                COLOR_MUTED
            }),
        );
        y = y.saturating_add(1);
    }
    if spacious {
        y = y.saturating_add(1);
    }

    render_goal_heading(frame, row(area, y), &display);
    y = y.saturating_add(1);
    if display.enabled {
        render_goal_bar(frame, row(area, y), &display, usize::from(area.width));
        y = y.saturating_add(1);
    }
    render_goal_detail(frame, row(area, y), &display);
    y = y.saturating_add(1);
    if spacious {
        y = y.saturating_add(1);
    }

    section_heading(frame, row(area, y), "SESSION AVERAGES");
    y = y.saturating_add(1);
    render_session_averages(frame, row(area, y), summary, area.width >= 68);
    y = y.saturating_add(1);
    if spacious {
        y = y.saturating_add(1);
    }

    if !show_live_status {
        return;
    }
    section_heading(frame, row(area, y), "LIVE STATUS");
    y = y.saturating_add(1);
    let live_status = format!(
        "Activity: {} · Motion: {}",
        activity_status_label(&state.activity),
        live_motion_status_label(state, displayed_motion_status)
    );
    if area.width >= 68 {
        render_text(
            frame,
            row(area, y),
            &live_status,
            activity_style(&state.activity),
        );
    } else {
        render_labeled_status(
            frame,
            row(area, y),
            "Activity",
            activity_status_label(&state.activity),
            activity_style(&state.activity),
        );
        y = y.saturating_add(1);
        render_labeled_status(
            frame,
            row(area, y),
            "Motion",
            &live_motion_status_label(state, displayed_motion_status),
            Style::default().fg(COLOR_TEXT),
        );
    }
}

fn render_position_status(frame: &mut Frame<'_>, area: Rect, state: &MonitorState) {
    if area.is_empty() {
        return;
    }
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
    let columns = Layout::horizontal([Constraint::Min(1), Constraint::Length(14)]).split(area);
    render_text(
        frame,
        columns[0],
        position,
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    );
    frame.render_widget(
        Paragraph::new(elapsed)
            .alignment(Alignment::Right)
            .style(Style::default().fg(COLOR_TEXT)),
        columns[1],
    );
}

fn render_dashboard_totals(
    frame: &mut Frame<'_>,
    area: Rect,
    summary: Option<DailySummary>,
    history_status: Option<&HistoryStatus>,
    wide: bool,
) {
    if let Some(summary) = summary {
        if wide {
            let columns = Layout::horizontal([Constraint::Percentage(50); 2]).split(area);
            render_metric(
                frame,
                columns[0],
                "Sitting",
                Some(summary.sitting_seconds),
                COLOR_CYAN,
            );
            render_metric(
                frame,
                columns[1],
                "Standing",
                Some(summary.standing_seconds),
                COLOR_GREEN,
            );
        } else {
            render_text(
                frame,
                area,
                &format!(
                    "SIT {} · STAND {}",
                    super::app::format_duration(summary.sitting_seconds),
                    super::app::format_duration(summary.standing_seconds),
                ),
                Style::default().fg(COLOR_TEXT),
            );
        }
        return;
    }

    let totals = match history_status {
        Some(HistoryStatus::Loading) => "Loading today’s totals".to_owned(),
        Some(status) if status.is_degraded() => "Today’s totals unavailable".to_owned(),
        _ => "No tracked data yet".to_owned(),
    };
    let text = history_status.map_or(totals.clone(), |status| {
        format!("{totals} · {}", status.dashboard_label())
    });
    render_text(
        frame,
        area,
        &text,
        Style::default().fg(if history_status.is_some_and(HistoryStatus::is_degraded) {
            COLOR_AMBER
        } else {
            COLOR_TEXT
        }),
    );
}

fn render_session_averages(
    frame: &mut Frame<'_>,
    area: Rect,
    summary: Option<DailySummary>,
    wide: bool,
) {
    if wide {
        let columns = Layout::horizontal([Constraint::Percentage(50); 2]).split(area);
        render_optional_metric(
            frame,
            columns[0],
            "Sitting",
            summary.and_then(DailySummary::average_sitting_seconds),
            COLOR_CYAN,
        );
        render_optional_metric(
            frame,
            columns[1],
            "Standing",
            summary.and_then(DailySummary::average_standing_seconds),
            COLOR_GREEN,
        );
    } else {
        let averages = summary.map_or_else(
            || "AVG SIT — · STAND —".to_owned(),
            |item| {
                format!(
                    "AVG SIT {} · STAND {}",
                    super::app::format_optional_duration(item.average_sitting_seconds()),
                    super::app::format_optional_duration(item.average_standing_seconds()),
                )
            },
        );
        render_text(frame, area, &averages, Style::default().fg(COLOR_MUTED));
    }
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

fn render_goal_progress(
    frame: &mut Frame<'_>,
    heading_area: Rect,
    bar_area: Rect,
    detail_area: Rect,
    options: GoalProgressOptions,
) {
    let display = goal_display(options);
    render_goal_heading(frame, heading_area, &display);
    if display.enabled {
        render_goal_bar(frame, bar_area, &display, usize::from(bar_area.width));
    }
    render_goal_detail(frame, detail_area, &display);
}

#[derive(Clone, Debug)]
struct GoalDisplay {
    heading: String,
    heading_color: Color,
    percent: String,
    percent_color: Color,
    ratio: f64,
    detail: String,
    detail_color: Color,
    achieved: bool,
    celebrating: bool,
    enabled: bool,
}

fn goal_display(options: GoalProgressOptions) -> GoalDisplay {
    let GoalProgressOptions {
        summary,
        goal_minutes,
        achievement,
        celebration_started_at,
    } = options;
    let achieved = achievement.is_some();
    let celebrating = achieved
        && celebration_started_at
            .is_some_and(|started_at| started_at.elapsed() < Duration::from_secs(3));
    let (heading, heading_color) = if goal_minutes == 0 {
        ("DAILY GOAL DISABLED".to_owned(), COLOR_MUTED)
    } else if celebrating {
        let sparkles = ["✦", "✧", "⋆", "✧"];
        let phase = celebration_started_at
            .map(|started_at| (started_at.elapsed().as_millis() / 180) as usize % sparkles.len())
            .unwrap_or_default();
        (
            format!(
                "{} DAILY GOAL ACHIEVED! {}",
                sparkles[phase], sparkles[phase]
            ),
            COLOR_AMBER,
        )
    } else if achieved {
        ("✓ DAILY GOAL ACHIEVED".to_owned(), COLOR_GREEN)
    } else {
        ("DAILY STANDING GOAL".to_owned(), COLOR_CYAN)
    };

    let progress = goal_progress(summary, goal_minutes);
    let goal_seconds = goal_minutes.checked_mul(60).unwrap_or_default();
    let standing_seconds = summary
        .map(|item| item.standing_seconds)
        .unwrap_or_default()
        .max(if achieved { goal_seconds } else { 0 });
    let ratio = if achieved {
        1.0
    } else {
        progress.map_or(0.0, |value| value.ratio)
    };
    let percent = if goal_minutes == 0 {
        "—".to_owned()
    } else if achieved {
        "100%".to_owned()
    } else {
        progress.map_or_else(|| "—".to_owned(), |value| format!("{}%", value.percent))
    };
    let (detail, detail_color) = if goal_minutes == 0 {
        ("Standing goal off".to_owned(), COLOR_MUTED)
    } else if let Some(progress) = progress {
        let left = progress.goal_seconds.saturating_sub(standing_seconds);
        let detail = if achieved {
            format!(
                "{} / {} · ✓ Made it!",
                super::app::format_duration(standing_seconds),
                super::app::format_duration(progress.goal_seconds),
            )
        } else {
            format!(
                "{} / {} · {} left",
                super::app::format_duration(standing_seconds),
                super::app::format_duration(progress.goal_seconds),
                super::app::format_duration(left),
            )
        };
        (detail, if achieved { COLOR_GREEN } else { COLOR_MUTED })
    } else if achieved {
        (
            format!(
                "{} / {} · ✓ Made it!",
                super::app::format_duration(goal_seconds),
                super::app::format_duration(goal_seconds),
            ),
            COLOR_GREEN,
        )
    } else {
        ("Goal progress unavailable".to_owned(), COLOR_MUTED)
    };

    GoalDisplay {
        heading,
        heading_color,
        percent_color: if celebrating {
            COLOR_AMBER
        } else {
            COLOR_GREEN
        },
        percent,
        ratio,
        detail,
        detail_color,
        achieved,
        celebrating,
        enabled: goal_minutes > 0,
    }
}

fn render_goal_heading(frame: &mut Frame<'_>, area: Rect, display: &GoalDisplay) {
    if area.is_empty() {
        return;
    }
    let columns = Layout::horizontal([Constraint::Min(1), Constraint::Length(12)]).split(area);
    frame.render_widget(
        Paragraph::new(display.heading.as_str()).style(
            Style::default()
                .fg(display.heading_color)
                .add_modifier(Modifier::BOLD),
        ),
        columns[0],
    );
    frame.render_widget(
        Paragraph::new(display.percent.as_str()).style(
            Style::default()
                .fg(display.percent_color)
                .add_modifier(Modifier::BOLD),
        ),
        columns[1],
    );
}

fn render_goal_bar(frame: &mut Frame<'_>, area: Rect, display: &GoalDisplay, count: usize) {
    if area.is_empty() {
        return;
    }
    frame.render_widget(
        Paragraph::new(Line::from(goal_bar_spans(
            display,
            count.min(usize::from(area.width)),
        ))),
        area,
    );
}

fn goal_bar_spans(display: &GoalDisplay, count: usize) -> Vec<Span<'static>> {
    let filled = if display.achieved {
        count
    } else {
        (display.ratio * count as f64).floor() as usize
    };
    let filled_color = if display.celebrating {
        COLOR_AMBER
    } else {
        COLOR_GREEN
    };
    (0..count)
        .map(|index| {
            if index < filled {
                Span::styled("▰", Style::default().fg(filled_color))
            } else {
                Span::styled("▱", Style::default().fg(COLOR_RULE))
            }
        })
        .collect()
}

fn render_goal_detail(frame: &mut Frame<'_>, area: Rect, display: &GoalDisplay) {
    render_text(
        frame,
        area,
        &display.detail,
        Style::default().fg(display.detail_color),
    );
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
    use super::{
        DailySummary, RenderOptions, StandingGoalAchievement, goal_progress,
        render_with_history_status,
    };
    use crate::monitor::{ActivityStatus, MonitorState};
    use chrono::NaiveDate;
    use ratatui::{Terminal, backend::TestBackend};

    fn summary(standing_seconds: u64) -> DailySummary {
        DailySummary {
            date: NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
            standing_seconds,
            ..DailySummary::default()
        }
    }

    fn rendered_lines(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let area = terminal.backend().buffer().area;
        (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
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

    #[test]
    fn text_dashboard_uses_a_wide_goal_bar_and_keeps_statuses_visible() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let today = summary(24 * 60);
        terminal
            .draw(|frame| {
                render_with_history_status(
                    frame,
                    frame.area(),
                    &MonitorState {
                        activity: ActivityStatus::Active,
                        ..MonitorState::default()
                    },
                    Some(today),
                    crate::domain::MotionStatus::Observing,
                    60,
                    RenderOptions {
                        footer_hint: None,
                        history_status: None,
                        goal_achievement: None,
                        goal_celebration_started_at: None,
                        show_live_status: true,
                    },
                );
            })
            .unwrap();
        let area = terminal.backend().buffer().area;
        let rendered = (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<String>();
        assert!(rendered.contains("40%"));
        assert!(rendered.contains("36m left"));
        assert!(rendered.contains("SESSION AVERAGES"));
        assert!(rendered.contains("LIVE STATUS"));
        assert!(rendered.contains("Activity: Active · Motion: Observing"));
        assert!(!rendered.contains(['▀', '▄', '█']));
        let bar_length = rendered
            .lines()
            .find(|line| line.contains('▰'))
            .unwrap()
            .chars()
            .filter(|character| matches!(character, '▰' | '▱'))
            .count();
        assert!(
            bar_length >= 70,
            "text dashboard bar was only {bar_length} segments"
        );
    }

    #[test]
    fn workstation_art_is_only_rendered_when_its_full_size_fits() {
        for (width, height, expect_art) in [(95, 27, false), (96, 26, false), (96, 27, true)] {
            let backend = TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| {
                    render_with_history_status(
                        frame,
                        frame.area(),
                        &MonitorState {
                            position: Some(crate::domain::DeskPosition::Standing),
                            ..Default::default()
                        },
                        Some(summary(24 * 60)),
                        crate::domain::MotionStatus::Observing,
                        60,
                        RenderOptions {
                            footer_hint: None,
                            history_status: None,
                            goal_achievement: None,
                            goal_celebration_started_at: None,
                            show_live_status: true,
                        },
                    );
                })
                .unwrap();

            let rendered = rendered_lines(&terminal).join("\n");
            assert_eq!(
                rendered.contains(['▀', '▄', '█']),
                expect_art,
                "unexpected workstation art at {width}x{height}"
            );
            assert!(rendered.contains("LIVE STATUS"));
        }
    }

    #[test]
    fn wide_goal_bar_fills_the_column_and_percentage_aligns_with_metrics() {
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let today = DailySummary {
            sitting_seconds: 3_600,
            standing_seconds: 24 * 60,
            ..summary(24 * 60)
        };
        terminal
            .draw(|frame| {
                render_with_history_status(
                    frame,
                    frame.area(),
                    &MonitorState::default(),
                    Some(today),
                    crate::domain::MotionStatus::Observing,
                    60,
                    RenderOptions {
                        footer_hint: None,
                        history_status: None,
                        goal_achievement: None,
                        goal_celebration_started_at: None,
                        show_live_status: true,
                    },
                );
            })
            .unwrap();

        let lines = rendered_lines(&terminal);
        let metric_line = lines.iter().find(|line| line.contains("24m")).unwrap();
        let goal_line = lines.iter().find(|line| line.contains("40%")).unwrap();
        assert_eq!(metric_line.find("24m"), goal_line.find("40%"));

        let bar_length = lines
            .iter()
            .find(|line| line.contains('▰'))
            .unwrap()
            .chars()
            .filter(|character| matches!(character, '▰' | '▱'))
            .count();
        assert!(bar_length > 10, "goal bar was only {bar_length} segments");
    }

    #[test]
    fn dashboard_sections_have_breathing_room_in_wide_and_compact_layouts() {
        for (width, height) in [(120, 30), (80, 24)] {
            let backend = TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| {
                    render_with_history_status(
                        frame,
                        frame.area(),
                        &MonitorState::default(),
                        Some(summary(24 * 60)),
                        crate::domain::MotionStatus::Observing,
                        60,
                        RenderOptions {
                            footer_hint: None,
                            history_status: None,
                            goal_achievement: None,
                            goal_celebration_started_at: None,
                            show_live_status: true,
                        },
                    );
                })
                .unwrap();

            let lines = rendered_lines(&terminal);
            let today = lines
                .iter()
                .position(|line| line.contains("TODAY"))
                .unwrap();
            let goal = lines
                .iter()
                .position(|line| line.contains("DAILY STANDING GOAL"))
                .unwrap();
            let averages = lines
                .iter()
                .position(|line| line.contains("SESSION AVERAGES") || line.contains("AVG"))
                .unwrap();
            let live = lines
                .iter()
                .position(|line| line.contains("LIVE STATUS"))
                .unwrap();

            assert!(
                goal >= today + 3,
                "goal heading is too close to today at {width}x{height}: {today} -> {goal}"
            );
            assert!(
                averages >= goal + 3,
                "averages are too close to the goal at {width}x{height}: {goal} -> {averages}"
            );
            assert!(
                live >= averages + 2,
                "live status is too close to averages at {width}x{height}: {averages} -> {live}"
            );
        }
    }

    #[test]
    fn compact_dashboard_keeps_todays_session_averages_without_technical_status() {
        for (width, height) in [(120, 30), (96, 30), (80, 26), (40, 18)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let today = DailySummary {
                sitting_seconds: 7_200,
                standing_seconds: 3_600,
                sitting_sessions: 4,
                standing_sessions: 3,
                ..summary(3_600)
            };
            terminal
                .draw(|frame| {
                    render_with_history_status(
                        frame,
                        frame.area(),
                        &MonitorState::default(),
                        Some(today),
                        crate::domain::MotionStatus::Observing,
                        60,
                        RenderOptions {
                            footer_hint: Some(""),
                            history_status: None,
                            goal_achievement: None,
                            goal_celebration_started_at: None,
                            show_live_status: false,
                        },
                    )
                })
                .unwrap();
            let text = rendered_lines(&terminal).join("\n");
            let (_, averages) = text.split_once("SESSION AVERAGES").unwrap();
            assert!(
                averages.contains("30m"),
                "missing sitting average at {width}x{height}:\n{text}"
            );
            assert!(
                averages.contains("20m"),
                "missing standing average at {width}x{height}:\n{text}"
            );
            assert!(!text.contains("LIVE STATUS"));
            assert!(!text.contains("Motion:"));
        }
    }

    #[test]
    fn missing_history_and_zero_sessions_do_not_invent_average_values() {
        for today in [None, Some(summary(0))] {
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal
                .draw(|frame| {
                    render_with_history_status(
                        frame,
                        frame.area(),
                        &MonitorState::default(),
                        today,
                        crate::domain::MotionStatus::Observing,
                        60,
                        RenderOptions {
                            footer_hint: Some(""),
                            history_status: None,
                            goal_achievement: None,
                            goal_celebration_started_at: None,
                            show_live_status: false,
                        },
                    )
                })
                .unwrap();
            let text = rendered_lines(&terminal).join("\n");
            let (_, averages) = text.split_once("SESSION AVERAGES").unwrap();
            assert_eq!(averages.matches('—').count(), 2);
            assert!(!averages.contains("0m"));
        }
    }

    #[test]
    fn achieved_goal_renders_a_full_bar_and_persistent_success_message() {
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let today = summary(60 * 60);
        let achievement = StandingGoalAchievement {
            date: today.date,
            goal_minutes: 60,
            achieved_at_unix: 1_767_360_000,
        };
        terminal
            .draw(|frame| {
                render_with_history_status(
                    frame,
                    frame.area(),
                    &MonitorState::default(),
                    Some(today),
                    crate::domain::MotionStatus::Observing,
                    60,
                    RenderOptions {
                        footer_hint: None,
                        history_status: None,
                        goal_achievement: Some(achievement),
                        goal_celebration_started_at: None,
                        show_live_status: true,
                    },
                );
            })
            .unwrap();
        let area = terminal.backend().buffer().area;
        let rendered = (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<String>();
        assert!(rendered.contains("DAILY GOAL ACHIEVED"));
        assert!(rendered.contains("100%"));
        assert!(rendered.contains("▰▰▰▰▰▰▰▰▰▰"));
        assert!(rendered.contains("Made it!"));
    }
}
