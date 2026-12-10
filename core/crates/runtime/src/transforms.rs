//! Node → Apply (ADR-0045): sets parts of the selected nodes' transforms back to their defaults
//! without moving anything in the world. The mesh takes up the difference (positions, normals,
//! tangents, morph deltas; a mirror reverses its faces), and so do the children's transforms.
//!
//! - `node.apply_all_transforms`, `node.apply_location`, `node.apply_rotation`,
//!   `node.apply_scale`, `node.apply_rotation_scale`, in the Node → Apply menu (Ctrl+A).
//! - `node.origin_to_geometry` (Node → Set Origin, Blender's Shift+Ctrl+Alt+C): moves each
//!   selected node's origin to the middle of its mesh's bounds, the mesh and children staying
//!   where they are, so it turns and scales about its middle.
//!
//! A shared mesh is copied for the node first. Skinned, instanced, camera and light nodes are
//! refused, and so are nodes whose applied parts are animated, or whose children would need
//! shear to stay in place.

use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use mishmesh_document::{
    Node, Polygons, Primitive, animated_parts, derive_mesh, instances_of, light_of,
};
use mishmesh_mesh::primitive::PrimitiveMode;
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, MenuInfo, Registry};
use crate::restructure::{own_mesh, primitives, transform_primitive, users};

pub(crate) fn register(registry: &mut Registry) {
    registry.register_menu(MenuInfo {
        path: "Node/Apply",
        shortcuts: &["Ctrl+A"],
    });
    for parts in [
        Parts::All,
        Parts::Location,
        Parts::Rotation,
        Parts::Scale,
        Parts::RotationScale,
    ] {
        registry.register(Apply(parts));
    }
    registry.register(OriginToGeometry);
}

/// Which parts of a transform Apply sets back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Parts {
    All,
    Location,
    Rotation,
    Scale,
    RotationScale,
}

impl Parts {
    /// Whether translation, rotation and scale are applied.
    fn mask(self) -> [bool; 3] {
        match self {
            Self::All => [true, true, true],
            Self::Location => [true, false, false],
            Self::Rotation => [false, true, false],
            Self::Scale => [false, false, true],
            Self::RotationScale => [false, true, true],
        }
    }
}

fn invalid(message: String) -> CommandError {
    CommandError::InvalidArguments(message)
}

fn local(read: &impl Read, node: Handle<Node>) -> Result<(Vec3, Quat, Vec3), CommandError> {
    let row = read.get_row(node)?;
    Ok((
        Vec3::from(row.translation),
        Quat::from_array(row.rotation).normalize(),
        Vec3::from(row.scale),
    ))
}

/// `matrix` as translation, rotation and scale, if it has no shear.
pub(crate) fn decomposed(matrix: Mat4) -> Option<(Vec3, Quat, Vec3)> {
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    let again = Mat4::from_scale_rotation_translation(scale, rotation, translation);
    let size = matrix
        .to_cols_array()
        .iter()
        .fold(1.0f32, |m, v| m.max(v.abs()));
    again
        .abs_diff_eq(matrix, 1e-4 * size)
        .then_some((translation, rotation.normalize(), scale))
}

fn set_local(
    tx: &mut Transaction<'_>,
    node: Handle<Node>,
    (translation, rotation, scale): (Vec3, Quat, Vec3),
) -> Result<(), CommandError> {
    tx.set(Node::TRANSLATION, node, translation.to_array())?;
    tx.set(Node::ROTATION, node, rotation.to_array())?;
    tx.set(Node::SCALE, node, scale.to_array())?;
    Ok(())
}

fn depth(read: &impl Read, node: Handle<Node>) -> usize {
    let mut depth = 0;
    let mut at = read.get(Node::PARENT, node).ok().copied().flatten();
    while let Some(parent) = at.filter(|_| depth < 1024) {
        depth += 1;
        at = read.get(Node::PARENT, parent).ok().copied().flatten();
    }
    depth
}

/// What keeps `node` from having its transform applied, if anything.
fn refusal(
    read: &impl Read,
    node: Handle<Node>,
    mask: [bool; 3],
) -> Result<Option<String>, CommandError> {
    let name = read
        .get(Node::NAME, node)?
        .clone()
        .unwrap_or_else(|| "A node".into());
    let row = read.get_row(node)?;
    Ok(if row.skin.is_some() {
        Some(format!(
            "{name} is skinned: skinning ignores its transform, so apply on the skeleton"
        ))
    } else if row.camera.is_some() || light_of(read, node).is_some() {
        Some(format!(
            "{name} has a camera or light, which has no geometry to take the transform"
        ))
    } else if instances_of(read, node).is_some() {
        Some(format!(
            "{name} is instanced: its instances are placed in its space"
        ))
    } else if animated_parts(read, node)
        .iter()
        .zip(mask)
        .any(|(&animated, applied)| animated && applied)
    {
        Some(format!(
            "{name} is animated: the animation would set its transform again"
        ))
    } else {
        None
    })
}

