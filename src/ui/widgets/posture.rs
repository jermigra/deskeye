use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::domain::DeskPosition;

const ART_WIDTH: usize = 57;
const FULL_HEIGHT: usize = 18;
const COMPACT_HEIGHT: usize = 9;

const DESK: Color = Color::Rgb(122, 142, 149);
const DESK_LIGHT: Color = Color::Rgb(158, 176, 182);
const PERSON_SITTING: Color = Color::Rgb(95, 194, 210);
const PERSON_STANDING: Color = Color::Rgb(106, 201, 145);
const EYE_FLAME: Color = Color::Rgb(255, 105, 47);
const EYE_GOLD: Color = Color::Rgb(255, 192, 71);
const MUTED: Color = Color::Rgb(74, 94, 102);

#[derive(Clone, Copy)]
struct Cell {
    symbol: char,
    color: Option<Color>,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            symbol: ' ',
            color: None,
        }
    }
}

struct Sprite {
    cells: Vec<Vec<Cell>>,
    center: usize,
}

impl Sprite {
    fn new(width: usize, height: usize) -> Self {
        Self {
            cells: vec![vec![Cell::default(); width]; height],
            center: width / 2,
        }
    }

    fn height(&self) -> usize {
        self.cells.len()
    }

    fn width(&self) -> usize {
        self.cells.first().map_or(0, Vec::len)
    }

    fn put(&mut self, row: usize, column: usize, symbol: char, color: Color) {
        if let Some(cell) = self
            .cells
            .get_mut(row)
            .and_then(|line| line.get_mut(column))
        {
            *cell = Cell {
                symbol,
                color: Some(color),
            };
        }
    }

    fn text(&mut self, row: usize, column: usize, text: &str, color: Color) {
        for (offset, symbol) in text.chars().enumerate() {
            self.put(row, column + offset, symbol, color);
        }
    }

    fn horizontal(&mut self, row: usize, left: usize, right: usize, symbol: char, color: Color) {
        for column in left..=right {
            self.put(row, column, symbol, color);
        }
    }

    fn vertical(&mut self, column: usize, top: usize, bottom: usize, symbol: char, color: Color) {
        for row in top..=bottom {
            self.put(row, column, symbol, color);
        }
    }

    fn lines(&self) -> Vec<Line<'static>> {
        self.cells
            .iter()
            .map(|row| {
                let mut spans = Vec::new();
                let mut text = String::new();
                let mut active_color = row.first().and_then(|cell| cell.color);
                for cell in row {
                    if cell.color != active_color {
                        spans.push(span(std::mem::take(&mut text), active_color));
                        active_color = cell.color;
                    }
                    text.push(cell.symbol);
                }
                spans.push(span(text, active_color));
                Line::from(spans)
            })
            .collect()
    }
}

fn span(text: String, color: Option<Color>) -> Span<'static> {
    match color {
        Some(color) => Span::styled(text, Style::default().fg(color)),
        None => Span::raw(text),
    }
}

pub fn render_posture(
    frame: &mut Frame<'_>,
    area: Rect,
    position: Option<DeskPosition>,
    activity_active: bool,
) {
    if area.is_empty() || area.width < 34 || area.height < COMPACT_HEIGHT as u16 {
        return;
    }

    let compact = area.height < FULL_HEIGHT as u16;
    let height = if compact { COMPACT_HEIGHT } else { FULL_HEIGHT };
    let mut sprite = Sprite::new(ART_WIDTH.min(usize::from(area.width)), height);
    paint_workstation(&mut sprite, position, activity_active, compact);
    frame.render_widget(
        Paragraph::new(sprite.lines()).alignment(Alignment::Center),
        area,
    );
}

