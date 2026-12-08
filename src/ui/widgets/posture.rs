use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::domain::DeskPosition;

const ART_WIDTH: usize = 47;
const MIN_WIDTH: u16 = 34;
const FULL_HEIGHT: usize = 19;
const COMPACT_HEIGHT: usize = 9;

const WOOD: Color = Color::Rgb(176, 113, 75);
const WOOD_LIGHT: Color = Color::Rgb(225, 170, 111);
const WOOD_SHADOW: Color = Color::Rgb(117, 73, 62);
const METAL: Color = Color::Rgb(76, 91, 117);
const METAL_LIGHT: Color = Color::Rgb(120, 143, 164);
const HAIR: Color = Color::Rgb(103, 65, 53);
const HAIR_LIGHT: Color = Color::Rgb(173, 110, 68);
const SKIN: Color = Color::Rgb(232, 173, 126);
const SWEATER: Color = Color::Rgb(58, 157, 151);
const SWEATER_LIGHT: Color = Color::Rgb(106, 203, 179);
const SWEATER_SHADOW: Color = Color::Rgb(42, 107, 119);
const TROUSERS: Color = Color::Rgb(47, 59, 87);
const TROUSERS_LIGHT: Color = Color::Rgb(72, 87, 120);
const SHOES: Color = Color::Rgb(166, 178, 194);
const SHOE_SOLES: Color = Color::Rgb(93, 110, 137);
const CHAIR: Color = Color::Rgb(88, 83, 141);
const CHAIR_LIGHT: Color = Color::Rgb(139, 127, 185);
const CHAIR_SHADOW: Color = Color::Rgb(57, 55, 96);
const EYE_FLAME: Color = Color::Rgb(230, 116, 56);
const EYE_GOLD: Color = Color::Rgb(255, 191, 73);
const EYE_LIGHT: Color = Color::Rgb(255, 224, 148);
const EYE_PUPIL: Color = Color::Rgb(66, 39, 49);
const BRASS: Color = Color::Rgb(184, 132, 65);

// Stencil spaces are transparent. Color keys are shared by both sprite sizes.
fn pixel_color(key: char) -> Option<Color> {
    Some(match key {
        ' ' => return None,
        'h' => HAIR,
        'H' => HAIR_LIGHT,
        's' => SKIN,
        't' => SWEATER,
        'T' => SWEATER_LIGHT,
        'd' => SWEATER_SHADOW,
        'c' => CHAIR,
        'C' => CHAIR_LIGHT,
        'v' => CHAIR_SHADOW,
        'f' => EYE_FLAME,
        'g' => EYE_GOLD,
        'G' => EYE_LIGHT,
        'k' => EYE_PUPIL,
        'b' => BRASS,
        _ => unreachable!("unknown pixel color: {key}"),
    })
}

struct Sprite {
    pixels: Vec<Vec<Option<Color>>>,
    center: usize,
}

impl Sprite {
    // Height is in terminal rows; drawing coordinates are in half-cell pixels.
    fn new(width: usize, height: usize) -> Self {
        Self {
            pixels: vec![vec![None; width]; height * 2],
            center: width / 2,
        }
    }

    fn height(&self) -> usize {
        self.pixels.len()
    }

    fn width(&self) -> usize {
        self.pixels.first().map_or(0, Vec::len)
    }

    fn put(&mut self, row: usize, column: usize, color: Color) {
        if let Some(pixel) = self
            .pixels
            .get_mut(row)
            .and_then(|line| line.get_mut(column))
        {
            *pixel = Some(color);
        }
    }

    fn rectangle(&mut self, top: usize, left: usize, width: usize, height: usize, color: Color) {
        for row in top..top + height {
            for column in left..left + width {
                self.put(row, column, color);
            }
        }
    }

    fn stencil(&mut self, top: usize, left: usize, rows: &[&str]) {
        for (y, row) in rows.iter().enumerate() {
            for (x, key) in row.chars().enumerate() {
                if let Some(color) = pixel_color(key) {
                    self.put(top + y, left + x, color);
                }
            }
        }
    }

    fn centered_stencil(&mut self, top: usize, rows: &[&str]) {
        let width = rows.iter().map(|row| row.len()).max().unwrap_or(0);
        self.stencil(top, self.center.saturating_sub(width / 2), rows);
    }

