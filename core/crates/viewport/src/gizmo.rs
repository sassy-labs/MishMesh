//! Transform gizmos: geometry, hit testing in screen space, and drag maths.
//!
//! The gizmo sits at the active node's world origin and keeps a constant size on screen. It has
//! three modes, which share one set of handle names:
//!
//! - **Translate** (world axes): axis arrows, plane squares (named by the axis they don't move
//!   along), and a centre handle that moves in the screen plane.
//! - **Rotate** (world axes): a ring around each axis, and an outer ring (the centre handle) that
//!   rotates about the view direction.
//! - **Scale** (the node's own axes, since glTF scale is per local axis): axis handles with cube
//!   tips, plane squares that scale both of their axes, and a centre cube that scales uniformly.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec2, Vec3};

use crate::camera::OrbitCamera;

/// A camera view of a viewport `size` pixels large.
#[derive(Clone, Copy, Debug)]
pub(crate) struct View {
    pub view_proj: Mat4,
    pub size: Vec2,
    pub eye: Vec3,
    /// Unit vector from the eye towards the target.
    pub forward: Vec3,
    /// In an orthographic view, the depth a perspective view would show things at the same
    /// size at (the orbit distance), whatever their real depth.
    pub orthographic: Option<f32>,
}

impl View {
    pub fn new(camera: &OrbitCamera, size: Vec2) -> Self {
        Self {
            view_proj: camera.projection(size.x / size.y.max(1.0)) * camera.view(),
            size,
            eye: camera.eye(),
            forward: (camera.target - camera.eye()).normalize_or(Vec3::NEG_Z),
            orthographic: camera.orthographic.then_some(camera.distance),
        }
    }

    /// How far in front of the eye `point` is, for sizing things to the screen: in an
    /// orthographic view, the same everywhere.
    pub fn depth(&self, point: Vec3) -> f32 {
        self.orthographic
            .unwrap_or_else(|| (point - self.eye).dot(self.forward))
    }

    /// The unit vector from `point` towards the viewer, which drawings facing the viewer face.
    pub fn toward_viewer(&self, point: Vec3) -> Vec3 {
        match self.orthographic {
            Some(_) => -self.forward,
            None => (self.eye - point).normalize_or(-self.forward),
        }
    }

    /// Pixel position of a world point (origin top left), or `None` behind the camera.
    pub fn project(&self, point: Vec3) -> Option<Vec2> {
        let clip = self.view_proj * point.extend(1.0);
        if clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(Vec2::new(
            (ndc.x * 0.5 + 0.5) * self.size.x,
            (0.5 - ndc.y * 0.5) * self.size.y,
        ))
    }

    /// The world-space ray through a pixel.
    pub fn ray(&self, pixel: Vec2) -> Ray {
        let x = pixel.x / self.size.x * 2.0 - 1.0;
        let y = 1.0 - pixel.y / self.size.y * 2.0;
        let inverse = self.view_proj.inverse();
        let near = inverse.project_point3(Vec3::new(x, y, 0.0));
        let far = inverse.project_point3(Vec3::new(x, y, 1.0));
        Ray {
            origin: near,
            direction: (far - near).normalize_or(self.forward),
        }
    }

    /// The world length of one pixel across the view at `point`'s depth.
    pub fn pixel_size(&self, point: Vec3) -> f32 {
        let Some(pixel) = self.project(point) else {
            return 0.0;
        };
        let on_plane = |pixel: Vec2| {
            let ray = self.ray(pixel);
            let t = (point - ray.origin).dot(self.forward) / ray.direction.dot(self.forward);
            ray.origin + ray.direction * t
        };
        (on_plane(pixel + Vec2::X) - on_plane(pixel)).length()
    }

    /// Hit tolerance in pixels, relative to the viewport so it works on any pixel density.
    pub fn tolerance(&self) -> f32 {
        (self.size.y * 0.012).max(6.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

impl Ray {
    /// Distance along the ray to a plane, if it hits it in front.
    pub fn plane(&self, point: Vec3, normal: Vec3) -> Option<f32> {
        let denominator = self.direction.dot(normal);
        if denominator.abs() < 1e-6 {
            return None;
        }
        let t = (point - self.origin).dot(normal) / denominator;
        (t >= 0.0).then_some(t)
    }

    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.direction * t
    }

    /// The point on the line through `point` along `axis` closest to this ray.
    pub fn closest_on_line(&self, point: Vec3, axis: Vec3) -> Option<Vec3> {
        let w = point - self.origin;
        let b = axis.dot(self.direction);
        let denominator = 1.0 - b * b;
        if denominator < 1e-6 {
            return None; // looking straight down the axis
        }
        let s = (b * self.direction.dot(w) - axis.dot(w)) / denominator;
        Some(point + axis * s)
    }
}

/// What dragging the gizmo does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GizmoMode {
    #[default]
    Translate,
    Rotate,
    Scale,
}

/// A gizmo handle. Axes are the gizmo's axes: world axes, or the node's own for scaling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GizmoHandle {
    /// Axis 0 (X), 1 (Y) or 2 (Z): move along it, rotate about it, or scale along it.
    Axis(usize),
    /// The plane perpendicular to the axis: move in it, or scale both of its axes.
    Plane(usize),
    /// Move in the screen plane, rotate about the view direction, or scale uniformly.
    Center,
}

