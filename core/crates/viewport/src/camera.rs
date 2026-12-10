//! The viewport camera: orbits a target point, +Y up (glTF's convention), in perspective or
//! orthographic. It can also stand for a camera of the scene, which may be rolled and have its
//! own clipping planes.

use std::f32::consts::FRAC_PI_2;

use glam::{EulerRot, Mat4, Quat, Vec2, Vec3, Vec4};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitCamera {
    pub target: Vec3,
    pub distance: f32,
    /// Radians around +Y; 0 looks along -Z (from the +Z side, the front of a glTF asset).
    pub yaw: f32,
    /// Radians above the horizon, up to straight down or up (top and bottom views).
    pub pitch: f32,
    /// Radians the camera turns anticlockwise about its view direction (so the scene shows turned
    /// clockwise): 0 for the viewport's
    /// own camera, whatever a scene camera has when looking through it. Orbiting levels it.
    pub roll: f32,
    /// Vertical field of view, radians. Orthographic views show as much at the target as a
    /// perspective view would: `2 · distance · tan(fov_y / 2)` tall.
    pub fov_y: f32,
    pub orthographic: bool,
    /// Near and far clipping distances, `None` to follow the orbit distance (a scene camera has
    /// its own; an infinite far plane is `f32::INFINITY`).
    pub clip: Option<(f32, f32)>,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            distance: 5.0,
            yaw: 0.6,
            pitch: 0.35,
            roll: 0.0,
            fov_y: 45f32.to_radians(),
            orthographic: false,
            clip: None,
        }
    }
}

/// Orbit and pan speed: radians and screen heights per pixel dragged.
const ORBIT_SPEED: f32 = 0.008;

/// A view along one of the world axes, as the navigation cube and the views menu pick them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisView {
    /// From +Z, glTF's front.
    Front,
    Back,
    /// From +X.
    Right,
    Left,
    /// From +Y, front at the bottom of the screen.
    Top,
    Bottom,
}

impl AxisView {
    pub const ALL: [AxisView; 6] = [
        AxisView::Front,
        AxisView::Back,
        AxisView::Right,
        AxisView::Left,
        AxisView::Top,
        AxisView::Bottom,
    ];

    /// Yaw and pitch looking from this side.
    pub fn angles(self) -> (f32, f32) {
        match self {
            AxisView::Front => (0.0, 0.0),
            AxisView::Back => (std::f32::consts::PI, 0.0),
            AxisView::Right => (FRAC_PI_2, 0.0),
            AxisView::Left => (-FRAC_PI_2, 0.0),
            AxisView::Top => (0.0, FRAC_PI_2),
            AxisView::Bottom => (0.0, -FRAC_PI_2),
        }
    }

    /// The unit vector from the target towards the eye.
    pub fn direction(self) -> Vec3 {
        match self {
            AxisView::Front => Vec3::Z,
            AxisView::Back => Vec3::NEG_Z,
            AxisView::Right => Vec3::X,
            AxisView::Left => Vec3::NEG_X,
            AxisView::Top => Vec3::Y,
            AxisView::Bottom => Vec3::NEG_Y,
        }
    }

    /// The view from the other side.
    pub fn opposite(self) -> Self {
        match self {
            AxisView::Front => AxisView::Back,
            AxisView::Back => AxisView::Front,
            AxisView::Right => AxisView::Left,
            AxisView::Left => AxisView::Right,
            AxisView::Top => AxisView::Bottom,
            AxisView::Bottom => AxisView::Top,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            AxisView::Front => "Front",
            AxisView::Back => "Back",
            AxisView::Right => "Right",
            AxisView::Left => "Left",
            AxisView::Top => "Top",
            AxisView::Bottom => "Bottom",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.name() == name)
    }
}

impl OrbitCamera {
    /// Looks from `view`'s side at the same target and distance, level.
    pub fn look_from(&mut self, view: AxisView) {
        (self.yaw, self.pitch) = view.angles();
        self.roll = 0.0;
    }

    /// The axis view this camera looks along, if it's one (within a tenth of a degree).
    pub fn axis_view(&self) -> Option<AxisView> {
        let back = self.back();
        AxisView::ALL
            .into_iter()
            .find(|view| back.dot(view.direction()) > 1.0 - 1e-6 && self.roll.abs() < 1e-4)
    }

