use ratatui::{
    Frame,
    layout::Rect,
    style::Color,
    symbols::Marker,
    widgets::canvas::{Canvas, Circle, Context, Line as CanvasLine},
};

use crate::domain::DeskPosition;

const FLOOR_Y: f64 = 8.0;
const CENTER_X: f64 = 58.0;
const WORLD_WIDTH: f64 = 120.0;
const WORLD_HEIGHT: f64 = 100.0;
const COLOR_METAL: Color = Color::Rgb(101, 120, 128);
const COLOR_EDGE: Color = Color::Rgb(137, 157, 163);
const COLOR_DETAIL: Color = Color::Rgb(74, 94, 102);
const COLOR_WARM: Color = Color::Rgb(255, 105, 47);
const COLOR_EYE: Color = Color::Rgb(255, 192, 71);
const COLOR_PUPIL: Color = Color::Rgb(46, 33, 31);

const FLAME: [(f64, f64); 15] = [
    (0.0, 9.0),
    (-2.0, 5.0),
    (-8.0, 8.0),
    (-7.0, 3.0),
    (-12.0, 0.0),
    (-7.0, -4.0),
    (-5.0, -8.0),
    (0.0, -5.0),
    (4.0, -9.0),
    (6.0, -4.0),
    (12.0, 0.0),
    (7.0, 3.0),
    (9.0, 7.0),
    (2.0, 5.0),
    (0.0, 9.0),
];

struct SceneGeometry {
    desk_y: f64,
    head_y: f64,
    shoulder_y: f64,
    hip_y: f64,
    knee_y: f64,
}

impl SceneGeometry {
    fn for_position(position: Option<DeskPosition>) -> Self {
        match position {
            Some(DeskPosition::Sitting) => Self {
                desk_y: 47.0,
                head_y: 71.0,
                shoulder_y: 59.0,
                hip_y: 43.0,
                knee_y: 27.0,
            },
            Some(DeskPosition::Standing) => Self {
                desk_y: 59.0,
                head_y: 83.0,
                shoulder_y: 71.0,
                hip_y: 46.0,
                knee_y: 28.0,
            },
            None => Self {
                desk_y: 53.0,
                head_y: 0.0,
                shoulder_y: 0.0,
                hip_y: 0.0,
                knee_y: 0.0,
            },
        }
    }

    fn eye_center(&self) -> (f64, f64) {
        (88.0, self.desk_y + 21.0)
    }
}

pub fn render_posture(
    frame: &mut Frame<'_>,
    area: Rect,
    position: Option<DeskPosition>,
    activity_active: bool,
) {
    if area.is_empty() {
        return;
    }
    let (x_bounds, y_bounds) = posture_bounds(area);
    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .x_bounds(x_bounds)
        .y_bounds(y_bounds)
        .paint(|ctx| paint_workstation(ctx, position, activity_active));
    frame.render_widget(canvas, area);
}

fn posture_bounds(area: Rect) -> ([f64; 2], [f64; 2]) {
    let dot_width = (f64::from(area.width) * 2.0 - 1.0).max(1.0);
    let dot_height = (f64::from(area.height) * 4.0 - 1.0).max(1.0);
    let aspect = dot_width / dot_height;
    let world_aspect = WORLD_WIDTH / WORLD_HEIGHT;
    let (width, height) = if aspect >= world_aspect {
        (WORLD_HEIGHT * aspect, WORLD_HEIGHT)
    } else {
        (WORLD_WIDTH, WORLD_WIDTH / aspect)
    };
    (
        [CENTER_X - width / 2.0, CENTER_X + width / 2.0],
        [
            WORLD_HEIGHT / 2.0 - height / 2.0,
            WORLD_HEIGHT / 2.0 + height / 2.0,
        ],
    )
}

