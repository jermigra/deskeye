use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::Paragraph,
};

pub(crate) const TEXT: Color = Color::Rgb(230, 237, 239);
pub(crate) const MUTED: Color = Color::Rgb(130, 148, 154);
pub(crate) const RULE: Color = Color::Rgb(54, 72, 79);
pub(crate) const CYAN: Color = Color::Rgb(95, 194, 210);
pub(crate) const GREEN: Color = Color::Rgb(112, 204, 151);
pub(crate) const AMBER: Color = Color::Rgb(242, 177, 83);

pub(crate) fn text(frame: &mut Frame<'_>, area: Rect, value: &str, style: Style) {
    if !area.is_empty() {
        frame.render_widget(Paragraph::new(value).style(style), area);
    }
}

pub(crate) fn rule(frame: &mut Frame<'_>, area: Rect) {
    if !area.is_empty() {
        text(
            frame,
            area,
            &"─".repeat(usize::from(area.width)),
            Style::default().fg(RULE),
        );
    }
}

pub(crate) fn heading(frame: &mut Frame<'_>, area: Rect, value: &str) {
    text(
        frame,
        area,
        value,
        Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
    );
}
