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
    let width = if compact { 3 } else { 8 };
    let left = center.saturating_sub(width);
    let right = (center + width).min(sprite.width() - 1);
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
        sprite.horizontal(top + 3, center - 3, center + 3, '─', color);
        sprite.put(top + 3, center, '│', color);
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
    let head_top = if compact || standing { 0 } else { 1 };
    draw_head(sprite, center, head_top, color, compact);

    if compact {
        draw_compact_torso(sprite, center, desk_row, color);
        draw_arms(sprite, center, 1, desk_row, color);
        if standing {
            draw_standing_legs(sprite, desk_row, color, true);
        } else {
            draw_sitting_legs(sprite, desk_row, color, true);
        }
        return;
    }

    let neck_row = head_top + 3;
    sprite.put(neck_row, center - 1, '│', color);
    sprite.put(neck_row, center, '│', color);
    let shoulder_row = head_top + 4;
    draw_torso(sprite, center, shoulder_row, desk_row, color);
    draw_arms(sprite, center, shoulder_row, desk_row, color);
    if standing {
        draw_standing_legs(sprite, desk_row, color, false);
    } else {
        draw_sitting_legs(sprite, desk_row, color, false);
    }
}

fn draw_head(sprite: &mut Sprite, center: usize, top: usize, color: Color, compact: bool) {
    if compact {
        sprite.put(top, center, '◯', color);
        return;
    }

    let left = center - 2;
    let right = center + 2;
    sprite.put(top, left, '╭', color);
    sprite.horizontal(top, left + 1, right - 1, '─', color);
    sprite.put(top, right, '╮', color);
    sprite.put(top + 1, left, '│', color);
    sprite.put(top + 1, right, '│', color);
    sprite.put(top + 2, left, '╰', color);
    sprite.horizontal(top + 2, left + 1, right - 1, '─', color);
    sprite.put(top + 2, right, '╯', color);
}

fn draw_compact_torso(sprite: &mut Sprite, center: usize, desk_row: usize, color: Color) {
    let shoulder_row = 1;
    sprite.put(shoulder_row, center - 4, '╭', color);
    sprite.horizontal(shoulder_row, center - 3, center + 3, '─', color);
    sprite.put(shoulder_row, center + 4, '╮', color);
    if desk_row > shoulder_row + 1 {
        sprite.vertical(center - 4, shoulder_row + 1, desk_row - 1, '│', color);
        sprite.vertical(center + 4, shoulder_row + 1, desk_row - 1, '│', color);
        for row in shoulder_row + 1..desk_row {
            sprite.horizontal(row, center - 3, center + 3, '░', color);
        }
    }
}

fn draw_torso(
    sprite: &mut Sprite,
    center: usize,
    shoulder_row: usize,
    desk_row: usize,
    color: Color,
) {
    let left = center - 4;
    let right = center + 4;
    sprite.put(shoulder_row, left - 1, '╭', color);
    sprite.horizontal(shoulder_row, left, right, '─', color);
    sprite.put(shoulder_row, right + 1, '╮', color);
    for row in shoulder_row + 1..desk_row {
        sprite.put(row, left, '│', color);
        sprite.put(row, right, '│', color);
        sprite.horizontal(row, left + 1, right - 1, '░', color);
    }
}

fn draw_arms(
    sprite: &mut Sprite,
    center: usize,
    shoulder_row: usize,
    desk_row: usize,
    color: Color,
) {
    let arm_row = desk_row - 1;
    if arm_row <= shoulder_row {
        draw_sleeves(sprite, center, arm_row, color);
        return;
    }

    for (step, row) in (shoulder_row + 1..arm_row).enumerate() {
        let outside = 6 + step * 2;
        sprite.put(row, center - outside, '╲', color);
        sprite.put(row, center - 4, '│', color);
        sprite.horizontal(row, center - outside + 1, center - 5, '░', color);

        sprite.put(row, center + outside, '╱', color);
        sprite.put(row, center + 4, '│', color);
        sprite.horizontal(row, center + 5, center + outside - 1, '░', color);
    }
    draw_sleeves(sprite, center, arm_row, color);
}

