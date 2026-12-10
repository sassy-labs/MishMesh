//! Pointer input: one state machine for clicks, camera drags and gizmo drags.
//!
//! Left button: pressing a gizmo handle drags the handle (one undo step, the camera stays put);
//! what that does depends on the gizmo mode (move, rotate or scale).
//! Pressing anywhere else and dragging past a few pixels orbits the camera (Shift pans); releasing
//! before that is a click, which selects the node under the cursor (Shift toggles it) or clears
//! the selection over empty space. Middle drag orbits (Shift pans); the wheel zooms.
//!
//! In edit mode, clicks select the edited mesh's points, edges or faces (whichever the select
//! mode picks; Shift toggles, empty space clears), and the gizmo sits at the selected points'
//! centre, along the world axes, moving, rotating or scaling them.
//!
//! Modal tools run between a start and a click, as in Blender: inset (`mesh.inset`) widens its
//! border as the pointer moves towards the selection's centre; bevel (`mesh.bevel`) widens as it
//! moves away from the selected edges' centre; loop cut (`mesh.loop_cut`) previews
//! the cuts across the ring of the edge under the pointer, the wheel setting how many. A left
//! click or Return confirms (one undo step), a right click or Esc cancels.
//!
//! While one of those four runs, typing sets its value instead of the pointer (ADR-0049): bevel's
//! and inset's width, extrude's distance along the selection's normal, loop cut's number of cuts.
//! The text reads as [`mishmesh_runtime::units`] does (`5cm`, `0.1*2`); Backspace takes back a
//! character, and with nothing typed the pointer has the value again. On confirming, the tool's
//! result becomes the document's last operation, to adjust afterwards.
//!
//! The same goes for gizmo drags (ADR-0050): while the button is held, typing sets the distance
//! along the dragged arrow, the angle about the dragged ring, or the scale factor of the dragged
//! handle, and releasing the button keeps it. Moving in a plane or the screen can't be typed.
//! The finished drag becomes a `transform.move`, `.rotate` or `.scale` to adjust.
//!
//! The knife (`mesh.knife`) and bisect (`mesh.bisect`) draw first and cut once. The knife's
//! clicks add points to its path (snapping to points, then edges, Ctrl to an edge's middle, Shift
//! to neither) and previews the cut on to the pointer; Return confirms, Esc or a right click
//! cancels. Bisect cuts the selected faces along a line dragged across the view, when the button
//! comes up.
//!
//! Box and paint selection pick edit mode's elements by area (ADR-0051). Box select (B, or a
//! drag with Option/Alt held) takes what a dragged rectangle covers: replacing the selection,
//! adding to it with Shift, taking from it with Ctrl/Cmd. Paint select (C) runs until Esc, a
//! right click or Return: a circle follows the pointer, dragging selects what it passes over
//! (Ctrl/Cmd deselects), and the wheel sizes it. Only what nothing hides is taken. Dragging with
//! Option/Alt paints soft selection instead (ADR-0055): points gain a selected amount from 0 to 1,
//! building up as a brush does (Ctrl/Cmd as well lowers it); moves take them part of the way.
//!
//! With proportional editing on (O, ADR-0054), a gizmo drag in edit mode takes the points around
//! the selection along, less the further they are; a circle shows the radius, and the wheel
//! sizes it while the button is held.

use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use mishmesh_document::Node;
use mishmesh_mesh::polygon::SelectOp;
use mishmesh_runtime::{Document, SelectMode, pack};
use mishmesh_store::{Handle, Read};
use serde_json::json;

use crate::camera::{AxisView, OrbitCamera};
use crate::gizmo::{
    Gizmo, GizmoChange, GizmoDrag, GizmoHandle, GizmoMode, OverlayVertex, View, WORLD_AXES, ribbon,
};
use crate::scene;
use crate::{Button, Modifiers};

/// Pixels a press may move and still count as a click.
const CLICK_SLOP: f32 = 4.0;

/// Proportional editing during an edit-mode gizmo drag (ADR-0054).
#[derive(Clone, Debug)]
struct Proportional {
    /// Every point of the edited mesh, with its world position when the drag started and how
    /// selected it is (ADR-0055).
    points: Vec<(u32, Vec3, f32)>,
    /// In world units.
    radius: f32,
    falloff: mishmesh_runtime::proportional::Falloff,
    /// Whether the wheel changed the radius during the drag.
    resized: bool,
}

impl Proportional {
    /// The points the radius takes along, with their start positions, and how much each moves.
    fn moving(&self) -> (Vec<(u32, Vec3)>, Vec<f32>) {
        let at: std::collections::HashMap<u32, Vec3> =
            self.points.iter().map(|&(p, at, _)| (p, at)).collect();
        mishmesh_runtime::proportional::weights_at(&self.points, self.radius, self.falloff)
            .into_iter()
            .map(|(p, weight)| ((p, at[&p]), weight))
            .unzip()
    }
}

// There's one gesture per viewport, so the size of the gizmo variant doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
enum Gesture {
    Idle,
    /// Dragging a light's or camera's value handle in edit mode.
    Value {
        node: Handle<Node>,
        handle: crate::handles::ValueHandle,
    },
    /// Left button down, not yet a click or a drag.
    Pending {
        start: Vec2,
        shift: bool,
    },
    Orbit {
        button: Button,
        last: Vec2,
    },
    /// Left button down on the navigation cube: a click turns the view to the face or axis
    /// under it, a drag orbits.
    Cube {
        start: Vec2,
        last: Vec2,
        dragged: bool,
    },
    Pan {
        button: Button,
        last: Vec2,
    },
    Gizmo {
        drag: GizmoDrag,
        node: Handle<Node>,
        start: Transform,
        /// Turns world-space movement into the parent's space.
        to_parent: Mat3,
        /// The parent's world rotation, to turn world rotations into local ones.
        parent_rotation: Quat,
        /// The change made so far, if any.
        change: Option<GizmoChange>,
    },
    /// A gizmo drag in edit mode, transforming the selected points.
    Elements {
        drag: GizmoDrag,
        origin: Vec3,
        /// World to the mesh's space.
        to_mesh: Mat4,
        /// The points that move and their world positions when the drag started: the selected
        /// ones, and with proportional editing those around them.
        start: Vec<(u32, Vec3)>,
        /// How much of the change each of `start` gets (1 for selected points).
        weights: Vec<f32>,
        /// Proportional editing's points and setting, if it's on (ADR-0054).
        proportional: Option<Box<Proportional>>,
        /// The change made so far, if any.
        change: Option<GizmoChange>,
    },
    /// The inset tool: the border is as wide as the pointer has come closer to `centre` than it
    /// started, in the mesh's units.
    /// A sculpt or weight paint stroke (see `brushes`).
    Brush(crate::brushes::Stroke),
    /// The bevel tool: the bevel widens as the pointer moves away from the selection's centre,
    /// bevelling again from the unbevelled mesh each time.
    Bevel {
        centre: Vec2,
        initial: f32,
        /// Mesh units per pixel at the selection's depth.
        per_pixel: f32,
        width: f32,
    },
    Inset {
        centre: Vec2,
        initial: f32,
        /// Mesh units per pixel at the selection's depth.
        per_pixel: f32,
        /// The inner rim's points: where they are at zero width, and their offset per unit width.
        start: Vec<(u32, Vec3, Vec3)>,
        width: f32,
    },
    /// The extrude tool: the new elements follow the pointer from where they were extruded,
    /// along `direction` (the selection's normal, in Local orientation) or else in the plane
    /// facing the view.
    Extrude {
        origin: Vec3,
        direction: Option<Vec3>,
        grab: Vec3,
        to_mesh: Mat4,
        /// The selected points and where they start, in world space.
        start: Vec<(u32, Vec3)>,
        /// The selection's normal in world space, which a typed distance follows.
        normal: Option<Vec3>,
        /// How far the points have moved, in world space.
        delta: Vec3,
    },
    /// The knife: the path clicked so far and the point under the pointer.
    Knife {
        path: Vec<crate::slicing::KnifePoint>,
        hover: Option<crate::slicing::KnifePoint>,
    },
    /// Bisect: the line being dragged, once the button is down.
    Bisect {
        start: Option<Vec2>,
        end: Vec2,
    },
    /// Box select: the rectangle's first corner once the button is down, and the pointer.
    /// `once` for a drag with Alt held, which ends when the button comes up even as a click.
    BoxSelect {
        start: Option<Vec2>,
        end: Vec2,
        once: bool,
    },
    /// Paint select, and how a held button paints: selecting or deselecting, or with `soft`
    /// (Option/Alt held when it went down) raising or lowering soft selection amounts
    /// (ADR-0055).
    PaintSelect {
        painting: Option<SelectOp>,
        soft: bool,
    },
    /// The loop cut tool: the edge under the pointer, if any, and how many cuts.
    LoopCut {
        edge: Option<u32>,
        cuts: u32,
        /// Wheel movement not yet worth a whole cut (trackpads send fractions).
        scroll: f32,
    },
}

/// The loop cut preview's colour (linear) and width in pixels.
const PREVIEW_COLOR: [f32; 4] = [1.0, 0.75, 0.0, 1.0];
const PREVIEW_WIDTH: f32 = 2.0;

/// A node's local TRS when a drag started.
#[derive(Clone, Copy, Debug)]
struct Transform {
    translation: Vec3,
    rotation: Quat,
    scale: Vec3,
}

/// Which way the gizmo's axes point: the world's, or (Local) the active node's own in object
/// mode and the selection's normal in edit mode. Scale always follows a node's own axes, since
/// glTF scales per local axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    #[default]
    Global,
    Local,
}

#[derive(Clone, Debug)]
pub(crate) struct Controller {
    pub camera: OrbitCamera,
    pub mode: GizmoMode,
    gesture: Gesture,
    /// The handle under the pointer (or being dragged), drawn highlighted.
    pub hot: Option<GizmoHandle>,
    /// Edit mode's light or camera handle under the pointer (or being dragged).
    pub value_hot: Option<crate::handles::ValueHandle>,
    /// Pixels per point, for sizing the navigation cube.
    pub ui_scale: f32,
    /// The navigation cube's face or axis under the pointer.
    pub cube_hot: Option<AxisView>,
    /// A turn to an axis view in progress.
    pub turn: Option<Turn>,
    /// The camera node the view looks through, following it, until the view is navigated.
    pub through: Option<Handle<Node>>,
    /// The camera node the preview keeps showing whatever is selected.
    pub pinned: Option<Handle<Node>>,
    /// Where the camera preview was last drawn, for clicks on it.
    pub preview: Option<crate::PreviewLayout>,
    /// Whether the camera preview is folded down to its title bar.
    pub preview_collapsed: bool,
    /// Keys held now: Shift makes gizmo drags a tenth as fast, Ctrl snaps them.
    pub modifiers: Modifiers,
    pub orientation: Orientation,
    /// Orbiting tumbles the view freely, rolling it too, instead of keeping +Y up (ADR-0056).
    pub arcball: bool,
    /// The pointer as gizmo drags see it: it moves a tenth as far while Shift is held.
    pointer: Vec2,
    last_pointer: Vec2,
    /// The brush ring under the pointer, in sculpt and weight paint modes.
    pub brush_hover: Option<crate::brushes::Hover>,
    /// What's been typed while a tool runs, which sets its value instead of the pointer.
    typed: Option<String>,
    /// Paint select's radius, in pixels; kept between uses.
    paint_radius: f32,
    /// Fly mode, while it's on (ADR-0057).
    pub fly: Option<crate::fly::Fly>,
    /// How far the view has moved along with a move gizmo drag so far (ADR-0058).
    carried: Vec3,
    /// While Option/Alt carries the view: the drag's move less `carried` before it was
    /// pressed, so the view follows from there without jumping.
    carry_anchor: Option<Vec3>,
    /// The move drag's move at the last pointer move.
    last_move: Vec3,
}

/// A running tool's value, as the viewport shows it by the pointer (ADR-0049).
#[derive(Clone, Debug, PartialEq)]
pub struct ToolValue {
    pub label: &'static str,
    pub kind: mishmesh_runtime::ParamKind,
    pub value: f64,
    /// What's been typed, if anything; the value is the pointer's otherwise.
    pub typed: Option<String>,
    /// Whether the typed text reads as a value (the value stays the last one that did).
    pub valid: bool,
}

/// The view turning towards an axis view, a frame at a time.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Turn {
    /// Yaw and pitch.
    from: (f32, f32),
    to: (f32, f32),
    /// From a rolled view (arcball orbiting, ADR-0056), the orientations to ease between
    /// instead, so the roll goes smoothly too.
    tumble: Option<(Quat, Quat)>,
    /// 0 to 1.
    progress: f32,
}

/// Frames a turn to an axis view takes (about a quarter of a second at 60 Hz).
const TURN_FRAMES: f32 = 14.0;

impl Default for Controller {
    fn default() -> Self {
        Self {
            camera: OrbitCamera::default(),
            mode: GizmoMode::default(),
            gesture: Gesture::Idle,
            hot: None,
            value_hot: None,
            ui_scale: 1.0,
            cube_hot: None,
            turn: None,
            through: None,
            pinned: None,
            preview: None,
            preview_collapsed: false,
            modifiers: Modifiers::default(),
            orientation: Orientation::default(),
            arcball: false,
            pointer: Vec2::ZERO,
            last_pointer: Vec2::ZERO,
            brush_hover: None,
            typed: None,
            paint_radius: 25.0,
            fly: None,
            carried: Vec3::ZERO,
            carry_anchor: None,
            last_move: Vec3::ZERO,
        }
    }
}

impl Controller {
    /// The navigation cube as the view shows it now.
    pub fn nav_cube(&self, size: Vec2) -> crate::navcube::NavCube {
        crate::navcube::NavCube::new(&self.camera, size, self.ui_scale)
    }

    /// Stops looking through a camera, carrying on from its view with the viewport's own
    /// clipping. Navigating the view does this.
    pub fn leave_camera(&mut self) {
        if self.through.take().is_some() {
            self.camera.clip = None;
        }
    }

    /// Starts turning the view to look from `view`'s side, levelling it.
    pub fn turn_to(&mut self, view: AxisView) {
        self.leave_camera();
        let (yaw, pitch) = view.angles();
        // The short way round.
        let delta = (yaw - self.camera.yaw + std::f32::consts::PI)
            .rem_euclid(std::f32::consts::TAU)
            - std::f32::consts::PI;
        let tumble = (self.camera.roll != 0.0).then(|| {
            let mut level = self.camera;
            (level.yaw, level.pitch, level.roll) = (yaw, pitch, 0.0);
            (self.camera.orientation(), level.orientation())
        });
        self.turn = Some(Turn {
            from: (self.camera.yaw, self.camera.pitch),
            to: (self.camera.yaw + delta, pitch),
            tumble,
            progress: 0.0,
        });
    }