/// What a drag does to the node, relative to where it started.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GizmoChange {
    /// World-space movement.
    Translate(Vec3),
    /// A world-space rotation about the node's origin.
    Rotate(Quat),
    /// Factors for the node's local X, Y and Z scale.
    Scale(Vec3),
}

pub(crate) const WORLD_AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
const COLORS: [[f32; 4]; 3] = [
    [0.85, 0.15, 0.2, 1.0],
    [0.3, 0.75, 0.15, 1.0],
    [0.15, 0.4, 0.95, 1.0],
];
const HIGHLIGHT: [f32; 4] = [1.0, 0.8, 0.1, 1.0];
/// Plane squares span this fraction of the gizmo size along both of their axes.
const PLANE: (f32, f32) = (0.22, 0.42);
/// Axis handles are hit from this fraction of the gizmo size outwards.
const AXIS_START: f32 = 0.15;
const CENTER_RADIUS: f32 = 0.07;
/// Rotation ring radii, as fractions of the gizmo size.
const RING_RADIUS: f32 = 0.8;
const VIEW_RING_RADIUS: f32 = 0.95;
const RING_SEGMENTS: usize = 64;
/// Scale factors never get closer to zero than this, so the node stays invertible.
const MIN_SCALE: f32 = 1e-3;

/// One vertex of the overlay geometry, in world space.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct OverlayVertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Gizmo {
    pub mode: GizmoMode,
    pub origin: Vec3,
    /// Unit axes: the world's, or the node's own when scaling.
    pub axes: [Vec3; 3],
    /// World length of an axis arrow.
    pub size: f32,
    /// Unit vector from the origin towards the eye.
    to_eye: Vec3,
}

impl Gizmo {
    /// A gizmo at `origin`, sized to cover about a sixth of the view's height.
    pub fn new(mode: GizmoMode, origin: Vec3, axes: [Vec3; 3], view: &View) -> Self {
        let depth = view.depth(origin).max(1e-4);
        Self {
            mode,
            origin,
            axes,
            size: depth * 0.15,
            to_eye: view.toward_viewer(origin),
        }
    }

    /// The handle under `pixel`, if any.
    pub fn hit(&self, view: &View, pixel: Vec2) -> Option<GizmoHandle> {
        match self.mode {
            GizmoMode::Translate | GizmoMode::Scale => self.hit_linear(view, pixel),
            GizmoMode::Rotate => self.hit_rings(view, pixel),
        }
    }

    /// Translate and scale handles. The centre wins over planes, planes over axes.
    fn hit_linear(&self, view: &View, pixel: Vec2) -> Option<GizmoHandle> {
        let tolerance = view.tolerance();
        let origin = view.project(self.origin)?;
        let center_radius = view
            .project(self.origin + view_right(view) * self.size * CENTER_RADIUS)
            .map_or(tolerance, |edge| (edge - origin).length())
            .max(tolerance);
        if pixel.distance(origin) <= center_radius {
            return Some(GizmoHandle::Center);
        }
        for normal in 0..3 {
            let (i, j) = ((normal + 1) % 3, (normal + 2) % 3);
            let corners: Option<Vec<Vec2>> = [
                (PLANE.0, PLANE.0),
                (PLANE.1, PLANE.0),
                (PLANE.1, PLANE.1),
                (PLANE.0, PLANE.1),
            ]
            .iter()
            .map(|&(a, b)| {
                view.project(self.origin + (self.axes[i] * a + self.axes[j] * b) * self.size)
            })
            .collect();
            // Planes seen edge-on project to slivers; they can't be grabbed meaningfully.
            let usable = |corners: &Vec<Vec2>| quad_area(corners) >= tolerance * tolerance;
            if corners.is_some_and(|corners| usable(&corners) && inside_quad(pixel, &corners)) {
                return Some(GizmoHandle::Plane(normal));
            }
        }
        (0..3)
            .filter_map(|axis| {
                let start = view.project(self.origin + self.axes[axis] * self.size * AXIS_START)?;
                let end = view.project(self.origin + self.axes[axis] * self.size)?;
                // Axes seen end-on can't be dragged.
                if start.distance(end) < tolerance {
                    return None;
                }
                let distance = distance_to_segment(pixel, start, end);
                (distance <= tolerance).then_some((distance, axis))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, axis)| GizmoHandle::Axis(axis))
    }

    /// Rotation rings: the nearest within tolerance, counting only the halves of the axis rings
    /// facing the camera (the far halves are behind the node).
    fn hit_rings(&self, view: &View, pixel: Vec2) -> Option<GizmoHandle> {
        let tolerance = view.tolerance();
        let mut best: Option<(f32, GizmoHandle)> = None;
        let mut consider = |points: &[Vec3], front_only: bool, handle: GizmoHandle| {
            for pair in points.windows(2) {
                if front_only && !self.facing((pair[0] + pair[1]) * 0.5) {
                    continue;
                }
                let (Some(a), Some(b)) = (view.project(pair[0]), view.project(pair[1])) else {
                    continue;
                };
                let distance = distance_to_segment(pixel, a, b);
                if distance <= tolerance && best.is_none_or(|(d, _)| distance < d) {
                    best = Some((distance, handle));
                }
            }
        };
        consider(&self.view_ring(), false, GizmoHandle::Center);
        for axis in 0..3 {
            consider(&self.ring(axis), true, GizmoHandle::Axis(axis));
        }
        best.map(|(_, handle)| handle)
    }

