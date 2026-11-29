use chrono::NaiveDate;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row, Table},
};

use crate::history::DailySummary;

use super::{
    app::{format_duration, format_optional_duration},
    theme::{
        COLOR_AMBER, COLOR_CYAN, COLOR_GREEN, COLOR_MUTED, COLOR_TEXT, render_footer, render_rule,
    },
};

const SELECTED_ROW_BACKGROUND: Color = Color::Rgb(38, 52, 58);

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    dates: &[NaiveDate],
    summaries: &[DailySummary],
    selected: usize,
    selected_summary: Option<DailySummary>,
    clear_confirmation: bool,
) {
    if area.is_empty() {
        return;
    }

    let header_height = area.height.min(2);
    let footer_height = area.height.saturating_sub(header_height).min(2);
    let content_height = area.height.saturating_sub(header_height + footer_height);
    let desired_detail_height = if area.height >= 18 {
        7
    } else if area.height >= 12 {
        4
    } else {
        0
    };
    let detail_height = desired_detail_height.min(content_height.saturating_sub(1));
    let list_height = content_height.saturating_sub(detail_height);
    let chunks = Layout::vertical([
        Constraint::Length(header_height),
        Constraint::Length(list_height),
        Constraint::Length(detail_height),
        Constraint::Length(footer_height),
    ])
    .split(area);

    render_header(frame, chunks[0], dates.len());
    render_day_list(frame, chunks[1], dates, summaries, selected);
    render_selected_day(
        frame,
        chunks[2],
        dates.get(selected).copied(),
        selected_summary,
    );
    render_history_footer(frame, chunks[3], clear_confirmation);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, day_count: usize) {
    if area.is_empty() {
        return;
    }
    if area.height > 1 {
        let top = Rect::new(area.x, area.y, area.width, 1);
        let columns = Layout::horizontal([Constraint::Min(1), Constraint::Length(22)]).split(top);
        frame.render_widget(
            Paragraph::new("DeskEye · History")
                .style(Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD)),
            columns[0],
        );
        let count = format!(
            "{day_count} recorded day{}",
            if day_count == 1 { "" } else { "s" }
        );
        frame.render_widget(
            Paragraph::new(count)
                .alignment(Alignment::Right)
                .style(Style::default().fg(COLOR_MUTED)),
            columns[1],
        );
        render_rule(frame, Rect::new(area.x, area.y + 1, area.width, 1));
    } else {
        frame.render_widget(
            Paragraph::new("DeskEye · History")
                .style(Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD)),
            area,
        );
    }
}