fn paint_workstation(ctx: &mut Context<'_>, position: Option<DeskPosition>, activity_active: bool) {
    let pose = SceneGeometry::for_position(position);
    let person_color = match position {
        Some(DeskPosition::Sitting) => Color::Rgb(93, 192, 207),
        Some(DeskPosition::Standing) => Color::Rgb(106, 201, 145),
        None => COLOR_EYE,
    };

    draw_path(ctx, &[(5.0, FLOOR_Y), (115.0, FLOOR_Y)], COLOR_DETAIL);
    draw_desk_supports(ctx, &pose);
    if position == Some(DeskPosition::Sitting) {
        draw_chair(ctx);
    }
    if activity_active && position.is_some() {
        draw_person(
            ctx,
            &pose,
            person_color,
            position == Some(DeskPosition::Sitting),
        );
    }
    draw_desktop(ctx, &pose);
    draw_eye_fixture(ctx, &pose);

    if activity_active && position.is_some() {
        draw_arms_and_desk_items(ctx, &pose, person_color);
    }
    if position.is_none() {
        draw_position_question(ctx, &pose);
    }
}

fn draw_desk_supports(ctx: &mut Context<'_>, pose: &SceneGeometry) {
    for x in [29.0, 91.0] {
        draw_path(
            ctx,
            &[(x - 4.0, pose.desk_y - 2.0), (x + 4.0, FLOOR_Y)],
            COLOR_METAL,
        );
        draw_path(
            ctx,
            &[(x + 4.0, pose.desk_y - 2.0), (x - 4.0, FLOOR_Y)],
            COLOR_METAL,
        );
        draw_path(
            ctx,
            &[(x - 2.0, pose.desk_y - 3.0), (x - 2.0, FLOOR_Y + 1.0)],
            COLOR_EDGE,
        );
        draw_path(
            ctx,
            &[(x + 2.0, pose.desk_y - 3.0), (x + 2.0, FLOOR_Y + 1.0)],
            COLOR_EDGE,
        );
        draw_path(ctx, &[(x - 7.0, FLOOR_Y), (x + 7.0, FLOOR_Y)], COLOR_EDGE);

        let halfway = FLOOR_Y + (pose.desk_y - FLOOR_Y) * 0.48;
        draw_path(ctx, &[(x - 2.0, halfway), (x + 2.0, halfway)], COLOR_DETAIL);
    }
}

fn draw_desktop(ctx: &mut Context<'_>, pose: &SceneGeometry) {
    let y = pose.desk_y;
    draw_path(
        ctx,
        &[
            (13.0, y + 2.0),
            (96.0, y + 2.0),
            (107.0, y),
            (23.0, y),
            (13.0, y + 2.0),
        ],
        COLOR_EDGE,
    );
    draw_path(
        ctx,
        &[
            (13.0, y + 2.0),
            (96.0, y + 2.0),
            (96.0, y - 1.0),
            (13.0, y - 1.0),
            (13.0, y + 2.0),
        ],
        COLOR_METAL,
    );
    draw_path(ctx, &[(18.0, y + 1.0), (94.0, y + 1.0)], COLOR_EDGE);
    draw_path(
        ctx,
        &[
            (96.0, y + 2.0),
            (107.0, y),
            (107.0, y - 3.0),
            (96.0, y - 1.0),
        ],
        COLOR_METAL,
    );

    // A small height-control pad makes the adjustable frame legible at a glance.
    draw_path(
        ctx,
        &[
            (99.0, y - 2.0),
            (105.0, y - 2.0),
            (105.0, y - 6.0),
            (99.0, y - 6.0),
            (99.0, y - 2.0),
        ],
        COLOR_DETAIL,
    );
    draw_path(
        ctx,
        &[(100.5, y - 3.0), (102.0, y - 4.0), (103.5, y - 3.0)],
        COLOR_EDGE,
    );
    draw_path(
        ctx,
        &[(100.5, y - 5.0), (102.0, y - 4.0), (103.5, y - 5.0)],
        COLOR_EDGE,
    );
}