    /// Whether a point on a ring is on the camera's side of the gizmo.
    fn facing(&self, point: Vec3) -> bool {
        (point - self.origin).dot(self.to_eye) >= -0.02 * self.size
    }

    fn ring(&self, axis: usize) -> Vec<Vec3> {
        circle(self.origin, self.axes[axis], self.size * RING_RADIUS)
    }

    fn view_ring(&self) -> Vec<Vec3> {
        circle(self.origin, self.to_eye, self.size * VIEW_RING_RADIUS)
    }

    /// Starts dragging `handle` from `pixel`. `None` if the handle can't be grabbed from this
    /// angle (e.g. an axis seen end-on).
    pub fn begin_drag(&self, handle: GizmoHandle, view: &View, pixel: Vec2) -> Option<GizmoDrag> {
        let origin_px = view.project(self.origin)?;
        let size_px = view
            .project(self.origin + view_right(view) * self.size)
            .map_or(0.0, |edge| (edge - origin_px).length())
            .max(1.0);
        let mut drag = GizmoDrag {
            handle,
            mode: self.mode,
            origin: self.origin,
            axes: self.axes,
            screen_normal: -view.forward,
            grab: Vec3::ZERO,
            start_px: pixel,
            origin_px,
            size_px,
            rotation: RotationDrag::default(),
        };
        match self.mode {
            GizmoMode::Translate => drag.grab = drag.point(view, pixel)?,
            GizmoMode::Scale => {
                drag.grab = drag.point(view, pixel)?;
                // Ratios against a grab at the origin would explode.
                if handle != GizmoHandle::Center
                    && drag.scale_reach(drag.grab).abs() < self.size * 0.05
                {
                    return None;
                }
            }
            GizmoMode::Rotate => {
                let axis = match handle {
                    GizmoHandle::Axis(axis) => self.axes[axis],
                    _ => self.to_eye,
                };
                // Rings seen face-on turn with the pointer around the centre; rings seen
                // edge-on (a line on screen) are dragged along their tangent instead.
                let facing = axis.dot(self.to_eye);
                let tangent = if facing.abs() < 0.25 {
                    let grab = self.closest_ring_point(handle, view, pixel)?;
                    let along = axis.cross(grab - self.origin).normalize_or_zero();
                    let a = view.project(grab)?;
                    let b = view.project(grab + along * self.size * 0.01)?;
                    Some((b - a).normalize_or_zero())
                } else {
                    None
                };
                drag.rotation = RotationDrag {
                    axis,
                    sign: if facing >= 0.0 { 1.0 } else { -1.0 },
                    tangent,
                    last_angle: screen_angle(origin_px, pixel),
                    angle: 0.0,
                };
            }
        }
        Some(drag)
    }

    /// The point on `handle`'s ring (its visible part) nearest to `pixel` on screen.
    fn closest_ring_point(&self, handle: GizmoHandle, view: &View, pixel: Vec2) -> Option<Vec3> {
        let (points, front_only) = match handle {
            GizmoHandle::Axis(axis) => (self.ring(axis), true),
            _ => (self.view_ring(), false),
        };
        // Edge-on, a ring's front and back points share pixels; only the front was hit.
        points
            .into_iter()
            .filter(|&point| !front_only || self.facing(point))
            .filter_map(|point| Some((view.project(point)?.distance(pixel), point)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, point)| point)
    }

    /// Triangles for the overlay pass; `hot` is drawn highlighted.
    pub fn geometry(&self, hot: Option<GizmoHandle>) -> Vec<OverlayVertex> {
        let mut out = Vec::new();
        match self.mode {
            GizmoMode::Translate | GizmoMode::Scale => self.linear_geometry(hot, &mut out),
            GizmoMode::Rotate => self.ring_geometry(hot, &mut out),
        }
        out
    }

    fn linear_geometry(&self, hot: Option<GizmoHandle>, out: &mut Vec<OverlayVertex>) {
        let s = self.size;
        let scale = self.mode == GizmoMode::Scale;
        for (axis, &color) in COLORS.iter().enumerate() {
            let color = handle_color(hot, GizmoHandle::Axis(axis), color);
            let direction = self.axes[axis];
            let shaft_end = if scale { 0.9 } else { 0.8 };
            cone(
                out,
                self.origin + direction * s * AXIS_START,
                self.origin + direction * s * shaft_end,
                s * 0.012,
                s * 0.012,
                color,
            );
            if scale {
                cube(
                    out,
                    self.origin + direction * s * 0.95,
                    self.axes,
                    s * 0.05,
                    color,
                );
            } else {
                cone(
                    out,
                    self.origin + direction * s * 0.8,
                    self.origin + direction * s,
                    s * 0.055,
                    0.0,
                    color,
                );
            }
        }
        for (normal, &color) in COLORS.iter().enumerate() {
            let (i, j) = ((normal + 1) % 3, (normal + 2) % 3);
            let mut color = handle_color(hot, GizmoHandle::Plane(normal), color);
            color[3] = 0.55;
            let corner = |a: f32, b: f32| self.origin + (self.axes[i] * a + self.axes[j] * b) * s;
            let quad = [
                corner(PLANE.0, PLANE.0),
                corner(PLANE.1, PLANE.0),
                corner(PLANE.1, PLANE.1),
                corner(PLANE.0, PLANE.1),
            ];
            for index in [0, 1, 2, 0, 2, 3] {
                out.push(vertex(quad[index], color));
            }
        }
        let color = handle_color(hot, GizmoHandle::Center, [0.9, 0.9, 0.9, 1.0]);
        if scale {
            cube(out, self.origin, self.axes, s * CENTER_RADIUS * 0.7, color);
        } else {
            octahedron(out, self.origin, s * CENTER_RADIUS * 0.6, color);
        }
    }

