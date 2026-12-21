use chrono::{Local, NaiveDate, TimeZone};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row, Table},
};

use crate::history::{DailySummary, StandingGoalAchievement};
use crate::monitor::SubsystemWarnings;

use super::{
    app::{format_duration, format_optional_duration},
    theme::{
        AMBER as COLOR_AMBER, CYAN as COLOR_CYAN, GREEN as COLOR_GREEN, MUTED as COLOR_MUTED,
        TEXT as COLOR_TEXT, footer as render_footer, rule as render_rule, text as render_text,
    },
};

const SELECTED_ROW_BACKGROUND: Color = Color::Rgb(38, 52, 58);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HistoryStatus {
    Loading,
    Empty,
    Available,
    Unavailable(String),
    Failed(String),
    Stale(String),
}

pub(super) struct HistoryRenderOptions<'a> {
    pub selected: usize,
    pub selected_summary: Option<DailySummary>,
    pub clear_confirmation: bool,
    pub status: &'a HistoryStatus,
    pub warnings: &'a SubsystemWarnings,
    pub goal_achievements: &'a [StandingGoalAchievement],
}

impl HistoryStatus {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Loading => "Loading history…".into(),
            Self::Empty => "History available · no recorded days yet".into(),
            Self::Available => "History available".into(),
            Self::Unavailable(error) => format!("History unavailable: {error}"),
            Self::Failed(error) => format!("History load failed: {error}"),
            Self::Stale(error) => format!("History is stale · refresh failed: {error}"),
        }
    }

    pub(super) fn dashboard_label(&self) -> String {
        match self {
            Self::Loading => "History loading".into(),
            Self::Empty => "History empty".into(),
            Self::Available => "History available".into(),
            Self::Unavailable(_) => "History unavailable".into(),
            Self::Failed(_) => "History load failed".into(),
            Self::Stale(_) => "History stale · refresh failed".into(),
        }
    }

    pub(super) fn is_degraded(&self) -> bool {
        matches!(
            self,
            Self::Unavailable(_) | Self::Failed(_) | Self::Stale(_)
        )
    }
}

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    dates: &[NaiveDate],
    summaries: &[DailySummary],
    options: HistoryRenderOptions<'_>,
) {
    render_at(frame, area, dates, summaries, options, false);
}

/// Compact mode omits redundant status and keyboard hints, not history data.
pub(super) fn render_at(
    frame: &mut Frame<'_>,
    area: Rect,
    dates: &[NaiveDate],
    summaries: &[DailySummary],
    options: HistoryRenderOptions<'_>,
    compact: bool,
) {
    let HistoryRenderOptions {
        selected,
        selected_summary,
        clear_confirmation,
        status,
        warnings,
        goal_achievements,
    } = options;
    if area.is_empty() {
        return;
    }

    let chunks = history_layout(area, warnings.entries().len(), compact, clear_confirmation);

    render_header(frame, chunks[0], dates.len(), status, warnings);
    render_day_list(
        frame,
        chunks[1],
        dates,
        summaries,
        selected,
        status,
        goal_achievements,
    );
    let selected_achievements = dates
        .get(selected)
        .map(|date| {
            goal_achievements
                .iter()
                .copied()
                .filter(|achievement| achievement.date == *date)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    render_selected_day(
        frame,
        chunks[2],
        dates.get(selected).copied(),
        selected_summary,
        &selected_achievements,
    );
    render_history_footer(frame, chunks[3], clear_confirmation);
}

fn history_layout(
    area: Rect,
    warning_count: usize,
    compact: bool,
    confirmation: bool,
) -> [Rect; 4] {
    let header_height = area
        .height
        .min((if compact { 2u16 } else { 3u16 }).saturating_add(warning_count as u16));
    let footer_height = if compact && !confirmation {
        0
    } else {
        area.height.saturating_sub(header_height).min(2)
    };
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

    [chunks[0], chunks[1], chunks[2], chunks[3]]
}

fn first_visible_day(count: usize, selected: usize, visible: usize) -> usize {
    selected
        .saturating_sub(visible.saturating_sub(1) / 2)
        .min(count.saturating_sub(visible))
}

pub(super) fn day_regions(
    area: Rect,
    count: usize,
    selected: usize,
    warning_count: usize,
) -> Vec<(usize, Rect)> {
    let list = history_layout(area, warning_count, true, false)[1];
    // RECENT DAYS and the table's column headings each occupy one row.
    let visible = usize::from(list.height.saturating_sub(2));
    let first = first_visible_day(count, selected, visible);
    (first..count)
        .take(visible)
        .enumerate()
        .map(|(offset, index)| {
            (
                index,
                Rect::new(list.x, list.y + 2 + offset as u16, list.width, 1),
            )
        })
        .collect()
}

fn render_header(
    frame: &mut Frame<'_>,
    area: Rect,
    day_count: usize,
    status: &HistoryStatus,
    warnings: &SubsystemWarnings,
) {
    if area.is_empty() {
        return;
    }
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
    if area.height >= 3 {
        let status_row = Rect::new(area.x, area.y + 1, area.width, 1);
        let error = matches!(
            status,
            HistoryStatus::Unavailable(_) | HistoryStatus::Failed(_) | HistoryStatus::Stale(_)
        );
        frame.render_widget(
            Paragraph::new(status.label()).style(Style::default().fg(if error {
                COLOR_AMBER
            } else {
                COLOR_MUTED
            })),
            status_row,
        );
    }
    let mut warning_y = area.y.saturating_add(2);
    for (category, message) in warnings.entries() {
        if warning_y >= area.bottom().saturating_sub(1) {
            break;
        }
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("{category} warning · "),
                    Style::default()
                        .fg(COLOR_AMBER)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(message, Style::default().fg(COLOR_AMBER)),
            ])),
            Rect::new(area.x, warning_y, area.width, 1),
        );
        warning_y = warning_y.saturating_add(1);
    }
    if area.height > 1 {
        render_rule(frame, Rect::new(area.x, area.bottom() - 1, area.width, 1));
    }
}