    /// Advances a turn by a frame. Returns whether it's still going (render again).
    pub fn step_turn(&mut self) -> bool {
        let Some(turn) = &mut self.turn else {
            return false;
        };
        turn.progress = (turn.progress + 1.0 / TURN_FRAMES).min(1.0);
        let t = turn.progress;
        let eased = t * t * (3.0 - 2.0 * t);
        match turn.tumble {
            Some((from, to)) => self.camera.set_orientation(from.slerp(to, eased)),
            None => {
                self.camera.yaw = turn.from.0 + (turn.to.0 - turn.from.0) * eased;
                self.camera.pitch = turn.from.1 + (turn.to.1 - turn.from.1) * eased;
            }
        }
        if t >= 1.0 {
            // Exactly the axis view, level.
            (self.camera.yaw, self.camera.pitch) = turn.to;
            self.camera.roll = 0.0;
            self.turn = None;
            return false;
        }
        true
    }

    /// The gizmo for the active node, or in edit mode for the selected elements, if any.
    pub fn gizmo(&self, document: &Document, size: Vec2) -> Option<Gizmo> {
        // Brushes have no gizmo.
        if mishmesh_runtime::brush::mode(document.store())
            != mishmesh_runtime::brush::BrushMode::None
        {
            return None;
        }
        if let Some(state) = document.edit_mode() {
            let editable = document.editable()?;
            let world = scene::world_matrix(document.store(), state.node);
            // At the selection's centre, soft selected points counting by how much (ADR-0055).
            let points = editable.form.weighted_points();
            if points.is_empty() {
                return None;
            }
            let total: f32 = points.iter().map(|&(_, w)| w).sum();
            let centre = points
                .iter()
                .map(|&(p, w)| {
                    world.transform_point3(Vec3::from_array(editable.form.position(p))) * w
                })
                .sum::<Vec3>()
                / total;
            let view = View::new(&self.camera, size);
            let axes = match self.orientation {
                Orientation::Local => {
                    normal_frame(&editable.form, state.domain, world).unwrap_or(WORLD_AXES)
                }
                Orientation::Global => WORLD_AXES,
            };
            return Some(Gizmo::new(self.mode, centre, axes, &view));
        }
        let node = *document.selection().last()?;
        let world = scene::world_matrix(document.store(), node);
        let axes = match (self.mode, self.orientation) {
            // Scale is per local axis, so its handles follow the node's own axes.
            (GizmoMode::Scale, _) | (_, Orientation::Local) => {
                [world.x_axis, world.y_axis, world.z_axis]
                    .map(|axis| axis.truncate())
                    .iter()
                    .zip(WORLD_AXES)
                    .map(|(axis, fallback)| axis.normalize_or(fallback))
                    .collect::<Vec<_>>()
                    .try_into()
                    .expect("three axes")
            }
            _ => WORLD_AXES,
        };
        let view = View::new(&self.camera, size);
        Some(Gizmo::new(self.mode, world.w_axis.truncate(), axes, &view))
    }

    /// Switches the gizmo mode; not mid-drag. Returns whether it changed.
    pub fn set_mode(&mut self, mode: GizmoMode) -> bool {
        if mode == self.mode
            || matches!(
                self.gesture,
                Gesture::Gizmo { .. }
                    | Gesture::Elements { .. }
                    | Gesture::Inset { .. }
                    | Gesture::Bevel { .. }
                    | Gesture::LoopCut { .. }
                    | Gesture::Knife { .. }
                    | Gesture::Bisect { .. }
                    | Gesture::BoxSelect { .. }
                    | Gesture::PaintSelect { .. }
            )
        {
            return false;
        }
        self.mode = mode;
        self.hot = None;
        true
    }

    /// Starts the modal tool for command `id` with the pointer at `pixel`. Returns whether this
    /// command is a tool that started; if not, the caller runs the command as usual.
    pub fn start_tool(
        &mut self,
        document: &mut Document,
        size: Vec2,
        pixel: Vec2,
        id: &str,
    ) -> bool {
        if !matches!(self.gesture, Gesture::Idle) || document.edit_mode().is_none() {
            return false;
        }
        self.typed = None;
        match id {
            "mesh.inset" => self.start_inset(document, size, pixel),
            "mesh.bevel" => self.start_bevel(document, size, pixel),
            "mesh.extrude" => self.start_extrude(document, size, pixel),
            "mesh.loop_cut" => {
                self.gesture = Gesture::LoopCut {
                    edge: self.edge_under(document, size, pixel),
                    cuts: 1,
                    scroll: 0.0,
                };
                self.hot = None;
                true
            }
            "mesh.knife" => {
                let view = View::new(&self.camera, size);
                self.gesture = Gesture::Knife {
                    path: Vec::new(),
                    hover: self.knife_point(document, &view, pixel),
                };
                self.hot = None;
                true
            }
            "mesh.bisect" => {
                self.gesture = Gesture::Bisect {
                    start: None,
                    end: pixel,
                };
                self.hot = None;
                true
            }
            "mesh.select_box" => {
                self.gesture = Gesture::BoxSelect {
                    start: None,
                    end: pixel,
                    once: false,
                };
                self.hot = None;
                true
            }
            "mesh.select_paint" => {
                self.gesture = Gesture::PaintSelect {
                    painting: None,
                    soft: false,
                };
                self.hot = None;
                true
            }
            _ => false,
        }
    }

    /// The knife point under `pixel`, as the held keys snap it.
    fn knife_point(
        &self,
        document: &Document,
        view: &View,
        pixel: Vec2,
    ) -> Option<crate::slicing::KnifePoint> {
        crate::slicing::knife_point(
            document,
            view,
            pixel,
            self.modifiers.shift,
            self.modifiers.ctrl,
        )
    }

    /// The edited mesh's edge under `pixel`, if any.
    pub(crate) fn edge_under(&self, document: &Document, size: Vec2, pixel: Vec2) -> Option<u32> {
        let state = document.edit_mode()?;
        let editable = document.editable()?;
        let world = scene::world_matrix(document.store(), state.node);
        let view = View::new(&self.camera, size);
        crate::edit::pick(
            document.store(),
            &editable.form,
            world,
            mishmesh_mesh::polygon::SelectDomain::Edge,
            &view,
            pixel,
        )
    }

    fn start_extrude(&mut self, document: &mut Document, size: Vec2, pixel: Vec2) -> bool {
        let Some(state) = document.edit_mode() else {
            return false;
        };
        let before = document.editable();
        document.begin_interaction("Extrude");
        let _ = document.run("mesh.extrude", &json!({}));
        let editable = match (before, document.editable()) {
            (Some(before), Some(after)) if !std::sync::Arc::ptr_eq(&before, &after) => after,
            _ => {
                // Nothing to extrude.
                document.cancel_interaction();
                return false;
            }
        };
        let world = scene::world_matrix(document.store(), state.node);
        let start: Vec<(u32, Vec3)> = editable
            .form
            .selected_points()
            .into_iter()
            .map(|p| {
                (
                    p,
                    world.transform_point3(Vec3::from(editable.form.position(p))),
                )
            })
            .collect();
        let origin = start.iter().map(|&(_, at)| at).sum::<Vec3>() / start.len().max(1) as f32;
        let normal = normal_frame(&editable.form, state.domain, world).map(|axes| axes[2]);
        let direction = match self.orientation {
            Orientation::Local => normal,
            Orientation::Global => None,
        };
        let view = View::new(&self.camera, size);
        let grab = extrude_point(&view, origin, direction, pixel).unwrap_or(origin);
        self.gesture = Gesture::Extrude {
            origin,
            direction,
            grab,
            to_mesh: world.inverse(),
            start,
            normal,
            delta: Vec3::ZERO,
        };
        self.hot = None;
        true
    }

    fn start_bevel(&mut self, document: &mut Document, size: Vec2, pixel: Vec2) -> bool {
        let (Some(state), Some(editable)) = (document.edit_mode(), document.editable()) else {
            return false;
        };
        let form = &editable.form;
        let edges: Vec<u32> = form
            .edges()
            .filter(|&e| form.is_selected(mishmesh_mesh::polygon::SelectDomain::Edge, e))
            .collect();
        if edges.is_empty() {
            return false;
        }
        let points: Vec<Vec3> = edges
            .iter()
            .flat_map(|&e| form.edge_points(e))
            .map(|p| Vec3::from(form.position(p)))
            .collect();
        let world = scene::world_matrix(document.store(), state.node);
        let centre = world.transform_point3(points.iter().sum::<Vec3>() / points.len() as f32);
        let view = View::new(&self.camera, size);
        let centre_pixel = view.project(centre).unwrap_or(pixel);
        let on_plane = |pixel: Vec2| {
            let ray = view.ray(pixel);
            let t = (centre - ray.origin).dot(view.forward) / ray.direction.dot(view.forward);
            ray.origin + ray.direction * t
        };
        let step = on_plane(centre_pixel + Vec2::X) - on_plane(centre_pixel);
        let per_pixel = world.inverse().transform_vector3(step).length();
        document.begin_interaction("Bevel");
        self.gesture = Gesture::Bevel {
            centre: centre_pixel,
            initial: pixel.distance(centre_pixel),
            per_pixel: if per_pixel.is_finite() {
                per_pixel
            } else {
                0.0
            },
            width: 0.0,
        };
        self.hot = None;
        true
    }

    fn start_inset(&mut self, document: &mut Document, size: Vec2, pixel: Vec2) -> bool {
        let Some(state) = document.edit_mode() else {
            return false;
        };
        let id = "mesh.inset";
        let before = document.editable();
        document.begin_interaction("Inset");
        let _ = document.run(id, &json!({}));
        let editable = match (before, document.editable()) {
            (Some(before), Some(after)) if !std::sync::Arc::ptr_eq(&before, &after) => after,
            _ => {
                // Nothing to inset.
                document.cancel_interaction();
                return false;
            }
        };
        let start: Vec<(u32, Vec3, Vec3)> = editable
            .form
            .inset_offsets()
            .into_iter()
            .map(|(p, offset)| (p, Vec3::from(editable.form.position(p)), offset))
            .collect();
        let world = scene::world_matrix(document.store(), state.node);
        let centre = world.transform_point3(
            start.iter().map(|&(_, at, _)| at).sum::<Vec3>() / start.len().max(1) as f32,
        );
        let view = View::new(&self.camera, size);
        let centre_pixel = view.project(centre).unwrap_or(pixel);
        // How far one pixel reaches at the centre's depth, in the mesh's space.
        let on_plane = |pixel: Vec2| {
            let ray = view.ray(pixel);
            let t = (centre - ray.origin).dot(view.forward) / ray.direction.dot(view.forward);
            ray.origin + ray.direction * t
        };
        let step = on_plane(centre_pixel + Vec2::X) - on_plane(centre_pixel);
        let per_pixel = world.inverse().transform_vector3(step).length();
        self.gesture = Gesture::Inset {
            centre: centre_pixel,
            initial: pixel.distance(centre_pixel),
            per_pixel: if per_pixel.is_finite() {
                per_pixel
            } else {
                0.0
            },
            start,
            width: 0.0,
        };
        self.hot = None;
        true
    }

    /// Return: confirms a modal tool in a view `size` pixels large. Returns whether there was
    /// one.
    pub fn confirm(&mut self, document: &mut Document, size: Vec2) -> bool {
        if self.end_fly(true) {
            return true;
        }
        if let Gesture::PaintSelect { .. } | Gesture::BoxSelect { .. } = self.gesture {
            return self.cancel(document);
        }
        if let Gesture::Knife { path, .. } = &mut self.gesture {
            // Fewer than two points: nothing to cut, the tool just ends.
            let path = std::mem::take(path);
            self.gesture = Gesture::Idle;
            let view = View::new(&self.camera, size);
            if path.len() >= 2
                && let Some(args) = crate::slicing::knife_args(document, &view, &path)
            {
                let _ = document.run("mesh.knife", &args);
            }
            return true;
        }
        if let Gesture::Bisect { start, end } = self.gesture {
            self.gesture = Gesture::Idle;
            let view = View::new(&self.camera, size);
            if let Some(start) = start
                && start.distance(end) > CLICK_SLOP
                && let Some(args) = crate::slicing::bisect_args(document, &view, start, end)
            {
                let _ = document.run("mesh.bisect", &args);
            }
            return true;
        }
        self.typed = None;
        match self.gesture {
            Gesture::Inset { .. } | Gesture::Extrude { .. } | Gesture::Bevel { .. } => {
                // What an adjusted run does: the tool's command, with the value it ended at.
                let (id, args) = match &self.gesture {
                    Gesture::Inset { width, .. } => ("mesh.inset", json!({ "width": width })),
                    Gesture::Bevel { width, .. } => ("mesh.bevel", json!({ "width": width })),
                    Gesture::Extrude { to_mesh, delta, .. } => (
                        "mesh.extrude",
                        json!({ "offset": to_mesh.transform_vector3(*delta).to_array() }),
                    ),
                    _ => unreachable!(),
                };
                self.gesture = Gesture::Idle;
                document.end_interaction();
                document.remember_operation(id, &args);
                true
            }
            // Loop cut needs an edge to cut; without one it carries on.
            Gesture::LoopCut {
                edge: Some(edge),
                cuts,
                ..
            } => {
                self.gesture = Gesture::Idle;
                let _ = document.run("mesh.loop_cut", &json!({"edge": edge, "cuts": cuts}));
                true
            }
            _ => false,
        }
    }

    /// Wheel steps while a tool runs: loop cut's number of cuts, paint select's circle, or
    /// proportional editing's radius during a gizmo drag. Returns whether a tool took them
    /// (instead of the camera zooming).
    pub fn wheel(&mut self, document: &mut Document, steps: f32) -> bool {
        if self.fly_wheel(steps) {
            return true;
        }
        // Proportional editing's radius, during a gizmo drag (ADR-0054): the points it takes
        // along are worked out again, and the change applied to them.
        if let Gesture::Elements {
            proportional: Some(proportional),
            start,
            weights,
            to_mesh,
            change,
            ..
        } = &mut self.gesture
        {
            proportional.radius = (proportional.radius * 1.1f32.powf(steps)).clamp(1e-4, 1e6);
            proportional.resized = true;
            // The points that moved go back to where they started, then the change is applied
            // to those the new radius takes.
            let returned: Vec<(u32, [f32; 3])> = start
                .iter()
                .map(|&(p, at)| (p, to_mesh.transform_point3(at).to_array()))
                .collect();
            (*start, *weights) = proportional.moving();
            let change = *change;
            document.move_points(&returned);
            if let Some(change) = change {
                self.apply_gizmo_change(document, change);
            }
            return true;
        }
        // Paint select's circle grows and shrinks.
        if let Gesture::PaintSelect { .. } = self.gesture {
            self.paint_radius = (self.paint_radius * 1.1f32.powf(steps)).clamp(4.0, 500.0);
            return true;
        }
        let Gesture::LoopCut { cuts, scroll, .. } = &mut self.gesture else {
            return false;
        };
        if self.typed.is_some() {
            return true;
        }
        *scroll += steps;
        let whole = scroll.trunc();
        *scroll -= whole;
        *cuts = (*cuts as i64 + whole as i64).clamp(1, 100) as u32;
        true
    }