    fn ring_geometry(&self, hot: Option<GizmoHandle>, out: &mut Vec<OverlayVertex>) {
        let width = self.size * 0.025;
        let color = handle_color(hot, GizmoHandle::Center, [0.85, 0.85, 0.85, 0.9]);
        ribbon(out, &self.view_ring(), self.to_eye, width, color, |_| true);
        for (axis, &color) in COLORS.iter().enumerate() {
            let color = handle_color(hot, GizmoHandle::Axis(axis), color);
            ribbon(
                out,
                &self.ring(axis),
                self.to_eye,
                width * 1.4,
                color,
                |point| self.facing(point),
            );
        }
    }
}

fn handle_color(hot: Option<GizmoHandle>, handle: GizmoHandle, color: [f32; 4]) -> [f32; 4] {
    if hot == Some(handle) {
        HIGHLIGHT
    } else {
        color
    }
}

/// An ongoing handle drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GizmoDrag {
    pub handle: GizmoHandle,
    mode: GizmoMode,
    origin: Vec3,
    axes: [Vec3; 3],
    screen_normal: Vec3,
    /// Where a translate or scale handle was grabbed, in world space.
    grab: Vec3,
    start_px: Vec2,
    origin_px: Vec2,
    /// On-screen length of the gizmo's axes, for uniform scaling.
    size_px: f32,
    rotation: RotationDrag,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct RotationDrag {
    /// World axis to rotate about.
    axis: Vec3,
    /// +1 if the axis points towards the viewer (screen counter-clockwise is positive).
    sign: f32,
    /// For rings seen edge-on: the on-screen direction of positive rotation at the grab.
    tangent: Option<Vec2>,
    /// Screen angle around the origin at the last update, to unwrap full turns.
    last_angle: f32,
    /// Accumulated rotation in radians.
    angle: f32,
}

impl GizmoDrag {
    /// The point under `pixel` on the dragged axis or plane.
    fn point(&self, view: &View, pixel: Vec2) -> Option<Vec3> {
        let ray = view.ray(pixel);
        match self.handle {
            GizmoHandle::Axis(axis) => ray.closest_on_line(self.origin, self.axes[axis]),
            GizmoHandle::Plane(normal) => {
                ray.plane(self.origin, self.axes[normal]).map(|t| ray.at(t))
            }
            GizmoHandle::Center => ray
                .plane(self.origin, self.screen_normal)
                .map(|t| ray.at(t)),
        }
    }

    /// How far `point` reaches along the scaled direction: the axis, or the plane's diagonal.
    fn scale_reach(&self, point: Vec3) -> f32 {
        let offset = point - self.origin;
        match self.handle {
            GizmoHandle::Axis(axis) => offset.dot(self.axes[axis]),
            GizmoHandle::Plane(normal) => {
                offset.dot(self.axes[(normal + 1) % 3] + self.axes[(normal + 2) % 3])
            }
            GizmoHandle::Center => 0.0,
        }
    }

    /// The axes the drag moves along or turns about, in world space.
    pub fn axes(&self) -> [Vec3; 3] {
        self.axes
    }

    /// Whether the drag moves, rotates or scales.
    pub fn mode(&self) -> GizmoMode {
        self.mode
    }

    /// The change a typed amount makes (ADR-0050): a distance along the dragged axis, an angle
    /// in degrees about the dragged ring's axis (counter-clockwise looking down it), or a scale
    /// factor along the dragged axis, both axes of a plane, or all three. `None` for moving in a
    /// plane or the screen, which one number can't say.
    pub fn typed(&self, value: f32) -> Option<GizmoChange> {
        match (self.mode, self.handle) {
            (GizmoMode::Translate, GizmoHandle::Axis(axis)) => {
                Some(GizmoChange::Translate(self.axes[axis] * value))
            }
            (GizmoMode::Translate, _) => None,
            (GizmoMode::Rotate, _) => Some(GizmoChange::Rotate(Quat::from_axis_angle(
                self.rotation.axis.normalize_or(Vec3::Z),
                value.to_radians(),
            ))),
            (GizmoMode::Scale, GizmoHandle::Axis(axis)) => {
                let mut factors = Vec3::ONE;
                factors[axis] = value;
                Some(GizmoChange::Scale(factors))
            }
            (GizmoMode::Scale, GizmoHandle::Plane(normal)) => {
                let mut factors = Vec3::splat(value);
                factors[normal] = 1.0;
                Some(GizmoChange::Scale(factors))
            }
            (GizmoMode::Scale, GizmoHandle::Center) => Some(GizmoChange::Scale(Vec3::splat(value))),
        }
    }