fn draw_sleeves(sprite: &mut Sprite, center: usize, row: usize, color: Color) {
    sprite.put(row, center - 10, '╰', color);
    sprite.horizontal(row, center - 9, center - 5, '▒', color);
    sprite.put(row, center - 4, '╯', color);
    sprite.put(row, center + 4, '╰', color);
    sprite.horizontal(row, center + 5, center + 9, '▒', color);
    sprite.put(row, center + 10, '╯', color);
}

fn draw_standing_legs(sprite: &mut Sprite, desk_row: usize, color: Color, compact: bool) {
    let center = sprite.center;
    let floor = sprite.height() - 1;
    if compact {
        let hip_row = desk_row + 1;
        sprite.put(hip_row, center - 4, '╭', color);
        sprite.horizontal(hip_row, center - 3, center + 3, '─', color);
        sprite.put(hip_row, center + 4, '╮', color);
        let ankle_row = floor - 1;
        for row in hip_row + 1..ankle_row {
            draw_pant_legs(sprite, center, row, row == ankle_row - 2, color, 4);
        }
        draw_compact_ankles(sprite, center, ankle_row, color, 4);
        draw_compact_shoes(sprite, center, floor, 6, 1, color);
        return;
    }

    let hip_row = desk_row + 1;
    sprite.put(hip_row, center - 6, '╭', color);
    sprite.horizontal(hip_row, center - 5, center + 5, '─', color);
    sprite.put(hip_row, center + 6, '╮', color);
    let knee_row = floor - 6;
    let cuff_row = floor - 3;
    for row in hip_row + 1..cuff_row {
        draw_pant_legs(sprite, center, row, row == knee_row, color, 6);
    }
    draw_cuffs(sprite, center, cuff_row, color);
    draw_full_ankles(sprite, center, cuff_row + 1, color, 6);
    draw_shoes(sprite, center, floor - 1, floor, 8, 2, color);
}

fn draw_sitting_legs(sprite: &mut Sprite, desk_row: usize, color: Color, compact: bool) {
    let center = sprite.center;
    let floor = sprite.height() - 1;
    if compact {
        let hip_row = desk_row + 2;
        draw_sitting_thighs(sprite, center, hip_row, true, color);
        draw_compact_ankles(sprite, center, floor - 1, color, 8);
        draw_compact_shoes(sprite, center, floor, 10, 6, color);
        return;
    }

    let hip_row = desk_row + 4;
    draw_sitting_thighs(sprite, center, hip_row, false, color);
    draw_sitting_ankles(sprite, center, floor - 2, color);
    draw_shoes(sprite, center, floor - 1, floor, 10, 5, color);
}

fn draw_sitting_thighs(
    sprite: &mut Sprite,
    center: usize,
    top: usize,
    compact: bool,
    color: Color,
) {
    let (outer, inner) = if compact { (8, 4) } else { (8, 3) };
    sprite.put(top, center - outer, '╭', color);
    sprite.horizontal(top, center - outer + 1, center - inner - 1, '░', color);
    sprite.put(top, center - inner, '╮', color);
    sprite.put(top, center + inner, '╭', color);
    sprite.horizontal(top, center + inner + 1, center + outer - 1, '░', color);
    sprite.put(top, center + outer, '╮', color);

    if compact {
        return;
    }

    let next = top + 1;
    sprite.put(next, center - outer, '│', color);
    sprite.put(next, center - inner, '│', color);
    sprite.horizontal(next, center - outer + 1, center - inner - 1, '▒', color);
    sprite.put(next, center + inner, '│', color);
    sprite.put(next, center + outer, '│', color);
    sprite.horizontal(next, center + inner + 1, center + outer - 1, '▒', color);
}