    /// Applies a gizmo drag's change since it started: the node's transform, or the selected
    /// points. Returns whether a drag took it.
    fn apply_gizmo_change(&mut self, document: &mut Document, change: GizmoChange) -> bool {
        match &mut self.gesture {
            Gesture::Gizmo {
                node,
                start,
                to_parent,
                parent_rotation,
                change: made,
                ..
            } => {
                *made = Some(change);
                let node = pack(*node).to_string();
                let args = match change {
                    GizmoChange::Translate(delta) => {
                        let translation = start.translation + *to_parent * delta;
                        json!({"node": node, "translation": translation.to_array()})
                    }
                    GizmoChange::Rotate(world) => {
                        // A world rotation R turns the node's world rotation P·q into R·P·q,
                        // so its local rotation becomes P⁻¹·R·P·q.
                        let rotation =
                            (parent_rotation.inverse() * world * *parent_rotation * start.rotation)
                                .normalize();
                        json!({"node": node, "rotation": rotation.to_array()})
                    }
                    GizmoChange::Scale(factors) => {
                        json!({"node": node, "scale": (start.scale * factors).to_array()})
                    }
                };
                // A failure means the node vanished mid-drag; the next release ends the drag.
                let _ = document.run("node.set_transform", &args);
                true
            }
            Gesture::Elements {
                drag,
                origin,
                to_mesh,
                start,
                weights,
                change: made,
                ..
            } => {
                use mishmesh_runtime::proportional::{partial_rotation, partial_scale};
                *made = Some(change);
                let origin = *origin;
                let axes = drag.axes();
                let moved: Vec<(u32, [f32; 3])> = start
                    .iter()
                    .zip(weights.iter())
                    .map(|(&(point, at), &weight)| {
                        let at = match change {
                            GizmoChange::Translate(delta) => at + delta * weight,
                            GizmoChange::Rotate(rotation) => {
                                origin + partial_rotation(rotation, weight) * (at - origin)
                            }
                            // Along the gizmo's axes, which needn't be the world's.
                            GizmoChange::Scale(factors) => {
                                let factors = partial_scale(factors, weight);
                                let offset = at - origin;
                                origin
                                    + axes
                                        .iter()
                                        .zip(factors.to_array())
                                        .map(|(&axis, f)| axis * offset.dot(axis) * f)
                                        .sum::<Vec3>()
                            }
                        };
                        (point, to_mesh.transform_point3(at).to_array())
                    })
                    .collect();
                document.move_points(&moved);
                true
            }
            _ => false,
        }
    }

    /// What adjusting a finished gizmo drag runs (ADR-0050): `transform.move`, `.rotate` or
    /// `.scale` with the change it made.
    fn gizmo_operation(&self) -> Option<(&'static str, serde_json::Value)> {
        use mishmesh_runtime::transform_by::{move_args, rotate_args, scale_args};
        let (Gesture::Gizmo {
            drag,
            change: Some(change),
            ..
        }
        | Gesture::Elements {
            drag,
            change: Some(change),
            ..
        }) = &self.gesture
        else {
            return None;
        };
        let (id, mut args) = match *change {
            GizmoChange::Translate(delta) => ("transform.move", move_args(delta)),
            GizmoChange::Rotate(rotation) => ("transform.rotate", rotate_args(rotation)),
            GizmoChange::Scale(factors) => ("transform.scale", scale_args(factors, drag.axes())),
        };
        if let Gesture::Elements {
            proportional: Some(proportional),
            ..
        } = &self.gesture
        {
            args["proportional"] = json!({
                "radius": proportional.radius,
                "falloff": proportional.falloff.name(),
            });
        }
        Some((id, args))
    }

    /// Proportional editing's circle while a gizmo drag uses it (ADR-0054): its centre and
    /// radius in pixels.
    pub(crate) fn proportional_circle(&self, size: Vec2) -> Option<(Vec2, f32)> {
        let Gesture::Elements {
            origin,
            proportional: Some(proportional),
            ..
        } = &self.gesture
        else {
            return None;
        };
        let view = View::new(&self.camera, size);
        let centre = view.project(*origin)?;
        Some((centre, proportional.radius / view.pixel_size(*origin)))
    }

    /// The selection area box or paint select shows, in pixels, while one runs (ADR-0051).
    pub(crate) fn selection_region(&self) -> Option<crate::edit::Region> {
        match self.gesture {
            Gesture::BoxSelect {
                start: Some(start),
                end,
                ..
            } => Some(crate::edit::Region::Rect(start, end)),
            Gesture::PaintSelect { .. } => Some(crate::edit::Region::Circle(
                self.last_pointer,
                self.paint_radius * self.ui_scale,
            )),
            _ => None,
        }
    }

    /// Selects or deselects (`op`) the edited mesh's elements in `region`. Returns whether the
    /// selection changed.
    fn select_region(
        &self,
        document: &mut Document,
        size: Vec2,
        region: crate::edit::Region,
        op: SelectOp,
    ) -> bool {
        let (Some(state), Some(editable)) = (document.edit_mode(), document.editable()) else {
            return false;
        };
        let world = scene::world_matrix(document.store(), state.node);
        let view = View::new(&self.camera, size);
        let ids = crate::edit::inside(
            document.store(),
            &editable.form,
            world,
            state.domain,
            &view,
            region,
        );
        if ids.is_empty() && op != SelectOp::Replace {
            return false;
        }
        document.select_elements(&ids, op)
    }

    /// Paints with paint select's circle at `pixel`, if its button is down.
    fn paint_selection(&mut self, document: &mut Document, size: Vec2, pixel: Vec2) -> bool {
        let Gesture::PaintSelect {
            painting: Some(op),
            soft,
        } = self.gesture
        else {
            return false;
        };
        let radius = self.paint_radius * self.ui_scale;
        if soft {
            return self.paint_soft(document, size, pixel, radius, op == SelectOp::Remove);
        }
        self.select_region(
            document,
            size,
            crate::edit::Region::Circle(pixel, radius),
            op,
        )
    }

    /// One dab of soft selection (ADR-0055): the points under the circle at `pixel` gain an
    /// amount (lose it, with `remove`), most at its middle and none at its edge, as a brush.
    /// Selected points stay selected.
    fn paint_soft(
        &self,
        document: &mut Document,
        size: Vec2,
        pixel: Vec2,
        radius: f32,
        remove: bool,
    ) -> bool {
        /// How much a dab adds at the circle's middle.
        const STRENGTH: f32 = 0.2;
        let (Some(state), Some(editable)) = (document.edit_mode(), document.editable()) else {
            return false;
        };
        let world = scene::world_matrix(document.store(), state.node);
        let view = View::new(&self.camera, size);
        let form = &editable.form;
        let amounts: Vec<(u32, f32)> = crate::edit::inside(
            document.store(),
            form,
            world,
            mishmesh_mesh::polygon::SelectDomain::Point,
            &view,
            crate::edit::Region::Circle(pixel, radius),
        )
        .into_iter()
        .filter_map(|p| {
            let at = view.project(world.transform_point3(Vec3::from(form.position(p))))?;
            let t = (1.0 - at.distance(pixel) / radius).clamp(0.0, 1.0);
            let change = STRENGTH * t * t * (3.0 - 2.0 * t);
            let amount = form.soft(p) + if remove { -change } else { change };
            (change > 0.0).then_some((p, amount))
        })
        .collect();
        !amounts.is_empty() && document.set_soft_amounts(&amounts)
    }

    /// Ends carrying the view along with a drag, keeping where it went or going back.
    fn end_carry(&mut self, keep: bool) {
        if !keep {
            self.camera.target -= self.carried;
        }
        self.carried = Vec3::ZERO;
        self.carry_anchor = None;
        self.last_move = Vec3::ZERO;
    }

    /// A trackpad's two-finger move of `delta` pixels while nothing else is going on: the view
    /// pans with the fingers, as in Reality Composer, or with `orbit` (Option) turns.
    pub fn scroll(&mut self, size: Vec2, delta: Vec2, orbit: bool) {
        self.leave_camera();
        if orbit {
            self.turn = None;
            let centre = size * 0.5;
            self.orbit(centre, centre + delta, size);
        } else {
            self.camera.pan(delta.x, delta.y, size.y);
        }
    }

    /// Whether no drag or modal tool is running.
    pub fn idle(&self) -> bool {
        matches!(self.gesture, Gesture::Idle)
    }

    /// Orbits the camera for a drag from `from` to `to`: turntable, or arcball when that's
    /// chosen (ADR-0056).
    fn orbit(&mut self, from: Vec2, to: Vec2, size: Vec2) {
        if self.arcball {
            self.camera.arcball(from, to, size);
        } else {
            let delta = to - from;
            self.camera.orbit(delta.x, delta.y);
        }
    }

    /// Where the pointer is, in pixels.
    pub fn pointer_pixel(&self) -> Vec2 {
        self.last_pointer
    }

    /// The running tool's value, for showing by the pointer; `None` when no tool with one runs.
    pub fn tool_value(&self) -> Option<ToolValue> {
        use mishmesh_runtime::ParamKind;
        let (label, kind, value) = match &self.gesture {
            Gesture::Bevel { width, .. } | Gesture::Inset { width, .. } => {
                ("Width", ParamKind::Length, f64::from(*width))
            }
            Gesture::Extrude {
                normal,
                direction,
                delta,
                ..
            } => {
                let along = direction.or(*normal);
                let distance = along.map_or(delta.length(), |n| delta.dot(n));
                ("Distance", ParamKind::Length, f64::from(distance))
            }
            Gesture::LoopCut { cuts, .. } => ("Cuts", ParamKind::Count, f64::from(*cuts)),
            Gesture::Gizmo { drag, change, .. } | Gesture::Elements { drag, change, .. } => {
                let (label, kind, none) = match drag.mode() {
                    GizmoMode::Translate => ("Move", ParamKind::Length, 0.0),
                    GizmoMode::Rotate => ("Angle", ParamKind::Angle, 0.0),
                    GizmoMode::Scale => ("Scale", ParamKind::Scale, 1.0),
                };
                let amount = change.map_or(none, |change| drag.amount(change));
                (label, kind, f64::from(amount))
            }
            _ => return None,
        };
        let valid = self
            .typed
            .as_deref()
            .is_none_or(|text| mishmesh_runtime::units::parse(text, kind).is_some());
        Some(ToolValue {
            label,
            kind,
            value,
            typed: self.typed.clone(),
            valid,
        })
    }

    /// Text typed while a tool runs: `text` is added to what's been typed so far, or with
    /// `erase` the last character is taken back. Returns whether a tool took it (redraw).
    pub fn type_value(
        &mut self,
        document: &mut Document,
        size: Vec2,
        text: &str,
        erase: bool,
    ) -> bool {
        let Some(current) = self.tool_value() else {
            return false;
        };
        // Moving in a plane or the screen takes more than one number.
        if let Gesture::Gizmo { drag, .. } | Gesture::Elements { drag, .. } = &self.gesture
            && drag.typed(1.0).is_none()
        {
            return false;
        }
        // Extrude needs a direction for a typed distance.
        if let Gesture::Extrude {
            normal: None,
            direction: None,
            ..
        } = self.gesture
        {
            return false;
        }
        let mut typed = self.typed.take().unwrap_or_default();
        if erase {
            typed.pop();
        } else {
            typed.push_str(text);
        }
        if typed.is_empty() {
            // The pointer has the value again, from where it is now.
            self.typed = None;
            let _ = self.pointer_move(document, size, self.last_pointer);
            return true;
        }
        let value = mishmesh_runtime::units::parse(&typed, current.kind);
        self.typed = Some(typed);
        if let Some(value) = value {
            self.set_tool_value(document, value);
        }
        true
    }

    /// Sets the running tool's value (in the mesh's units, or a count), applying it. Returns
    /// whether anything changed.
    fn set_tool_value(&mut self, document: &mut Document, value: f64) -> bool {
        match &mut self.gesture {
            Gesture::Bevel { width, .. } => {
                let wanted = value.max(0.0) as f32;
                if (wanted - *width).abs() <= f32::EPSILON {
                    return false;
                }
                *width = wanted;
                // Again from the unbevelled mesh.
                document.cancel_interaction();
                document.begin_interaction("Bevel");
                if wanted > 0.0 {
                    let _ = document.run("mesh.bevel", &json!({ "width": wanted }));
                }
                true
            }
            Gesture::Inset { start, width, .. } => {
                let wanted = value.max(0.0) as f32;
                *width = wanted;
                let moved: Vec<(u32, [f32; 3])> = start
                    .iter()
                    .map(|&(point, at, offset)| (point, (at + offset * wanted).to_array()))
                    .collect();
                document.move_points(&moved);
                true
            }
            Gesture::Extrude {
                direction,
                normal,
                to_mesh,
                start,
                delta,
                ..
            } => {
                let Some(along) = direction.or(*normal) else {
                    return false;
                };
                *delta = along * value as f32;
                let (to_mesh, delta) = (*to_mesh, *delta);
                let moved: Vec<(u32, [f32; 3])> = start
                    .iter()
                    .map(|&(point, at)| (point, to_mesh.transform_point3(at + delta).to_array()))
                    .collect();
                document.move_points(&moved);
                true
            }
            Gesture::LoopCut { cuts, .. } => {
                let wanted = value.round().clamp(1.0, 100.0) as u32;
                std::mem::replace(cuts, wanted) != wanted
            }
            Gesture::Gizmo { drag, .. } | Gesture::Elements { drag, .. } => {
                let Some(change) = drag.typed(value as f32) else {
                    return false;
                };
                self.apply_gizmo_change(document, change)
            }
            _ => false,
        }
    }

    /// What a running tool draws instead of the gizmo: loop cut's preview, nothing for inset.
    /// `None` when no tool runs.
    pub fn tool_overlay(&self, document: &Document, size: Vec2) -> Option<Vec<OverlayVertex>> {
        match &self.gesture {
            Gesture::Knife { path, hover } => {
                let view = View::new(&self.camera, size);
                Some(crate::slicing::knife_overlay(document, &view, path, *hover))
            }
            Gesture::Bisect { start, end } => {
                let view = View::new(&self.camera, size);
                Some(match start {
                    Some(start) => crate::slicing::bisect_overlay(
                        document,
                        &view,
                        self.camera.target,
                        *start,
                        *end,
                    ),
                    None => Vec::new(),
                })
            }
            _ => None,
        }
        .or_else(|| self.loop_cut_overlay(document, size))
    }

    /// Loop cut's and inset's part of [`Self::tool_overlay`].
    fn loop_cut_overlay(&self, document: &Document, size: Vec2) -> Option<Vec<OverlayVertex>> {
        match self.gesture {
            Gesture::Inset { .. }
            | Gesture::Bevel { .. }
            | Gesture::BoxSelect { .. }
            | Gesture::PaintSelect { .. } => Some(Vec::new()),
            Gesture::LoopCut { edge, cuts, .. } => {
                let mut out = Vec::new();
                let (Some(edge), Some(state), Some(editable)) =
                    (edge, document.edit_mode(), document.editable())
                else {
                    return Some(out);
                };
                let world = scene::world_matrix(document.store(), state.node);
                let view = View::new(&self.camera, size);
                for [a, b] in editable.form.loop_cut_preview(edge, cuts) {
                    let (a, b) = (world.transform_point3(a), world.transform_point3(b));
                    let middle = (a + b) * 0.5;
                    ribbon(
                        &mut out,
                        &[a, b],
                        view.toward_viewer(middle),
                        view.pixel_size(middle) * PREVIEW_WIDTH,
                        PREVIEW_COLOR,
                        |_| true,
                    );
                }
                Some(out)
            }
            _ => None,
        }
    }