    /// How much `change` is, as [`GizmoDrag::typed`] reads a number: the distance along the
    /// dragged axis (or moved in all), the signed angle in degrees, or the dragged scale factor.
    pub fn amount(&self, change: GizmoChange) -> f32 {
        match change {
            GizmoChange::Translate(delta) => match self.handle {
                GizmoHandle::Axis(axis) => delta.dot(self.axes[axis]),
                _ => delta.length(),
            },
            GizmoChange::Rotate(rotation) => {
                let (axis, angle) = rotation.to_axis_angle();
                let sign = if axis.dot(self.rotation.axis) < 0.0 {
                    -1.0
                } else {
                    1.0
                };
                let degrees = angle.to_degrees() * sign;
                // -180..180.
                (degrees + 180.0).rem_euclid(360.0) - 180.0
            }
            GizmoChange::Scale(factors) => match self.handle {
                GizmoHandle::Axis(axis) => factors[axis],
                GizmoHandle::Plane(normal) => factors[(normal + 1) % 3],
                GizmoHandle::Center => factors.x,
            },
        }
    }

    /// `change` snapped to increments: moves along each gizmo axis to the grid step at the
    /// gizmo (a power of ten at least 16 pixels across), turns to 5°, scale factors to tenths;
    /// `fine` divides each step by ten.
    pub fn snap(&self, change: GizmoChange, view: &View, fine: bool) -> GizmoChange {
        let divide = if fine { 10.0 } else { 1.0 };
        let round = |value: f32, step: f32| (value / step).round() * step;
        match change {
            GizmoChange::Translate(delta) => {
                let step =
                    10f32.powf((view.pixel_size(self.origin) * 16.0).log10().ceil()) / divide;
                GizmoChange::Translate(
                    self.axes
                        .iter()
                        .map(|&axis| axis * round(delta.dot(axis), step))
                        .sum(),
                )
            }
            GizmoChange::Rotate(rotation) => {
                let (axis, angle) = rotation.to_axis_angle();
                GizmoChange::Rotate(Quat::from_axis_angle(
                    axis,
                    round(angle, 5f32.to_radians() / divide),
                ))
            }
            GizmoChange::Scale(factors) => {
                GizmoChange::Scale(factors.map(|f| round(f, 0.1 / divide)))
            }
        }
    }

    /// The change since the drag started, or `None` where it's undefined (e.g. the cursor
    /// above the horizon of a plane). Takes `&mut self` to count full turns of a rotation.
    pub fn update(&mut self, view: &View, pixel: Vec2) -> Option<GizmoChange> {
        match self.mode {
            GizmoMode::Translate => {
                Some(GizmoChange::Translate(self.point(view, pixel)? - self.grab))
            }
            GizmoMode::Scale => {
                let factor = |f: f32| {
                    if f.abs() < MIN_SCALE {
                        MIN_SCALE.copysign(f)
                    } else {
                        f
                    }
                };
                let factors = match self.handle {
                    GizmoHandle::Center => {
                        // Right or up grows, left or down shrinks: doubling per gizmo length.
                        let moved = (pixel.x - self.start_px.x) - (pixel.y - self.start_px.y);
                        Vec3::splat((moved / self.size_px).exp2())
                    }
                    handle => {
                        let f = factor(
                            self.scale_reach(self.point(view, pixel)?)
                                / self.scale_reach(self.grab),
                        );
                        let mut factors = Vec3::ONE;
                        match handle {
                            GizmoHandle::Axis(axis) => factors[axis] = f,
                            GizmoHandle::Plane(normal) => {
                                factors[(normal + 1) % 3] = f;
                                factors[(normal + 2) % 3] = f;
                            }
                            GizmoHandle::Center => unreachable!(),
                        }
                        factors
                    }
                };
                Some(GizmoChange::Scale(factors))
            }
            GizmoMode::Rotate => {
                let rotation = &mut self.rotation;
                match rotation.tangent {
                    Some(tangent) => {
                        let radius_px = self.size_px * RING_RADIUS;
                        rotation.angle = (pixel - self.start_px).dot(tangent) / radius_px;
                    }
                    None => {
                        let angle = screen_angle(self.origin_px, pixel);
                        let mut step = angle - rotation.last_angle;
                        if step > std::f32::consts::PI {
                            step -= std::f32::consts::TAU;
                        } else if step < -std::f32::consts::PI {
                            step += std::f32::consts::TAU;
                        }
                        rotation.last_angle = angle;
                        rotation.angle += step * rotation.sign;
                    }
                }
                Some(GizmoChange::Rotate(Quat::from_axis_angle(
                    rotation.axis,
                    rotation.angle,
                )))
            }
        }
    }
}

/// Counter-clockwise screen angle of `pixel` around `center` (pixels have y down).
fn screen_angle(center: Vec2, pixel: Vec2) -> f32 {
    (center.y - pixel.y).atan2(pixel.x - center.x)
}