fn draw_compact_ankles(sprite: &mut Sprite, center: usize, row: usize, color: Color, outer: usize) {
    let inner = outer - 2;
    for (outside, inside) in [
        (center - outer, center - inner),
        (center + inner, center + outer),
    ] {
        sprite.put(row, outside, '│', color);
        sprite.put(row, inside, '│', color);
        sprite.horizontal(
            row,
            outside.min(inside) + 1,
            outside.max(inside) - 1,
            '░',
            color,
        );
    }
}

fn draw_full_ankles(sprite: &mut Sprite, center: usize, row: usize, color: Color, outer: usize) {
    for (outside, inside) in [
        (center - outer, center - outer + 2),
        (center + outer - 2, center + outer),
    ] {
        sprite.put(row, outside, '│', color);
        sprite.horizontal(row, outside + 1, inside - 1, '░', color);
        sprite.put(row, inside, '│', color);
    }
}

fn draw_sitting_ankles(sprite: &mut Sprite, center: usize, row: usize, color: Color) {
    for (outside, inside) in [(center - 9, center - 6), (center + 6, center + 9)] {
        sprite.put(row, outside, '│', color);
        sprite.horizontal(row, outside + 1, inside - 1, '░', color);
        sprite.put(row, inside, '│', color);
    }
}

fn draw_pant_legs(
    sprite: &mut Sprite,
    center: usize,
    row: usize,
    knee: bool,
    color: Color,
    outer: usize,
) {
    let shade = if knee { '▒' } else { '░' };
    sprite.put(row, center - outer, '│', color);
    sprite.put(row, center - 1, '│', color);
    sprite.horizontal(row, center - outer + 1, center - 2, shade, color);
    sprite.put(row, center + 1, '│', color);
    sprite.put(row, center + outer, '│', color);
    sprite.horizontal(row, center + 2, center + outer - 1, shade, color);
}

fn draw_cuffs(sprite: &mut Sprite, center: usize, row: usize, color: Color) {
    sprite.put(row, center - 6, '╰', color);
    sprite.horizontal(row, center - 5, center - 2, '─', color);
    sprite.put(row, center - 1, '╯', color);
    sprite.put(row, center + 1, '╰', color);
    sprite.horizontal(row, center + 2, center + 5, '─', color);
    sprite.put(row, center + 6, '╯', color);
}

fn draw_compact_shoes(
    sprite: &mut Sprite,
    center: usize,
    row: usize,
    outer: usize,
    inner: usize,
    color: Color,
) {
    for (left, right) in [
        (center - outer, center - inner),
        (center + inner, center + outer),
    ] {
        sprite.put(row, left, '╰', color);
        sprite.horizontal(row, left + 1, right - 1, '━', color);
        sprite.put(row, right, '╯', color);
    }
}

fn draw_shoes(
    sprite: &mut Sprite,
    center: usize,
    top: usize,
    bottom: usize,
    outer: usize,
    inner: usize,
    color: Color,
) {
    for (left, right) in [
        (center - outer, center - inner),
        (center + inner, center + outer),
    ] {
        sprite.put(top, left, '╭', color);
        sprite.horizontal(top, left + 1, right - 1, '─', color);
        sprite.put(top, right, '╮', color);
        sprite.put(bottom, left, '╰', color);
        sprite.horizontal(bottom, left + 1, right - 1, '━', color);
        sprite.put(bottom, right, '╯', color);
    }
}