    fn lines(&self) -> Vec<Line<'static>> {
        self.pixels
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let mut spans = Vec::new();
                let mut text = String::new();
                let mut active_style = Style::default();
                for (&top, &bottom) in pair[0].iter().zip(&pair[1]) {
                    let (symbol, style) = half_block(top, bottom);
                    if style != active_style && !text.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut text), active_style));
                    }
                    active_style = style;
                    text.push(symbol);
                }
                if !text.is_empty() {
                    spans.push(Span::styled(text, active_style));
                }
                Line::from(spans)
            })
            .collect()
    }
}

fn half_block(top: Option<Color>, bottom: Option<Color>) -> (char, Style) {
    match (top, bottom) {
        (Some(top), Some(bottom)) if top == bottom => ('█', Style::default().fg(top)),
        (Some(top), Some(bottom)) => ('▀', Style::default().fg(top).bg(bottom)),
        (Some(top), None) => ('▀', Style::default().fg(top)),
        (None, Some(bottom)) => ('▄', Style::default().fg(bottom)),
        (None, None) => (' ', Style::default()),
    }
}

pub fn render_posture(
    frame: &mut Frame<'_>,
    area: Rect,
    position: Option<DeskPosition>,
    activity_active: bool,
) {
    if area.is_empty() || area.width < MIN_WIDTH || area.height < COMPACT_HEIGHT as u16 {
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

fn desk_top(position: Option<DeskPosition>, compact: bool) -> usize {
    match (position, compact) {
        (Some(DeskPosition::Standing), false) => 14,
        (Some(DeskPosition::Standing), true) => 8,
        (Some(DeskPosition::Sitting) | None, false) => 20,
        (Some(DeskPosition::Sitting) | None, true) => 10,
    }
}

fn paint_workstation(
    sprite: &mut Sprite,
    position: Option<DeskPosition>,
    activity_active: bool,
    compact: bool,
) {
    let top = desk_top(position, compact);
    draw_desk(sprite, top, compact);
    if activity_active && let Some(position) = position {
        draw_person(sprite, position == DeskPosition::Standing, compact);
    }
    // The chair and person are in the foreground, hiding the desk behind them.
    if position == Some(DeskPosition::Sitting) {
        draw_chair(sprite, top, compact);
    }
    draw_eye(sprite, top, compact);
    if position.is_none() {
        draw_question(sprite, top, compact);
    }
}

fn draw_desk(sprite: &mut Sprite, top: usize, compact: bool) {
    let right = sprite.width() - 3;
    let floor = sprite.height() - 1;
    let thickness = if compact { 2 } else { 3 };

    for leg in [5, right - 4] {
        sprite.rectangle(top + thickness, leg, 2, floor - top - thickness, METAL);
        sprite.rectangle(
            top + thickness,
            leg,
            1,
            floor - top - thickness,
            METAL_LIGHT,
        );
        sprite.rectangle(floor, leg - 2, 6, 1, METAL);
    }
    sprite.rectangle(top, 2, right - 1, thickness, WOOD);
    sprite.rectangle(top, 3, right - 3, 1, WOOD_LIGHT);
    sprite.rectangle(top + thickness - 1, 3, right - 3, 1, WOOD_SHADOW);
    if !compact {
        // A few restrained grain highlights keep the desktop from looking flat.
        sprite.rectangle(top + 1, 5, 4, 1, WOOD_LIGHT);
        sprite.rectangle(top + 1, right - 6, 3, 1, WOOD_SHADOW);
    }
}

fn draw_person(sprite: &mut Sprite, standing: bool, compact: bool) {
    let center = sprite.center;
    let floor = sprite.height() - 1;
    if compact {
        let head = if standing { 0 } else { 2 };
        sprite.centered_stencil(head, &[" HHHhh ", "HHhhhhh", " hhhhh ", "  sss  "]);
        sprite.centered_stencil(
            head + 4,
            &[
                "  TTsssdd  ",
                " TTTtttddd ",
                "TT ttttt dd",
                "TT ttttt dd",
                "ss ttttt ss",
            ],
        );
        sprite.rectangle(head + 9, center - 2, 5, 3, SWEATER);
        let legs = if standing {
            [center - 3, center + 1]
        } else {
            [center - 6, center + 5]
        };
        for left in legs {
            let top = if standing { 12 } else { 14 };
            sprite.rectangle(top, left, 2, floor - top, TROUSERS);
            sprite.rectangle(top, left, 1, floor - top, TROUSERS_LIGHT);
            sprite.rectangle(floor, left - 1, 4, 1, SHOES);
        }
        return;
    }

    let head = if standing { 0 } else { 6 };
    // Back of the head: warm hair highlights, a nape, and no facial features.
    sprite.centered_stencil(
        head,
        &[
            "  HHHHH  ",
            " HHHhhhh ",
            "HHhhhhhhh",
            "Hhhhhhhhh",
            "hhhhhhhhh",
            " hhhhhhh ",
            "  hhhhh  ",
            "   sss   ",
        ],
    );
    sprite.centered_stencil(
        head + 8,
        &[
            "    TTsssTT    ",
            "  TTTTTTTTTdd  ",
            " TTTtttttttddd ",
            "TTTtttttttttddd",
            "TTT ttttttt ddd",
            "TTT ttttttt ddd",
            "sss ttttttt sss",
        ],
    );
    sprite.rectangle(head + 15, center - 3, 7, 7, SWEATER);
    sprite.rectangle(head + 15, center + 3, 1, 7, SWEATER_SHADOW);
    sprite.rectangle(head + 22, center - 3, 7, 1, SWEATER_SHADOW);

    let legs = if standing {
        [center - 3, center + 1]
    } else {
        [center - 7, center + 5]
    };
    for left in legs {
        let top = if standing { 23 } else { 29 };
        sprite.rectangle(top, left, 3, floor - top - 1, TROUSERS);
        sprite.rectangle(top, left, 1, floor - top - 1, TROUSERS_LIGHT);
        sprite.rectangle(floor - 1, left - 1, 5, 1, SHOES);
        sprite.rectangle(floor, left - 1, 5, 1, SHOE_SOLES);
    }
}

fn draw_chair(sprite: &mut Sprite, top: usize, compact: bool) {
    let center = sprite.center;
    let floor = sprite.height() - 1;
    if compact {
        sprite.centered_stencil(
            top - 1,
            &[
                " CCCCCCC ",
                "Ccccccccv",
                "Ccccccccv",
                "Ccccccccv",
                " vvvvvvv ",
                "vvvvvvvvv",
            ],
        );
        sprite.rectangle(floor - 2, center, 1, 2, METAL_LIGHT);
        sprite.rectangle(floor, center - 3, 7, 1, METAL);
        return;
    }

    sprite.centered_stencil(top - 4, &["  CCCCCCC  ", " Ccccccccv "]);
    sprite.rectangle(top - 2, center - 5, 11, 10, CHAIR);
    sprite.rectangle(top - 2, center - 5, 1, 10, CHAIR_LIGHT);
    sprite.rectangle(top - 2, center + 4, 2, 10, CHAIR_SHADOW);
    sprite.rectangle(top, center - 3, 1, 6, CHAIR_LIGHT);
    sprite.centered_stencil(top + 8, &[" vvvvvvvvv "]);
    sprite.centered_stencil(top + 9, &["CCCCCCCCCCCCCCC", " vvvvvvvvvvvvv "]);
    sprite.rectangle(top + 11, center - 1, 3, floor - top - 12, METAL);
    sprite.rectangle(top + 11, center, 1, floor - top - 12, METAL_LIGHT);
    sprite.rectangle(floor - 1, center - 4, 9, 1, METAL_LIGHT);
    for left in [center - 5, center - 1, center + 3] {
        sprite.rectangle(floor, left, 3, 1, METAL);
    }
}

fn eye_center(sprite: &Sprite) -> usize {
    (sprite.center + 12).min(sprite.width() - 5)
}

fn draw_eye(sprite: &mut Sprite, desk_top: usize, compact: bool) {
    let center = eye_center(sprite);
    if compact {
        sprite.stencil(
            desk_top - 7,
            center - 2,
            &[
                " f f ", " ggg ", "gGkGg", " ggg ", "  b  ", "  b  ", " bbb ",
            ],
        );
    } else {
        sprite.stencil(
            desk_top - 10,
            center - 3,
            &[
                "   f   ", " f   f ", "  ggg  ", " gGkGg ", "gGGkGGg", " gGkGg ", "  fff  ",
                "   b   ", "   b   ", "  bbb  ",
            ],
        );
    }
}

fn draw_question(sprite: &mut Sprite, top: usize, compact: bool) {
    if compact {
        sprite.centered_stencil(top - 5, &["ggg", "  g", " gg", "   ", " g "]);
    } else {
        sprite.centered_stencil(
            top - 10,
            &[
                " ggg ", "g   g", "    g", "   g ", "  g  ", "     ", "  g  ",
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

    use super::*;

    fn scene(width: usize, position: Option<DeskPosition>, active: bool, compact: bool) -> Sprite {
        let mut sprite = Sprite::new(width, if compact { COMPACT_HEIGHT } else { FULL_HEIGHT });
        paint_workstation(&mut sprite, position, active, compact);
        sprite
    }

    fn render_at(area: Rect, position: Option<DeskPosition>, active: bool) -> Buffer {
        let mut terminal =
            Terminal::new(TestBackend::new(area.right() + 2, area.bottom() + 2)).unwrap();
        terminal
            .draw(|frame| render_posture(frame, area, position, active))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn half_blocks_preserve_both_pixel_colors_and_transparency() {
        for (top, bottom, symbol, fg, bg) in [
            (None, None, ' ', None, None),
            (Some(HAIR), None, '▀', Some(HAIR), None),
            (None, Some(SKIN), '▄', Some(SKIN), None),
            (Some(HAIR), Some(HAIR), '█', Some(HAIR), None),
            (Some(HAIR), Some(SKIN), '▀', Some(HAIR), Some(SKIN)),
        ] {
            let (actual_symbol, style) = half_block(top, bottom);
            assert_eq!(actual_symbol, symbol);
            assert_eq!(style.fg, fg);
            assert_eq!(style.bg, bg);
        }
    }

    #[test]
    fn sprite_lines_group_matching_styles_without_losing_pixels() {
        let mut sprite = Sprite::new(4, 1);
        sprite.rectangle(0, 0, 2, 1, HAIR);
        sprite.rectangle(1, 0, 2, 1, SKIN);
        sprite.put(1, 2, SWEATER);
        let lines = sprite.lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].spans.len(), 3);
        assert_eq!(
            lines[0].spans[0],
            Span::styled("▀▀", Style::default().fg(HAIR).bg(SKIN))
        );
        assert_eq!(
            lines[0].spans[1],
            Span::styled("▄", Style::default().fg(SWEATER))
        );
        assert_eq!(lines[0].spans[2], Span::raw(" "));
    }

    #[test]
    fn all_states_are_distinct_in_both_layouts() {
        for height in [COMPACT_HEIGHT, FULL_HEIGHT] {
            let area = Rect::new(0, 0, 54, height as u16);
            let scenes = [
                (Some(DeskPosition::Sitting), true),
                (Some(DeskPosition::Standing), true),
                (Some(DeskPosition::Sitting), false),
                (Some(DeskPosition::Standing), false),
                (None, false),
            ]
            .map(|(position, active)| render_at(area, position, active));
            for (index, scene) in scenes.iter().enumerate() {
                for other in &scenes[index + 1..] {
                    assert_ne!(scene, other);
                }
            }
            assert_eq!(render_at(area, None, true), render_at(area, None, false));
        }
    }

    #[test]
    fn eye_stays_above_and_connected_to_the_desktop_in_every_state() {
        for compact in [false, true] {
            for width in MIN_WIDTH as usize..=ART_WIDTH {
                for position in [
                    None,
                    Some(DeskPosition::Sitting),
                    Some(DeskPosition::Standing),
                ] {
                    for active in [false, true] {
                        let sprite = scene(width, position, active, compact);
                        let center = eye_center(&sprite);
                        let top = desk_top(position, compact);
                        let pupil = top - if compact { 5 } else { 6 };
                        assert_eq!(sprite.pixels[pupil][center], Some(EYE_PUPIL));
                        for pixel_row in &sprite.pixels[top - 3..top] {
                            assert_eq!(pixel_row[center], Some(BRASS));
                        }
                        for column in center - 1..=center + 1 {
                            assert_eq!(sprite.pixels[top - 1][column], Some(BRASS));
                            assert_eq!(sprite.pixels[top][column], Some(WOOD_LIGHT));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rear_view_has_hair_a_foreground_chair_and_grounded_shoes() {
        for compact in [false, true] {
            let sitting = scene(ART_WIDTH, Some(DeskPosition::Sitting), true, compact);
            let standing = scene(ART_WIDTH, Some(DeskPosition::Standing), true, compact);
            let center = sitting.center;
            let floor = sitting.height() - 1;
            let seated_head = if compact { 2 } else { 6 };
            assert_eq!(sitting.pixels[seated_head][center], Some(HAIR_LIGHT));
            assert_eq!(standing.pixels[0][center], Some(HAIR_LIGHT));
            let chair_row = desk_top(Some(DeskPosition::Sitting), compact) + 1;
            assert_eq!(sitting.pixels[chair_row][center], Some(CHAIR));
            assert_eq!(standing.pixels[chair_row][center], Some(SWEATER));
            assert!(
                desk_top(Some(DeskPosition::Standing), compact)
                    < desk_top(Some(DeskPosition::Sitting), compact)
            );
            for sprite in [&sitting, &standing] {
                let shoe_color = if compact { SHOES } else { SHOE_SOLES };
                assert!(sprite.pixels[floor][..center].contains(&Some(shoe_color)));
                assert!(sprite.pixels[floor][center + 1..].contains(&Some(shoe_color)));
                assert_eq!(sprite.pixels[floor][5], Some(METAL));
            }
        }
    }

    #[test]
    fn away_scenes_keep_furniture_and_eye_but_remove_the_person() {
        for compact in [false, true] {
            for position in [DeskPosition::Sitting, DeskPosition::Standing] {
                let sprite = scene(ART_WIDTH, Some(position), false, compact);
                let pixels = sprite.pixels.iter().flatten().copied().collect::<Vec<_>>();
                for color in [HAIR, HAIR_LIGHT, SKIN, SWEATER, TROUSERS, SHOES] {
                    assert!(!pixels.contains(&Some(color)));
                }
                assert_eq!(
                    pixels.contains(&Some(CHAIR)),
                    position == DeskPosition::Sitting
                );
                assert!(pixels.contains(&Some(EYE_PUPIL)));
                assert!(pixels.contains(&Some(WOOD_LIGHT)));
            }
        }
    }

    #[test]
    fn unknown_position_has_a_pixel_question_mark_above_the_desk() {
        for compact in [false, true] {
            let sprite = scene(ART_WIDTH, None, false, compact);
            let top = desk_top(None, compact) - if compact { 5 } else { 10 };
            assert_eq!(sprite.pixels[top][sprite.center], Some(EYE_GOLD));
            let dot = top + if compact { 4 } else { 6 };
            assert_eq!(sprite.pixels[dot][sprite.center], Some(EYE_GOLD));
            assert_eq!(sprite.pixels[dot - 1][sprite.center], None);
        }
    }

    #[test]
    fn art_is_centered_and_contained_at_layout_thresholds() {
        for (width, height) in [(34, 9), (35, 18), (47, 19), (54, 10), (72, 20)] {
            let area = Rect::new(3, 2, width, height);
            for position in [
                None,
                Some(DeskPosition::Sitting),
                Some(DeskPosition::Standing),
            ] {
                for active in [false, true] {
                    let rendered = render_at(area, position, active);
                    let compact = height < FULL_HEIGHT as u16;
                    let sprite = scene(ART_WIDTH.min(width as usize), position, active, compact);
                    let mut expected = Buffer::empty(rendered.area);
                    let sprite_height = (sprite.height() / 2) as u16;
                    let origin_x = area.x + width / 2 - sprite.width() as u16 / 2;
                    let origin_y = area.y + (height - sprite_height) / 2;
                    for (y, row) in sprite.pixels.as_chunks::<2>().0.iter().enumerate() {
                        for x in 0..sprite.width() {
                            let (symbol, style) = half_block(row[0][x], row[1][x]);
                            expected[(origin_x + x as u16, origin_y + y as u16)]
                                .set_char(symbol)
                                .set_style(style);
                        }
                    }
                    assert_eq!(rendered, expected);
                }
            }
        }
    }

    #[test]
    fn undersized_and_empty_areas_omit_the_art() {
        for (width, height) in [(0, 0), (1, 1), (33, 19), (47, 8)] {
            let buffer = render_at(
                Rect::new(2, 1, width, height),
                Some(DeskPosition::Sitting),
                true,
            );
            assert_eq!(buffer, Buffer::empty(buffer.area));
        }
    }
}
