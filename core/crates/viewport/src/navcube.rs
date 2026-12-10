//! The navigation cube in a viewport's top right corner: a cube turned with the view, its faces
//! labelled (Front, Top, ...), with the X, Y and Z axes standing out of the faces they point
//! through. Clicking a face or an axis turns the view to look at it; dragging on the cube orbits.

use glam::{Mat3, Vec2, Vec3};

use crate::camera::{AxisView, OrbitCamera};
use crate::hud::{Color, Hud, text_width};

/// The cube's half edge and its margin from the viewport's corner, in points.
const HALF: f32 = 21.0;
const MARGIN: f32 = 14.0;
/// How far the axes reach and their end circles' radius, in half edges.
const AXIS_REACH: f32 = 1.8;
const BALL: f32 = 0.34;

const AXIS_COLORS: [Color; 3] = [
    [0.85, 0.15, 0.2, 1.0],
    [0.3, 0.75, 0.15, 1.0],
    [0.15, 0.4, 0.95, 1.0],
];
const HOT: Color = [0.1, 0.33, 0.9, 0.95];

/// Each face: the view looking at it, and its own right and up directions seen from outside.
const FACES: [(AxisView, Vec3, Vec3); 6] = [
    (AxisView::Front, Vec3::X, Vec3::Y),
    (AxisView::Back, Vec3::NEG_X, Vec3::Y),
    (AxisView::Right, Vec3::NEG_Z, Vec3::Y),
    (AxisView::Left, Vec3::Z, Vec3::Y),
    (AxisView::Top, Vec3::X, Vec3::NEG_Z),
    (AxisView::Bottom, Vec3::X, Vec3::Z),
];
/// The positive axes and the views looking down them.
const AXES: [(AxisView, &str); 3] = [
    (AxisView::Right, "X"),
    (AxisView::Top, "Y"),
    (AxisView::Front, "Z"),
];

/// The cube as one view shows it.
pub(crate) struct NavCube {
    pub(crate) centre: Vec2,
    /// Half an edge, in pixels.
    pub(crate) half: f32,
    /// World to view directions.
    rotation: Mat3,
}

impl NavCube {
    /// The cube for `camera` in a viewport `size` pixels large, at `scale` pixels per point.
    pub fn new(camera: &OrbitCamera, size: Vec2, scale: f32) -> Self {
        let half = HALF * scale;
        let reach = (AXIS_REACH + BALL) * half;
        Self {
            centre: Vec2::new(size.x - MARGIN * scale - reach, MARGIN * scale + reach),
            half,
            rotation: Mat3::from_mat4(camera.view()),
        }
    }

    /// A point in cube units (faces at ±1) on screen, and its depth (larger is nearer).
    fn project(&self, point: Vec3) -> (Vec2, f32) {
        let view = self.rotation * point;
        (self.centre + Vec2::new(view.x, -view.y) * self.half, view.z)
    }

    /// Whether `pixel` is over the cube or its axes, where the cube takes the pointer.
    pub fn contains(&self, pixel: Vec2) -> bool {
        pixel.distance(self.centre) <= (AXIS_REACH + BALL) * self.half
    }

    fn face_corners(normal: Vec3, right: Vec3, up: Vec3) -> [Vec3; 4] {
        [
            normal - right - up,
            normal + right - up,
            normal + right + up,
            normal - right + up,
        ]
    }