    /// The screen's up direction in the world.
    pub fn up(&self) -> Vec3 {
        // The direction of increasing pitch: never parallel to the view, even straight down.
        let level = Vec3::new(
            -self.pitch.sin() * self.yaw.sin(),
            self.pitch.cos(),
            -self.pitch.sin() * self.yaw.cos(),
        );
        if self.roll == 0.0 {
            level
        } else {
            Quat::from_axis_angle(-self.back(), -self.roll) * level
        }
    }

    /// Unit vector from the target towards the eye.
    fn back(&self) -> Vec3 {
        Vec3::new(
            self.pitch.cos() * self.yaw.sin(),
            self.pitch.sin(),
            self.pitch.cos() * self.yaw.cos(),
        )
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.back() * self.distance
    }

    pub fn view(&self) -> Mat4 {
        look_at(self.eye(), self.target, self.up())
    }

    /// Half the height the view shows at the target (all of it, when orthographic).
    pub fn half_height(&self) -> f32 {
        self.distance * (self.fov_y * 0.5).tan()
    }

    /// Projection with depth in `[0, 1]` (WebGPU). Near and far follow the orbit distance unless
    /// `clip` sets them; orthographic views also see what's behind the eye, so the target's
    /// surroundings never clip however close the eye comes.
    pub fn projection(&self, aspect: f32) -> Mat4 {
        let aspect = aspect.max(1e-3);
        let far = self.distance * 200.0 + 100.0;
        let (near, far) = self.clip.unwrap_or(if self.orthographic {
            (-far, far)
        } else {
            ((self.distance * 0.005).max(1e-4), far)
        });
        if self.orthographic {
            let far = if far.is_finite() {
                far
            } else {
                self.distance * 200.0 + 100.0
            };
            let half = self.half_height();
            orthographic(half * aspect, half, near, far)
        } else if far.is_finite() {
            perspective(self.fov_y, aspect, near, far)
        } else {
            infinite_perspective(self.fov_y, aspect, near)
        }
    }

    /// Rotates around the target by a mouse drag of `dx`, `dy` pixels, levelling a rolled view.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.roll = 0.0;
        self.yaw -= dx * ORBIT_SPEED;
        self.pitch = (self.pitch + dy * ORBIT_SPEED).clamp(-FRAC_PI_2, FRAC_PI_2);
    }

    /// The camera's orientation: turns -Z to where it looks and +Y to the screen's up.
    pub fn orientation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, self.yaw, -self.pitch, self.roll)
    }

    /// Sets yaw, pitch and roll from an orientation (see [`OrbitCamera::orientation`]).
    pub fn set_orientation(&mut self, orientation: Quat) {
        let (yaw, pitch, roll) = orientation.normalize().to_euler(EulerRot::YXZ);
        (self.yaw, self.pitch, self.roll) = (yaw, -pitch, roll);
    }

    /// Arcball orbiting (ADR-0056): turns the scene about the target as if the pointer, moving
    /// from `from` to `to` (pixels in a view `size` big), dragged a ball filling the view. Near
    /// the middle that tumbles it freely; around the edge it rolls the view about its own axis.
    /// Nothing stays level: the roll it leaves is kept. Near the middle it turns as fast as the
    /// turntable [`OrbitCamera::orbit`].
    pub fn arcball(&mut self, from: Vec2, to: Vec2, size: Vec2) {
        let radius = (size.min_element() * 0.5).max(1.0);
        // On the ball, in view space (x right, y up, z towards the eye); outside it, on a
        // hyperbolic sheet that meets it smoothly (Holroyd), so the edge doesn't snap.
        let on_ball = |pixel: Vec2| {
            let v = Vec2::new(pixel.x - size.x * 0.5, size.y * 0.5 - pixel.y) / radius;
            let d2 = v.length_squared();
            let z = if d2 <= 0.5 {
                (1.0 - d2).sqrt()
            } else {
                0.5 / d2.sqrt()
            };
            Vec3::new(v.x, v.y, z).normalize()
        };
        let (a, b) = (on_ball(from), on_ball(to));
        if a.distance_squared(b) < 1e-12 {
            return;
        }
        let (axis, angle) = Quat::from_rotation_arc(a, b).to_axis_angle();
        // The scene turns by that much in view space, so the camera turns the other way.
        let turn = Quat::from_axis_angle(axis, angle * ORBIT_SPEED * radius);
        self.set_orientation(self.orientation() * turn.inverse());
    }

    /// Moves the target with the cursor: a drag of `dx`, `dy` pixels in a viewport `height`
    /// pixels tall moves the scene under the cursor by that much at the target's depth.
    pub fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let per_pixel = 2.0 * self.half_height() / height.max(1.0);
        let view = self.view();
        let right = view.row(0).truncate();
        let up = view.row(1).truncate();
        self.target += (-dx * right + dy * up) * per_pixel;
    }

    /// Moves closer (positive `steps`) or further away, by 10% per step.
    pub fn zoom(&mut self, steps: f32) {
        self.distance = (self.distance * 0.9f32.powf(steps)).clamp(1e-3, 1e7);
    }

    /// Centres the box `min`..`max` and backs off until it fits the view.
    pub fn frame(&mut self, min: Vec3, max: Vec3) {
        self.target = (min + max) * 0.5;
        let radius = ((max - min).length() * 0.5).max(1e-3);
        self.distance = radius / (self.fov_y * 0.5).sin() * 1.1;
    }
}