fn render_day_list(
    frame: &mut Frame<'_>,
    area: Rect,
    dates: &[NaiveDate],
    summaries: &[DailySummary],
    selected: usize,
) {
    if area.is_empty() {
        return;
    }
    let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
    frame.render_widget(
        Paragraph::new("RECENT DAYS")
            .style(Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD)),
        chunks[0],
    );
    let table_area = chunks[1];
    if table_area.is_empty() {
        return;
    }
    if dates.is_empty() {
        frame.render_widget(
            Paragraph::new("No recorded days yet.").style(Style::default().fg(COLOR_MUTED)),
            table_area,
        );
        return;
    }

    let show_percentage = table_area.width >= 60;
    let visible_rows = usize::from(table_area.height.saturating_sub(1));
    let last_first = dates.len().saturating_sub(visible_rows);
    let preferred_first = selected.saturating_sub(visible_rows.saturating_sub(1) / 2);
    let first_day = preferred_first.min(last_first);
    let rows = dates
        .iter()
        .enumerate()
        .skip(first_day)
        .take(visible_rows)
        .map(|(index, date)| {
            let summary = summaries.get(index).copied();
            let marker = if index == selected { "› " } else { "  " };
            let date_format = if table_area.width < 48 {
                "%b %-d"
            } else {
                "%a, %b %-d"
            };
            let date_cell = Cell::from(format!("{marker}{}", date.format(date_format))).style(
                if index == selected {
                    Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(COLOR_TEXT)
                },
            );
            let sitting =
                summary.map_or_else(|| "—".into(), |item| format_duration(item.sitting_seconds));
            let standing =
                summary.map_or_else(|| "—".into(), |item| format_duration(item.standing_seconds));
            let mut cells = vec![
                date_cell,
                Cell::from(sitting).style(Style::default().fg(COLOR_CYAN)),
                Cell::from(standing).style(Style::default().fg(COLOR_GREEN)),
            ];
            if show_percentage {
                let percentage = summary
                    .and_then(DailySummary::standing_percent)
                    .map_or_else(|| "—".into(), |value| format!("{value}%"));
                cells.push(Cell::from(percentage).style(Style::default().fg(COLOR_MUTED)));
            }
            Row::new(cells).style(if index == selected {
                Style::default().bg(SELECTED_ROW_BACKGROUND)
            } else {
                Style::default()
            })
        });

    let widths = if show_percentage {
        vec![
            Constraint::Min(14),
            Constraint::Length(15),
            Constraint::Length(15),
            Constraint::Length(15),
        ]
    } else {
        vec![
            Constraint::Min(11),
            Constraint::Length(12),
            Constraint::Length(13),
        ]
    };
    let headers = if show_percentage {
        Row::new(["Date", "Sitting", "Standing", "Standing %"])
    } else {
        Row::new(["Date", "Sitting", "Standing"])
    }
    .style(
        Style::default()
            .fg(COLOR_MUTED)
            .add_modifier(Modifier::BOLD),
    );
    frame.render_widget(
        Table::new(rows, widths).header(headers).column_spacing(2),
        table_area,
    );
}

fn render_selected_day(
    frame: &mut Frame<'_>,
    area: Rect,
    date: Option<NaiveDate>,
    summary: Option<DailySummary>,
) {
    if area.is_empty() {
        return;
    }
    let Some(date) = date else {
        return;
    };
    if area.height >= 7 {
        render_full_summary(frame, area, date, summary);
    } else if area.height >= 4 {
        render_compact_summary(frame, area, date, summary);
    }
}

fn render_full_summary(
    frame: &mut Frame<'_>,
    area: Rect,
    date: NaiveDate,
    summary: Option<DailySummary>,
) {
    render_text(
        frame,
        row(area, 0),
        &date.format("%A, %B %-d").to_string().to_uppercase(),
        Style::default().fg(COLOR_TEXT).add_modifier(Modifier::BOLD),
    );
    render_rule(frame, row(area, 1));

    let metrics = Layout::horizontal([
        Constraint::Percentage(34),
        Constraint::Percentage(33),
        Constraint::Percentage(33),
    ])
    .split(row(area, 2));
    let values = Layout::horizontal([
        Constraint::Percentage(34),
        Constraint::Percentage(33),
        Constraint::Percentage(33),
    ])
    .split(row(area, 3));
    let (tracked, sitting, standing) = summary_metrics(summary);
    render_text(
        frame,
        metrics[0],
        "TRACKED TIME",
        Style::default().fg(COLOR_MUTED),
    );
    render_text(
        frame,
        metrics[1],
        "SITTING",
        Style::default().fg(COLOR_MUTED),
    );
    render_text(
        frame,
        metrics[2],
        "STANDING",
        Style::default().fg(COLOR_MUTED),
    );
    render_text(
        frame,
        values[0],
        &tracked,
        Style::default().fg(COLOR_TEXT).add_modifier(Modifier::BOLD),
    );
    render_text(
        frame,
        values[1],
        &sitting,
        Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD),
    );
    render_text(
        frame,
        values[2],
        &standing,
        Style::default()
            .fg(COLOR_GREEN)
            .add_modifier(Modifier::BOLD),
    );
    render_text(
        frame,
        row(area, 5),
        "SESSION AVERAGES",
        Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD),
    );
    render_averages(frame, row(area, 6), summary);
}