    /// The face or axis end under `pixel`, nearest first.
    pub fn view_at(&self, pixel: Vec2) -> Option<AxisView> {
        let mut hits: Vec<(f32, AxisView)> = Vec::new();
        for &(view, right, up) in &FACES {
            let normal = view.direction();
            if (self.rotation * normal).z <= 0.0 {
                continue;
            }
            let corners = Self::face_corners(normal, right, up).map(|c| self.project(c).0);
            if inside(&corners, pixel) {
                hits.push((self.project(normal).1, view));
            }
        }
        for &(view, _) in &AXES {
            let (at, depth) = self.project(view.direction() * AXIS_REACH);
            if self.axis_alpha(view) > 0.5 && at.distance(pixel) <= BALL * self.half {
                hits.push((depth + 1.0, view));
            }
        }
        hits.into_iter()
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, view)| view)
    }

    /// How visible an axis is: those pointing almost straight at or away from the viewer fade
    /// out, rather than sit on the face label in the middle.
    fn axis_alpha(&self, view: AxisView) -> f32 {
        let towards = (self.rotation * view.direction()).z.abs();
        1.0 - ((towards - 0.85) / 0.13).clamp(0.0, 1.0)
    }

    /// Draws the cube, `hot` (the face or axis under the pointer) highlighted.
    pub fn draw(&self, hud: &mut Hud, hot: Option<AxisView>) {
        // Back to front: the faces facing away aren't drawn, the axes sort among the rest.
        enum Item {
            Face(AxisView, Vec3, Vec3),
            Axis(usize),
        }
        let mut items: Vec<(f32, Item)> = Vec::new();
        for &(view, right, up) in &FACES {
            let facing = (self.rotation * view.direction()).z;
            if facing > 0.0 {
                items.push((facing, Item::Face(view, right, up)));
            }
        }
        for (axis, (view, _)) in AXES.iter().enumerate() {
            let depth = self.project(view.direction() * AXIS_REACH).1;
            items.push((depth, Item::Axis(axis)));
        }
        items.sort_by(|a, b| a.0.total_cmp(&b.0));

        let outline = (self.half * 0.05).max(1.0);
        for (depth, item) in items {
            match item {
                Item::Face(view, right, up) => {
                    let normal = view.direction();
                    let corners = Self::face_corners(normal, right, up).map(|c| self.project(c).0);
                    // Faces turned towards the viewer are lighter.
                    let shade = 0.035 + 0.06 * depth;
                    let fill = if hot == Some(view) {
                        HOT
                    } else {
                        [shade, shade, shade * 1.08, 0.92]
                    };
                    hud.polygon(&corners, fill);
                    let mut loop_ = corners.to_vec();
                    loop_.push(corners[0]);
                    hud.polyline(&loop_, outline, [0.2, 0.2, 0.22, 0.95]);
                    // The label lies on the face, turning with it.
                    let name = view.name().to_uppercase();
                    let height =
                        (self.half * 0.38).min(self.half * 1.6 / (text_width(&name, 1.0)).max(1.0));
                    let text = if hot == Some(view) {
                        [1.0, 1.0, 1.0, 1.0]
                    } else {
                        [0.62, 0.62, 0.64, depth.clamp(0.25, 1.0)]
                    };
                    hud.text_with(&name, height, text, |offset| {
                        let local = offset / self.half;
                        self.project(normal + right * local.x - up * local.y).0
                    });
                }
                Item::Axis(axis) => {
                    let (view, label) = AXES[axis];
                    let alpha = self.axis_alpha(view);
                    if alpha < 0.05 {
                        continue;
                    }
                    let fade = |mut color: Color| {
                        color[3] *= alpha;
                        color
                    };
                    let direction = view.direction();
                    let (from, _) = self.project(direction);
                    let (to, _) = self.project(direction * AXIS_REACH);
                    let color = fade(AXIS_COLORS[axis]);
                    hud.line(from, to, (self.half * 0.08).max(1.5), color);
                    let ball = if hot == Some(view) { HOT } else { color };
                    hud.circle(to, BALL * self.half, fade(ball));
                    hud.text(
                        label,
                        to,
                        BALL * self.half * 1.05,
                        fade([0.02, 0.02, 0.02, 1.0]),
                    );
                }
            }
        }
    }
}

/// Whether `pixel` is inside the convex polygon `corners`, in either winding.
fn inside(corners: &[Vec2], pixel: Vec2) -> bool {
    let mut sign = 0.0f32;
    for i in 0..corners.len() {
        let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
        let cross = (b - a).perp_dot(pixel - a);
        if cross.abs() < 1e-6 {
            continue;
        }
        if sign != 0.0 && cross.signum() != sign {
            return false;
        }
        sign = cross.signum();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Vec2 = Vec2::new(800.0, 600.0);

    #[test]
    fn the_face_in_the_middle_is_the_one_looked_at() {
        for view in AxisView::ALL {
            let mut camera = OrbitCamera::default();
            camera.look_from(view);
            let cube = NavCube::new(&camera, SIZE, 1.0);
            assert!(cube.contains(cube.centre));
            // Just off the axis ball that may sit in the middle.
            let off = cube.centre + Vec2::new(0.6, 0.6) * cube.half;
            assert_eq!(cube.view_at(off), Some(view), "{view:?}");
        }
    }

    #[test]
    fn it_sits_in_the_top_right_corner() {
        let cube = NavCube::new(&OrbitCamera::default(), SIZE, 2.0);
        assert!(cube.centre.x > SIZE.x * 0.75 && cube.centre.y < SIZE.y * 0.25);
        assert!(!cube.contains(Vec2::new(10.0, 10.0)));
        let mut hud = Hud::new(SIZE);
        cube.draw(&mut hud, Some(AxisView::Front));
        assert!(!hud.vertices.is_empty());
    }

    #[test]
    fn clicking_an_axis_end_looks_down_it() {
        let camera = OrbitCamera::default();
        let cube = NavCube::new(&camera, SIZE, 1.0);
        let (x_end, _) = cube.project(Vec3::X * AXIS_REACH);
        assert_eq!(cube.view_at(x_end), Some(AxisView::Right));
    }
}