fn render_day_list(
    frame: &mut Frame<'_>,
    area: Rect,
    dates: &[NaiveDate],
    summaries: &[DailySummary],
    selected: usize,
    status: &HistoryStatus,
    goal_achievements: &[StandingGoalAchievement],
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
        let empty_message = match status {
            HistoryStatus::Empty | HistoryStatus::Stale(_) => "No recorded days yet.",
            HistoryStatus::Loading => "Loading history…",
            HistoryStatus::Unavailable(_) => "History is unavailable.",
            HistoryStatus::Failed(_) => "History could not be loaded.",
            HistoryStatus::Available => "No recorded days yet.",
        };
        frame.render_widget(
            Paragraph::new(empty_message).style(Style::default().fg(COLOR_MUTED)),
            table_area,
        );
        return;
    }

    let show_percentage = table_area.width >= 83;
    let visible_rows = usize::from(table_area.height.saturating_sub(1));
    let first_day = first_visible_day(dates.len(), selected, visible_rows);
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
            let date_style = if index == selected {
                Style::default().fg(COLOR_CYAN).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(COLOR_TEXT)
            };
            let date_cell = Cell::from(Line::from(vec![Span::styled(
                format!("{marker}{}", date.format(date_format)),
                date_style,
            )]));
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
            cells.push(goal_achievement_cell(goal_achievements, *date));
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
            Constraint::Length(16),
        ]
    } else if table_area.width >= 57 {
        vec![
            Constraint::Min(11),
            Constraint::Length(12),
            Constraint::Length(13),
            Constraint::Length(15),
        ]
    } else {
        vec![
            Constraint::Min(9),
            Constraint::Length(10),
            Constraint::Length(10),
            Constraint::Length(12),
        ]
    };
    let headers = if show_percentage {
        Row::new(["Date", "Sitting", "Standing", "Standing %", "Goal"])
    } else {
        Row::new(["Date", "Sitting", "Standing", "Goal"])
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

fn goal_achievement_cell(
    achievements: &[StandingGoalAchievement],
    date: NaiveDate,
) -> Cell<'static> {
    let mut count = 0usize;
    let mut highest_goal = 0u64;
    for achievement in achievements
        .iter()
        .filter(|achievement| achievement.date == date)
    {
        count = count.saturating_add(1);
        highest_goal = highest_goal.max(achievement.goal_minutes);
    }
    if count == 0 {
        return Cell::from("—").style(Style::default().fg(COLOR_MUTED));
    }

    let mut spans = vec![
        Span::styled(
            "★ ",
            Style::default()
                .fg(COLOR_AMBER)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{highest_goal}m"),
            Style::default()
                .fg(COLOR_GREEN)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if count > 1 {
        spans.push(Span::styled(
            format!(" +{}", count - 1),
            Style::default().fg(COLOR_MUTED),
        ));
    }
    Cell::from(Line::from(spans))
}

fn render_selected_day(
    frame: &mut Frame<'_>,
    area: Rect,
    date: Option<NaiveDate>,
    summary: Option<DailySummary>,
    achievements: &[StandingGoalAchievement],
) {
    if area.is_empty() {
        return;
    }
    let Some(date) = date else {
        return;
    };
    if area.height >= 7 {
        render_full_summary(frame, area, date, summary, achievements);
    } else if area.height >= 4 {
        render_compact_summary(frame, area, date, summary, achievements);
    }
}

fn render_full_summary(
    frame: &mut Frame<'_>,
    area: Rect,
    date: NaiveDate,
    summary: Option<DailySummary>,
    achievements: &[StandingGoalAchievement],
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
    render_goal_achievements(frame, row(area, 4), achievements);
    render_averages(frame, row(area, 6), summary);
}

fn render_compact_summary(
    frame: &mut Frame<'_>,
    area: Rect,
    date: NaiveDate,
    summary: Option<DailySummary>,
    achievements: &[StandingGoalAchievement],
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
    render_averages_with_achievements(frame, row(area, 3), summary, achievements);
}

fn render_goal_achievements(
    frame: &mut Frame<'_>,
    area: Rect,
    achievements: &[StandingGoalAchievement],
) {
    if achievements.is_empty() {
        return;
    }
    let details = achievements
        .iter()
        .map(|achievement| {
            let time = Local
                .timestamp_opt(achievement.achieved_at_unix, 0)
                .single()
                .map_or_else(
                    || "time unavailable".to_owned(),
                    |value| value.format("%-I:%M %p").to_string(),
                );
            format!("{}m · {time}", achievement.goal_minutes)
        })
        .collect::<Vec<_>>()
        .join("   ");
    render_text(
        frame,
        area,
        &format!("★ GOAL ACHIEVED · {details}"),
        Style::default()
            .fg(COLOR_GREEN)
            .add_modifier(Modifier::BOLD),
    );
}

fn render_averages_with_achievements(
    frame: &mut Frame<'_>,
    area: Rect,
    summary: Option<DailySummary>,
    achievements: &[StandingGoalAchievement],
) {
    if achievements.is_empty() {
        render_averages(frame, area, summary);
        return;
    }
    let averages = summary.map_or_else(
        || "—".to_owned(),
        |item| {
            format!(
                "{} sit · {} stand",
                format_optional_duration(item.average_sitting_seconds()),
                format_optional_duration(item.average_standing_seconds()),
            )
        },
    );
    let goal = achievements
        .iter()
        .map(|achievement| format!("★ {}m goal", achievement.goal_minutes))
        .collect::<Vec<_>>()
        .join(" · ");
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("AVG  ", Style::default().fg(COLOR_MUTED)),
            Span::styled(averages, Style::default().fg(COLOR_TEXT)),
            Span::styled(" · ", Style::default().fg(COLOR_MUTED)),
            Span::styled(
                goal,
                Style::default()
                    .fg(COLOR_GREEN)
                    .add_modifier(Modifier::BOLD),
            ),
        ])),
        area,
    );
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