fn render_compact_summary(
    frame: &mut Frame<'_>,
    area: Rect,
    date: NaiveDate,
    summary: Option<DailySummary>,
) {
    render_text(
        frame,
        row(area, 0),
        &date.format("%A, %B %-d").to_string().to_uppercase(),
        Style::default().fg(COLOR_TEXT).add_modifier(Modifier::BOLD),
    );
    render_rule(frame, row(area, 1));
    let metrics = Layout::horizontal([
        Constraint::Percentage(34),
        Constraint::Percentage(33),
        Constraint::Percentage(33),
    ])
    .split(row(area, 2));
    let (tracked, sitting, standing) = summary_metrics(summary);
    for (metric_area, label, value, color) in [
        (metrics[0], "TOTAL", tracked, COLOR_TEXT),
        (metrics[1], "SIT", sitting, COLOR_CYAN),
        (metrics[2], "STAND", standing, COLOR_GREEN),
    ] {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!("{label} "), Style::default().fg(COLOR_MUTED)),
                Span::styled(
                    value,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
            ])),
            metric_area,
        );
    }
    render_averages(frame, row(area, 3), summary);
}

fn summary_metrics(summary: Option<DailySummary>) -> (String, String, String) {
    let tracked = summary.map_or_else(
        || "—".to_owned(),
        |item| format_duration(item.sitting_seconds.saturating_add(item.standing_seconds)),
    );
    let sitting = summary.map_or_else(
        || "—".to_owned(),
        |item| format_duration(item.sitting_seconds),
    );
    let standing = summary.map_or_else(
        || "—".to_owned(),
        |item| format_duration(item.standing_seconds),
    );
    (tracked, sitting, standing)
}

fn render_averages(frame: &mut Frame<'_>, area: Rect, summary: Option<DailySummary>) {
    let sitting = summary.and_then(DailySummary::average_sitting_seconds);
    let standing = summary.and_then(DailySummary::average_standing_seconds);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Sitting  ", Style::default().fg(COLOR_MUTED)),
            Span::styled(
                format_optional_duration(sitting),
                Style::default().fg(COLOR_CYAN),
            ),
            Span::styled("     Standing  ", Style::default().fg(COLOR_MUTED)),
            Span::styled(
                format_optional_duration(standing),
                Style::default().fg(COLOR_GREEN),
            ),
        ])),
        area,
    );
}

fn render_history_footer(frame: &mut Frame<'_>, area: Rect, clear_confirmation: bool) {
    if area.is_empty() {
        return;
    }
    if clear_confirmation {
        render_rule(frame, Rect::new(area.x, area.y, area.width, 1));
        let confirmation = Rect::new(
            area.x,
            area.y.saturating_add(1),
            area.width,
            area.height.saturating_sub(1),
        );
        if !confirmation.is_empty() {
            let prompt = if area.width < 54 {
                "Clear all? y confirm · n/Esc cancel"
            } else {
                "Delete all local history? y: confirm · n / Esc: cancel"
            };
            frame.render_widget(
                Paragraph::new(prompt).style(
                    Style::default()
                        .fg(COLOR_AMBER)
                        .add_modifier(Modifier::BOLD),
                ),
                confirmation,
            );
        }
    } else {
        let hint = if area.width < 54 {
            "↑/↓ · x clear · Esc back · q quit"
        } else {
            "↑/↓ select day · x: clear history · Esc: dashboard · q: quit"
        };
        render_footer(frame, area, hint);
    }
}

fn render_text(frame: &mut Frame<'_>, area: Rect, text: &str, style: Style) {
    if !area.is_empty() {
        frame.render_widget(Paragraph::new(text).style(style), area);
    }
}

fn row(area: Rect, offset: u16) -> Rect {
    if offset >= area.height {
        Rect::default()
    } else {
        Rect::new(area.x, area.y.saturating_add(offset), area.width, 1)
    }
}