fn draw_eye(sprite: &mut Sprite, desk_row: usize, compact: bool) {
    let center = sprite.width().saturating_sub(14);
    let top = desk_row.saturating_sub(if compact { 3 } else { 5 });
    sprite.text(top, center - 1, "╲│╱", EYE_FLAME);
    sprite.text(top + 1, center - 1, "‹◉›", EYE_GOLD);
    if !compact {
        sprite.text(top + 2, center - 1, "╱│╲", EYE_FLAME);
    }
    let stem_top = top + if compact { 2 } else { 3 };
    if stem_top < desk_row {
        sprite.vertical(center, stem_top, desk_row - 1, '│', DESK_LIGHT);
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

    use super::{
        ART_WIDTH, COMPACT_HEIGHT, FULL_HEIGHT, Sprite, draw_eye, paint_workstation, render_posture,
    };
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
        assert!(sitting.contains("╭───╮"));
        assert!(sitting.contains("╭───────────────╮"));
        assert!(sitting.contains("‹◉›"));
        assert!(sitting.contains("╰━━━━╯"));
        assert!(standing.contains("░░░░"));
        assert!(standing.contains("▒▒▒▒"));
        assert!(standing.contains("╰━━━━━╯"));
        assert!(!sitting.contains("⣰"));
    }

    #[test]
    fn compact_scenes_keep_the_person_chair_and_eye_legible() {
        let sitting = render_scene_at(54, 9, Some(DeskPosition::Sitting), true);
        let standing = render_scene_at(54, 9, Some(DeskPosition::Standing), true);
        let threshold = render_scene_at(72, 17, Some(DeskPosition::Sitting), true);

        assert!(sitting.contains("◯"));
        assert!(sitting.contains("╭─────╮"));
        assert!(sitting.contains("╭───────╮"));
        assert!(sitting.contains("‹◉›"));
        assert!(sitting.contains("╰━━━╯"));
        assert_ne!(sitting, standing);
        assert!(threshold.contains("◯"));
        assert!(standing.contains("╰━━━━╯"));
        assert!(standing.contains("▒▒▒▒"));
    }

    #[test]
    fn eye_pupil_is_centered_on_the_mount_in_full_and_compact_art() {
        for (height, desk_row, compact) in [(FULL_HEIGHT, 9, false), (COMPACT_HEIGHT, 4, true)] {
            let mut sprite = Sprite::new(ART_WIDTH, height);
            draw_eye(&mut sprite, desk_row, compact);
            let center = sprite.width() - 14;
            let top = desk_row - if compact { 3 } else { 5 };
            let eye_row = top + 1;

            assert_eq!(sprite.cells[eye_row][center - 1].symbol, '‹');
            assert_eq!(sprite.cells[eye_row][center].symbol, '◉');
            assert_eq!(sprite.cells[eye_row][center + 1].symbol, '›');
            assert_eq!(sprite.cells[desk_row][center].symbol, '┻');
            assert_eq!(sprite.cells[desk_row - 1][center].symbol, '│');
        }
    }

    #[test]
    fn poses_are_centered_and_shoes_touch_the_ground() {
        let mut standing = Sprite::new(ART_WIDTH, FULL_HEIGHT);
        paint_workstation(&mut standing, Some(DeskPosition::Standing), true, false);
        let mut sitting = Sprite::new(ART_WIDTH, FULL_HEIGHT);
        paint_workstation(&mut sitting, Some(DeskPosition::Sitting), true, false);

        let center = standing.center;
        let standing_desk_row = standing
            .cells
            .iter()
            .position(|row| row.iter().any(|cell| cell.symbol == '┏'))
            .unwrap();
        let sitting_desk_row = sitting
            .cells
            .iter()
            .position(|row| row.iter().any(|cell| cell.symbol == '┏'))
            .unwrap();
        let desk_edges = standing.cells[standing_desk_row]
            .iter()
            .enumerate()
            .filter_map(|(column, cell)| matches!(cell.symbol, '┏' | '┓').then_some(column))
            .collect::<Vec<_>>();
        assert_eq!(desk_edges[0] + desk_edges[1], center * 2);
        assert!(standing_desk_row < sitting_desk_row);

        let floor = standing.height() - 1;
        for column in [center - 8, center + 2] {
            assert_eq!(standing.cells[floor][column].symbol, '╰');
        }
        for column in [center - 2, center + 8] {
            assert_eq!(standing.cells[floor][column].symbol, '╯');
        }

        let sitting_floor = sitting.height() - 1;
        for column in [center - 10, center + 5] {
            assert_eq!(sitting.cells[sitting_floor][column].symbol, '╰');
        }
        for column in [center - 5, center + 10] {
            assert_eq!(sitting.cells[sitting_floor][column].symbol, '╯');
        }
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