    pub fn pointer_down(
        &mut self,
        document: &mut Document,
        size: Vec2,
        pixel: Vec2,
        button: Button,
        modifiers: Modifiers,
    ) -> bool {
        self.pointer = pixel;
        self.last_pointer = pixel;
        match (&mut self.gesture, button) {
            (Gesture::Knife { .. } | Gesture::Bisect { .. }, Button::Right) => {
                return self.cancel(document);
            }
            (Gesture::Knife { .. }, Button::Left) => {
                let view = View::new(&self.camera, size);
                let under = self.knife_point(document, &view, pixel);
                let Gesture::Knife { path, hover } = &mut self.gesture else {
                    unreachable!()
                };
                *hover = under;
                // Over nothing, the click adds nothing; the tool carries on.
                let Some(point) = under else {
                    return false;
                };
                if path.last() != Some(&point) {
                    path.push(point);
                }
                return true;
            }
            (Gesture::Bisect { start, end }, Button::Left) => {
                *start = Some(pixel);
                *end = pixel;
                return true;
            }
            (Gesture::Knife { .. } | Gesture::Bisect { .. }, Button::Middle) => return false,
            (Gesture::BoxSelect { start, end, .. }, Button::Left) => {
                *start = Some(pixel);
                *end = pixel;
                return true;
            }
            (Gesture::PaintSelect { painting, soft }, Button::Left) => {
                *painting = Some(if modifiers.ctrl {
                    SelectOp::Remove
                } else {
                    SelectOp::Add
                });
                *soft = modifiers.alt;
                document.begin_interaction(if modifiers.alt {
                    "Soft Select"
                } else {
                    "Select"
                });
                self.paint_selection(document, size, pixel);
                return true;
            }
            (Gesture::BoxSelect { .. } | Gesture::PaintSelect { .. }, Button::Right) => {
                return self.cancel(document);
            }
            (Gesture::BoxSelect { .. } | Gesture::PaintSelect { .. }, Button::Middle) => {
                return false;
            }
            _ => {}
        }
        // Option/Alt-dragging in edit mode draws a selection box, wherever it starts.
        if button == Button::Left && modifiers.alt && document.edit_mode().is_some() {
            self.gesture = Gesture::BoxSelect {
                start: Some(pixel),
                end: pixel,
                once: true,
            };
            self.hot = None;
            return true;
        }
        if let Gesture::Inset { .. }
        | Gesture::Bevel { .. }
        | Gesture::LoopCut { .. }
        | Gesture::Extrude { .. } = self.gesture
        {
            return match button {
                Button::Left => self.confirm(document, size),
                Button::Right => self.cancel(document),
                Button::Middle => false,
            };
        }
        // The camera preview: its pin keeps it showing, a click on it looks through the camera.
        if button == Button::Left
            && let Some(preview) = &self.preview
        {
            let inside =
                |(min, max): (Vec2, Vec2)| pixel.cmpge(min).all() && pixel.cmple(max).all();
            if inside(preview.collapse) {
                self.preview_collapsed = !self.preview_collapsed;
                return true;
            }
            if inside(preview.pin) {
                self.pinned = if self.pinned == Some(preview.node) {
                    None
                } else {
                    Some(preview.node)
                };
                return true;
            }
            if inside(preview.image) || inside(preview.title) {
                self.through = Some(preview.node);
                return true;
            }
        }
        match button {
            Button::Left if self.nav_cube(size).contains(pixel) => {
                self.gesture = Gesture::Cube {
                    start: pixel,
                    last: pixel,
                    dragged: false,
                };
                false
            }
            Button::Left
                if mishmesh_runtime::brush::mode(document.store())
                    != mishmesh_runtime::brush::BrushMode::None =>
            {
                // On the mesh, a stroke (Ctrl inverts, Shift smooths); off it, the view orbits.
                let view = View::new(&self.camera, size);
                match crate::brushes::start(document, &view, pixel, modifiers.ctrl, modifiers.shift)
                {
                    Some(stroke) => {
                        self.gesture = Gesture::Brush(stroke);
                        true
                    }
                    None => {
                        self.gesture = Gesture::Pending {
                            start: pixel,
                            shift: modifiers.shift,
                        };
                        false
                    }
                }
            }
            Button::Left => {
                if let Some(node) = mishmesh_runtime::edit::value_edit(document.store()) {
                    let view = View::new(&self.camera, size);
                    if let Some(handle) = crate::handles::hit(document.store(), node, &view, pixel)
                    {
                        self.gesture = Gesture::Value { node, handle };
                        self.value_hot = Some(handle);
                        let store = document.store();
                        let label = if store.get(Node::CAMERA, node).is_ok_and(|c| c.is_some()) {
                            "Edit Camera"
                        } else if mishmesh_document::light_of(store, node).is_some() {
                            "Edit Light"
                        } else {
                            "Edit Shape"
                        };
                        document.begin_interaction(label);
                        return true;
                    }
                }
                if let Some(gesture) = self.grab_gizmo(document, size, pixel) {
                    self.gesture = gesture;
                    document.begin_interaction(match self.mode {
                        GizmoMode::Translate => "Move",
                        GizmoMode::Rotate => "Rotate",
                        GizmoMode::Scale => "Scale",
                    });
                    return true;
                }
                self.gesture = Gesture::Pending {
                    start: pixel,
                    shift: modifiers.shift,
                };
                false
            }
            Button::Middle if modifiers.shift => {
                self.gesture = Gesture::Pan {
                    button,
                    last: pixel,
                };
                false
            }
            Button::Middle => {
                self.gesture = Gesture::Orbit {
                    button,
                    last: pixel,
                };
                false
            }
            Button::Right => false,
        }
    }

    fn grab_gizmo(&self, document: &Document, size: Vec2, pixel: Vec2) -> Option<Gesture> {
        let gizmo = self.gizmo(document, size)?;
        let view = View::new(&self.camera, size);
        let handle = gizmo.hit(&view, pixel)?;
        let drag = gizmo.begin_drag(handle, &view, pixel)?;
        if let Some(state) = document.edit_mode() {
            let editable = document.editable()?;
            let world = scene::world_matrix(document.store(), state.node);
            let setting = mishmesh_runtime::proportional::state(document.store());
            let proportional = setting.enabled.then(|| {
                Box::new(Proportional {
                    points: mishmesh_runtime::proportional::points_of(&editable.form, world),
                    radius: setting.radius,
                    falloff: setting.falloff,
                    resized: false,
                })
            });
            let (start, weights) = match &proportional {
                Some(proportional) => proportional.moving(),
                // Selected points, and soft selected ones part of the way (ADR-0055).
                None => editable
                    .form
                    .weighted_points()
                    .into_iter()
                    .map(|(p, weight)| {
                        let position = Vec3::from_array(editable.form.position(p));
                        ((p, world.transform_point3(position)), weight)
                    })
                    .unzip(),
            };
            return Some(Gesture::Elements {
                drag,
                origin: gizmo.origin,
                to_mesh: world.inverse(),
                start,
                weights,
                proportional,
                change: None,
            });
        }
        let node = *document.selection().last()?;
        let store = document.store();
        // From the transform as shown: an animated node starts from its pose (ADR-0016).
        if !store.contains(node) {
            return None;
        }
        let (translation, rotation, scale) = mishmesh_runtime::anim::posed_trs(store, node);
        let start = Transform {
            translation: Vec3::from(translation),
            rotation: Quat::from_array(rotation),
            scale: Vec3::from(scale),
        };
        let parent = store.get(Node::PARENT, node).ok().copied().flatten();
        let parent_world = parent.map(|parent| scene::world_matrix(store, parent));
        Some(Gesture::Gizmo {
            drag,
            node,
            start,
            to_parent: parent_world.map_or(Mat3::IDENTITY, |m| Mat3::from_mat4(m).inverse()),
            parent_rotation: parent_world.map_or(Quat::IDENTITY, |m| {
                m.to_scale_rotation_translation().1.normalize()
            }),
            change: None,
        })
    }

    /// The pointer left the view: hover highlights go out, unless a drag holds them. Returns
    /// whether to redraw.
    pub fn pointer_leave(&mut self) -> bool {
        if !matches!(self.gesture, Gesture::Idle) {
            return false;
        }
        self.hot.take().is_some() | self.cube_hot.take().is_some()
    }

    pub fn pointer_move(&mut self, document: &mut Document, size: Vec2, pixel: Vec2) -> bool {
        // Gizmo drags follow the pointer at a tenth of its speed while Shift is held, and snap
        // to increments while Ctrl is (finer ones with Shift too).
        let precise = if self.modifiers.shift { 0.1 } else { 1.0 };
        self.pointer += (pixel - self.last_pointer) * precise;
        self.last_pointer = pixel;
        let (pointer, modifiers) = (self.pointer, self.modifiers);
        let refine = |drag: &GizmoDrag, view: &View, change: GizmoChange| {
            if modifiers.ctrl {
                drag.snap(change, view, modifiers.shift)
            } else {
                change
            }
        };
        match &mut self.gesture {
            Gesture::Idle
                if mishmesh_runtime::brush::mode(document.store())
                    != mishmesh_runtime::brush::BrushMode::None =>
            {
                // The brush ring follows the pointer over the mesh.
                let view = View::new(&self.camera, size);
                let hover = crate::brushes::hover(document, &view, pixel);
                let changed = hover.is_some() || self.brush_hover.is_some();
                self.brush_hover = hover;
                changed
            }
            Gesture::Brush(stroke) => {
                let view = View::new(&self.camera, size);
                let changed = crate::brushes::drag(
                    stroke,
                    document,
                    &view,
                    pixel,
                    self.modifiers.ctrl,
                    self.modifiers.shift,
                );
                self.brush_hover = crate::brushes::hover(document, &view, pixel);
                changed || self.brush_hover.is_some()
            }
            Gesture::Idle => {
                // Hover: highlight the cube's face or the gizmo handle under the pointer.
                let cube = self.nav_cube(size);
                let cube_hot = cube.view_at(pixel);
                let view = View::new(&self.camera, size);
                let hot = if cube.contains(pixel) {
                    None
                } else {
                    self.gizmo(document, size)
                        .and_then(|gizmo| gizmo.hit(&view, pixel))
                };
                let value_hot = mishmesh_runtime::edit::value_edit(document.store())
                    .filter(|_| !cube.contains(pixel))
                    .and_then(|node| crate::handles::hit(document.store(), node, &view, pixel));
                let changed =
                    hot != self.hot || cube_hot != self.cube_hot || value_hot != self.value_hot;
                self.hot = if value_hot.is_some() { None } else { hot };
                self.cube_hot = cube_hot;
                self.value_hot = value_hot;
                changed
            }
            Gesture::Cube {
                start,
                last,
                dragged,
            } => {
                if !*dragged && pixel.distance(*start) <= CLICK_SLOP {
                    return false;
                }
                *dragged = true;
                let from = std::mem::replace(last, pixel);
                self.turn = None;
                self.cube_hot = None;
                self.leave_camera();
                self.orbit(from, pixel, size);
                true
            }
            Gesture::Pending { start, shift } => {
                if pixel.distance(*start) <= CLICK_SLOP {
                    return false;
                }
                let last = *start;
                self.gesture = if *shift {
                    Gesture::Pan {
                        button: Button::Left,
                        last,
                    }
                } else {
                    Gesture::Orbit {
                        button: Button::Left,
                        last,
                    }
                };
                self.pointer_move(document, size, pixel)
            }
            Gesture::Orbit { last, .. } => {
                let from = std::mem::replace(last, pixel);
                self.turn = None;
                self.leave_camera();
                self.orbit(from, pixel, size);
                true
            }
            Gesture::Pan { last, .. } => {
                let delta = pixel - *last;
                *last = pixel;
                self.leave_camera();
                self.camera.pan(delta.x, delta.y, size.y);
                true
            }
            Gesture::Value { node, handle } => {
                let view = View::new(&self.camera, size);
                // Off anywhere meaningful (straight down an axis), the value stays.
                match crate::handles::drag(document.store(), *node, &view, *handle, pixel) {
                    Some(serde_json::Value::Array(sets)) => {
                        for args in sets {
                            let _ = document.run("table.set", &args);
                        }
                    }
                    Some(args) => {
                        let _ = document.run("table.set", &args);
                    }
                    None => {}
                }
                true
            }
            // A typed amount holds; only its readout follows the pointer (ADR-0050).
            Gesture::Gizmo { .. } | Gesture::Elements { .. } if self.typed.is_some() => true,
            Gesture::Gizmo { drag, .. } | Gesture::Elements { drag, .. } => {
                self.hot = Some(drag.handle);
                // The drag sees the view as it was before carrying it along, so the pointer
                // keeps moving the object as far as before.
                let mut uncarried = self.camera;
                uncarried.target -= self.carried;
                let view = View::new(&uncarried, size);
                let Some(change) = drag.update(&view, pointer) else {
                    return false;
                };
                let change = refine(drag, &view, change);
                // Option/Alt held: the view moves along with the move (ADR-0058).
                match change {
                    GizmoChange::Translate(delta) if self.modifiers.alt => {
                        let anchor = *self
                            .carry_anchor
                            .get_or_insert(self.last_move - self.carried);
                        let carried = delta - anchor;
                        self.camera.target += carried - self.carried;
                        self.carried = carried;
                        self.last_move = delta;
                    }
                    GizmoChange::Translate(delta) => {
                        self.carry_anchor = None;
                        self.last_move = delta;
                    }
                    _ => self.carry_anchor = None,
                }
                self.apply_gizmo_change(document, change)
            }
            // The value is typed; only its readout follows the pointer.
            Gesture::Extrude { .. } | Gesture::Bevel { .. } | Gesture::Inset { .. }
                if self.typed.is_some() =>
            {
                true
            }
            Gesture::Extrude {
                origin,
                direction,
                grab,
                to_mesh,
                start,
                delta: moved_by,
                ..
            } => {
                let view = View::new(&self.camera, size);
                let Some(at) = extrude_point(&view, *origin, *direction, pointer) else {
                    return false;
                };
                let mut delta = at - *grab;
                if modifiers.ctrl {
                    let step = 10f32.powf((view.pixel_size(*origin) * 16.0).log10().ceil())
                        / if modifiers.shift { 10.0 } else { 1.0 };
                    delta = (delta / step).round() * step;
                }
                *moved_by = delta;
                let to_mesh = *to_mesh;
                let moved: Vec<(u32, [f32; 3])> = start
                    .iter()
                    .map(|&(point, at)| (point, to_mesh.transform_point3(at + delta).to_array()))
                    .collect();
                document.move_points(&moved);
                true
            }
            Gesture::Bevel {
                centre,
                initial,
                per_pixel,
                ..
            } => {
                let wanted = (pixel.distance(*centre) - *initial).max(0.0) * *per_pixel;
                self.set_tool_value(document, f64::from(wanted));
                // The readout follows the pointer either way.
                true
            }
            Gesture::Inset {
                centre,
                initial,
                per_pixel,
                ..
            } => {
                let width = (*initial - pixel.distance(*centre)).max(0.0) * *per_pixel;
                self.set_tool_value(document, f64::from(width));
                true
            }
            Gesture::Knife { .. } => {
                let view = View::new(&self.camera, size);
                let under = self.knife_point(document, &view, pixel);
                let Gesture::Knife { hover, .. } = &mut self.gesture else {
                    unreachable!()
                };
                std::mem::replace(hover, under) != under
            }
            Gesture::Bisect { start, end } => {
                *end = pixel;
                start.is_some()
            }
            Gesture::BoxSelect { start, end, .. } => {
                *end = pixel;
                start.is_some()
            }
            // The circle follows the pointer, painting while the button is down.
            Gesture::PaintSelect { .. } => {
                self.paint_selection(document, size, pixel);
                true
            }
            Gesture::LoopCut { .. } => {
                let under = self.edge_under(document, size, pixel);
                let Gesture::LoopCut { edge, .. } = &mut self.gesture else {
                    unreachable!()
                };
                *edge = under;
                // The readout follows the pointer.
                true
            }
        }
    }

