//! Brushes in edit mode: sculpting the edited mesh's shape, and painting its skin weights.
//!
//! The brush is session state ([`BrushState`]): which mode (none, sculpt or weight paint), which
//! sculpt tool, its radius on screen, strength, mirroring across the mesh's X, and the joint
//! weights are painted for. Frontends stroke it through [`sculpt`] and [`paint_weights`], which
//! say what one dab changes; the viewport applies that within an interaction, so a stroke is one
//! undo step.
//!
//! - `mesh.sculpt`, `mesh.weight_paint`: toggle the brush modes (entering edit mode first);
//!   leaving edit mode ends them.
//! - `brush.set`: `{"tool"?: "draw" | "inflate" | "smooth" | "flatten" | "pinch" | "grab",
//!   "radius"?: px, "strength"?: 0..1, "symmetry"?: bool, "joint"?: n}`.

use std::collections::HashMap;

use glam::Vec3;
use mishmesh_mesh::polygon::PolygonMesh;
use mishmesh_store::{Read, Table, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};

/// What dragging over the edited mesh does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrushMode {
    /// Selects and transforms elements, as edit mode always has.
    #[default]
    None,
    Sculpt,
    Weights,
}

mishmesh_store::reflect_unit_enum!(BrushMode {
    None,
    Sculpt,
    Weights
});

/// How a sculpt dab moves the points under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SculptTool {
    /// Out along the area's normal (in with Ctrl).
    #[default]
    Draw,
    /// Out along each point's own normal.
    Inflate,
    /// Towards the neighbours' average.
    Smooth,
    /// Onto the area's plane.
    Flatten,
    /// Towards the brush's centre, along the surface.
    Pinch,
    /// With the pointer, from where the stroke started.
    Grab,
}

mishmesh_store::reflect_unit_enum!(SculptTool {
    Draw,
    Inflate,
    Smooth,
    Flatten,
    Pinch,
    Grab
});

impl SculptTool {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "draw" => Self::Draw,
            "inflate" => Self::Inflate,
            "smooth" => Self::Smooth,
            "flatten" => Self::Flatten,
            "pinch" => Self::Pinch,
            "grab" => Self::Grab,
            _ => return None,
        })
    }
}

/// The brush's settings. At most one row; session state.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Session)]
pub struct BrushState {
    pub mode: BrushMode,
    pub tool: SculptTool,
    /// On screen, in pixels.
    pub radius: f32,
    pub strength: f32,
    /// Mirrored across the mesh's own X axis (x = 0, which imported meshes needn't be centred
    /// on, so it starts off).
    pub symmetry: bool,
    /// The joint (index in the node's skin) weights are painted for.
    pub joint: u32,
}

impl Default for BrushState {
    fn default() -> Self {
        Self {
            mode: BrushMode::None,
            tool: SculptTool::Draw,
            radius: 50.0,
            strength: 0.5,
            symmetry: false,
            joint: 0,
        }
    }
}

/// The brush's settings now (the defaults if none were set).
pub fn state(read: &impl Read) -> BrushState {
    if !read.has_table::<BrushState>() {
        return BrushState::default();
    }
    read.rows::<BrushState>()
        .next()
        .and_then(|row| read.get_row(row).ok())
        .unwrap_or_default()
}

/// The brush for frontends, as JSON: `{"mode": "none" | "sculpt" | "weights", "tool", "radius",
/// "strength", "symmetry", "joint", "joints": [names]}`, the joints being the edited node's
/// skin's.
pub fn describe(read: &impl Read) -> Value {
    let brush = state(read);
    let mode = match mode(read) {
        BrushMode::None => "none",
        BrushMode::Sculpt => "sculpt",
        BrushMode::Weights => "weights",
    };
    let tool = match brush.tool {
        SculptTool::Draw => "draw",
        SculptTool::Inflate => "inflate",
        SculptTool::Smooth => "smooth",
        SculptTool::Flatten => "flatten",
        SculptTool::Pinch => "pinch",
        SculptTool::Grab => "grab",
    };
    let joints: Vec<String> = crate::edit::current(read)
        .and_then(|edit| {
            read.get(mishmesh_document::Node::SKIN, edit.node)
                .ok()
                .copied()
                .flatten()
        })
        .map(|skin| {
            read.rows_by_ordered(
                mishmesh_document::SkinJoint::SKIN,
                skin,
                mishmesh_document::SkinJoint::ORDER,
            )
            .into_iter()
            .enumerate()
            .map(|(i, joint)| {
                read.get(mishmesh_document::SkinJoint::NODE, joint)
                    .ok()
                    .copied()
                    .flatten()
                    .and_then(|node| {
                        read.get(mishmesh_document::Node::NAME, node)
                            .ok()
                            .cloned()
                            .flatten()
                    })
                    .unwrap_or_else(|| format!("Joint {i}"))
            })
            .collect()
        })
        .unwrap_or_default();
    serde_json::json!({
        "mode": mode,
        "tool": tool,
        "radius": brush.radius,
        "strength": brush.strength,
        "symmetry": brush.symmetry,
        "joint": brush.joint,
        "joints": joints,
    })
}

