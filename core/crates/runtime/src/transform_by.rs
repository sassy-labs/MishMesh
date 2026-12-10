//! Moving, turning and scaling by an amount (ADR-0050): what a gizmo drag does, as commands with
//! parameters, so a drag can be adjusted afterwards with exact values (ADR-0049) and scripts can
//! do the same.
//!
//! In object mode they change the active node's own transform, as its gizmo does; in edit mode
//! they move the selected points. Amounts are in world space:
//! - `transform.move`: `{"offset": [x, y, z]}` moves by that much.
//! - `transform.rotate`: `{"angle": degrees, "axis": [x, y, z]}` turns about the axis through the
//!   node's origin, or the selected points' centre.
//! - `transform.scale`: `{"factors": [x, y, z], "axes"?: [[x, y, z]; 3]}` scales along the node's
//!   own axes, or along `axes` (default the world's) about the selected points' centre.
//!
//! In edit mode each also takes `"proportional": {"radius", "falloff"?}` (ADR-0054): the points
//! around the selection move too, less the further they are.

use glam::{Mat3, Quat, Vec3};
use mishmesh_document::Node;
use mishmesh_store::{Read, Transaction};
use serde_json::{Value, json};

use crate::command::{
    Command, CommandError, CommandInfo, Context, Param, Registry, floats_arg, pack,
};
use crate::edit::{Edited, modify};
use crate::modeling::world_matrix;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(TransformBy(Kind::Move));
    registry.register(TransformBy(Kind::Rotate));
    registry.register(TransformBy(Kind::Scale));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Move,
    Rotate,
    Scale,
}

/// A change in world space, about `pivot`.
#[derive(Clone, Copy, Debug)]
enum Change {
    Move(Vec3),
    Rotate(Quat),
    Scale { factors: Vec3, axes: [Vec3; 3] },
}

impl Change {
    /// `weight` of the change (ADR-0054): all of it for 1.
    fn apply_weighted(self, pivot: Vec3, at: Vec3, weight: f32) -> Vec3 {
        use crate::proportional::{partial_rotation, partial_scale};
        match self {
            Self::Move(offset) => at + offset * weight,
            Self::Rotate(rotation) => {
                Self::Rotate(partial_rotation(rotation, weight)).apply(pivot, at)
            }
            Self::Scale { factors, axes } => Self::Scale {
                factors: partial_scale(factors, weight),
                axes,
            }
            .apply(pivot, at),
        }
    }

    fn apply(self, pivot: Vec3, at: Vec3) -> Vec3 {
        match self {
            Self::Move(offset) => at + offset,
            Self::Rotate(rotation) => pivot + rotation * (at - pivot),
            Self::Scale { factors, axes } => {
                let offset = at - pivot;
                pivot
                    + axes
                        .iter()
                        .zip(factors.to_array())
                        .map(|(&axis, f)| axis * offset.dot(axis) * f)
                        .sum::<Vec3>()
            }
        }
    }
}

struct TransformBy(Kind);

impl TransformBy {
    fn change(&self, args: &Value) -> Result<Change, CommandError> {
        Ok(match self.0 {
            Kind::Move => Change::Move(Vec3::from(
                floats_arg::<3>(args, "offset")?.unwrap_or([0.0; 3]),
            )),
            Kind::Rotate => {
                let angle = match args.get("angle") {
                    None | Some(Value::Null) => 0.0,
                    Some(angle) => angle.as_f64().filter(|a| a.is_finite()).ok_or_else(|| {
                        CommandError::InvalidArguments("angle must be a number of degrees".into())
                    })?,
                };
                let axis = Vec3::from(floats_arg::<3>(args, "axis")?.unwrap_or([0.0, 0.0, 1.0]));
                let axis = axis.try_normalize().ok_or_else(|| {
                    CommandError::InvalidArguments("axis must have a length".into())
                })?;
                Change::Rotate(Quat::from_axis_angle(axis, (angle as f32).to_radians()))
            }
            Kind::Scale => {
                let factors = Vec3::from(floats_arg::<3>(args, "factors")?.unwrap_or([1.0; 3]));
                let axes = match args.get("axes") {
                    None | Some(Value::Null) => [Vec3::X, Vec3::Y, Vec3::Z],
                    Some(Value::Array(rows)) if rows.len() == 3 => {
                        let mut axes = [Vec3::ZERO; 3];
                        for (axis, row) in axes.iter_mut().zip(rows) {
                            let row: Vec<f32> = row
                                .as_array()
                                .filter(|r| r.len() == 3)
                                .and_then(|r| {
                                    r.iter().map(|v| v.as_f64().map(|v| v as f32)).collect()
                                })
                                .ok_or_else(|| {
                                    CommandError::InvalidArguments(
                                        "axes must be three vectors".into(),
                                    )
                                })?;
                            *axis = Vec3::new(row[0], row[1], row[2]).normalize_or_zero();
                        }
                        axes
                    }
                    Some(_) => {
                        return Err(CommandError::InvalidArguments(
                            "axes must be three vectors".into(),
                        ));
                    }
                };
                Change::Scale { factors, axes }
            }
        })
    }
}