fn draw_chair(ctx: &mut Context<'_>) {
    draw_path(
        ctx,
        &[
            (44.0, 31.0),
            (43.0, 42.0),
            (46.0, 48.0),
            (70.0, 48.0),
            (73.0, 42.0),
            (72.0, 31.0),
            (69.0, 29.0),
            (47.0, 29.0),
            (44.0, 31.0),
        ],
        COLOR_METAL,
    );
    draw_path(ctx, &[(46.0, 39.0), (70.0, 39.0)], COLOR_DETAIL);
    draw_path(ctx, &[(46.0, 35.0), (70.0, 35.0)], COLOR_DETAIL);

    draw_path(
        ctx,
        &[
            (42.0, 28.0),
            (47.0, 32.0),
            (69.0, 32.0),
            (74.0, 28.0),
            (71.0, 26.0),
            (45.0, 26.0),
            (42.0, 28.0),
        ],
        COLOR_EDGE,
    );
    draw_path(ctx, &[(58.0, 26.0), (58.0, 15.0)], COLOR_METAL);
    draw_path(ctx, &[(58.0, 15.0), (44.0, 10.0)], COLOR_METAL);
    draw_path(ctx, &[(58.0, 15.0), (72.0, 10.0)], COLOR_METAL);
    draw_path(ctx, &[(58.0, 15.0), (58.0, FLOOR_Y + 0.5)], COLOR_METAL);
    for x in [42.0, 74.0] {
        draw_path(ctx, &[(x - 3.0, 9.0), (x + 3.0, 9.0)], COLOR_EDGE);
    }
    draw_path(ctx, &[(55.0, 9.0), (61.0, 9.0)], COLOR_EDGE);
}

fn draw_person(ctx: &mut Context<'_>, pose: &SceneGeometry, color: Color, sitting: bool) {
    let center = CENTER_X;
    ctx.draw(&Circle {
        x: center,
        y: pose.head_y,
        radius: 5.8,
        color,
    });

    // Hairline and neck give the rear-facing head a clear silhouette.
    draw_path(
        ctx,
        &[
            (center - 5.1, pose.head_y + 1.2),
            (center - 4.2, pose.head_y + 4.2),
            (center - 1.0, pose.head_y + 5.6),
            (center + 2.4, pose.head_y + 5.1),
            (center + 5.0, pose.head_y + 2.3),
        ],
        COLOR_DETAIL,
    );
    draw_path(
        ctx,
        &[
            (center - 2.5, pose.head_y - 5.2),
            (center - 2.5, pose.head_y - 9.2),
            (center + 2.5, pose.head_y - 9.2),
            (center + 2.5, pose.head_y - 5.2),
        ],
        color,
    );

    let shoulder = pose.shoulder_y;
    let hip = pose.hip_y;
    draw_path(
        ctx,
        &[
            (center - 3.0, shoulder + 1.0),
            (center - 8.0, shoulder),
            (center - 14.0, shoulder - 3.0),
            (center - 17.0, shoulder - 7.0),
            (center - 13.0, hip + 4.0),
            (center - 9.0, hip),
            (center + 9.0, hip),
            (center + 13.0, hip + 4.0),
            (center + 17.0, shoulder - 7.0),
            (center + 14.0, shoulder - 3.0),
            (center + 8.0, shoulder),
            (center + 3.0, shoulder + 1.0),
        ],
        color,
    );

    // A subtle center seam suggests a shaped jacket rather than a stick figure.
    draw_path(
        ctx,
        &[
            (center, shoulder - 2.0),
            (center - 1.5, shoulder - 8.0),
            (center, hip + 2.0),
        ],
        COLOR_DETAIL,
    );
    draw_legs(ctx, pose, color, sitting);
}