    pub fn pointer_up(&mut self, document: &mut Document, size: Vec2, button: Button) -> bool {
        if let Gesture::Brush(_) = self.gesture {
            if button == Button::Left {
                self.gesture = Gesture::Idle;
                document.end_interaction();
                return true;
            }
            return false;
        }
        // A click off the mesh with a brush selects nothing.
        if matches!(self.gesture, Gesture::Pending { .. })
            && button == Button::Left
            && mishmesh_runtime::brush::mode(document.store())
                != mishmesh_runtime::brush::BrushMode::None
        {
            self.gesture = Gesture::Idle;
            return false;
        }
        match self.gesture {
            Gesture::Pending { start, shift } if button == Button::Left => {
                self.gesture = Gesture::Idle;
                let view = View::new(&self.camera, size);
                if let Some(state) = document.edit_mode() {
                    let editable = document.editable();
                    let picked = editable.and_then(|editable| {
                        let world = scene::world_matrix(document.store(), state.node);
                        crate::edit::pick(
                            document.store(),
                            &editable.form,
                            world,
                            state.domain,
                            &view,
                            start,
                        )
                    });
                    return match picked {
                        Some(id) => document.select_elements(
                            &[id],
                            if shift {
                                SelectOp::Toggle
                            } else {
                                SelectOp::Replace
                            },
                        ),
                        None if !shift => document.select_elements(&[], SelectOp::Replace),
                        None => false,
                    };
                }
                let ray = view.ray(start);
                // Lights and cameras draw over the scene, so a click on one picks it first.
                let light = crate::lights::pick(
                    &crate::lights::scene_lights(document.store()),
                    &view,
                    start,
                );
                let through = self.through;
                let camera = || {
                    let mut cameras = crate::cameras::scene_cameras(document.store());
                    cameras.retain(|camera| Some(camera.node) != through);
                    crate::cameras::pick(&cameras, &view, start)
                };
                match light
                    .or_else(camera)
                    .or_else(|| scene::pick(document.store(), &ray))
                {
                    Some(node) => document.select(
                        &[node],
                        if shift {
                            SelectMode::Toggle
                        } else {
                            SelectMode::Replace
                        },
                    ),
                    None if !shift => document.select(&[], SelectMode::Replace),
                    None => return false,
                }
                true
            }
            Gesture::Gizmo { .. } | Gesture::Elements { .. } if button == Button::Left => {
                // The view stays where it was carried to.
                self.end_carry(true);
                let operation = self.gizmo_operation();
                let resized = match &self.gesture {
                    Gesture::Elements {
                        proportional: Some(proportional),
                        ..
                    } if proportional.resized => Some(proportional.radius),
                    _ => None,
                };
                self.gesture = Gesture::Idle;
                self.typed = None;
                document.end_interaction();
                // The radius the wheel set stays for the next drag.
                if let Some(radius) = resized {
                    let _ = document.run("proportional.set", &json!({ "radius": radius }));
                }
                if let Some((id, args)) = operation {
                    document.remember_operation(id, &args);
                }
                true
            }
            Gesture::Value { .. } if button == Button::Left => {
                self.gesture = Gesture::Idle;
                document.end_interaction();
                true
            }
            Gesture::BoxSelect {
                start: Some(start),
                end,
                once,
            } if button == Button::Left => {
                // A click (no box) keeps B's tool waiting for a drag; Alt's ends.
                if start.distance(end) <= CLICK_SLOP {
                    self.gesture = if once {
                        Gesture::Idle
                    } else {
                        Gesture::BoxSelect {
                            start: None,
                            end,
                            once,
                        }
                    };
                    return true;
                }
                self.gesture = Gesture::Idle;
                let op = if self.modifiers.ctrl {
                    SelectOp::Remove
                } else if self.modifiers.shift {
                    SelectOp::Add
                } else {
                    SelectOp::Replace
                };
                self.select_region(document, size, crate::edit::Region::Rect(start, end), op);
                true
            }
            Gesture::PaintSelect {
                painting: Some(_), ..
            } if button == Button::Left => {
                self.gesture = Gesture::PaintSelect {
                    painting: None,
                    soft: false,
                };
                document.end_interaction();
                true
            }
            Gesture::Cube { start, dragged, .. } if button == Button::Left => {
                self.gesture = Gesture::Idle;
                if dragged {
                    return false;
                }
                match self.nav_cube(size).view_at(start) {
                    Some(view) => {
                        // Clicking the side already looked from turns round to the other one.
                        let view = if self.turn.is_none() && self.camera.axis_view() == Some(view) {
                            view.opposite()
                        } else {
                            view
                        };
                        self.turn_to(view);
                        true
                    }
                    None => false,
                }
            }
            // A line dragged far enough cuts; a click starts over.
            Gesture::Bisect {
                start: Some(start),
                end,
            } if button == Button::Left => {
                if start.distance(end) > CLICK_SLOP {
                    return self.confirm(document, size);
                }
                self.gesture = Gesture::Bisect { start: None, end };
                false
            }
            Gesture::Orbit { button: held, .. } | Gesture::Pan { button: held, .. }
                if held == button =>
            {
                self.gesture = Gesture::Idle;
                false
            }
            _ => false,
        }
    }

    /// Esc: abandons a gizmo drag or a modal tool, putting everything back.
    pub fn cancel(&mut self, document: &mut Document) -> bool {
        if self.end_fly(false) {
            return true;
        }
        // An abandoned move takes the view back too.
        self.end_carry(false);
        self.typed = None;
        match self.gesture {
            Gesture::Gizmo { .. }
            | Gesture::Value { .. }
            | Gesture::Elements { .. }
            | Gesture::Inset { .. }
            | Gesture::Bevel { .. }
            | Gesture::Brush(_)
            | Gesture::Extrude { .. } => {
                document.cancel_interaction();
                self.gesture = Gesture::Idle;
                true
            }
            // Nothing changed yet.
            Gesture::LoopCut { .. }
            | Gesture::Knife { .. }
            | Gesture::Bisect { .. }
            | Gesture::BoxSelect { .. } => {
                self.gesture = Gesture::Idle;
                true
            }
            // Paint select ends, keeping what it painted.
            Gesture::PaintSelect { painting, .. } => {
                if painting.is_some() {
                    document.end_interaction();
                }
                self.gesture = Gesture::Idle;
                true
            }
            _ => false,
        }
    }
}

/// Where the extrude tool puts the pointer: on the line through `origin` along `direction`,
/// or else on the plane through it facing the view.
fn extrude_point(view: &View, origin: Vec3, direction: Option<Vec3>, pixel: Vec2) -> Option<Vec3> {
    match direction {
        Some(direction) => view.ray(pixel).closest_on_line(origin, direction),
        None => {
            let ray = view.ray(pixel);
            let t = ray.plane(origin, view.toward_viewer(origin))?;
            Some(ray.at(t))
        }
    }
}

/// Edit mode's Local axes, in world space: Z along the selection's average face normal, X along
/// one of its edges (or any direction across the normal), Y completing them. `None` where the
/// selection has no faces around it, or they cancel out.
pub(crate) fn normal_frame(
    form: &mishmesh_mesh::polygon::PolygonMesh,
    domain: mishmesh_mesh::polygon::SelectDomain,
    world: Mat4,
) -> Option<[Vec3; 3]> {
    use mishmesh_mesh::polygon::SelectDomain;
    let mut faces: Vec<u32> = match domain {
        SelectDomain::Face => form
            .faces()
            .filter(|&f| form.is_selected(SelectDomain::Face, f))
            .collect(),
        SelectDomain::Edge => form
            .edges()
            .filter(|&e| form.is_selected(SelectDomain::Edge, e))
            .flat_map(|e| form.edge_corners(e).collect::<Vec<_>>())
            .map(|c| form.corner_face(c))
            .collect(),
        SelectDomain::Point => form
            .points()
            .filter(|&p| form.is_selected(SelectDomain::Point, p))
            .flat_map(|p| form.point_corners(p))
            .map(|c| form.corner_face(c))
            .collect(),
    };
    faces.sort_unstable();
    faces.dedup();
    let normal: Vec3 = faces.iter().map(|&f| form.face_normal(f)).sum();
    let linear = Mat3::from_mat4(world);
    let n = (linear.inverse().transpose() * normal).normalize_or_zero();
    if n == Vec3::ZERO {
        return None;
    }
    // An edge for the X axis: the first selected edge, else the first face's first edge.
    let edge = match domain {
        SelectDomain::Edge => form
            .edges()
            .find(|&e| form.is_selected(SelectDomain::Edge, e)),
        _ => faces
            .first()
            .and_then(|&f| form.face_corners(f).next())
            .map(|c| form.corner_edge(c)),
    };
    let along = edge.map_or(Vec3::ZERO, |e| {
        let [a, b] = form.edge_points(e);
        linear * (Vec3::from(form.position(b)) - Vec3::from(form.position(a)))
    });
    let mut x = (along - n * along.dot(n)).normalize_or_zero();
    if x == Vec3::ZERO {
        x = if n.y.abs() < 0.9 {
            Vec3::Y.cross(n)
        } else {
            Vec3::X.cross(n)
        }
        .normalize();
    }
    Some([x, n.cross(x), n])
}

