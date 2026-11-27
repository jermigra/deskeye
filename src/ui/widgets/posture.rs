use ratatui::{
    Frame,
    layout::Rect,
    style::Color,
    symbols::Marker,
    widgets::canvas::{Canvas, Circle, Context, Line as CanvasLine},
};

use crate::domain::DeskPosition;

const FLOOR_Y: f64 = 6.0;
const EYE_SCALE: f64 = 0.85;
const FLAME: [(f64, f64); 11] = [
    (0.0, -5.0),
    (-8.0, 0.0),
    (-9.0, 5.0),
    (-5.0, 3.0),
    (-5.0, 7.0),
    (0.0, 5.0),
    (4.0, 8.0),
    (5.0, 3.0),
    (9.0, 5.0),
    (8.0, 0.0),
    (0.0, -5.0),
];

struct Geometry {
    desk_y: f64,
    head_y: f64,
    hip_y: f64,
    back_bottom_y: f64,
}

impl Geometry {
    fn for_position(position: DeskPosition) -> Self {
        match position {
            DeskPosition::Sitting => Self {
                desk_y: 36.0,
                head_y: 54.0,
                hip_y: 28.0,
                back_bottom_y: 41.0,
            },
            DeskPosition::Standing => Self {
                desk_y: 50.0,
                head_y: 68.0,
                hip_y: 36.0,
                back_bottom_y: 36.0,
            },
        }
    }

    fn eye_center(&self) -> (f64, f64) {
        (70.0, self.desk_y + 10.0)
    }

    fn eye_point(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (center_x, center_y) = self.eye_center();
        (center_x + x * EYE_SCALE, center_y + y * EYE_SCALE)
    }

    fn back_outline(&self) -> [(f64, f64); 8] {
        [
            (48.0, self.head_y - 5.0),
            (48.0, self.head_y - 9.0),
            (39.0, self.head_y - 11.0),
            (42.0, self.back_bottom_y),
            (58.0, self.back_bottom_y),
            (61.0, self.head_y - 11.0),
            (52.0, self.head_y - 9.0),
            (52.0, self.head_y - 5.0),
        ]
    }

    fn eye_fixture(&self, side: f64) -> [(f64, f64); 3] {
        let (x, _) = self.eye_center();
        [
            (x, self.desk_y),
            self.eye_point((0.0, -7.0)),
            self.eye_point((side * 6.0, 0.0)),
        ]
    }

    fn pupil(&self) -> [(f64, f64); 25] {
        std::array::from_fn(|index| {
            let angle = (index % 24) as f64 * std::f64::consts::TAU / 24.0;
            self.eye_point((0.7 * angle.cos(), 2.4 * angle.sin()))
        })
    }
}

pub fn render_posture(
    frame: &mut Frame<'_>,
    area: Rect,
    position: Option<DeskPosition>,
    user_active: bool,
) {
    if area.is_empty() {
        return;
    }
    let (x_bounds, y_bounds) = posture_bounds(area);
    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .x_bounds(x_bounds)
        .y_bounds(y_bounds)
        .paint(|ctx| match position {
            Some(position) => paint_known_posture(ctx, position, user_active),
            None => {
                ctx.draw(&Circle {
                    x: 50.0,
                    y: 40.0,
                    radius: 16.0,
                    color: Color::Yellow,
                });
                draw_path(
                    ctx,
                    &[
                        (44.0, 46.0),
                        (47.0, 50.0),
                        (53.0, 50.0),
                        (56.0, 46.0),
                        (56.0, 43.0),
                        (50.0, 38.0),
                        (50.0, 35.0),
                    ],
                    Color::Yellow,
                );
            }
        });
    frame.render_widget(canvas, area);
}