fn draw_legs(ctx: &mut Context<'_>, pose: &SceneGeometry, color: Color, sitting: bool) {
    let center = CENTER_X;
    if sitting {
        draw_path(
            ctx,
            &[
                (center - 8.0, pose.hip_y),
                (center - 12.0, pose.knee_y + 4.0),
                (center - 9.0, pose.knee_y),
                (center - 7.0, FLOOR_Y + 2.0),
                (center - 13.0, FLOOR_Y + 1.0),
            ],
            color,
        );
        draw_path(
            ctx,
            &[
                (center + 8.0, pose.hip_y),
                (center + 12.0, pose.knee_y + 4.0),
                (center + 9.0, pose.knee_y),
                (center + 7.0, FLOOR_Y + 2.0),
                (center + 13.0, FLOOR_Y + 1.0),
            ],
            color,
        );
        draw_path(
            ctx,
            &[(center - 14.0, FLOOR_Y), (center - 5.0, FLOOR_Y)],
            COLOR_EDGE,
        );
        draw_path(
            ctx,
            &[(center + 5.0, FLOOR_Y), (center + 14.0, FLOOR_Y)],
            COLOR_EDGE,
        );
    } else {
        for side in [-1.0, 1.0] {
            let hip_x = center + side * 6.0;
            let knee_x = center + side * 8.0;
            let ankle_x = center + side * 9.0;
            draw_path(
                ctx,
                &[
                    (hip_x, pose.hip_y),
                    (knee_x - side * 2.0, pose.knee_y + 3.0),
                    (knee_x, pose.knee_y),
                    (ankle_x, FLOOR_Y + 2.0),
                ],
                color,
            );
            draw_path(
                ctx,
                &[
                    (knee_x, pose.knee_y),
                    (ankle_x + side, FLOOR_Y + 2.0),
                    (ankle_x + side * 6.0, FLOOR_Y),
                ],
                color,
            );
            draw_path(
                ctx,
                &[(ankle_x + side, FLOOR_Y), (ankle_x + side * 7.0, FLOOR_Y)],
                COLOR_EDGE,
            );
        }
    }
}

fn draw_arms_and_desk_items(ctx: &mut Context<'_>, pose: &SceneGeometry, color: Color) {
    let shoulder = pose.shoulder_y;
    let desk = pose.desk_y;
    for side in [-1.0, 1.0] {
        let shoulder_x = CENTER_X + side * 15.0;
        let elbow_x = CENTER_X + side * 21.0;
        let wrist_x = CENTER_X + side * 12.0;
        draw_path(
            ctx,
            &[
                (shoulder_x, shoulder - 3.0),
                (elbow_x, desk + 7.0),
                (wrist_x, desk + 2.0),
            ],
            color,
        );
        draw_path(
            ctx,
            &[
                (elbow_x, desk + 7.0),
                (wrist_x, desk + 2.0),
                (CENTER_X + side * 8.0, desk + 1.0),
            ],
            color,
        );
        ctx.draw(&Circle {
            x: CENTER_X + side * 8.0,
            y: desk + 1.0,
            radius: 1.2,
            color,
        });
    }

    draw_path(
        ctx,
        &[
            (CENTER_X - 9.0, desk + 2.2),
            (CENTER_X + 8.0, desk + 2.2),
            (CENTER_X + 10.0, desk + 1.0),
            (CENTER_X - 7.0, desk + 1.0),
            (CENTER_X - 9.0, desk + 2.2),
        ],
        COLOR_EDGE,
    );
    for y_offset in [1.5, 1.9] {
        draw_path(
            ctx,
            &[
                (CENTER_X - 7.0, desk + y_offset),
                (CENTER_X + 7.0, desk + y_offset),
            ],
            COLOR_DETAIL,
        );
    }
    ctx.draw(&Circle {
        x: CENTER_X + 17.0,
        y: desk + 1.5,
        radius: 1.5,
        color: COLOR_EDGE,
    });
}