fn paint_workstation(
    sprite: &mut Sprite,
    position: Option<DeskPosition>,
    activity_active: bool,
    compact: bool,
) {
    let desk_row = match (position, compact) {
        (Some(DeskPosition::Standing), false) => 7,
        (Some(DeskPosition::Standing), true) => 3,
        (Some(DeskPosition::Sitting) | None, false) => 9,
        (Some(DeskPosition::Sitting) | None, true) => 4,
    };
    draw_desk(sprite, desk_row);

    if position == Some(DeskPosition::Sitting) {
        draw_chair(sprite, desk_row, compact);
    }

    if activity_active {
        match position {
            Some(DeskPosition::Sitting) => draw_person(sprite, desk_row, false, compact),
            Some(DeskPosition::Standing) => draw_person(sprite, desk_row, true, compact),
            None => draw_question(sprite, desk_row, compact),
        }
    } else if position.is_none() {
        draw_question(sprite, desk_row, compact);
    }

    draw_eye(sprite, desk_row, compact);
}

fn draw_desk(sprite: &mut Sprite, top: usize) {
    let left = 3;
    let right = sprite.width().saturating_sub(4);
    let floor = sprite.height().saturating_sub(1);
    let left_leg = 8;
    let right_leg = sprite.width().saturating_sub(9);

    sprite.horizontal(top, left, right, '━', DESK_LIGHT);
    sprite.horizontal(top + 1, left + 1, right - 1, '─', DESK);
    sprite.put(top, left, '┏', DESK_LIGHT);
    sprite.put(top, right, '┓', DESK_LIGHT);
    sprite.put(top, left_leg, '┳', DESK_LIGHT);
    sprite.put(top, right_leg, '┳', DESK_LIGHT);

    for leg in [left_leg, right_leg] {
        sprite.vertical(leg, top + 1, floor.saturating_sub(1), '┃', DESK);
        sprite.put(floor, leg.saturating_sub(2), '┗', DESK_LIGHT);
        sprite.horizontal(floor, leg.saturating_sub(1), leg + 1, '━', DESK_LIGHT);
        sprite.put(floor, leg + 2, '┛', DESK_LIGHT);
    }
    sprite.horizontal(floor, left + 2, right - 2, '─', MUTED);
}

fn draw_chair(sprite: &mut Sprite, desk_row: usize, compact: bool) {
    let center = sprite.center;
    let left = center.saturating_sub(if compact { 5 } else { 8 });
    let right = (center + if compact { 5 } else { 8 }).min(sprite.width() - 1);
    let top = desk_row + 1;
    let color = DESK;

    sprite.put(top, left, '╭', color);
    sprite.put(top, right, '╮', color);
    sprite.horizontal(top, left + 1, right - 1, '─', color);
    if compact {
        sprite.vertical(left, top + 1, top + 1, '│', color);
        sprite.vertical(right, top + 1, top + 1, '│', color);
        sprite.put(top + 2, left, '╰', color);
        sprite.put(top + 2, center, '┬', color);
        sprite.put(top + 2, right, '╯', color);
        sprite.horizontal(top + 2, left + 1, center - 1, '─', color);
        sprite.horizontal(top + 2, center + 1, right - 1, '─', color);
        sprite.put(top + 3, center, '│', color);
        sprite.horizontal(top + 3, center - 4, center + 4, '─', color);
        return;
    }

    sprite.vertical(left, top + 1, top + 2, '│', color);
    sprite.vertical(right, top + 1, top + 2, '│', color);
    sprite.horizontal(top + 1, left + 1, right - 1, ' ', color);
    sprite.horizontal(top + 2, left + 1, right - 1, ' ', color);
    sprite.put(top + 3, left, '╰', color);
    sprite.put(top + 3, center, '┬', color);
    sprite.put(top + 3, right, '╯', color);
    sprite.horizontal(top + 3, left + 1, center - 1, '─', color);
    sprite.horizontal(top + 3, center + 1, right - 1, '─', color);
    sprite.put(top + 4, center, '│', color);
    sprite.put(top + 5, center, '│', color);
    sprite.put(top + 6, center - 4, '╱', color);
    sprite.horizontal(top + 6, center - 3, center + 3, '─', color);
    sprite.put(top + 6, center + 4, '╲', color);
}