/// Makes `node`'s children and mesh take up `difference` (the old local transform is the new one
/// times it), so nothing moves in the world when the node's transform changes.
fn take_up(
    tx: &mut Transaction<'_>,
    node: Handle<Node>,
    difference: Mat4,
) -> Result<(), CommandError> {
    // Children stay where they are.
    let children = tx.rows_by_ordered(Node::PARENT, node, Node::ORDER);
    let mut moved = Vec::new();
    for child in children {
        let (t, r, s) = local(tx, child)?;
        let matrix = difference * Mat4::from_scale_rotation_translation(s, r, t);
        let parts = decomposed(matrix).ok_or_else(|| {
            invalid("a child would need shear to stay in place, which glTF nodes can't hold".into())
        })?;
        moved.push((child, parts));
    }
    for (child, parts) in moved {
        set_local(tx, child, parts)?;
    }

    // The mesh takes up the difference: its own copy if others use it.
    if let Some(mut mesh) = *tx.get(Node::MESH, node)? {
        if users(tx, mesh).iter().any(|&u| u != node) {
            mesh = own_mesh(tx, node, mesh)?;
        }
        let polygons = tx.get(mishmesh_document::Mesh::POLYGONS, mesh)?.clone();
        for primitive in primitives(tx, mesh) {
            let mut row: Primitive = tx.get_row(primitive)?;
            // Derived triangles come again from the moved polygon form.
            if polygons.is_some() && row.mode == PrimitiveMode::Triangles {
                continue;
            }
            transform_primitive(&mut row, difference);
            tx.set(Primitive::ATTRIBUTES, primitive, row.attributes)?;
            tx.set(Primitive::TARGETS, primitive, row.targets)?;
            tx.set(Primitive::INDICES, primitive, row.indices)?;
            tx.set(Primitive::MODE, primitive, row.mode)?;
        }
        if let Some(Polygons(editable)) = polygons {
            let mut editable = (*editable).clone();
            editable.form.transform(&difference);
            tx.set(
                mishmesh_document::Mesh::POLYGONS,
                mesh,
                Some(Polygons(Arc::new(editable))),
            )?;
            derive_mesh(tx, mesh)?;
        }
    }
    Ok(())
}

/// Applies parts of the selected nodes' transforms.
struct Apply(Parts);

impl Command for Apply {
    fn info(&self) -> CommandInfo {
        let (id, label) = match self.0 {
            Parts::All => ("node.apply_all_transforms", "All Transforms"),
            Parts::Location => ("node.apply_location", "Location"),
            Parts::Rotation => ("node.apply_rotation", "Rotation"),
            Parts::Scale => ("node.apply_scale", "Scale"),
            Parts::RotationScale => ("node.apply_rotation_scale", "Rotation & Scale"),
        };
        CommandInfo {
            id,
            label,
            menu: Some("Node/Apply"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        !context.selection.is_empty() && context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _: &Value,
    ) -> Result<(), CommandError> {
        let mask = self.0.mask();
        let mut nodes: Vec<Handle<Node>> = context
            .selection
            .iter()
            .copied()
            .filter(|&n| tx.contains(n))
            .collect();
        nodes.dedup();
        // Parents first: a child takes up its parent's difference before its own is applied.
        nodes.sort_by_key(|&n| depth(tx, n));
        for &node in &nodes {
            if let Some(reason) = refusal(tx, node, mask)? {
                return Err(invalid(reason));
            }
        }
        for node in nodes {
            let (translation, rotation, scale) = local(tx, node)?;
            let kept = (
                if mask[0] { Vec3::ZERO } else { translation },
                if mask[1] { Quat::IDENTITY } else { rotation },
                if mask[2] { Vec3::ONE } else { scale },
            );
            let before = Mat4::from_scale_rotation_translation(scale, rotation, translation);
            let after = Mat4::from_scale_rotation_translation(kept.2, kept.1, kept.0);
            // What the geometry and children take up: before = after × difference.
            let difference = after.inverse() * before;
            if !difference.is_finite() {
                return Err(invalid(
                    "a node with zero scale can't have its transform applied".into(),
                ));
            }
            if difference.abs_diff_eq(Mat4::IDENTITY, 1e-7) {
                continue;
            }

            take_up(tx, node, difference)?;
            set_local(tx, node, kept)?;
        }
        Ok(())
    }
}

/// Moves the selected nodes' origins to the middle of their meshes (see the module docs).
struct OriginToGeometry;

impl Command for OriginToGeometry {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.origin_to_geometry",
            label: "Origin to Geometry",
            menu: Some("Node/Set Origin"),
            shortcuts: &["Shift+Ctrl+Alt+C"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.active_mesh.is_some() && context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _: &Value,
    ) -> Result<(), CommandError> {
        let mut nodes: Vec<Handle<Node>> = context
            .selection
            .iter()
            .copied()
            .filter(|&n| tx.contains(n) && tx.get(Node::MESH, n).ok().copied().flatten().is_some())
            .collect();
        nodes.dedup();
        nodes.sort_by_key(|&n| depth(tx, n));
        for &node in &nodes {
            if let Some(reason) = refusal(tx, node, [true, false, false])? {
                return Err(invalid(reason));
            }
        }
        for node in nodes {
            let Some(mesh) = *tx.get(Node::MESH, node)? else {
                continue;
            };
            let points = crate::fitting::mesh_points(tx, mesh);
            if points.is_empty() {
                continue;
            }
            let (min, max) = points.iter().fold(
                (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
                |(lo, hi), &p| (lo.min(p), hi.max(p)),
            );
            let centre = (min + max) * 0.5;
            if centre.length_squared() < 1e-12 {
                continue;
            }
            // The node moves to the centre; mesh and children move back as far.
            let (translation, rotation, scale) = local(tx, node)?;
            let before = Mat4::from_scale_rotation_translation(scale, rotation, translation);
            let after = before * Mat4::from_translation(centre);
            take_up(tx, node, Mat4::from_translation(-centre))?;
            set_local(tx, node, (after.w_axis.truncate(), rotation, scale))?;
        }
        Ok(())
    }
}
