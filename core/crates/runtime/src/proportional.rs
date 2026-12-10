//! Proportional editing (ADR-0054): moving, rotating and scaling selected points in edit mode
//! takes the points around them along, less the further they are.
//!
//! The setting is session state ([`ProportionalState`]): whether it's on, its radius in world
//! units, and the falloff curve. The viewport's gizmo and `transform.move`, `.rotate` and `.scale`
//! read it; the wheel sizes it during a drag.
//!
//! - `mesh.proportional` (O in edit mode): toggles it.
//! - `proportional.set`: `{"enabled"?: bool, "radius"?: units, "falloff"?: name}`, the falloff
//!   one of [`Falloff::NAMES`].

use std::collections::HashMap;

use glam::{IVec3, Mat4, Quat, Vec3};
use mishmesh_mesh::polygon::PolygonMesh;
use mishmesh_store::{Read, Table, Transaction};
use serde_json::{Value, json};

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};

/// How the effect fades from the selection (1) to the radius (0), as in Blender.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Falloff {
    /// Eases out and in (3t² − 2t³).
    #[default]
    Smooth,
    /// A round dome.
    Sphere,
    /// Square root: falls off late.
    Root,
    /// Inverse square: between sphere and linear.
    InverseSquare,
    /// Square: falls off early, to a point.
    Sharp,
    Linear,
    /// Everything within the radius moves fully.
    Constant,
}

mishmesh_store::reflect_unit_enum!(Falloff {
    Smooth,
    Sphere,
    Root,
    InverseSquare,
    Sharp,
    Linear,
    Constant
});

impl Falloff {
    pub const NAMES: [&'static str; 7] = [
        "smooth",
        "sphere",
        "root",
        "inverse_square",
        "sharp",
        "linear",
        "constant",
    ];
    const ALL: [Self; 7] = [
        Self::Smooth,
        Self::Sphere,
        Self::Root,
        Self::InverseSquare,
        Self::Sharp,
        Self::Linear,
        Self::Constant,
    ];

    pub fn name(self) -> &'static str {
        Self::NAMES[Self::ALL.iter().position(|&f| f == self).unwrap_or(0)]
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .position(|&n| n == name)
            .map(|i| Self::ALL[i])
    }

    /// How much a point `distance` from the selection moves, from 1 at the selection to 0 at
    /// `radius` and beyond.
    pub fn weight(self, distance: f32, radius: f32) -> f32 {
        if radius <= 0.0 || distance >= radius {
            return 0.0;
        }
        let t = (1.0 - distance / radius).clamp(0.0, 1.0);
        match self {
            Self::Smooth => t * t * (3.0 - 2.0 * t),
            Self::Sphere => (2.0 * t - t * t).max(0.0).sqrt(),
            Self::Root => t.sqrt(),
            Self::InverseSquare => t * (2.0 - t),
            Self::Sharp => t * t,
            Self::Linear => t,
            Self::Constant => 1.0,
        }
    }
}

/// The setting. At most one row; session state.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Session)]
pub struct ProportionalState {
    pub enabled: bool,
    /// In world units.
    pub radius: f32,
    pub falloff: Falloff,
}

impl Default for ProportionalState {
    fn default() -> Self {
        Self {
            enabled: false,
            radius: 1.0,
            falloff: Falloff::Smooth,
        }
    }
}

/// The setting now (the defaults if none was set).
pub fn state(read: &impl Read) -> ProportionalState {
    if !read.has_table::<ProportionalState>() {
        return ProportionalState::default();
    }
    read.rows::<ProportionalState>()
        .next()
        .and_then(|row| read.get_row(row).ok())
        .unwrap_or_default()
}

/// The setting for frontends: `{"enabled", "radius", "falloff", "falloffs": [names]}`.
pub fn describe(read: &impl Read) -> Value {
    let state = state(read);
    json!({
        "enabled": state.enabled,
        "radius": state.radius,
        "falloff": state.falloff.name(),
        "falloffs": Falloff::NAMES,
    })
}

fn update(tx: &mut Transaction<'_>, change: impl FnOnce(&mut ProportionalState)) {
    let row = tx.rows::<ProportionalState>().next();
    let mut state = row.and_then(|row| tx.get_row(row).ok()).unwrap_or_default();
    change(&mut state);
    if let Some(row) = row {
        let _ = tx.delete(row);
    }
    tx.insert_row(state);
}