fn posture_bounds(area: Rect) -> ([f64; 2], [f64; 2]) {
    let dot_width = (f64::from(area.width) * 2.0 - 1.0).max(1.0);
    let dot_height = (f64::from(area.height) * 4.0 - 1.0).max(1.0);
    let aspect = dot_width / dot_height;
    let width = 100.0_f64.max(80.0 * aspect);
    let height = 80.0_f64.max(100.0 / aspect);
    (
        [50.0 - width / 2.0, 50.0 + width / 2.0],
        [40.0 - height / 2.0, 40.0 + height / 2.0],
    )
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

fn paint_known_posture(ctx: &mut Context<'_>, position: DeskPosition, user_active: bool) {
    let pose = Geometry::for_position(position);
    let person_color = match position {
        DeskPosition::Sitting => Color::Cyan,
        DeskPosition::Standing => Color::Green,
    };
    draw_path(ctx, &[(10.0, FLOOR_Y), (94.0, FLOOR_Y)], Color::DarkGray);
    if user_active {
        for side in [-1.0, 1.0] {
            draw_path(
                ctx,
                &[
                    (50.0 + side * 10.0, pose.desk_y),
                    (50.0 + side * 34.0, pose.desk_y),
                    (50.0 + side * 34.0, pose.desk_y - 2.0),
                    (50.0 + side * 10.0, pose.desk_y - 2.0),
                ],
                Color::Gray,
            );
        }
    } else {
        draw_path(
            ctx,
            &[
                (16.0, pose.desk_y),
                (84.0, pose.desk_y),
                (84.0, pose.desk_y - 2.0),
                (16.0, pose.desk_y - 2.0),
                (16.0, pose.desk_y),
            ],
            Color::Gray,
        );
    }
    for x in [22.0, 78.0] {
        draw_path(ctx, &[(x, pose.desk_y - 2.0), (x, FLOOR_Y)], Color::Gray);
        draw_path(ctx, &[(x - 4.0, FLOOR_Y), (x + 4.0, FLOOR_Y)], Color::Gray);
    }
    ctx.layer();

    if user_active {
        ctx.draw(&Circle {
            x: 50.0,
            y: pose.head_y,
            radius: 5.0,
            color: person_color,
        });
        draw_path(ctx, &pose.back_outline(), person_color);
        let leg_top = if position == DeskPosition::Sitting {
            26.0
        } else {
            pose.hip_y
        };
        for side in [-1.0, 1.0] {
            draw_path(
                ctx,
                &[
                    (50.0 + side * 11.0, pose.head_y - 11.0),
                    (50.0 + side * 16.0, pose.desk_y + 2.0),
                    (50.0 + side * 8.0, pose.desk_y + 2.0),
                ],
                person_color,
            );
            draw_path(
                ctx,
                &[
                    (50.0 + side * 6.0, leg_top),
                    (50.0 + side * 8.0, FLOOR_Y),
                    (50.0 + side * 14.0, FLOOR_Y),
                ],
                person_color,
            );
        }
    }
    ctx.layer();
    if position == DeskPosition::Sitting {
        draw_path(
            ctx,
            &[
                (39.0, 26.0),
                (39.0, 37.0),
                (42.0, 40.0),
                (58.0, 40.0),
                (61.0, 37.0),
                (61.0, 26.0),
                (39.0, 26.0),
            ],
            Color::Gray,
        );
        draw_path(ctx, &[(50.0, 26.0), (50.0, FLOOR_Y)], Color::DarkGray);
        draw_path(ctx, &[(38.0, FLOOR_Y), (62.0, FLOOR_Y)], Color::DarkGray);
    }
    ctx.layer();
    for side in [-1.0, 1.0] {
        draw_path(ctx, &pose.eye_fixture(side), Color::Gray);
    }
    ctx.layer();
    draw_path(
        ctx,
        &FLAME.map(|point| pose.eye_point(point)),
        Color::Rgb(255, 90, 35),
    );
    ctx.layer();
    let eye = [
        (-6.0, 0.0),
        (-3.0, 3.0),
        (3.0, 3.0),
        (6.0, 0.0),
        (3.0, -3.0),
        (-3.0, -3.0),
        (-6.0, 0.0),
    ];
    draw_path(
        ctx,
        &eye.map(|point| pose.eye_point(point)),
        Color::Rgb(255, 179, 35),
    );
    draw_path(ctx, &pose.pupil(), Color::Rgb(255, 179, 35));
}