/// Right-handed view matrix looking from `eye` at `target`.
fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Mat4 {
    let f = (target - eye).normalize();
    let s = f.cross(up).normalize();
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

/// Right-handed orthographic projection with depth in `[0, 1]`, `half_width` × `half_height`
/// around the view direction.
fn orthographic(half_width: f32, half_height: f32, near: f32, far: f32) -> Mat4 {
    let r = 1.0 / (near - far);
    Mat4::from_cols(
        Vec4::new(1.0 / half_width, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 1.0 / half_height, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, 0.0),
        Vec4::new(0.0, 0.0, near * r, 1.0),
    )
}

/// Right-handed perspective projection with depth in `[0, 1]` and no far plane.
fn infinite_perspective(fov_y: f32, aspect: f32, near: f32) -> Mat4 {
    let h = 1.0 / (fov_y * 0.5).tan();
    Mat4::from_cols(
        Vec4::new(h / aspect, 0.0, 0.0, 0.0),
        Vec4::new(0.0, h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, -1.0, -1.0),
        Vec4::new(0.0, 0.0, -near, 0.0),
    )
}

/// Right-handed perspective projection with depth in `[0, 1]`.
fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let h = 1.0 / (fov_y * 0.5).tan();
    let r = far / (near - far);
    Mat4::from_cols(
        Vec4::new(h / aspect, 0.0, 0.0, 0.0),
        Vec4::new(0.0, h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * near, 0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_puts_the_box_in_view() {
        let mut camera = OrbitCamera::default();
        camera.frame(Vec3::new(9.0, -1.0, -1.0), Vec3::new(11.0, 1.0, 1.0));
        assert_eq!(camera.target, Vec3::new(10.0, 0.0, 0.0));
        let clip = camera.projection(1.0) * camera.view();
        for corner in [Vec3::new(9.0, -1.0, -1.0), Vec3::new(11.0, 1.0, 1.0)] {
            let ndc = clip.project_point3(corner);
            assert!(
                ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0 && (0.0..=1.0).contains(&ndc.z),
                "{ndc}"
            );
        }
    }

    #[test]
    fn the_orientation_agrees_with_yaw_pitch_and_roll() {
        let camera = OrbitCamera {
            yaw: 0.7,
            pitch: -0.4,
            roll: 0.3,
            ..OrbitCamera::default()
        };
        let q = camera.orientation();
        assert!((q * Vec3::Z).distance(camera.back()) < 1e-5);
        assert!((q * Vec3::Y).distance(camera.up()) < 1e-5);
        let mut again = OrbitCamera::default();
        again.set_orientation(q);
        assert!((again.yaw - 0.7).abs() < 1e-5);
        assert!((again.pitch + 0.4).abs() < 1e-5);
        assert!((again.roll - 0.3).abs() < 1e-5);
    }

    #[test]
    fn arcball_tumbles_in_the_middle_and_rolls_at_the_edge() {
        let size = Vec2::new(800.0, 600.0);
        let middle = size * 0.5;
        // From a level view, a small drag right from the middle turns like the turntable,
        // without rolling.
        let level = OrbitCamera {
            pitch: 0.0,
            ..OrbitCamera::default()
        };
        let (mut arcball, mut turntable) = (level, level);
        arcball.arcball(middle, middle + Vec2::new(10.0, 0.0), size);
        turntable.orbit(10.0, 0.0);
        assert!(arcball.eye().distance(turntable.eye()) < 1e-3);
        assert!(arcball.roll.abs() < 1e-4);
        // Dragging down about half a turn goes on over the top: it isn't stopped at straight
        // down, and leaves the view upside down.
        let mut over = OrbitCamera::default();
        for _ in 0..20 {
            over.arcball(middle, middle - Vec2::new(0.0, 20.0), size);
        }
        assert!(over.up().y < 0.0, "upside down: {}", over.up());
        // Around the edge, the view mostly rolls about its own axis: up turns much more than the
        // eye moves.
        let mut rolled = OrbitCamera::default();
        let (back, up) = (rolled.back(), rolled.up());
        // Two points as far from the middle, an eighth of a turn apart.
        let reach = size.y * 0.7;
        let right = middle + Vec2::new(reach, 0.0);
        let turned = middle + Vec2::new(1.0, 1.0).normalize() * reach;
        rolled.arcball(right, turned, size);
        let (moved, turned) = (
            rolled.back().angle_between(back),
            rolled.up().angle_between(up),
        );
        assert!(turned > 0.3 && moved < turned * 0.5, "{moved} {turned}");
        // Turntable orbiting levels it again.
        rolled.orbit(1.0, 0.0);
        assert_eq!(rolled.roll, 0.0);
    }

    #[test]
    fn axis_views_look_straight_along_the_axes() {
        for view in AxisView::ALL {
            let mut camera = OrbitCamera::default();
            camera.look_from(view);
            assert_eq!(camera.axis_view(), Some(view));
            let eye = camera.view().inverse().transform_point3(Vec3::ZERO);
            assert!((eye - camera.target).normalize().dot(view.direction()) > 0.9999);
            // The view matrix is a rotation: nothing degenerates straight up or down.
            assert!(camera.view().determinant().is_finite() && camera.view().determinant() > 0.5);
        }
        // From the top, the front (+Z) is at the bottom of the screen.
        let mut top = OrbitCamera::default();
        top.look_from(AxisView::Top);
        let clip = top.projection(1.0) * top.view();
        assert!(clip.project_point3(Vec3::new(0.0, 0.0, 1.0)).y < 0.0);
    }

    #[test]
    fn orthographic_views_keep_the_size_at_the_target() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..OrbitCamera::default()
        };
        let edge = Vec3::new(0.0, camera.half_height(), 0.0);
        let perspective = (camera.projection(1.0) * camera.view()).project_point3(edge);
        camera.orthographic = true;
        let orthographic = (camera.projection(1.0) * camera.view()).project_point3(edge);
        assert!((perspective.y - 1.0).abs() < 1e-4 && (orthographic.y - 1.0).abs() < 1e-4);
        // Nearer and further points project alike, and points behind the eye still show.
        let behind = Vec3::new(0.0, camera.half_height() * 0.5, camera.distance * 3.0);
        let ndc = (camera.projection(1.0) * camera.view()).project_point3(behind);
        assert!(
            (ndc.y - 0.5).abs() < 1e-4 && (0.0..=1.0).contains(&ndc.z),
            "{ndc}"
        );
    }

    #[test]
    fn rolling_turns_the_screen_up() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..OrbitCamera::default()
        };
        camera.roll = FRAC_PI_2;
        // Rolled anticlockwise a quarter turn, the world's up points right on screen.
        let clip = camera.projection(1.0) * camera.view();
        let up = clip.project_point3(Vec3::Y);
        assert!(up.x > 0.1 && up.y.abs() < 1e-4, "{up}");
        camera.orbit(1.0, 0.0);
        assert_eq!(camera.roll, 0.0);
    }

    #[test]
    fn pan_moves_the_target_sideways() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..OrbitCamera::default()
        };
        camera.pan(100.0, 0.0, 500.0);
        // Looking along -Z, dragging right moves the target to -X.
        assert!(
            camera.target.x < 0.0 && camera.target.y.abs() < 1e-6 && camera.target.z.abs() < 1e-6
        );
        let before = camera.distance;
        camera.zoom(1.0);
        assert!(camera.distance < before);
    }
}
