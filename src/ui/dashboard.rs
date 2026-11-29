use std::time::Instant;

use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use crate::{
    domain::{DeskPosition, MotionStatus},
    history::DailySummary,
    runtime::MonitorState,
};

pub fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    today_summary: Option<DailySummary>,
    displayed_motion_status: MotionStatus,
    footer_hint: Option<&str>,
) {
    let mut constraints = vec![
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(3),
    ];
    if state.sitting_reminder_active {
        constraints.push(Constraint::Length(3));
    }
    constraints.extend([Constraint::Min(4), Constraint::Length(3)]);
    let chunks = Layout::vertical(constraints).split(area);
    render_brand(frame, chunks[0]);
    render_motion_status(frame, chunks[1], state, displayed_motion_status);
    render_today_summary(frame, chunks[2], today_summary);
    let (posture, footer) = if state.sitting_reminder_active {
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
    render_posture(frame, posture, state);
    render_footer(frame, footer, footer_hint);
}

fn render_today_summary(frame: &mut Frame<'_>, area: Rect, today_summary: Option<DailySummary>) {
    let text = match today_summary {
        Some(summary) if summary.sitting_seconds + summary.standing_seconds > 0 => format!(
            "Today  Sitting {} · Standing {} · Standing {}% · Avg sessions sit {} / stand {}",
            super::app::format_duration(summary.sitting_seconds),
            super::app::format_duration(summary.standing_seconds),
            summary.standing_percent().unwrap_or(0),
            super::app::format_optional_duration(summary.average_sitting_seconds()),
            super::app::format_optional_duration(summary.average_standing_seconds()),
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

fn render_brand(frame: &mut Frame<'_>, area: Rect) {
    frame.render_widget(
        Paragraph::new(Span::styled(
            "ＤｅｓｋＥｙｅ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        area,
    );
}

fn render_motion_status(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &MonitorState,
    displayed_motion_status: MotionStatus,
) {
    let status = dashboard_status_label(state, displayed_motion_status);
    let title = if let Some(warning) = state.warning.as_ref() {
        format!(" {status} · {warning} ")
    } else {
        format!(" {status} ")
    };
    frame.render_widget(
        Paragraph::new(" ").block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
}

fn render_posture(frame: &mut Frame<'_>, area: Rect, state: &MonitorState) {
    let title = match state.position {
        Some(position) => format!(
            " {} · {} ",
            position.as_str().to_uppercase(),
            super::app::format_elapsed(state.position_elapsed(Instant::now()))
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
        state.position,
        state.activity != crate::runtime::ActivityStatus::Inactive,
    );
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, footer_hint: Option<&str>) {
    let mut footer = vec![Span::raw(
        "f: flip · h: history · c: config · d: diagnostics · q / Esc / Ctrl+C: quit",
    )];
    if let Some(hint) = footer_hint {
        footer.extend([
            Span::raw(" · "),
            Span::styled(hint, Style::default().fg(Color::Cyan)),
        ]);
    }
    let footer = Paragraph::new(Line::from(footer))
        .alignment(Alignment::Center)
        .block(Block::default().borders(Borders::ALL));
    frame.render_widget(footer, area);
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