/// How much each point moves along with the selection: its own amount (1 for selected points,
/// its soft selection amount otherwise, ADR-0055), or more if a point within `radius` (world
/// units) has an amount: that amount times `falloff` of the distance between them. Points that
/// don't move are left out.
pub fn weights(form: &PolygonMesh, world: Mat4, radius: f32, falloff: Falloff) -> Vec<(u32, f32)> {
    weights_at(&points_of(form, world), radius, falloff)
}

/// Every point of `form` with its world position and how selected it is (see
/// [`PolygonMesh::amount`]), for [`weights_at`].
pub fn points_of(form: &PolygonMesh, world: Mat4) -> Vec<(u32, Vec3, f32)> {
    form.points()
        .map(|p| {
            (
                p,
                world.transform_point3(Vec3::from(form.position(p))),
                form.amount(p),
            )
        })
        .collect()
}

/// [`weights`] of points given as `(point, world position, amount)`, in their order. Without a
/// radius, each point's own amount.
pub fn weights_at(points: &[(u32, Vec3, f32)], radius: f32, falloff: Falloff) -> Vec<(u32, f32)> {
    let own: Vec<(u32, f32)> = points
        .iter()
        .filter(|p| p.2 > 0.0)
        .map(|p| (p.0, p.2.min(1.0)))
        .collect();
    if own.is_empty() || radius <= 0.0 || !radius.is_finite() {
        return own;
    }
    // Points with an amount in a grid of `radius`-sized cells: those that reach a point are in
    // its own cell or a neighbour.
    let cell = |v: Vec3| (v / radius).floor().as_ivec3();
    let mut grid: HashMap<IVec3, Vec<(Vec3, f32)>> = HashMap::new();
    for &(_, position, amount) in points.iter().filter(|p| p.2 > 0.0) {
        grid.entry(cell(position))
            .or_default()
            .push((position, amount.min(1.0)));
    }
    let mut weights = Vec::new();
    for &(p, position, amount) in points {
        let mut weight = amount.min(1.0);
        if weight < 1.0 {
            let home = cell(position);
            for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        for &(source, reach) in grid
                            .get(&(home + IVec3::new(x, y, z)))
                            .into_iter()
                            .flatten()
                        {
                            if reach > weight {
                                let d = source.distance(position);
                                weight = weight.max(reach * falloff.weight(d, radius));
                            }
                        }
                    }
                }
            }
        }
        if weight > 0.0 {
            weights.push((p, weight));
        }
    }
    weights
}

/// A rotation `weight` of the way from none to `rotation`.
pub fn partial_rotation(rotation: Quat, weight: f32) -> Quat {
    Quat::IDENTITY.slerp(rotation, weight)
}

/// Scale factors `weight` of the way from 1 to `factors`.
pub fn partial_scale(factors: Vec3, weight: f32) -> Vec3 {
    Vec3::ONE + (factors - Vec3::ONE) * weight
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Toggle);
    registry.register(Set);
}

struct Toggle;

impl Command for Toggle {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.proportional",
            label: "Proportional Editing",
            menu: Some("Mesh"),
            shortcuts: &["O"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn checked(&self, context: &Context) -> Option<bool> {
        Some(context.proportional)
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        update(tx, |state| state.enabled = !state.enabled);
        Ok(())
    }
}

struct Set;

impl Command for Set {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "proportional.set",
            label: "Proportional Editing Settings",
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
        let falloff = match args.get("falloff").and_then(Value::as_str) {
            Some(name) => Some(Falloff::parse(name).ok_or_else(|| {
                CommandError::InvalidArguments(format!("unknown falloff `{name}`"))
            })?),
            None => None,
        };
        let radius = match args.get("radius") {
            None | Some(Value::Null) => None,
            Some(radius) => Some(
                radius
                    .as_f64()
                    .map(|r| r as f32)
                    .filter(|r| r.is_finite() && *r > 0.0)
                    .ok_or_else(|| {
                        CommandError::InvalidArguments("radius must be above zero".into())
                    })?,
            ),
        };
        let enabled = args.get("enabled").and_then(Value::as_bool);
        update(tx, |state| {
            if let Some(falloff) = falloff {
                state.falloff = falloff;
            }
            if let Some(radius) = radius {
                state.radius = radius;
            }
            if let Some(enabled) = enabled {
                state.enabled = enabled;
            }
        });
        Ok(())
    }
}