/// Points around a circle, closed (the last equals the first).
pub(crate) fn circle(center: Vec3, normal: Vec3, radius: f32) -> Vec<Vec3> {
    let (u, v) = normal.any_orthonormal_pair();
    (0..=RING_SEGMENTS)
        .map(|i| {
            let angle = i as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU;
            center + (u * angle.cos() + v * angle.sin()) * radius
        })
        .collect()
}

/// A flat band along a polyline, facing `to_eye`. Segments whose midpoint fails `keep` are left
/// out.
pub(crate) fn ribbon(
    out: &mut Vec<OverlayVertex>,
    points: &[Vec3],
    to_eye: Vec3,
    width: f32,
    color: [f32; 4],
    keep: impl Fn(Vec3) -> bool,
) {
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if !keep((a + b) * 0.5) {
            continue;
        }
        let side = (b - a).cross(to_eye).normalize_or_zero() * width * 0.5;
        for p in [a - side, b - side, b + side, a - side, b + side, a + side] {
            out.push(vertex(p, color));
        }
    }
}

fn cube(out: &mut Vec<OverlayVertex>, center: Vec3, axes: [Vec3; 3], half: f32, color: [f32; 4]) {
    for axis in 0..3 {
        let (n, u, v) = (axes[axis], axes[(axis + 1) % 3], axes[(axis + 2) % 3]);
        for side in [-1.0, 1.0] {
            let c = center + n * half * side;
            let quad = [
                c + (-u - v) * half,
                c + (u - v) * half,
                c + (u + v) * half,
                c + (-u + v) * half,
            ];
            for index in [0, 1, 2, 0, 2, 3] {
                out.push(vertex(quad[index], color));
            }
        }
    }
}

fn view_right(view: &View) -> Vec3 {
    view.forward.cross(Vec3::Y).normalize_or(Vec3::X)
}

fn distance_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Area of a quad (shoelace formula).
fn quad_area(corners: &[Vec2]) -> f32 {
    (0..4)
        .map(|i| corners[i].perp_dot(corners[(i + 1) % 4]))
        .sum::<f32>()
        .abs()
        * 0.5
}

/// Whether `p` is inside a convex quad (either winding).
fn inside_quad(p: Vec2, corners: &[Vec2]) -> bool {
    let signs: Vec<f32> = (0..4)
        .map(|i| {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            (b - a).perp_dot(p - a)
        })
        .collect();
    signs.iter().all(|&s| s >= 0.0) || signs.iter().all(|&s| s <= 0.0)
}

fn vertex(position: Vec3, color: [f32; 4]) -> OverlayVertex {
    OverlayVertex {
        position: position.to_array(),
        color,
    }
}

/// A capped cylinder (or, with `r1 == 0`, a cone) from `a` to `b`.
fn cone(out: &mut Vec<OverlayVertex>, a: Vec3, b: Vec3, r0: f32, r1: f32, color: [f32; 4]) {
    const SEGMENTS: usize = 12;
    let axis = (b - a).normalize();
    let u = axis.any_orthonormal_vector();
    let v = axis.cross(u);
    let ring = |center: Vec3, radius: f32, i: usize| {
        let angle = i as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        center + (u * angle.cos() + v * angle.sin()) * radius
    };
    for i in 0..SEGMENTS {
        let (a0, a1) = (ring(a, r0, i), ring(a, r0, i + 1));
        let (b0, b1) = (ring(b, r1, i), ring(b, r1, i + 1));
        for p in [a0, b0, b1, a0, b1, a1, a, a1, a0] {
            out.push(vertex(p, color));
        }
        if r1 > 0.0 {
            for p in [b, b0, b1] {
                out.push(vertex(p, color));
            }
        }
    }
}