fn draw_person(sprite: &mut Sprite, desk_row: usize, standing: bool, compact: bool) {
    let color = if standing {
        PERSON_STANDING
    } else {
        PERSON_SITTING
    };
    let center = sprite.center;
    if compact {
        sprite.put(0, center, '◯', color);
        let shoulder_row = 1;
        sprite.put(shoulder_row, center - 5, '╭', color);
        sprite.horizontal(shoulder_row, center - 4, center + 4, '─', color);
        sprite.put(shoulder_row, center + 5, '╮', color);
        sprite.vertical(center - 3, shoulder_row + 1, desk_row - 1, '│', color);
        sprite.vertical(center + 3, shoulder_row + 1, desk_row - 1, '│', color);

        let arm_row = desk_row - 1;
        sprite.put(arm_row.saturating_sub(1), center - 6, '╲', color);
        sprite.put(arm_row.saturating_sub(1), center + 6, '╱', color);
        sprite.horizontal(arm_row, center - 12, center - 6, '─', color);
        sprite.horizontal(arm_row, center + 6, center + 12, '─', color);

        if standing {
            let floor = sprite.height() - 1;
            let foot_row = floor - 1;
            let knee_row = desk_row + 2;
            for leg in [center - 3, center + 3] {
                sprite.vertical(leg, desk_row + 1, knee_row, '│', color);
                sprite.vertical(leg, knee_row + 1, foot_row, '│', color);
            }
            sprite.horizontal(foot_row, center - 6, center - 2, '━', color);
            sprite.horizontal(foot_row, center + 2, center + 6, '━', color);
        }
    } else {
        let head_top = if standing { 0 } else { 1 };
        draw_head(sprite, center, head_top, color);
        let neck_row = head_top + 3;
        sprite.put(neck_row, center - 1, '│', color);
        sprite.put(neck_row, center + 1, '│', color);

        let shoulder_row = head_top + 4;
        let shoulder_left = center - 7;
        let shoulder_right = center + 7;
        sprite.put(shoulder_row, shoulder_left, '╭', color);
        sprite.horizontal(
            shoulder_row,
            shoulder_left + 1,
            shoulder_right - 1,
            '─',
            color,
        );
        sprite.put(shoulder_row, shoulder_right, '╮', color);
        sprite.vertical(shoulder_left, shoulder_row + 1, desk_row - 1, '│', color);
        sprite.vertical(shoulder_right, shoulder_row + 1, desk_row - 1, '│', color);

        let arm_row = desk_row - 1;
        for offset in 8..=15 {
            let row = (shoulder_row + offset - 7).min(arm_row);
            sprite.put(row, center - offset, '╲', color);
            sprite.put(row, center + offset, '╱', color);
        }
        sprite.horizontal(arm_row, center - 14, center - 8, '─', color);
        sprite.horizontal(arm_row, center + 8, center + 14, '─', color);

        if standing {
            let knee_row = sprite.height() - 4;
            let foot_row = sprite.height() - 2;
            for leg in [center - 4, center + 4] {
                sprite.vertical(leg, desk_row + 1, knee_row, '│', color);
                sprite.vertical(leg, knee_row + 1, foot_row, '│', color);
            }
            sprite.horizontal(foot_row + 1, center - 7, center - 2, '━', color);
            sprite.horizontal(foot_row + 1, center + 2, center + 7, '━', color);
        }
    }
}

fn draw_head(sprite: &mut Sprite, center: usize, top: usize, color: Color) {
    let left = center - 3;
    let right = center + 3;
    sprite.put(top, left, '╭', color);
    sprite.horizontal(top, left + 1, right - 1, '─', color);
    sprite.put(top, right, '╮', color);
    sprite.put(top + 1, left, '│', color);
    sprite.put(top + 1, right, '│', color);
    sprite.put(top + 2, left, '╰', color);
    sprite.horizontal(top + 2, left + 1, right - 1, '─', color);
    sprite.put(top + 2, right, '╯', color);
}