#[cfg(test)]
mod tests {
    use super::*;
    use mishmesh_document::{Mesh, Primitive, Scene, SceneRoot};
    use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, Values};
    use mishmesh_store::OrderKey;
    use std::sync::Arc;

    const SIZE: Vec2 = Vec2::new(800.0, 600.0);
    const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
        alt: false,
    };

    #[test]
    fn two_fingers_pan_and_with_option_orbit() {
        let (_, mut controller, _) = setup();
        let (target, yaw) = (controller.camera.target, controller.camera.yaw);
        // Fingers to the right: the scene follows them, so the target goes left.
        controller.scroll(SIZE, Vec2::new(40.0, 0.0), false);
        let moved = controller.camera.target - target;
        assert!(moved.x < 0.0 && moved.y.abs() < 1e-6, "{moved}");
        assert_eq!(controller.camera.yaw, yaw);
        controller.scroll(SIZE, Vec2::new(40.0, 0.0), true);
        assert_ne!(controller.camera.yaw, yaw);
    }

    /// A document with one 2 × 2 quad facing +Z at the origin, seen from +Z.
    fn setup() -> (Document, Controller, Handle<Node>) {
        let mut document = Document::new();
        document.run("node.add", &json!({"name": "Quad"})).unwrap();
        let node = *document.selection().last().unwrap();
        document.select(&[], SelectMode::Replace);
        // Give it a mesh through the store, as an import would.
        let quad = AttributeData {
            encoding: Encoding {
                kind: ElementKind::Vec3,
                ..Default::default()
            },
            values: Values::F32(vec![
                -1., -1., 0., 1., -1., 0., 1., 1., 0., -1., -1., 0., 1., 1., 0., -1., 1., 0.,
            ]),
        };
        document.with_transaction("Add mesh", |tx| {
            let mesh = tx.insert_row(Mesh::default());
            tx.insert_row(Primitive {
                mesh: Some(mesh),
                order: OrderKey::first(),
                attributes: Arc::new(vec![("POSITION".into(), Arc::new(quad))]),
                ..Default::default()
            });
            tx.set(Node::MESH, node, Some(mesh)).unwrap();
        });
        assert!(
            document.store().rows::<Scene>().count() == 1
                && document.store().rows::<SceneRoot>().count() == 1
        );
        let controller = Controller {
            camera: OrbitCamera {
                yaw: 0.0,
                pitch: 0.0,
                distance: 10.0,
                ..OrbitCamera::default()
            },
            ..Controller::default()
        };
        (document, controller, node)
    }

    fn screen(controller: &Controller, point: Vec3) -> Vec2 {
        View::new(&controller.camera, SIZE).project(point).unwrap()
    }

    fn click(
        document: &mut Document,
        controller: &mut Controller,
        pixel: Vec2,
        modifiers: Modifiers,
    ) {
        controller.pointer_down(document, SIZE, pixel, Button::Left, modifiers);
        controller.pointer_up(document, SIZE, Button::Left);
    }

    #[test]
    fn clicks_select_and_clear() {
        let (mut document, mut controller, node) = setup();
        let on_quad = screen(&controller, Vec3::new(0.5, 0.5, 0.0));
        click(&mut document, &mut controller, on_quad, NONE);
        assert_eq!(document.selection(), [node]);
        let empty = screen(&controller, Vec3::new(3.0, 0.0, 0.0));
        click(&mut document, &mut controller, empty, NONE);
        assert!(document.selection().is_empty());
        let shift = Modifiers {
            shift: true,
            ..NONE
        };
        click(&mut document, &mut controller, on_quad, shift);
        assert_eq!(document.selection(), [node]);
        // With the quad selected, its gizmo covers (0.5, 0.5): a click there grabs the gizmo
        // (and, without moving, changes nothing) instead of toggling the selection.
        click(&mut document, &mut controller, on_quad, shift);
        assert_eq!(document.selection(), [node]);
        assert_eq!(
            document.undo_label(),
            Some("Add mesh"),
            "an unmoved handle press leaves no undo step"
        );
        // Away from the gizmo, shift-click toggles.
        let clear_of_gizmo = screen(&controller, Vec3::new(-0.7, -0.7, 0.0));
        click(&mut document, &mut controller, clear_of_gizmo, shift);
        assert!(document.selection().is_empty(), "shift-click toggles");
    }

    #[test]
    fn clicking_a_light_selects_it_over_the_mesh_behind() {
        let (mut document, mut controller, quad) = setup();
        // A point light in front of the quad, over its upper right.
        document.set_placement([0.5, 0.5, 1.0]);
        document
            .run("light.add_point", &serde_json::json!({}))
            .unwrap();
        let light = *document.selection().last().unwrap();
        let empty = screen(&controller, Vec3::new(3.0, 0.0, 0.0));
        click(&mut document, &mut controller, empty, NONE);
        assert!(document.selection().is_empty());

        let on_light = screen(&controller, Vec3::new(0.5, 0.5, 1.0));
        click(&mut document, &mut controller, on_light, NONE);
        assert_eq!(
            document.selection(),
            [light],
            "the light, not the quad behind it"
        );
        // Its drawing turns the active selection colour.
        let mut overlay = Vec::new();
        crate::lights::overlay(
            &crate::lights::scene_lights(document.store()),
            &View::new(&controller.camera, SIZE),
            &document.selection(),
            &mut overlay,
        );
        assert!(!overlay.is_empty());
        assert!(overlay.iter().all(|v| v.color == [1.0, 0.75, 0.2, 1.0]));

        let on_quad = screen(&controller, Vec3::new(-0.5, -0.5, 0.0));
        click(&mut document, &mut controller, on_quad, NONE);
        assert_eq!(
            document.selection(),
            [quad],
            "away from the light, the quad"
        );
    }

    #[test]
    fn dragging_empty_space_or_the_object_orbits() {
        let (mut document, mut controller, node) = setup();
        let on_quad = screen(&controller, Vec3::new(0.5, 0.5, 0.0));
        let yaw = controller.camera.yaw;
        controller.pointer_down(&mut document, SIZE, on_quad, Button::Left, NONE);
        assert!(
            !controller.pointer_move(&mut document, SIZE, on_quad + Vec2::new(2.0, 0.0)),
            "within the click slop"
        );
        assert!(controller.pointer_move(&mut document, SIZE, on_quad + Vec2::new(40.0, 0.0)));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert_ne!(controller.camera.yaw, yaw);
        assert!(document.selection().is_empty(), "a drag isn't a click");
        assert!(document.store().contains(node));
    }

    #[test]
    fn clicking_the_cube_side_looked_from_turns_to_the_other_side() {
        let (mut document, mut controller, _) = setup();
        for view in AxisView::ALL {
            controller.camera.look_from(view);
            let cube = controller.nav_cube(SIZE);
            // Just off the axis ball that may sit in the middle.
            let on_face = cube.centre + Vec2::new(0.6, 0.6) * cube.half;
            controller.pointer_down(&mut document, SIZE, on_face, Button::Left, NONE);
            controller.pointer_up(&mut document, SIZE, Button::Left);
            while controller.step_turn() {}
            assert_eq!(
                controller.camera.axis_view(),
                Some(view.opposite()),
                "{view:?}"
            );
        }
        // Another side still turns to that side.
        controller.camera.look_from(AxisView::Front);
        controller.camera.yaw += 0.3;
        let cube = controller.nav_cube(SIZE);
        let on_face = cube.centre + Vec2::new(0.6, 0.6) * cube.half;
        let view = cube.view_at(on_face).unwrap();
        controller.pointer_down(&mut document, SIZE, on_face, Button::Left, NONE);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        while controller.step_turn() {}
        assert_eq!(controller.camera.axis_view(), Some(view));
    }

    #[test]
    fn option_during_a_move_carries_the_view_along() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        let camera = controller.camera;
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        // Pixels along the X arrow, 0.5 apart, as the view first was.
        let along = |step: f32| screen(&controller, Vec3::X * (gizmo.size * 0.9 + step * 0.5));
        let pixels: Vec<Vec2> = (0..=6).map(|step| along(step as f32)).collect();
        let translation =
            |document: &Document| document.store().get(Node::TRANSLATION, node).unwrap()[0];

        controller.pointer_down(&mut document, SIZE, pixels[0], Button::Left, NONE);
        controller.pointer_move(&mut document, SIZE, pixels[2]);
        assert!((translation(&document) - 1.0).abs() < 1e-3);
        assert_eq!(controller.camera, camera);
        // Option held from here: the node goes on following the pointer as before, and the view
        // moves as far, so the node stays put on screen.
        controller.modifiers = Modifiers { alt: true, ..NONE };
        controller.pointer_move(&mut document, SIZE, pixels[3]);
        controller.pointer_move(&mut document, SIZE, pixels[4]);
        assert!((translation(&document) - 2.0).abs() < 1e-3);
        assert!(
            controller.camera.target.distance(camera.target + Vec3::X) < 1e-3,
            "{}",
            controller.camera.target
        );
        // Let go of Option: the view stays, the node moves on.
        controller.modifiers = NONE;
        controller.pointer_move(&mut document, SIZE, pixels[6]);
        assert!((translation(&document) - 3.0).abs() < 1e-3);
        assert!(controller.camera.target.distance(camera.target + Vec3::X) < 1e-3);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert!(controller.camera.target.distance(camera.target + Vec3::X) < 1e-3);

        // Esc takes the view back with the node.
        let camera = controller.camera;
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        let start = screen(&controller, gizmo.origin + Vec3::X * gizmo.size * 0.9);
        let further = screen(
            &controller,
            gizmo.origin + Vec3::X * (gizmo.size * 0.9 + 1.0),
        );
        controller.pointer_down(&mut document, SIZE, start, Button::Left, NONE);
        controller.modifiers = Modifiers { alt: true, ..NONE };
        controller.pointer_move(&mut document, SIZE, further);
        assert_ne!(controller.camera, camera);
        assert!(controller.cancel(&mut document));
        controller.modifiers = NONE;
        assert_eq!(controller.camera, camera);
        assert!((translation(&document) - 3.0).abs() < 1e-3);
    }

    #[test]
    fn dragging_a_gizmo_handle_moves_the_node_not_the_camera() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        let camera = controller.camera;
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        let handle = screen(&controller, Vec3::X * gizmo.size * 0.9);
        assert!(
            controller.pointer_move(&mut document, SIZE, handle),
            "hovering highlights"
        );
        assert_eq!(controller.hot, Some(GizmoHandle::Axis(0)));
        controller.pointer_down(&mut document, SIZE, handle, Button::Left, NONE);
        for step in 1..=4 {
            let to = screen(
                &controller,
                Vec3::X * (gizmo.size * 0.9 + step as f32 * 0.5),
            );
            controller.pointer_move(&mut document, SIZE, to);
        }
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert_eq!(controller.camera, camera, "the camera didn't move");
        let translation = *document.store().get(Node::TRANSLATION, node).unwrap();
        assert!(
            (translation[0] - 2.0).abs() < 1e-3 && translation[1].abs() < 1e-4,
            "{translation:?}"
        );
        assert_eq!(document.undo_label(), Some("Move"));
        document.undo();
        assert_eq!(
            *document.store().get(Node::TRANSLATION, node).unwrap(),
            [0.0; 3],
            "one undo step"
        );
    }

    #[test]
    fn box_and_paint_select_take_what_they_cover() {
        use mishmesh_mesh::polygon::SelectDomain;
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("mesh.select_none", &json!({})).unwrap();
        let selected = |document: &Document| {
            let form = &document.editable().unwrap().form;
            let mut at: Vec<[f32; 3]> = form
                .selected_points()
                .into_iter()
                .map(|p| form.position(p))
                .collect();
            at.sort_by(|a, b| a.partial_cmp(b).unwrap());
            at
        };
        let camera = controller.camera;
        let at = |x: f32, y: f32| {
            View::new(&camera, SIZE)
                .project(Vec3::new(x, y, 0.0))
                .unwrap()
        };

        // B, then a box around the right side's two corners.
        assert!(controller.start_tool(&mut document, SIZE, at(0.0, 0.0), "mesh.select_box"));
        assert!(
            controller.tool_overlay(&document, SIZE).is_some(),
            "no gizmo meanwhile"
        );
        controller.pointer_down(&mut document, SIZE, at(0.5, 1.5), Button::Left, NONE);
        controller.pointer_move(&mut document, SIZE, at(1.5, -1.5));
        assert!(controller.selection_region().is_some());
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert_eq!(selected(&document), [[1.0, -1.0, 0.0], [1.0, 1.0, 0.0]]);
        assert!(
            controller.selection_region().is_none(),
            "one box, then the tool ends"
        );

        // Option-drag a box around the top left corner, with Shift adding it.
        let alt = Modifiers { alt: true, ..NONE };
        controller.pointer_down(&mut document, SIZE, at(-1.5, 1.5), Button::Left, alt);
        controller.modifiers = Modifiers {
            shift: true,
            ..NONE
        };
        controller.pointer_move(&mut document, SIZE, at(-0.5, 0.5));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert_eq!(selected(&document).len(), 3);
        // Ctrl takes away what the box covers.
        controller.pointer_down(&mut document, SIZE, at(0.5, 1.5), Button::Left, alt);
        controller.modifiers = Modifiers { ctrl: true, ..NONE };
        controller.pointer_move(&mut document, SIZE, at(1.5, 0.5));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        controller.modifiers = NONE;
        assert_eq!(selected(&document), [[-1.0, 1.0, 0.0], [1.0, -1.0, 0.0]]);

        // Paint select: a stroke along the bottom edge in edge mode takes it, as one undo step.
        document.run("mesh.select_none", &json!({})).unwrap();
        document.run("mesh.select_edges", &json!({})).unwrap();
        assert!(controller.start_tool(&mut document, SIZE, at(-0.5, -1.0), "mesh.select_paint"));
        controller.pointer_move(&mut document, SIZE, at(-0.5, -1.0));
        assert!(
            selected(&document).is_empty(),
            "nothing until the button is down"
        );
        controller.pointer_down(&mut document, SIZE, at(-0.5, -1.0), Button::Left, NONE);
        controller.pointer_move(&mut document, SIZE, at(0.5, -1.0));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert_eq!(selected(&document), [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0]]);
        let form = &document.editable().unwrap().form;
        assert_eq!(
            form.edges()
                .filter(|&e| form.is_selected(SelectDomain::Edge, e))
                .count(),
            1
        );
        assert_eq!(document.undo_label(), Some("Select"));
        // The wheel sizes the circle; the tool runs until Esc.
        let before = controller.paint_radius;
        assert!(controller.wheel(&mut document, 2.0));
        assert!(controller.paint_radius > before);
        assert!(controller.selection_region().is_some());
        assert!(controller.cancel(&mut document));
        assert!(controller.selection_region().is_none());
        assert_eq!(selected(&document).len(), 2, "Esc keeps what was painted");
    }

    #[test]
    fn arcball_orbiting_rolls_and_turning_to_an_axis_levels_it_smoothly() {
        let (mut document, mut controller, _) = setup();
        controller.arcball = true;
        // A left drag over empty space, round near the view's edge.
        let middle = SIZE * 0.5;
        let reach = SIZE.y * 0.45;
        let start = middle + Vec2::new(reach, 0.0);
        controller.pointer_down(&mut document, SIZE, start, Button::Left, NONE);
        for step in 1..=8 {
            let angle = step as f32 * 0.1;
            let at = middle + Vec2::new(angle.cos(), angle.sin()) * reach;
            controller.pointer_move(&mut document, SIZE, at);
        }
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert!(
            controller.camera.roll.abs() > 0.1,
            "{}",
            controller.camera.roll
        );

        // Turning to the front eases the roll away over the turn, ending level on the axis.
        controller.turn_to(AxisView::Front);
        assert!(controller.step_turn());
        let partway = controller.camera.roll.abs();
        assert!(partway > 0.0, "not all at once");
        while controller.step_turn() {}
        assert_eq!(controller.camera.roll, 0.0);
        assert_eq!(controller.camera.axis_view(), Some(AxisView::Front));
    }

    #[test]
    fn option_paints_soft_selection_that_the_gizmo_moves_part_of_the_way() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("mesh.select_none", &json!({})).unwrap();
        let camera = controller.camera;
        let at = |x: f32, y: f32| {
            View::new(&camera, SIZE)
                .project(Vec3::new(x, y, 0.0))
                .unwrap()
        };
        let form = |document: &Document| document.editable().unwrap().form.clone();
        let corner = {
            let f = form(&document);
            f.points()
                .find(|&p| f.position(p) == [1.0, 1.0, 0.0])
                .unwrap()
        };
        assert!(controller.gizmo(&document, SIZE).is_none());

        // Option-dabs on the top right corner raise its amount, as one undo step; nothing is
        // selected outright.
        assert!(controller.start_tool(&mut document, SIZE, at(1.0, 1.0), "mesh.select_paint"));
        let alt = Modifiers { alt: true, ..NONE };
        controller.pointer_down(&mut document, SIZE, at(1.0, 1.0), Button::Left, alt);
        controller.pointer_move(&mut document, SIZE, at(1.0, 1.0));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        let amount = form(&document).soft(corner);
        assert!(amount > 0.3 && amount < 0.5, "two dabs: {amount}");
        assert!(!form(&document).has_selection());
        assert_eq!(document.undo_label(), Some("Soft Select"));
        // With Ctrl as well, lower it.
        controller.pointer_down(
            &mut document,
            SIZE,
            at(1.0, 1.0),
            Button::Left,
            Modifiers {
                alt: true,
                ctrl: true,
                ..NONE
            },
        );
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert!(form(&document).soft(corner) < amount);
        let amount = form(&document).soft(corner);
        assert!(controller.cancel(&mut document));

        // The gizmo sits at the soft selected point and moves it part of the way.
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        assert!(gizmo.origin.distance(Vec3::new(1.0, 1.0, 0.0)) < 1e-5);
        let handle = screen(&controller, gizmo.origin + Vec3::X * gizmo.size * 0.9);
        controller.pointer_down(&mut document, SIZE, handle, Button::Left, NONE);
        controller.type_value(&mut document, SIZE, "1", false);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        let x = form(&document).position(corner)[0];
        assert!((x - (1.0 + amount)).abs() < 1e-4, "{x} {amount}");
    }

    #[test]
    fn edit_mode_clicks_select_elements_and_the_gizmo_moves_them() {
        use mishmesh_mesh::polygon::SelectDomain;
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        fn form(document: &Document) -> mishmesh_mesh::polygon::PolygonMesh {
            document.editable().unwrap().form.clone()
        }
        let point_at = |form: &mishmesh_mesh::polygon::PolygonMesh, p: [f32; 3]| {
            form.points().find(|&q| form.position(q) == p).unwrap()
        };

        // Points: click a corner.
        let corner = screen(&controller, Vec3::new(1.0, 1.0, 0.0));
        click(&mut document, &mut controller, corner, NONE);
        let f = form(&document);
        assert_eq!(f.selected_points(), [point_at(&f, [1.0, 1.0, 0.0])]);

        // Edges: click the middle of the right edge.
        document.run("mesh.select_edges", &json!({})).unwrap();
        let at = screen(&controller, Vec3::new(1.0, 0.0, 0.0));
        click(&mut document, &mut controller, at, NONE);
        let f = form(&document);
        assert_eq!(f.selected_points().len(), 2);
        assert_eq!(
            f.edges()
                .filter(|&e| f.is_selected(SelectDomain::Edge, e))
                .count(),
            1
        );

        // Faces: click inside the quad, away from the gizmo.
        document.run("mesh.select_faces", &json!({})).unwrap();
        let at = screen(&controller, Vec3::new(-0.5, -0.5, 0.0));
        click(&mut document, &mut controller, at, NONE);
        assert_eq!(form(&document).selected_points().len(), 4);

        // Back to one point, then drag the gizmo's X axis: only that point moves.
        document.run("mesh.select_points", &json!({})).unwrap();
        click(&mut document, &mut controller, corner, NONE);
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        assert!((gizmo.origin - Vec3::new(1.0, 1.0, 0.0)).length() < 1e-5);
        let handle = screen(&controller, gizmo.origin + Vec3::X * gizmo.size * 0.9);
        controller.pointer_down(&mut document, SIZE, handle, Button::Left, NONE);
        let to = screen(
            &controller,
            gizmo.origin + Vec3::X * (gizmo.size * 0.9 + 0.5),
        );
        controller.pointer_move(&mut document, SIZE, to);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        let f = form(&document);
        let moved = f.selected_points()[0];
        let [x, y, z] = f.position(moved);
        assert!(
            (x - 1.5).abs() < 1e-3 && (y - 1.0).abs() < 1e-4 && z.abs() < 1e-4,
            "{x} {y} {z}"
        );
        assert!(
            f.points()
                .filter(|&p| p != moved)
                .all(|p| f.position(p)[0].abs() <= 1.0)
        );
        assert_eq!(document.undo_label(), Some("Move"));
        document.undo();
        assert_eq!(form(&document).position(moved), [1.0, 1.0, 0.0]);

        // Empty space clears the selection.
        click(&mut document, &mut controller, Vec2::new(5.0, 5.0), NONE);
        assert!(!form(&document).has_selection());
    }

    #[test]
    fn proportional_editing_takes_the_points_around_along_and_the_wheel_sizes_it() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("mesh.proportional", &json!({})).unwrap();
        document
            .run(
                "proportional.set",
                &json!({"radius": 4.0, "falloff": "linear"}),
            )
            .unwrap();
        let form = |document: &Document| document.editable().unwrap().form.clone();
        let x_of = |document: &Document, p: [f32; 3]| {
            let f = form(document);
            let point = f.points().find(|&q| f.position(q) == p).unwrap();
            move |document: &Document| form(document).position(point)[0]
        };
        let corner = screen(&controller, Vec3::new(1.0, 1.0, 0.0));
        click(&mut document, &mut controller, corner, NONE);
        let (near, far) = (
            x_of(&document, [1.0, -1.0, 0.0]),
            x_of(&document, [-1.0, -1.0, 0.0]),
        );

        // Moving the corner 0.5 along X takes the corner 2 away half as far (linear over 4), and
        // the one 2.83 away less; a circle shows the radius.
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        let handle = screen(&controller, gizmo.origin + Vec3::X * gizmo.size * 0.9);
        controller.pointer_down(&mut document, SIZE, handle, Button::Left, NONE);
        controller.type_value(&mut document, SIZE, "0.5", false);
        assert!((near(&document) - 1.25).abs() < 1e-4, "{}", near(&document));
        let expected = -1.0 + 0.5 * (1.0 - 8f32.sqrt() / 4.0);
        assert!(
            (far(&document) - expected).abs() < 1e-4,
            "{}",
            far(&document)
        );
        assert!(controller.proportional_circle(SIZE).is_some());

        // Shrinking it below 2 with the wheel leaves the others where they were.
        assert!(controller.wheel(&mut document, -8.0));
        assert!((near(&document) - 1.0).abs() < 1e-5);
        assert!((far(&document) + 1.0).abs() < 1e-5);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert!(controller.proportional_circle(SIZE).is_none());

        // The radius stays, and the move remembers it to adjust.
        let radius = 4.0 * 1.1f32.powf(-8.0);
        let state = mishmesh_runtime::proportional::state(document.store());
        assert!((state.radius - radius).abs() < 1e-4);
        let last = document.last_operation().unwrap();
        assert_eq!(last.id, "transform.move");
        document
            .adjust_last(&json!({"proportional": {"radius": 4.0, "falloff": "linear"}}))
            .unwrap();
        assert!((near(&document) - 1.25).abs() < 1e-4, "{}", near(&document));
    }

    #[test]
    fn the_inset_tool_follows_the_pointer_and_confirms_or_cancels() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        let start = screen(&controller, Vec3::new(3.0, 0.0, 0.0));
        // Nothing selected: not a tool start, so the caller runs the command (which does nothing).
        assert!(!controller.start_tool(&mut document, SIZE, start, "mesh.inset"));
        assert!(!controller.start_tool(&mut document, SIZE, start, "mesh.extrude"));
        assert_eq!(document.undo_label(), Some("Edit Mode"));

        document.run("mesh.select_faces", &json!({})).unwrap();
        document.run("mesh.select_all", &json!({})).unwrap();
        let inner = |document: &Document| {
            let form = document.editable().unwrap().form.clone();
            let mut points: Vec<[f32; 3]> = form
                .selected_points()
                .iter()
                .map(|&p| form.position(p))
                .collect();
            points.sort_by(|a, b| a.partial_cmp(b).unwrap());
            points
        };
        for confirm in [false, true] {
            assert!(controller.start_tool(&mut document, SIZE, start, "mesh.inset"));
            assert!(!controller.set_mode(GizmoMode::Rotate), "not mid-tool");
            // Half a unit closer to the centre: a border half a unit wide.
            let closer = screen(&controller, Vec3::new(2.5, 0.0, 0.0));
            controller.pointer_move(&mut document, SIZE, closer);
            for [x, y, _] in inner(&document) {
                assert!((x.abs() - 0.5).abs() < 1e-3 && (y.abs() - 0.5).abs() < 1e-3);
            }
            // Further away than the start: no border, not a negative one.
            controller.pointer_move(&mut document, SIZE, Vec2::ZERO);
            assert!(inner(&document).iter().all(|p| p[0].abs() == 1.0));
            controller.pointer_move(&mut document, SIZE, closer);
            if confirm {
                assert!(controller.pointer_down(&mut document, SIZE, closer, Button::Left, NONE));
                controller.pointer_up(&mut document, SIZE, Button::Left);
            } else {
                assert!(controller.pointer_down(&mut document, SIZE, closer, Button::Right, NONE));
            }
        }
        // The cancelled one left nothing behind; the confirmed one is a single undo step.
        assert_eq!(document.undo_label(), Some("Inset"));
        assert_eq!(document.editable().unwrap().form.face_count(), 5);
        document.undo();
        assert_eq!(document.editable().unwrap().form.face_count(), 1);
        assert_eq!(document.undo_label(), Some("Select All"));
    }

    #[test]
    fn typed_values_set_a_tool_and_it_can_be_adjusted_afterwards() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("mesh.select_faces", &json!({})).unwrap();
        document.run("mesh.select_all", &json!({})).unwrap();
        let start = screen(&controller, Vec3::new(3.0, 0.0, 0.0));
        let corners = |document: &Document| {
            let form = document.editable().unwrap().form.clone();
            form.selected_points()
                .iter()
                .map(|&p| form.position(p)[0].abs())
                .fold(0.0f32, f32::max)
        };

        assert!(
            !controller.type_value(&mut document, SIZE, "1", false),
            "no tool"
        );
        assert!(controller.start_tool(&mut document, SIZE, start, "mesh.inset"));
        assert_eq!(controller.tool_value().unwrap().label, "Width");
        assert!(controller.type_value(&mut document, SIZE, "25", false));
        assert!(controller.type_value(&mut document, SIZE, "cm", false));
        let tool = controller.tool_value().unwrap();
        assert_eq!(tool.typed.as_deref(), Some("25cm"));
        assert!(tool.valid);
        assert!((corners(&document) - 0.75).abs() < 1e-4);
        // The pointer no longer moves it.
        let closer = screen(&controller, Vec3::new(2.5, 0.0, 0.0));
        controller.pointer_move(&mut document, SIZE, closer);
        assert!((corners(&document) - 0.75).abs() < 1e-4);
        // Half a word is shown as typed, and leaves the last good value.
        controller.type_value(&mut document, SIZE, "+", false);
        assert!(!controller.tool_value().unwrap().valid);
        assert!((corners(&document) - 0.75).abs() < 1e-4);
        // Erasing everything gives the pointer the value back.
        for _ in 0..5 {
            controller.type_value(&mut document, SIZE, "", true);
        }
        assert_eq!(controller.tool_value().unwrap().typed, None);
        assert!((corners(&document) - 0.5).abs() < 1e-3);
        controller.type_value(&mut document, SIZE, "0.1", false);
        assert!(controller.confirm(&mut document, SIZE));
        assert!(controller.tool_value().is_none());

        // The inset is the last operation, and adjusting it is still one step.
        let last = document.last_operation().unwrap();
        assert_eq!(last.id, "mesh.inset");
        assert!((last.args["width"].as_f64().unwrap() - 0.1).abs() < 1e-6);
        document.adjust_last(&json!({"width": 0.4})).unwrap();
        assert!((corners(&document) - 0.6).abs() < 1e-4);
        document.undo();
        assert_eq!(document.editable().unwrap().form.face_count(), 1);

        // Extrude goes a typed distance along the normal.
        assert!(controller.start_tool(&mut document, SIZE, start, "mesh.extrude"));
        controller.type_value(&mut document, SIZE, "2", false);
        let heights = |document: &Document| {
            let form = document.editable().unwrap().form.clone();
            form.selected_points()
                .iter()
                .map(|&p| form.position(p)[2])
                .collect::<Vec<_>>()
        };
        assert!(
            heights(&document)
                .iter()
                .all(|z| (z.abs() - 2.0).abs() < 1e-4)
        );
        assert!(controller.confirm(&mut document, SIZE));
        assert_eq!(document.last_operation().unwrap().id, "mesh.extrude");
        document
            .adjust_last(&json!({"offset": [0.0, 0.0, 0.5]}))
            .unwrap();
        assert!(heights(&document).iter().all(|z| (z - 0.5).abs() < 1e-4));

        // Esc forgets what was typed.
        assert!(controller.start_tool(&mut document, SIZE, start, "mesh.loop_cut"));
        controller.type_value(&mut document, SIZE, "3", false);
        assert_eq!(controller.tool_value().unwrap().value, 3.0);
        controller.cancel(&mut document);
        assert!(controller.tool_value().is_none());
    }

    #[test]
    fn the_loop_cut_tool_previews_counts_and_cuts() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        assert!(
            !controller.wheel(&mut document, 1.0),
            "no tool: the wheel zooms"
        );
        let right_edge = screen(&controller, Vec3::new(1.0, 0.0, 0.0));
        let empty = Vec2::new(5.0, 5.0);

        // Esc leaves nothing behind.
        assert!(controller.start_tool(&mut document, SIZE, right_edge, "mesh.loop_cut"));
        assert!(controller.tool_overlay(&document, SIZE).is_some());
        assert!(controller.cancel(&mut document));
        assert!(controller.tool_overlay(&document, SIZE).is_none());
        assert_eq!(document.undo_label(), Some("Edit Mode"));

        assert!(controller.start_tool(&mut document, SIZE, empty, "mesh.loop_cut"));
        let triangles = |controller: &Controller, document: &Document| {
            controller.tool_overlay(document, SIZE).unwrap().len() / 6
        };
        assert_eq!(
            triangles(&controller, &document),
            0,
            "no edge under the pointer"
        );
        // A click over nothing doesn't end the tool.
        assert!(!controller.pointer_down(&mut document, SIZE, empty, Button::Left, NONE));
        assert!(controller.pointer_move(&mut document, SIZE, right_edge));
        assert_eq!(
            triangles(&controller, &document),
            1,
            "one cut across the quad"
        );
        // The wheel adds cuts, a notch at a time or in trackpad fractions.
        assert!(controller.wheel(&mut document, 1.0));
        controller.wheel(&mut document, 0.5);
        assert_eq!(triangles(&controller, &document), 2);
        controller.wheel(&mut document, 0.5);
        assert_eq!(triangles(&controller, &document), 3);
        controller.wheel(&mut document, -10.0);
        assert_eq!(triangles(&controller, &document), 1, "at least one");
        controller.wheel(&mut document, 1.0);

        assert!(controller.pointer_down(&mut document, SIZE, right_edge, Button::Left, NONE));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert_eq!(document.undo_label(), Some("Loop Cut"));
        let form = document.editable().unwrap().form.clone();
        assert_eq!((form.point_count(), form.face_count()), (8, 3));
        // Cut across the right and left edges, so the new points sit at x = ±1.
        let mut ys: Vec<f32> = form
            .selected_points()
            .iter()
            .map(|&p| {
                assert_eq!(form.position(p)[0].abs(), 1.0);
                form.position(p)[1]
            })
            .collect();
        ys.sort_by(f32::total_cmp);
        ys.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        assert_eq!(ys.len(), 2);
        assert!(controller.tool_overlay(&document, SIZE).is_none(), "done");
    }

    #[test]
    fn the_knife_clicks_a_path_and_cuts_on_return() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        let left = screen(&controller, Vec3::new(-1.0, 0.2, 0.0));
        let right = screen(&controller, Vec3::new(1.0, -0.2, 0.0));
        let empty = Vec2::new(5.0, 5.0);
        let triangles = |controller: &Controller, document: &Document| {
            controller.tool_overlay(document, SIZE).unwrap().len() / 3
        };

        // Esc, or a right click, leaves nothing behind.
        assert!(controller.start_tool(&mut document, SIZE, left, "mesh.knife"));
        assert!(controller.tool_overlay(&document, SIZE).is_some());
        assert!(controller.cancel(&mut document));
        assert!(controller.tool_overlay(&document, SIZE).is_none());
        assert!(controller.start_tool(&mut document, SIZE, left, "mesh.knife"));
        assert!(controller.pointer_down(&mut document, SIZE, left, Button::Left, NONE));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert!(controller.pointer_down(&mut document, SIZE, left, Button::Right, NONE));
        assert!(controller.tool_overlay(&document, SIZE).is_none());
        assert_eq!(document.undo_label(), Some("Edit Mode"));

        // Return with a single point ends the tool without cutting.
        assert!(controller.start_tool(&mut document, SIZE, left, "mesh.knife"));
        controller.pointer_down(&mut document, SIZE, left, Button::Left, NONE);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert!(controller.confirm(&mut document, SIZE));
        assert!(controller.tool_overlay(&document, SIZE).is_none());
        assert_eq!(document.undo_label(), Some("Edit Mode"));

        assert!(controller.start_tool(&mut document, SIZE, empty, "mesh.knife"));
        assert_eq!(
            triangles(&controller, &document),
            0,
            "nothing under the pointer"
        );
        // A click over nothing adds nothing and doesn't end the tool.
        assert!(!controller.pointer_down(&mut document, SIZE, empty, Button::Left, NONE));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        // The first point snaps to the left edge and shows its marker.
        assert!(controller.pointer_move(&mut document, SIZE, left));
        assert_eq!(triangles(&controller, &document), 8, "a marker: four sides");
        assert!(controller.pointer_down(&mut document, SIZE, left, Button::Left, NONE));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        // On to the right edge, the cut across the quad previews.
        assert!(controller.pointer_move(&mut document, SIZE, right));
        assert_eq!(triangles(&controller, &document), 2 * 8 + 2);
        assert!(controller.pointer_down(&mut document, SIZE, right, Button::Left, NONE));
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert!(controller.confirm(&mut document, SIZE));
        assert_eq!(document.undo_label(), Some("Knife"));
        assert!(controller.tool_overlay(&document, SIZE).is_none(), "done");
        let form = document.editable().unwrap().form.clone();
        form.validate().unwrap();
        assert_eq!((form.point_count(), form.face_count()), (6, 2));
        // The new points sit where the clicks met the edges.
        let mut ys: Vec<f32> = form
            .selected_points()
            .iter()
            .map(|&p| form.position(p)[1])
            .collect();
        ys.sort_by(f32::total_cmp);
        assert!(
            (ys[0] + 0.2).abs() < 0.02 && (ys[1] - 0.2).abs() < 0.02,
            "{ys:?}"
        );

        // Ctrl snaps to edges' middles, and a corner snaps to its point.
        document.undo();
        controller.modifiers.ctrl = true;
        assert!(controller.start_tool(&mut document, SIZE, left, "mesh.knife"));
        let corner = screen(&controller, Vec3::new(1.0, 1.0, 0.0));
        for pixel in [left, corner] {
            controller.pointer_down(&mut document, SIZE, pixel, Button::Left, NONE);
            controller.pointer_up(&mut document, SIZE, Button::Left);
        }
        controller.modifiers.ctrl = false;
        assert!(controller.confirm(&mut document, SIZE));
        let form = document.editable().unwrap().form.clone();
        assert_eq!((form.point_count(), form.face_count()), (5, 2));
        let new = form
            .points()
            .find(|&p| form.position(p)[0] == -1.0 && form.position(p)[1].abs() < 1e-6);
        assert!(new.is_some(), "the left edge's middle");
    }

    #[test]
    fn bisect_cuts_the_selection_along_a_dragged_line() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("mesh.select_all", &json!({})).unwrap();
        let top = screen(&controller, Vec3::new(0.3, 2.0, 0.0));
        let bottom = screen(&controller, Vec3::new(0.3, -2.0, 0.0));

        assert!(controller.start_tool(&mut document, SIZE, top, "mesh.bisect"));
        assert_eq!(controller.tool_overlay(&document, SIZE).unwrap().len(), 0);
        // A click without a drag cuts nothing; the tool waits for a line.
        assert!(controller.pointer_down(&mut document, SIZE, top, Button::Left, NONE));
        assert!(!controller.pointer_up(&mut document, SIZE, Button::Left));
        assert!(controller.tool_overlay(&document, SIZE).is_some());

        assert!(controller.pointer_down(&mut document, SIZE, top, Button::Left, NONE));
        assert!(controller.pointer_move(&mut document, SIZE, bottom));
        // The line, and the cut across the quad.
        assert_eq!(controller.tool_overlay(&document, SIZE).unwrap().len(), 12);
        assert!(controller.pointer_up(&mut document, SIZE, Button::Left));
        assert_eq!(document.undo_label(), Some("Bisect"));
        assert!(controller.tool_overlay(&document, SIZE).is_none(), "done");
        let form = document.editable().unwrap().form.clone();
        form.validate().unwrap();
        assert_eq!((form.point_count(), form.face_count()), (6, 2));
        for p in form.selected_points() {
            assert!((form.position(p)[0] - 0.3).abs() < 1e-4);
        }

        // Esc mid-drag cuts nothing.
        assert!(controller.start_tool(&mut document, SIZE, top, "mesh.bisect"));
        controller.pointer_down(&mut document, SIZE, top, Button::Left, NONE);
        controller.pointer_move(&mut document, SIZE, bottom);
        assert!(controller.cancel(&mut document));
        assert_eq!(document.undo_label(), Some("Bisect"));
        assert_eq!(document.editable().unwrap().form.face_count(), 2);
    }

    #[test]
    fn escape_cancels_a_gizmo_drag() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        let center = screen(&controller, Vec3::ZERO);
        controller.pointer_down(&mut document, SIZE, center, Button::Left, NONE);
        controller.pointer_move(
            &mut document,
            SIZE,
            screen(&controller, Vec3::new(1.0, 1.0, 0.0)),
        );
        assert_ne!(
            *document.store().get(Node::TRANSLATION, node).unwrap(),
            [0.0; 3]
        );
        assert!(controller.cancel(&mut document));
        assert_eq!(
            *document.store().get(Node::TRANSLATION, node).unwrap(),
            [0.0; 3]
        );
        assert!(!controller.cancel(&mut document));
    }

    #[test]
    fn gizmo_drags_respect_the_parent_transform() {
        let (mut document, mut controller, child) = setup();
        // Parent the quad under a node scaled 2× and moved +5 in X.
        document.select(&[], SelectMode::Replace);
        document
            .run("node.add", &json!({"name": "Parent"}))
            .unwrap();
        let parent = *document.selection().last().unwrap();
        document
            .run("node.set_transform", &json!({"node": pack(parent).to_string(), "translation": [5, 0, 0], "scale": [2, 2, 2]}))
            .unwrap();
        document.with_transaction("Reparent", |tx| {
            tx.set(Node::PARENT, child, Some(parent)).unwrap();
        });
        document.select(&[child], SelectMode::Replace);
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        assert!(
            gizmo.origin.distance(Vec3::new(5.0, 0.0, 0.0)) < 1e-4,
            "gizmo at the world origin"
        );
        let handle = screen(&controller, gizmo.origin + Vec3::X * gizmo.size * 0.9);
        controller.pointer_down(&mut document, SIZE, handle, Button::Left, NONE);
        let to = screen(
            &controller,
            gizmo.origin + Vec3::X * (gizmo.size * 0.9 + 2.0),
        );
        controller.pointer_move(&mut document, SIZE, to);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        // 2 world units under a 2× parent are 1 local unit.
        let translation = *document.store().get(Node::TRANSLATION, child).unwrap();
        assert!((translation[0] - 1.0).abs() < 1e-3, "{translation:?}");
    }

    #[test]
    fn typed_amounts_set_a_gizmo_drag_and_it_can_be_adjusted() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        let handle = screen(&controller, gizmo.origin + Vec3::X * gizmo.size * 0.9);
        assert!(controller.tool_value().is_none());
        controller.pointer_down(&mut document, SIZE, handle, Button::Left, NONE);
        let to = screen(
            &controller,
            gizmo.origin + Vec3::X * (gizmo.size * 0.9 + 0.5),
        );
        controller.pointer_move(&mut document, SIZE, to);
        let shown = controller.tool_value().unwrap();
        assert_eq!(shown.label, "Move");
        assert!((shown.value - 0.5).abs() < 1e-3, "{shown:?}");
        // Typing takes over from the pointer.
        assert!(controller.type_value(&mut document, SIZE, "2", false));
        controller.pointer_move(&mut document, SIZE, handle);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        let translation = *document.store().get(Node::TRANSLATION, node).unwrap();
        assert!((translation[0] - 2.0).abs() < 1e-4, "{translation:?}");
        assert!(controller.tool_value().is_none());
        assert_eq!(document.undo_label(), Some("Move"));

        // It's the last operation, a move to adjust.
        let last = document.last_operation().unwrap();
        assert_eq!(last.id, "transform.move");
        document
            .adjust_last(&json!({"offset": [0.0, 3.0, 0.0]}))
            .unwrap();
        let translation = *document.store().get(Node::TRANSLATION, node).unwrap();
        assert!(Vec3::from(translation).distance(Vec3::new(0.0, 3.0, 0.0)) < 1e-4);
        document.undo();
        assert_eq!(
            *document.store().get(Node::TRANSLATION, node).unwrap(),
            [0.0; 3]
        );

        // Rotation rings take degrees.
        assert!(controller.set_mode(GizmoMode::Rotate));
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        let view = View::new(&controller.camera, SIZE);
        let a = 10f32.to_radians();
        let ring = view
            .project(gizmo.origin + Vec3::new(a.cos(), a.sin(), 0.0) * gizmo.size * 0.8)
            .unwrap();
        controller.pointer_down(&mut document, SIZE, ring, Button::Left, NONE);
        controller.type_value(&mut document, SIZE, "90", false);
        assert_eq!(controller.tool_value().unwrap().value, 90.0);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        let rotation = Quat::from_array(*document.store().get(Node::ROTATION, node).unwrap());
        assert!((rotation.angle_between(Quat::IDENTITY).to_degrees() - 90.0).abs() < 1e-3);
        assert_eq!(document.last_operation().unwrap().id, "transform.rotate");
    }

    #[test]
    fn rotate_drags_turn_the_node_in_world_space() {
        let (mut document, mut controller, child) = setup();
        // Parent the quad under a node turned 90° about Y.
        document.select(&[], SelectMode::Replace);
        document
            .run("node.add", &json!({"name": "Parent"}))
            .unwrap();
        let parent = *document.selection().last().unwrap();
        document
            .run(
                "node.set_transform",
                &json!({"node": pack(parent).to_string(), "rotation_euler": [0, 90, 0]}),
            )
            .unwrap();
        document.with_transaction("Reparent", |tx| {
            tx.set(Node::PARENT, child, Some(parent)).unwrap();
        });
        document.select(&[child], SelectMode::Replace);
        assert!(controller.set_mode(GizmoMode::Rotate));

        // A quarter turn counter-clockwise on the Z ring, which faces the camera.
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        let radius = gizmo.size * 0.8;
        let view = View::new(&controller.camera, SIZE);
        let at = |degrees: f32| {
            let a = degrees.to_radians();
            view.project(Vec3::new(a.cos(), a.sin(), 0.0) * radius)
                .unwrap()
        };
        controller.pointer_down(&mut document, SIZE, at(10.0), Button::Left, NONE);
        assert!(!controller.set_mode(GizmoMode::Scale), "not mid-drag");
        for degrees in [40.0, 70.0, 100.0] {
            controller.pointer_move(&mut document, SIZE, at(degrees));
        }
        controller.pointer_up(&mut document, SIZE, Button::Left);
        assert_eq!(document.undo_label(), Some("Rotate"));

        // World rotation Rz(90°)·Ry(90°) takes local +Z to world +Y.
        let world = scene::world_matrix(document.store(), child);
        let z = world.z_axis.truncate();
        assert!(z.abs_diff_eq(Vec3::Y, 1e-3), "{z}");
    }

    #[test]
    fn scale_drags_follow_the_nodes_own_axes() {
        let (mut document, mut controller, node) = setup();
        document
            .run(
                "node.set_transform",
                &json!({"node": pack(node).to_string(), "rotation_euler": [0, 0, 90]}),
            )
            .unwrap();
        document.select(&[node], SelectMode::Replace);
        controller.set_mode(GizmoMode::Scale);
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        assert!(
            gizmo.axes[0].abs_diff_eq(Vec3::Y, 1e-4),
            "local X is world +Y"
        );

        let handle = screen(&controller, Vec3::Y * gizmo.size * 0.9);
        controller.pointer_down(&mut document, SIZE, handle, Button::Left, NONE);
        let to = screen(&controller, Vec3::Y * gizmo.size * 1.8);
        controller.pointer_move(&mut document, SIZE, to);
        controller.pointer_up(&mut document, SIZE, Button::Left);
        let scale = *document.store().get(Node::SCALE, node).unwrap();
        assert!(
            Vec3::from(scale).abs_diff_eq(Vec3::new(2.0, 1.0, 1.0), 1e-3),
            "{scale:?}"
        );
        assert_eq!(document.undo_label(), Some("Scale"));
    }

    #[test]
    fn shift_slows_a_drag_and_ctrl_snaps_it() {
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        let drag = |controller: &mut Controller,
                    document: &mut Document,
                    modifiers: Modifiers,
                    by: f32| {
            controller.modifiers = modifiers;
            let handle = screen(controller, Vec3::X * gizmo.size * 0.9);
            controller.pointer_down(document, SIZE, handle, Button::Left, NONE);
            let to = screen(controller, Vec3::X * (gizmo.size * 0.9 + by));
            controller.pointer_move(document, SIZE, to);
            controller.pointer_up(document, SIZE, Button::Left);
            let x = document.store().get(Node::TRANSLATION, node).unwrap()[0];
            document.undo();
            x
        };
        let plain = drag(&mut controller, &mut document, NONE, 1.37);
        assert!((plain - 1.37).abs() < 0.02, "{plain}");
        let slow = drag(
            &mut controller,
            &mut document,
            Modifiers {
                shift: true,
                ..NONE
            },
            1.37,
        );
        assert!((slow - 0.137).abs() < 0.01, "{slow}");
        let snapped = drag(
            &mut controller,
            &mut document,
            Modifiers { ctrl: true, ..NONE },
            1.37,
        );
        let step = 10f32.powf(
            (View::new(&controller.camera, SIZE).pixel_size(Vec3::ZERO) * 16.0)
                .log10()
                .ceil(),
        );
        assert!(
            ((snapped / step).round() * step - snapped).abs() < 1e-4,
            "{snapped} by {step}"
        );
        assert!((snapped - 1.37).abs() <= step, "{snapped}");
    }

    #[test]
    fn local_extrude_follows_the_normal_and_cancels_whole() {
        fn form(document: &Document) -> mishmesh_mesh::polygon::PolygonMesh {
            document.editable().unwrap().form.clone()
        }
        let (mut document, mut controller, node) = setup();
        document.select(&[node], SelectMode::Replace);
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("mesh.select_faces", &json!({})).unwrap();
        document.run("mesh.select_all", &json!({})).unwrap();
        // From the side, so the normal (+Z) runs across the screen.
        controller.camera.yaw = 0.9;
        controller.camera.pitch = 0.3;
        controller.orientation = Orientation::Local;
        let gizmo = controller.gizmo(&document, SIZE).unwrap();
        assert!(
            gizmo.axes[2].abs_diff_eq(Vec3::Z, 1e-5),
            "Z along the normal: {:?}",
            gizmo.axes
        );
        let faces_before = form(&document).face_count();
        let start = screen(&controller, Vec3::ZERO);
        assert!(controller.start_tool(&mut document, SIZE, start, "mesh.extrude"));
        controller.pointer_move(
            &mut document,
            SIZE,
            screen(&controller, Vec3::new(0.0, 0.0, 1.0)),
        );
        let selected = form(&document).selected_points();
        for &p in &selected {
            let z = form(&document).position(p)[2];
            assert!((z - 1.0).abs() < 1e-3, "moved along the normal: {z}");
        }
        assert!(controller.cancel(&mut document));
        assert_eq!(
            form(&document).face_count(),
            faces_before,
            "the extrusion went too"
        );
    }
}