fn row(area: Rect, offset: u16) -> Rect {
    if offset >= area.height {
        Rect::default()
    } else {
        Rect::new(area.x, area.y.saturating_add(offset), area.width, 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::SubsystemWarnings;
    use ratatui::{Terminal, backend::TestBackend};

    fn render_history(width: u16, goal_achievements: &[StandingGoalAchievement]) -> Vec<String> {
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let summary = DailySummary {
            date,
            standing_seconds: 3_600,
            ..DailySummary::default()
        };
        let status = HistoryStatus::Available;
        let warnings = SubsystemWarnings::default();
        let backend = TestBackend::new(width, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    frame.area(),
                    &[date],
                    &[summary],
                    HistoryRenderOptions {
                        selected: 0,
                        selected_summary: Some(summary),
                        clear_confirmation: false,
                        status: &status,
                        warnings: &warnings,
                        goal_achievements,
                    },
                );
            })
            .unwrap();
        let area = terminal.backend().buffer().area;
        (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn history_renders_goal_achievements_in_their_own_column() {
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let achievement = StandingGoalAchievement {
            date,
            goal_minutes: 60,
            achieved_at_unix: 1_767_360_000,
        };
        let lines = render_history(100, &[achievement]);
        let header = lines
            .iter()
            .find(|line| line.contains("Date") && line.contains("Standing"))
            .unwrap();
        let day = lines
            .iter()
            .find(|line| line.contains("Fri, Jan 2") && line.contains("60m"))
            .unwrap();
        assert!(header.contains("Goal"));
        assert!(header.contains("Standing %"));
        assert!(day.contains("★ 60m"));
        assert!(!day.contains("✓"));
        let rendered = lines.join("\n");
        assert!(rendered.contains("★ GOAL ACHIEVED"));
    }

    #[test]
    fn history_keeps_goal_column_visible_without_percentage_on_narrow_terminals() {
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let achievement = StandingGoalAchievement {
            date,
            goal_minutes: 60,
            achieved_at_unix: 1_767_360_000,
        };
        let lines = render_history(52, &[achievement]);
        let header = lines
            .iter()
            .find(|line| line.contains("Date") && line.contains("Standing"))
            .unwrap();
        let day = lines
            .iter()
            .find(|line| line.contains("Fri, Jan 2") && line.contains("60m"))
            .unwrap();
        assert!(header.contains("Goal"));
        assert!(!header.contains("Standing %"));
        assert!(day.contains("★ 60m"));
    }

    #[test]
    fn history_shows_the_highest_target_and_count_for_multiple_achievements() {
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let achievements = [
            StandingGoalAchievement {
                date,
                goal_minutes: 60,
                achieved_at_unix: 1_767_360_000,
            },
            StandingGoalAchievement {
                date,
                goal_minutes: 90,
                achieved_at_unix: 1_767_361_800,
            },
        ];
        let lines = render_history(100, &achievements);
        let day = lines
            .iter()
            .find(|line| line.contains("Fri, Jan 2") && line.contains("90m"))
            .unwrap();
        assert!(day.contains("★ 90m +1"));
        let rendered = lines.join("\n");
        assert!(rendered.contains("60m ·"));
        assert!(rendered.contains("90m ·"));
    }
}