fn draw_eye(sprite: &mut Sprite, desk_row: usize, compact: bool) {
    let center = sprite.width().saturating_sub(14);
    let top = desk_row.saturating_sub(if compact { 3 } else { 5 });
    sprite.text(top, center - 1, "╱╲", EYE_FLAME);
    sprite.text(top + 1, center - 2, "‹◉›", EYE_GOLD);
    sprite.text(top + 2, center - 1, "╲╱", EYE_FLAME);
    if top + 3 < desk_row {
        sprite.vertical(center, top + 3, desk_row - 1, '│', DESK_LIGHT);
    }
    sprite.put(desk_row, center, '┻', DESK_LIGHT);
}

fn draw_question(sprite: &mut Sprite, desk_row: usize, compact: bool) {
    let row = desk_row.saturating_sub(if compact { 2 } else { 3 });
    let center = sprite.center;
    sprite.text(row, center - 1, "?", EYE_GOLD);
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};

    use super::render_posture;
    use crate::domain::DeskPosition;

    #[test]
    fn clean_workstation_art_renders_at_full_compact_and_tiny_sizes() {
        for (width, height) in [(72, 20), (54, 10), (1, 1)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| {
                    render_posture(frame, frame.area(), Some(DeskPosition::Sitting), true);
                    render_posture(frame, Rect::new(0, 0, 0, 0), None, false);
                })
                .unwrap();
        }
    }

    #[test]
    fn workstation_art_is_omitted_when_compact_sprite_cannot_fit() {
        let mut terminal = Terminal::new(TestBackend::new(40, 8)).unwrap();
        terminal
            .draw(|frame| {
                render_posture(frame, frame.area(), Some(DeskPosition::Sitting), true);
            })
            .unwrap();

        let area = terminal.backend().buffer().area;
        let mut rendered = String::new();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                rendered.push_str(terminal.backend().buffer()[(x, y)].symbol());
            }
        }
        assert!(rendered.chars().all(|symbol| symbol == ' '));
    }

    #[test]
    fn sitting_standing_away_and_unknown_art_are_distinct_and_clean() {
        let sitting = render_scene(Some(DeskPosition::Sitting), true);
        let standing = render_scene(Some(DeskPosition::Standing), true);
        let away = render_scene(Some(DeskPosition::Sitting), false);
        let unknown = render_scene(None, false);

        assert_ne!(sitting, standing);
        assert_ne!(sitting, away);
        assert_ne!(away, unknown);
        assert!(sitting.contains("╭─────╮"));
        assert!(sitting.contains("╭───────────────╮"));
        assert!(sitting.contains("‹◉›"));
        assert!(!sitting.contains("⣰"));
    }

    #[test]
    fn compact_scenes_keep_the_person_chair_and_eye_legible() {
        let sitting = render_scene_at(54, 9, Some(DeskPosition::Sitting), true);
        let standing = render_scene_at(54, 9, Some(DeskPosition::Standing), true);
        let threshold = render_scene_at(72, 17, Some(DeskPosition::Sitting), true);

        assert!(sitting.contains("◯"));
        assert!(sitting.contains("╭─────────╮"));
        assert!(sitting.contains("‹◉›"));
        assert_ne!(sitting, standing);
        assert!(threshold.contains("◯"));
    }

    fn render_scene(position: Option<DeskPosition>, activity_active: bool) -> String {
        render_scene_at(72, 20, position, activity_active)
    }

    fn render_scene_at(
        width: u16,
        height: u16,
        position: Option<DeskPosition>,
        activity_active: bool,
    ) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                render_posture(frame, frame.area(), position, activity_active);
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
}
