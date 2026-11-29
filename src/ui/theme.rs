use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    widgets::Paragraph,
};

pub(super) const COLOR_TEXT: Color = Color::Rgb(230, 237, 239);
pub(super) const COLOR_MUTED: Color = Color::Rgb(130, 148, 154);
pub(super) const COLOR_RULE: Color = Color::Rgb(54, 72, 79);
pub(super) const COLOR_CYAN: Color = Color::Rgb(95, 194, 210);
pub(super) const COLOR_GREEN: Color = Color::Rgb(112, 204, 151);
pub(super) const COLOR_AMBER: Color = Color::Rgb(242, 177, 83);

pub(super) fn render_rule(frame: &mut Frame<'_>, area: Rect) {
    if !area.is_empty() {
        frame.render_widget(
            Paragraph::new("─".repeat(usize::from(area.width)))
                .style(Style::default().fg(COLOR_RULE)),
            area,
        );
    }
}

pub(super) fn render_footer(frame: &mut Frame<'_>, area: Rect, text: &str) {
    if area.is_empty() {
        return;
    }
    render_rule(frame, Rect::new(area.x, area.y, area.width, 1));
    frame.render_widget(
        Paragraph::new(text).style(Style::default().fg(COLOR_MUTED)),
        Rect::new(
            area.x,
            area.y.saturating_add(1),
            area.width,
            area.height.saturating_sub(1),
        ),
    );
}
