use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::domain::DeskPosition;

const ART_WIDTH: usize = 47;
const FULL_HEIGHT: usize = 19;
const COMPACT_HEIGHT: usize = 9;

const DESK: Color = Color::Rgb(122, 142, 149);
const DESK_LIGHT: Color = Color::Rgb(158, 176, 182);
const PERSON_SITTING: Color = Color::Rgb(95, 194, 210);
const PERSON_STANDING: Color = Color::Rgb(106, 201, 145);
const EYE_FLAME: Color = Color::Rgb(255, 105, 47);
const EYE_GOLD: Color = Color::Rgb(255, 192, 71);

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

    fn centered_stencil(&mut self, row: usize, stencil: &str, color: Color) {
        let symbols = stencil.chars().collect::<Vec<_>>();
        let left = self.center.saturating_sub(symbols.len() / 2);
        for (offset, symbol) in symbols.into_iter().enumerate() {
            if symbol != ' ' {
                self.put(row, left + offset, symbol, color);
            }
        }
    }

    fn centered_line(&mut self, row: usize, line: &str, color: Color) {
        let symbols = line.chars().collect::<Vec<_>>();
        let left = self.center.saturating_sub(symbols.len() / 2);
        for (offset, symbol) in symbols.into_iter().enumerate() {
            self.put(row, left + offset, symbol, color);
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
    let render_area = Rect::new(
        area.x,
        area.y.saturating_add((area.height - height as u16) / 2),
        area.width,
        height as u16,
    );
    frame.render_widget(
        Paragraph::new(sprite.lines()).alignment(Alignment::Center),
        render_area,
    );
}

fn paint_workstation(
    sprite: &mut Sprite,
    position: Option<DeskPosition>,
    activity_active: bool,
    compact: bool,
) {
    let desk_row = match (position, compact) {
        (Some(DeskPosition::Standing), false) => 5,
        (Some(DeskPosition::Standing), true) => 3,
        (Some(DeskPosition::Sitting) | None, false) => 9,
        (Some(DeskPosition::Sitting) | None, true) => 4,
    };
    draw_desk(sprite, desk_row);
    if activity_active {
        match position {
            Some(DeskPosition::Sitting) => draw_person(sprite, desk_row, false, compact),
            Some(DeskPosition::Standing) => draw_person(sprite, desk_row, true, compact),
            None => draw_question(sprite, desk_row, compact),
        }
    } else if position.is_none() {
        draw_question(sprite, desk_row, compact);
    }

    if position == Some(DeskPosition::Sitting) {
        draw_chair(sprite, desk_row, compact);
    }
    draw_eye(sprite, desk_row, compact);
}

fn draw_desk(sprite: &mut Sprite, top: usize) {
    let left = 2;
    let right = sprite.width().saturating_sub(3);
    let floor = sprite.height().saturating_sub(1);
    let left_leg = 7;
    let right_leg = sprite.width().saturating_sub(8);

    sprite.horizontal(top, left, right, '━', DESK_LIGHT);
    sprite.horizontal(top + 1, left + 1, right - 1, '─', DESK);
    sprite.put(top, left, '┏', DESK_LIGHT);
    sprite.put(top, right, '┓', DESK_LIGHT);
    sprite.put(top, left_leg, '┳', DESK_LIGHT);
    sprite.put(top, right_leg, '┳', DESK_LIGHT);

    sprite.horizontal(floor, left + 3, right - 3, '━', DESK_LIGHT);
    for leg in [left_leg, right_leg] {
        sprite.vertical(leg, top + 1, floor.saturating_sub(1), '┃', DESK);
        sprite.put(floor, leg, '┻', DESK_LIGHT);
    }
}

fn draw_chair(sprite: &mut Sprite, desk_row: usize, compact: bool) {
    let center = sprite.center;
    let color = DESK;

    if compact {
        sprite.centered_stencil(desk_row + 1, "╭───────╮", color);
        sprite.centered_line(desk_row + 2, "│       │", color);
        sprite.centered_stencil(desk_row + 3, "╰───┬───╯", color);
        sprite.put(desk_row + 4, center, '┃', color);
        return;
    }

    sprite.centered_stencil(desk_row - 2, "╭─────────╮", color);
    for row in desk_row - 1..desk_row + 3 {
        sprite.centered_line(row, "│         │", color);
    }
    sprite.centered_stencil(desk_row + 3, "╰────┬────╯", color);
    sprite.vertical(center, desk_row + 4, sprite.height() - 3, '┃', color);
    sprite.centered_stencil(sprite.height() - 2, "╱━━━┻━━━╲", color);
}

fn draw_person(sprite: &mut Sprite, desk_row: usize, standing: bool, compact: bool) {
    let color = if standing {
        PERSON_STANDING
    } else {
        PERSON_SITTING
    };
    let stencils: &[(usize, &str)] = match (standing, compact) {
        (true, false) => &[
            (0, "╭───╮"),
            (1, "│   │"),
            (2, "╰┐ ┌╯"),
            (3, "╭───┘ └───╮"),
            (4, "╱ │       │ ╲"),
            (5, "╰─╯       ╰─╯"),
            (6, "│         │"),
            (7, "│         │"),
            (8, "│         │"),
            (9, "╰─┴─────┴─╯"),
            (10, "│ │ │ │"),
            (11, "│ │ │ │"),
            (12, "│ │ │ │"),
            (13, "│ │ │ │"),
            (14, "│ │ │ │"),
            (15, "╰─╯ ╰─╯"),
            (16, "││   ││"),
            (17, "╭────╮ ╭────╮"),
            (18, "╰━━━━╯ ╰━━━━╯"),
        ],
        (false, false) => &[
            (2, "╭───╮"),
            (3, "│   │"),
            (4, "╰┐ ┌╯"),
            (5, "╭───┘ └───╮"),
            (6, "╱ │       │ ╲"),
            (7, "╱             ╲"),
            (8, "│             │"),
            (9, "╰─╯           ╰─╯"),
            (12, "╭──╮         ╭──╮"),
            (13, "│  │         │  │"),
            (14, "│  │         │  │"),
            (15, "╰──╯         ╰──╯"),
            (16, "││           ││"),
            (17, "╭───╮         ╭───╮"),
            (18, "╰━━━╯         ╰━━━╯"),
        ],
        (true, true) => &[
            (0, "╭───╮"),
            (1, "│   │"),
            (2, "╰┐ ┌╯"),
            (3, "╰─╯     ╰─╯"),
            (4, "│         │"),
            (5, "│         │"),
            (6, "╰─┬───┬─╯"),
            (7, "││   ││"),
            (8, "╰━━╯ ╰━━╯"),
        ],
        (false, true) => &[
            (0, "◯"),
            (1, "╭───┘ └───╮"),
            (2, "╱ │     │ ╲"),
            (3, "│ │     │ │"),
            (4, "╰─╯     ╰─╯"),
            (6, "│   │       │   │"),
            (7, "││           ││"),
            (8, "╰━━╯   ╰━━╯"),
        ],
    };
    for &(row, stencil) in stencils {
        if standing || row == desk_row {
            sprite.centered_line(row, stencil, color);
        } else {
            sprite.centered_stencil(row, stencil, color);
        }
    }
}

fn draw_eye(sprite: &mut Sprite, desk_row: usize, compact: bool) {
    let center = sprite.width().saturating_sub(10);
    let top = desk_row.saturating_sub(if compact { 3 } else { 4 });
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
        ART_WIDTH, COMPACT_HEIGHT, FULL_HEIGHT, PERSON_SITTING, PERSON_STANDING, Sprite, draw_eye,
        paint_workstation, render_posture,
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
        assert!(sitting.contains("╭─────────╮"));
        assert!(sitting.contains("‹◉›"));
        assert!(sitting.contains("╰━━━╯"));
        assert!(sitting.contains("╭──╰────┬────╯──╮"));
        assert!(sitting.contains("│  │    ┃    │  │"));
        assert!(standing.contains("╭───╮"));
        assert!(standing.contains("│         │"));
        assert!(!standing.contains("╭─────╮"));
        assert!(standing.contains("╰━━━━╯"));
        assert!(!sitting.contains("⣰"));
    }

    #[test]
    fn compact_scenes_keep_the_person_chair_and_eye_legible() {
        let sitting = render_scene_at(54, 9, Some(DeskPosition::Sitting), true);
        let standing = render_scene_at(54, 9, Some(DeskPosition::Standing), true);
        let threshold = render_scene_at(72, 17, Some(DeskPosition::Sitting), true);

        assert!(sitting.contains("◯"));
        assert!(sitting.contains("╭───────╮"));
        assert!(sitting.contains("│   │       │   │"));
        assert!(sitting.contains("╰───┬───╯"));
        assert!(sitting.contains("‹◉›"));
        assert!(sitting.contains("╰━━╯"));
        assert_ne!(sitting, standing);
        assert!(threshold.contains("◯"));
        assert!(standing.contains("╭───╮"));
        assert!(standing.contains("╰━━╯"));
        assert!(standing.contains("│         │"));
    }

    #[test]
    fn eye_pupil_is_centered_on_the_mount_in_full_and_compact_art() {
        for (height, desk_row, compact) in [(FULL_HEIGHT, 9, false), (COMPACT_HEIGHT, 4, true)] {
            let mut sprite = Sprite::new(ART_WIDTH, height);
            draw_eye(&mut sprite, desk_row, compact);
            let center = sprite.width() - 10;
            let top = desk_row - if compact { 3 } else { 4 };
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
        assert_eq!(floor, sitting.height() - 1);
        assert_eq!(standing.cells[floor][7].symbol, '┻');
        assert_eq!(sitting.cells[floor][7].symbol, '┻');

        let person_rows = |sprite: &Sprite, color| {
            sprite
                .cells
                .iter()
                .enumerate()
                .filter_map(|(row, cells)| {
                    cells
                        .iter()
                        .any(|cell| cell.color == Some(color))
                        .then_some(row)
                })
                .collect::<Vec<_>>()
        };
        let standing_person_rows = person_rows(&standing, PERSON_STANDING);
        let sitting_person_rows = person_rows(&sitting, PERSON_SITTING);
        assert!(standing_person_rows.len() > sitting_person_rows.len());
        assert_eq!(standing_person_rows.first(), Some(&0));
        assert_eq!(sitting_person_rows.first(), Some(&2));
        assert_eq!(standing_person_rows.last(), Some(&floor));
        assert_eq!(sitting_person_rows.last(), Some(&floor));

        for (sprite, row) in [(&standing, 0), (&sitting, 2)] {
            let head_edges = sprite.cells[row]
                .iter()
                .enumerate()
                .filter_map(|(column, cell)| matches!(cell.symbol, '╭' | '╮').then_some(column))
                .collect::<Vec<_>>();
            assert_eq!(head_edges[0] + head_edges[1], center * 2);
        }
        for &row in &standing_person_rows {
            let columns = standing.cells[row]
                .iter()
                .enumerate()
                .filter_map(|(column, cell)| {
                    (cell.color == Some(PERSON_STANDING)).then_some(column)
                })
                .collect::<Vec<_>>();
            assert!(
                columns
                    .iter()
                    .all(|column| columns.contains(&(center * 2 - column)))
            );
        }

        for column in [center - 6, center + 1] {
            assert_eq!(standing.cells[floor][column].symbol, '╰');
        }
        for column in [center - 1, center + 6] {
            assert_eq!(standing.cells[floor][column].symbol, '╯');
        }

        let sitting_floor = sitting.height() - 1;
        for column in [center - 9, center + 5] {
            assert_eq!(sitting.cells[sitting_floor][column].symbol, '╰');
        }
        for column in [center - 5, center + 9] {
            assert_eq!(sitting.cells[sitting_floor][column].symbol, '╯');
        }
    }

    #[test]
    fn chair_and_standing_person_hide_the_desk_behind_them() {
        let mut empty_chair = Sprite::new(ART_WIDTH, FULL_HEIGHT);
        paint_workstation(&mut empty_chair, Some(DeskPosition::Sitting), false, false);
        let center = empty_chair.center;
        let desk_row = 9;

        assert_eq!(empty_chair.cells[desk_row][center - 6].symbol, '━');
        for row in desk_row - 1..desk_row + 3 {
            for column in center - 4..=center + 4 {
                assert_eq!(empty_chair.cells[row][column].symbol, ' ');
            }
        }
        assert_eq!(empty_chair.cells[desk_row][center - 5].symbol, '│');
        assert_eq!(empty_chair.cells[desk_row][center + 5].symbol, '│');

        let mut standing = Sprite::new(ART_WIDTH, FULL_HEIGHT);
        paint_workstation(&mut standing, Some(DeskPosition::Standing), true, false);
        let desk_front = 6;
        for column in center - 4..=center + 4 {
            assert_eq!(standing.cells[desk_front][column].symbol, ' ');
        }
        assert_eq!(standing.cells[desk_front][center - 5].symbol, '│');
        assert_eq!(standing.cells[desk_front][center + 5].symbol, '│');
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