/// The brush mode in effect: only while edit mode is.
pub fn mode(read: &impl Read) -> BrushMode {
    if crate::edit::current(read).is_none() {
        return BrushMode::None;
    }
    state(read).mode
}

fn update(tx: &mut Transaction<'_>, change: impl FnOnce(&mut BrushState)) {
    let row = tx.rows::<BrushState>().next();
    let mut brush = row.and_then(|row| tx.get_row(row).ok()).unwrap_or_default();
    change(&mut brush);
    if let Some(row) = row {
        let _ = tx.delete(row);
    }
    tx.insert_row(brush);
}

/// Ends any brush mode (when edit mode ends).
pub(crate) fn clear(tx: &mut Transaction<'_>) {
    if tx.has_table::<BrushState>() && state(tx).mode != BrushMode::None {
        update(tx, |brush| brush.mode = BrushMode::None);
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(ToggleMode(BrushMode::Sculpt));
    registry.register(ToggleMode(BrushMode::Weights));
    registry.register(SetBrush);
}

struct ToggleMode(BrushMode);

impl Command for ToggleMode {
    fn info(&self) -> CommandInfo {
        let (id, label) = match self.0 {
            BrushMode::Weights => ("mesh.weight_paint", "Weight Paint Mode"),
            _ => ("mesh.sculpt", "Sculpt Mode"),
        };
        CommandInfo {
            id,
            label,
            menu: Some("Mesh"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some() || context.active_mesh.is_some()
    }

    fn checked(&self, context: &Context) -> Option<bool> {
        Some(context.edit.is_some() && context.brush == self.0)
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        if context.edit.is_some() && context.brush == self.0 {
            update(tx, |brush| brush.mode = BrushMode::None);
            return Ok(());
        }
        if context.edit.is_none() {
            crate::edit::enter(tx, context)?;
        }
        let mode = self.0;
        update(tx, |brush| brush.mode = mode);
        Ok(())
    }
}

struct SetBrush;

impl Command for SetBrush {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "brush.set",
            label: "Brush Settings",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let tool = match args.get("tool").and_then(Value::as_str) {
            Some(name) => Some(SculptTool::parse(name).ok_or_else(|| {
                CommandError::InvalidArguments(format!("unknown sculpt tool `{name}`"))
            })?),
            None => None,
        };
        let number = |name: &str| args.get(name).and_then(Value::as_f64).map(|v| v as f32);
        let (radius, strength) = (number("radius"), number("strength"));
        let symmetry = args.get("symmetry").and_then(Value::as_bool);
        let joint = args.get("joint").and_then(Value::as_u64).map(|j| j as u32);
        update(tx, |brush| {
            if let Some(tool) = tool {
                brush.tool = tool;
            }
            if let Some(radius) = radius {
                brush.radius = radius.clamp(2.0, 1000.0);
            }
            if let Some(strength) = strength {
                brush.strength = strength.clamp(0.0, 1.0);
            }
            if let Some(symmetry) = symmetry {
                brush.symmetry = symmetry;
            }
            if let Some(joint) = joint {
                brush.joint = joint;
            }
        });
        Ok(())
    }
}

/// One dab, in the mesh's own space.
#[derive(Clone, Copy, Debug)]
pub struct Dab {
    pub centre: Vec3,
    /// The surface's normal where the pointer hit it.
    pub normal: Vec3,
    pub radius: f32,
    pub strength: f32,
    /// Ctrl: carve in instead of building up, paint weight away instead of on.
    pub invert: bool,
}

/// The brush's falloff at `distance`: one at the centre, smoothly down to nought at the rim.
pub fn falloff(distance: f32, radius: f32) -> f32 {
    if radius <= 0.0 || distance >= radius {
        return 0.0;
    }
    let t = distance / radius;
    (1.0 - t * t).powi(2)
}

fn position(form: &PolygonMesh, p: u32) -> Vec3 {
    Vec3::from(form.position(p))
}

/// A point's normal: its faces' normals, averaged.
pub fn point_normal(form: &PolygonMesh, p: u32) -> Vec3 {
    form.point_corners(p)
        .into_iter()
        .map(|c| form.face_normal(form.corner_face(c)))
        .sum::<Vec3>()
        .normalize_or_zero()
}

/// The points within `radius` of `centre`, each with its falloff.
pub fn under(form: &PolygonMesh, centre: Vec3, radius: f32) -> Vec<(u32, f32)> {
    let squared = radius * radius;
    form.points()
        .filter_map(|p| {
            let d = position(form, p).distance_squared(centre);
            (d < squared).then(|| (p, falloff(d.sqrt(), radius)))
        })
        .collect()
}

/// The dab's mirror across the mesh's X axis, if it's far enough from it not to overlap.
fn mirrored(dab: &Dab) -> Option<Dab> {
    (dab.centre.x.abs() > dab.radius * 0.05).then(|| Dab {
        centre: dab.centre * Vec3::new(-1.0, 1.0, 1.0),
        normal: dab.normal * Vec3::new(-1.0, 1.0, 1.0),
        ..*dab
    })
}

fn neighbour_average(form: &PolygonMesh, p: u32) -> Option<Vec3> {
    let mut sum = Vec3::ZERO;
    let mut count = 0;
    for e in form.point_edges(p) {
        sum += position(form, form.other_point(e, p));
        count += 1;
    }
    (count > 0).then(|| sum / count as f32)
}

/// Where one dab of `tool` moves the points under it (not Grab, which follows the pointer; see
/// [`grab_weights`]). With `symmetry`, also mirrored across X.
pub fn sculpt(
    form: &PolygonMesh,
    tool: SculptTool,
    dab: &Dab,
    symmetry: bool,
) -> Vec<(u32, [f32; 3])> {
    let mut moves: HashMap<u32, Vec3> = HashMap::new();
    let dabs: Vec<Dab> = std::iter::once(*dab)
        .chain(symmetry.then(|| mirrored(dab)).flatten())
        .collect();
    let sign = if dab.invert { -1.0 } else { 1.0 };
    for dab in dabs {
        let points = under(form, dab.centre, dab.radius);
        if points.is_empty() {
            continue;
        }
        // The area under the brush: its middle and its normal.
        let total: f32 = points.iter().map(|&(_, w)| w).sum::<f32>().max(1e-6);
        let middle = points
            .iter()
            .map(|&(p, w)| position(form, p) * w)
            .sum::<Vec3>()
            / total;
        let area_normal = points
            .iter()
            .map(|&(p, w)| point_normal(form, p) * w)
            .sum::<Vec3>()
            .try_normalize()
            .unwrap_or(dab.normal);
        let step = dab.radius * 0.15 * dab.strength;
        for (p, w) in points {
            let at = position(form, p);
            let offset = match tool {
                SculptTool::Draw => area_normal * step * w * sign,
                SculptTool::Inflate => point_normal(form, p) * step * w * sign,
                SculptTool::Smooth => match neighbour_average(form, p) {
                    Some(average) => (average - at) * (dab.strength * w).min(1.0),
                    None => Vec3::ZERO,
                },
                SculptTool::Flatten => {
                    let height = (at - middle).dot(area_normal);
                    -area_normal * height * (dab.strength * w * 0.5)
                }
                SculptTool::Pinch => {
                    let towards = dab.centre - at;
                    let along = towards - area_normal * towards.dot(area_normal);
                    along * (dab.strength * w * 0.3 * sign)
                }
                SculptTool::Grab => Vec3::ZERO,
            };
            *moves.entry(p).or_default() += offset;
        }
    }
    let mut moved: Vec<(u32, [f32; 3])> = moves
        .into_iter()
        .filter(|(_, offset)| offset.length_squared() > 0.0)
        .map(|(p, offset)| (p, (position(form, p) + offset).to_array()))
        .collect();
    moved.sort_unstable_by_key(|&(p, _)| p);
    moved
}

/// What a grab stroke starting with `dab` carries: each point with its weight and whether it
/// follows the mirrored pointer (moving mirrored across X).
pub fn grab_weights(form: &PolygonMesh, dab: &Dab, symmetry: bool) -> Vec<(u32, f32, bool)> {
    let mut carried: HashMap<u32, (f32, bool)> = HashMap::new();
    for (p, w) in under(form, dab.centre, dab.radius) {
        carried.insert(p, (w, false));
    }
    if symmetry && let Some(mirror) = mirrored(dab) {
        for (p, w) in under(form, mirror.centre, mirror.radius) {
            carried.entry(p).or_insert((w, true));
        }
    }
    let mut out: Vec<(u32, f32, bool)> = carried.into_iter().map(|(p, (w, m))| (p, w, m)).collect();
    out.sort_unstable_by_key(|&(p, _, _)| p);
    out
}

/// Where a dab paints `joint`'s weight: towards one (towards nought with `invert`), or, with
/// `smooth`, towards its neighbours' average. New weights per point.
pub fn paint_weights(
    form: &PolygonMesh,
    joint: u32,
    dab: &Dab,
    smooth: bool,
    symmetry: bool,
) -> Vec<(u32, f32)> {
    let mut painted: HashMap<u32, f32> = HashMap::new();
    let dabs: Vec<Dab> = std::iter::once(*dab)
        .chain(symmetry.then(|| mirrored(dab)).flatten())
        .collect();
    for dab in dabs {
        for (p, w) in under(form, dab.centre, dab.radius) {
            let current = painted
                .get(&p)
                .copied()
                .unwrap_or_else(|| crate::skinning::joint_weight(form, p, joint));
            let target = if smooth {
                let neighbours: Vec<f32> = form
                    .point_edges(p)
                    .map(|e| crate::skinning::joint_weight(form, form.other_point(e, p), joint))
                    .collect();
                if neighbours.is_empty() {
                    continue;
                }
                neighbours.iter().sum::<f32>() / neighbours.len() as f32
            } else if dab.invert {
                0.0
            } else {
                1.0
            };
            let next = current + (target - current) * (dab.strength * w).min(1.0);
            painted.insert(p, next.clamp(0.0, 1.0));
        }
    }
    let mut out: Vec<(u32, f32)> = painted.into_iter().collect();
    out.sort_unstable_by_key(|&(p, _)| p);
    out
}

#[cfg(test)]
mod tests {
    use mishmesh_mesh::polygon::shapes::Shape;

    use super::*;

    fn plane() -> PolygonMesh {
        Shape::Plane {
            size: 2.0,
            cuts: 16,
        }
        .build()
    }

    #[test]
    fn draw_raises_the_area_and_ctrl_carves_it() {
        let form = plane();
        let dab = Dab {
            centre: Vec3::new(0.5, 0.0, 0.0),
            normal: Vec3::Y,
            radius: 0.4,
            strength: 1.0,
            invert: false,
        };
        let moved = sculpt(&form, SculptTool::Draw, &dab, false);
        assert!(!moved.is_empty());
        assert!(moved.iter().all(|(_, at)| at[1] > 0.0));
        // Mirrored: as many points again move on the other side.
        let both = sculpt(&form, SculptTool::Draw, &dab, true);
        assert_eq!(both.len(), moved.len() * 2);
        assert!(both.iter().any(|(_, at)| at[0] < 0.0));
        let carved = sculpt(
            &form,
            SculptTool::Draw,
            &Dab {
                invert: true,
                ..dab
            },
            false,
        );
        assert!(carved.iter().all(|(_, at)| at[1] < 0.0));
    }

    #[test]
    fn smoothing_and_flattening_level_a_bump() {
        let mut form = plane();
        let dab = Dab {
            centre: Vec3::ZERO,
            normal: Vec3::Y,
            radius: 0.5,
            strength: 1.0,
            invert: false,
        };
        let height = |form: &PolygonMesh| {
            form.points()
                .map(|p| form.position(p)[1])
                .fold(0.0, f32::max)
        };
        for _ in 0..4 {
            for (p, at) in sculpt(&form, SculptTool::Draw, &dab, false) {
                form.set_position(p, at);
            }
        }
        let bumped = height(&form);
        assert!(bumped > 0.1, "{bumped}");
        let mut smoothed = form.clone();
        for (p, at) in sculpt(&smoothed, SculptTool::Smooth, &dab, false) {
            smoothed.set_position(p, at);
        }
        assert!(height(&smoothed) < bumped);
        let mut flat = form.clone();
        for _ in 0..8 {
            for (p, at) in sculpt(
                &flat,
                SculptTool::Flatten,
                &Dab { radius: 2.0, ..dab },
                false,
            ) {
                flat.set_position(p, at);
            }
        }
        assert!(height(&flat) < bumped * 0.5, "{}", height(&flat));
    }

    #[test]
    fn grabbing_carries_the_points_under_the_brush() {
        let form = plane();
        let dab = Dab {
            centre: Vec3::new(0.5, 0.0, 0.0),
            normal: Vec3::Y,
            radius: 0.3,
            strength: 1.0,
            invert: false,
        };
        let carried = grab_weights(&form, &dab, true);
        assert!(carried.iter().any(|&(_, _, mirrored)| mirrored));
        assert!(carried.iter().all(|&(_, w, _)| w > 0.0 && w <= 1.0));
    }
}