impl Command for TransformBy {
    fn info(&self) -> CommandInfo {
        let (id, label) = match self.0 {
            Kind::Move => ("transform.move", "Move"),
            Kind::Rotate => ("transform.rotate", "Rotate"),
            Kind::Scale => ("transform.scale", "Scale"),
        };
        CommandInfo {
            id,
            label,
            menu: None,
            shortcuts: &[],
        }
    }

    fn params(&self) -> &'static [Param] {
        match self.0 {
            Kind::Move => const { &[Param::vector("offset", "Move")] },
            Kind::Rotate => const { &[Param::angle("angle", "Angle")] },
            Kind::Scale => const { &[Param::scale("factors", "Scale")] },
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some() || context.active().is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let change = self.change(args)?;
        if let Some(edit) = context.edit {
            let proportional = proportional_arg(args)?;
            let world = world_matrix(tx, edit.node);
            let to_mesh = world.inverse();
            modify(tx, edit.mesh, |editable| {
                // Selected points, and soft selected ones by how much (ADR-0055).
                let selected = editable.form.weighted_points();
                if selected.is_empty() {
                    return ((), Edited::default());
                }
                let position =
                    |p: u32| world.transform_point3(Vec3::from(editable.form.position(p)));
                // The pivot is the selection's centre, weighted by how selected each point is,
                // with or without the points proportional editing takes along.
                let total: f32 = selected.iter().map(|&(_, w)| w).sum();
                let pivot = selected.iter().map(|&(p, w)| position(p) * w).sum::<Vec3>() / total;
                let weighted: Vec<(u32, f32)> = match proportional {
                    Some((radius, falloff)) => {
                        crate::proportional::weights(&editable.form, world, radius, falloff)
                    }
                    None => selected,
                };
                let moved: Vec<(u32, Vec3)> = weighted
                    .iter()
                    .map(|&(p, weight)| {
                        let at = change.apply_weighted(pivot, position(p), weight);
                        (p, to_mesh.transform_point3(at))
                    })
                    .collect();
                for &(point, at) in &moved {
                    editable.form.set_position(point, at.to_array());
                }
                (
                    (),
                    Edited {
                        moved: moved.into_iter().map(|(p, _)| p).collect(),
                        geometry: true,
                    },
                )
            })?;
            return Ok(());
        }
        let node = context
            .active()
            .ok_or(CommandError::Disabled(self.info().id))?;
        let (translation, rotation, scale) = crate::anim::posed_trs(tx, node);
        let parent = tx.get(Node::PARENT, node).ok().copied().flatten();
        let parent_world = parent.map(|parent| world_matrix(tx, parent));
        let to_parent = parent_world.map_or(Mat3::IDENTITY, |m| Mat3::from_mat4(m).inverse());
        let parent_rotation = parent_world.map_or(Quat::IDENTITY, |m| {
            m.to_scale_rotation_translation().1.normalize()
        });
        let node_id = pack(node).to_string();
        let set = match change {
            Change::Move(offset) => {
                let moved = Vec3::from(translation) + to_parent * offset;
                json!({"node": node_id, "translation": moved.to_array()})
            }
            Change::Rotate(world) => {
                // As the gizmo does: a world rotation R makes the local rotation P⁻¹·R·P·q.
                let local = (parent_rotation.inverse()
                    * world
                    * parent_rotation
                    * Quat::from_array(rotation))
                .normalize();
                json!({"node": node_id, "rotation": local.to_array()})
            }
            // glTF scales along the node's own axes, as the gizmo does.
            Change::Scale { factors, .. } => {
                json!({"node": node_id, "scale": (Vec3::from(scale) * factors).to_array()})
            }
        };
        crate::commands::SetTransform.run(tx, context, &set)
    }
}

/// `"proportional": {"radius", "falloff"?}` (ADR-0054): the radius and falloff the points around
/// the selection move by, if any.
fn proportional_arg(
    args: &Value,
) -> Result<Option<(f32, crate::proportional::Falloff)>, CommandError> {
    let invalid = |message: &str| CommandError::InvalidArguments(message.into());
    match args.get("proportional") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(settings)) => {
            let radius = settings
                .get("radius")
                .and_then(Value::as_f64)
                .map(|r| r as f32)
                .filter(|r| r.is_finite() && *r > 0.0)
                .ok_or_else(|| invalid("the proportional radius must be above zero"))?;
            let falloff = match settings.get("falloff").and_then(Value::as_str) {
                None => crate::proportional::Falloff::default(),
                Some(name) => crate::proportional::Falloff::parse(name)
                    .ok_or_else(|| invalid("unknown proportional falloff"))?,
            };
            Ok(Some((radius, falloff)))
        }
        Some(_) => Err(invalid("proportional must be {\"radius\", \"falloff\"}")),
    }
}

/// The arguments that redo a gizmo drag's change (ADR-0050): a world `offset`, an `angle` in
/// degrees about a world `axis`, or `factors` along `axes`.
pub fn move_args(offset: Vec3) -> Value {
    json!({ "offset": offset.to_array() })
}

pub fn rotate_args(rotation: Quat) -> Value {
    let (axis, angle) = rotation.normalize().to_axis_angle();
    json!({ "angle": angle.to_degrees(), "axis": axis.to_array() })
}

pub fn scale_args(factors: Vec3, axes: [Vec3; 3]) -> Value {
    json!({ "factors": factors.to_array(), "axes": axes.map(|a| a.to_array()) })
}