fn draw_eye_fixture(ctx: &mut Context<'_>, pose: &SceneGeometry) {
    let (center_x, center_y) = pose.eye_center();
    draw_path(
        ctx,
        &[
            (92.0, pose.desk_y),
            (92.0, center_y - 11.0),
            (center_x, center_y - 6.0),
        ],
        COLOR_METAL,
    );
    draw_path(
        ctx,
        &[
            (92.0, pose.desk_y),
            (84.0, center_y - 10.0),
            (center_x, center_y - 6.0),
        ],
        COLOR_METAL,
    );
    draw_path(
        ctx,
        &[(89.0, center_y - 6.0), (95.0, center_y - 6.0)],
        COLOR_EDGE,
    );

    draw_path(
        ctx,
        &FLAME.map(|(x, y)| (center_x + x, center_y + y)),
        COLOR_WARM,
    );
    draw_path(
        ctx,
        &[
            (center_x - 8.0, center_y),
            (center_x - 4.0, center_y + 3.0),
            (center_x, center_y + 4.0),
            (center_x + 4.0, center_y + 3.0),
            (center_x + 8.0, center_y),
            (center_x + 4.0, center_y - 3.0),
            (center_x, center_y - 4.0),
            (center_x - 4.0, center_y - 3.0),
            (center_x - 8.0, center_y),
        ],
        COLOR_EYE,
    );
    ctx.layer();
    ctx.draw(&Circle {
        x: center_x,
        y: center_y,
        radius: 2.0,
        color: COLOR_PUPIL,
    });
    draw_path(
        ctx,
        &[
            (center_x - 0.7, center_y - 2.0),
            (center_x - 0.9, center_y),
            (center_x, center_y + 2.0),
            (center_x + 0.9, center_y),
            (center_x + 0.7, center_y - 2.0),
        ],
        COLOR_EYE,
    );
}

fn draw_position_question(ctx: &mut Context<'_>, pose: &SceneGeometry) {
    let y = pose.desk_y + 13.0;
    draw_path(
        ctx,
        &[
            (CENTER_X - 2.5, y + 2.0),
            (CENTER_X - 1.5, y + 4.0),
            (CENTER_X + 1.5, y + 4.0),
            (CENTER_X + 2.5, y + 2.0),
            (CENTER_X + 2.5, y),
            (CENTER_X, y - 2.0),
            (CENTER_X, y - 4.0),
        ],
        COLOR_EYE,
    );
    ctx.draw(&Circle {
        x: CENTER_X,
        y: y - 7.0,
        radius: 0.8,
        color: COLOR_EYE,
    });
}

fn draw_path(ctx: &mut Context<'_>, points: &[(f64, f64)], color: Color) {
    for segment in points.windows(2) {
        ctx.draw(&CanvasLine {
            x1: segment[0].0,
            y1: segment[0].1,
            x2: segment[1].0,
            y2: segment[1].1,
            color,
        });
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};

    use super::render_posture;
    use crate::domain::DeskPosition;

    #[test]
    fn workstation_scene_renders_at_wide_compact_and_tiny_sizes() {
        for (width, height) in [(72, 20), (54, 10), (1, 1)] {
            let backend = TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| {
                    render_posture(frame, frame.area(), Some(DeskPosition::Sitting), true);
                    render_posture(frame, Rect::new(0, 0, 0, 0), None, false);
                })
                .unwrap();
        }
    }

    #[test]
    fn sitting_standing_away_and_unknown_scenes_are_distinct() {
        let sitting = render_scene(Some(DeskPosition::Sitting), true);
        let standing = render_scene(Some(DeskPosition::Standing), true);
        let away = render_scene(Some(DeskPosition::Sitting), false);
        let unknown = render_scene(None, false);

        assert_ne!(sitting, standing);
        assert_ne!(sitting, away);
        assert_ne!(away, unknown);
    }

    fn render_scene(position: Option<DeskPosition>, activity_active: bool) -> String {
        let mut terminal = Terminal::new(TestBackend::new(72, 20)).unwrap();
        terminal
            .draw(|frame| {
                render_posture(frame, frame.area(), position, activity_active);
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
}