fn octahedron(out: &mut Vec<OverlayVertex>, center: Vec3, radius: f32, color: [f32; 4]) {
    let tips = [
        Vec3::X,
        Vec3::NEG_X,
        Vec3::Y,
        Vec3::NEG_Y,
        Vec3::Z,
        Vec3::NEG_Z,
    ]
    .map(|d| center + d * radius);
    for (x, y, z) in [
        (0, 2, 4),
        (0, 4, 3),
        (0, 3, 5),
        (0, 5, 2),
        (1, 4, 2),
        (1, 3, 4),
        (1, 5, 3),
        (1, 2, 5),
    ] {
        for index in [x, y, z] {
            out.push(vertex(tips[index], color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looking at the origin from +Z, 10 units away, in an 800 × 600 viewport.
    fn front_view() -> View {
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 10.0,
            ..OrbitCamera::default()
        };
        View::new(&camera, Vec2::new(800.0, 600.0))
    }

    fn gizmo(mode: GizmoMode, view: &View) -> Gizmo {
        Gizmo::new(mode, Vec3::ZERO, WORLD_AXES, view)
    }

    fn moved(drag: &GizmoDrag, view: &View, pixel: Vec2) -> Option<Vec3> {
        match drag.clone().update(view, pixel)? {
            GizmoChange::Translate(delta) => Some(delta),
            change => panic!("{change:?}"),
        }
    }

    #[test]
    fn projection_and_rays_agree() {
        let view = front_view();
        let center = view.project(Vec3::ZERO).unwrap();
        assert!(center.distance(Vec2::new(400.0, 300.0)) < 1e-3);
        let ray = view.ray(Vec2::new(400.0, 300.0));
        assert!(ray.direction.distance(Vec3::NEG_Z) < 1e-4);
        let up = view.project(Vec3::Y).unwrap();
        assert!(up.y < 300.0, "+Y is up on screen");
    }

    #[test]
    fn handles_are_hit_where_they_are_drawn() {
        let view = front_view();
        let gizmo = gizmo(GizmoMode::Translate, &view);
        let on_screen = |p: Vec3| view.project(p).unwrap();
        assert_eq!(
            gizmo.hit(&view, on_screen(Vec3::ZERO)),
            Some(GizmoHandle::Center)
        );
        assert_eq!(
            gizmo.hit(&view, on_screen(Vec3::X * gizmo.size * 0.9)),
            Some(GizmoHandle::Axis(0))
        );
        assert_eq!(
            gizmo.hit(&view, on_screen(Vec3::Y * gizmo.size * 0.6)),
            Some(GizmoHandle::Axis(1))
        );
        let in_xy_plane = (Vec3::X + Vec3::Y) * gizmo.size * 0.3;
        assert_eq!(
            gizmo.hit(&view, on_screen(in_xy_plane)),
            Some(GizmoHandle::Plane(2))
        );
        assert_eq!(
            gizmo.hit(&view, on_screen(Vec3::new(-1.0, -1.0, 0.0) * gizmo.size)),
            None
        );
        // From the front, the Z axis and the XZ/YZ planes are edge-on and can't be grabbed.
        let along_z = on_screen(Vec3::Z * gizmo.size * 0.9);
        assert_eq!(
            gizmo.hit(&view, along_z),
            Some(GizmoHandle::Center),
            "only the centre is there"
        );
    }

    #[test]
    fn axis_drags_follow_the_cursor_along_the_axis() {
        let view = front_view();
        let gizmo = gizmo(GizmoMode::Translate, &view);
        let start = view.project(Vec3::X * gizmo.size * 0.9).unwrap();
        let drag = gizmo
            .begin_drag(GizmoHandle::Axis(0), &view, start)
            .unwrap();
        let to = view
            .project(Vec3::new(gizmo.size * 0.9 + 2.0, 0.5, 0.0))
            .unwrap();
        let delta = moved(&drag, &view, to).unwrap();
        // Off the axis, perspective puts the closest point slightly short of the cursor.
        assert!(delta.distance(Vec3::new(2.0, 0.0, 0.0)) < 0.02, "{delta}");
        let on_axis = view
            .project(Vec3::new(gizmo.size * 0.9 + 2.0, 0.0, 0.0))
            .unwrap();
        assert!(
            moved(&drag, &view, on_axis)
                .unwrap()
                .distance(Vec3::new(2.0, 0.0, 0.0))
                < 1e-3
        );
    }

    #[test]
    fn screen_plane_drags_move_parallel_to_the_screen() {
        let view = front_view();
        let gizmo = gizmo(GizmoMode::Translate, &view);
        let drag = gizmo
            .begin_drag(
                GizmoHandle::Center,
                &view,
                view.project(Vec3::ZERO).unwrap(),
            )
            .unwrap();
        let delta = moved(
            &drag,
            &view,
            view.project(Vec3::new(1.0, 2.0, 0.0)).unwrap(),
        )
        .unwrap();
        assert!(delta.distance(Vec3::new(1.0, 2.0, 0.0)) < 1e-3, "{delta}");
    }

    #[test]
    fn end_on_axes_cannot_be_dragged() {
        let view = front_view();
        let gizmo = gizmo(GizmoMode::Translate, &view);
        // The Z axis points straight at the camera.
        let ray = view.ray(Vec2::new(400.0, 300.0));
        assert!(ray.closest_on_line(Vec3::ZERO, Vec3::Z).is_none());
        assert!(
            gizmo
                .begin_drag(GizmoHandle::Axis(2), &view, Vec2::new(400.0, 300.0))
                .is_none()
        );
    }

    fn rotation(drag: &mut GizmoDrag, view: &View, pixel: Vec2) -> Quat {
        match drag.update(view, pixel).unwrap() {
            GizmoChange::Rotate(rotation) => rotation,
            change => panic!("{change:?}"),
        }
    }

    #[test]
    fn rotate_rings_are_hit_on_their_front_halves() {
        let view = front_view();
        let gizmo = gizmo(GizmoMode::Rotate, &view);
        let r = gizmo.size * RING_RADIUS;
        let on_screen = |p: Vec3| view.project(p).unwrap();
        // From the front, the Z ring is a circle facing us; X and Y rings are edge-on lines.
        assert_eq!(
            gizmo.hit(&view, on_screen(Vec3::new(1.0, 1.0, 0.0).normalize() * r)),
            Some(GizmoHandle::Axis(2))
        );
        assert_eq!(
            gizmo.hit(&view, on_screen(Vec3::new(0.0, r * 0.5, r * 0.866))),
            Some(GizmoHandle::Axis(0)),
            "the X ring's front half"
        );
        let view_ring = gizmo.size * VIEW_RING_RADIUS;
        assert_eq!(
            gizmo.hit(&view, on_screen(Vec3::new(-view_ring, 0.0, 0.0))),
            Some(GizmoHandle::Center)
        );
        // Edge-on rings cross the middle; elsewhere inside the rings is free space.
        assert_eq!(
            gizmo.hit(&view, on_screen(Vec3::new(0.4, 0.3, 0.0) * r)),
            None,
            "inside the rings"
        );
    }

    #[test]
    fn face_on_rings_follow_the_pointer_around_and_count_full_turns() {
        let view = front_view();
        let gizmo = gizmo(GizmoMode::Rotate, &view);
        let r = gizmo.size * RING_RADIUS;
        let at = |degrees: f32| {
            let a = degrees.to_radians();
            view.project(Vec3::new(a.cos(), a.sin(), 0.0) * r).unwrap()
        };
        let mut drag = gizmo
            .begin_drag(GizmoHandle::Axis(2), &view, at(0.0))
            .unwrap();
        // Counter-clockwise on screen, seen from +Z, is a positive turn about +Z.
        let quarter = rotation(&mut drag, &view, at(90.0));
        assert!(
            quarter.abs_diff_eq(Quat::from_rotation_z(90f32.to_radians()), 1e-3),
            "{quarter}"
        );
        for degrees in [180.0, 270.0, 359.0, 450.0] {
            rotation(&mut drag, &view, at(degrees));
        }
        let turned = rotation(&mut drag, &view, at(450.0));
        assert!((turned * Vec3::X).abs_diff_eq(Vec3::Y, 1e-3), "{turned}");
        assert!(
            (drag.rotation.angle - 450f32.to_radians()).abs() < 1e-3,
            "one and a quarter turns"
        );
    }

    #[test]
    fn edge_on_rings_drag_along_their_tangent() {
        let view = front_view();
        let gizmo = gizmo(GizmoMode::Rotate, &view);
        let r = gizmo.size * RING_RADIUS;
        // The Y ring is a horizontal line from the front; grab its front point.
        let grab = view.project(Vec3::new(0.0, 0.0, r)).unwrap();
        let mut drag = gizmo.begin_drag(GizmoHandle::Axis(1), &view, grab).unwrap();
        assert!(drag.rotation.tangent.is_some());
        // Rotating +Y moves the front point (+Z) towards +X, i.e. right on screen.
        let turned = rotation(&mut drag, &view, grab + Vec2::new(20.0, 0.0));
        let (axis, angle) = turned.to_axis_angle();
        assert!(axis.y > 0.99 && angle > 0.0, "{axis} {angle}");
    }

    fn factors(drag: &mut GizmoDrag, view: &View, pixel: Vec2) -> Vec3 {
        match drag.update(view, pixel).unwrap() {
            GizmoChange::Scale(factors) => factors,
            change => panic!("{change:?}"),
        }
    }

    #[test]
    fn scale_handles_scale_their_axes() {
        let view = front_view();
        // A node turned 90° about Z: its local X points along world +Y.
        let axes = [Vec3::Y, Vec3::NEG_X, Vec3::Z];
        let gizmo = Gizmo::new(GizmoMode::Scale, Vec3::ZERO, axes, &view);
        let on_screen = |p: Vec3| view.project(p).unwrap();
        let tip = on_screen(Vec3::Y * gizmo.size * 0.9);
        assert_eq!(gizmo.hit(&view, tip), Some(GizmoHandle::Axis(0)));
        let mut drag = gizmo.begin_drag(GizmoHandle::Axis(0), &view, tip).unwrap();
        let doubled = factors(&mut drag, &view, on_screen(Vec3::Y * gizmo.size * 1.8));
        assert!(
            doubled.abs_diff_eq(Vec3::new(2.0, 1.0, 1.0), 1e-3),
            "{doubled}"
        );
        // Through the origin and out the other side mirrors, but never reaches zero.
        let flipped = factors(&mut drag, &view, on_screen(Vec3::ZERO));
        assert!(flipped.x.abs() >= MIN_SCALE, "{flipped}");

        let plane = on_screen((Vec3::Y + Vec3::NEG_X) * gizmo.size * 0.3);
        assert_eq!(gizmo.hit(&view, plane), Some(GizmoHandle::Plane(2)));
        let mut drag = gizmo
            .begin_drag(GizmoHandle::Plane(2), &view, plane)
            .unwrap();
        let halved = factors(
            &mut drag,
            &view,
            on_screen((Vec3::Y + Vec3::NEG_X) * gizmo.size * 0.15),
        );
        assert!(
            halved.abs_diff_eq(Vec3::new(0.5, 0.5, 1.0), 1e-3),
            "{halved}"
        );

        let center = on_screen(Vec3::ZERO);
        let mut drag = gizmo
            .begin_drag(GizmoHandle::Center, &view, center)
            .unwrap();
        let length = drag.size_px;
        let grown = factors(&mut drag, &view, center + Vec2::new(length, 0.0));
        assert!(
            grown.abs_diff_eq(Vec3::splat(2.0), 1e-3),
            "right by a gizmo length doubles"
        );
        let shrunk = factors(&mut drag, &view, center + Vec2::new(0.0, length));
        assert!(
            shrunk.abs_diff_eq(Vec3::splat(0.5), 1e-3),
            "down by a gizmo length halves"
        );
    }
}
