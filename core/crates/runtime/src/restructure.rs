//! Restructuring meshes (ADR-0044), each one undo step, none in edit mode:
//!
//! - `node.join` (Ctrl+J): joins the selected nodes' meshes into the active node's, moved into
//!   its space, and deletes the joined nodes (their children keep their place in the world,
//!   under the joined node's parent). Skins must match; morph targets must match in number and
//!   names; geometry without morph targets gets zero ones. With a polygon form anywhere, the
//!   result is the active mesh's polygon form with the others promoted and added.
//! - `mesh.join_primitives`: in each selected node's mesh, merges primitives of the same mode
//!   (triangles, lines, points), material, material variants, attributes, morph targets, extras
//!   and extensions. A polygon form merges its equal material slots.
//! - `node.separate` (P): gives each primitive after the first (each material slot, with a
//!   polygon form) a mesh and a node of its own, right after the node, with its transform, skin,
//!   weights and animation channels.
//! - `material.replace` (`{"from", "to"}`): every primitive, material slot and variant mapping
//!   using `from` uses `to`.
//!
//! In edit mode, `mesh.separate` (P, ADR-0052) moves the selected faces out of the edited mesh
//! into a mesh of their own, on a new node right after the edited one with its transform, skin
//! and animation channels. Editing carries on in what's left.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::{Mat3, Mat4, Quat, Vec3};
use mishmesh_document::{
    AnimationChannel, EditableMesh, Material, Mesh, Node, Polygons, Primitive, SceneRoot, Slot,
    VariantMapping, derive_mesh, promoted_form,
};
use mishmesh_mesh::polygon::{
    AttributeValues, Chunked, PolygonMesh, SelectDomain, SelectOp, triangles,
};
use mishmesh_mesh::primitive::{
    AttributeData, Attributes, ComponentType, ElementKind, Encoding, PrimitiveMode, SharedData,
    Values,
};
use mishmesh_store::{Handle, OrderKey, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};
use crate::duplicate::{names, numbered};
use crate::inspector::copy_with_attached;
use crate::modeling::world_matrix;
use crate::selection;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Join);
    registry.register(JoinPrimitives);
    registry.register(Separate);
    registry.register(SeparateSelection);
    registry.register(ReplaceMaterial);
}

fn invalid(message: &str) -> CommandError {
    CommandError::InvalidArguments(message.to_owned())
}

/// A mesh's primitives, in order.
pub(crate) fn primitives(read: &impl Read, mesh: Handle<Mesh>) -> Vec<Handle<Primitive>> {
    read.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER)
}

/// The variant mappings of `mesh` (each with its primitive's position).
fn mappings(read: &impl Read, mesh: Handle<Mesh>) -> Vec<Handle<VariantMapping>> {
    if read.has_table::<VariantMapping>() {
        read.rows_by(VariantMapping::MESH, mesh).collect()
    } else {
        Vec::new()
    }
}

/// The nodes that use `mesh`.
pub(crate) fn users(read: &impl Read, mesh: Handle<Mesh>) -> Vec<Handle<Node>> {
    read.rows::<Node>()
        .filter(|&n| read.get(Node::MESH, n).is_ok_and(|m| *m == Some(mesh)))
        .collect()
}

/// The number of morph targets of a mesh (its first primitive's; glTF needs all to agree).
fn target_count(read: &impl Read, mesh: Handle<Mesh>) -> usize {
    primitives(read, mesh)
        .first()
        .and_then(|&p| read.get(Primitive::TARGETS, p).ok().map(|t| t.len()))
        .unwrap_or(0)
}

/// The names a mesh gives its morph targets (`extras.targetNames`), if it gives any.
fn explicit_target_names(read: &impl Read, mesh: Handle<Mesh>) -> Option<Vec<String>> {
    let extras = read.get(Mesh::EXTRAS, mesh).ok().cloned().flatten()?;
    let names = extras.get("targetNames")?.as_array()?;
    Some(
        names
            .iter()
            .map(|n| n.as_str().unwrap_or_default().to_owned())
            .collect(),
    )
}

/// The values of `data` as floats.
fn floats(data: &AttributeData) -> Vec<f32> {
    match &data.values {
        Values::F32(v) => v.clone(),
        Values::U32(v) => v.iter().map(|&x| x as f32).collect(),
        Values::I32(v) => v.iter().map(|&x| x as f32).collect(),
    }
}

/// Floats of `kind`, written as floats.
fn float_data(kind: ElementKind, values: Vec<f32>) -> SharedData {
    Arc::new(AttributeData {
        encoding: Encoding {
            component: ComponentType::F32,
            normalized: false,
            kind,
        },
        values: Values::F32(values),
    })
}

/// Index data for `values` over `vertices` vertices: 16-bit while the largest index fits below
/// 16 bits' maximum (which glTF reserves), 32-bit beyond.
fn index_data(values: Vec<u32>, vertices: usize) -> SharedData {
    let component = if vertices <= 65535 {
        ComponentType::U16
    } else {
        ComponentType::U32
    };
    Arc::new(AttributeData {
        encoding: Encoding {
            component,
            normalized: false,
            kind: ElementKind::Scalar,
        },
        values: Values::U32(values),
    })
}

/// A primitive's vertex count (its `POSITION`'s, or its first attribute's).
fn vertex_count(attributes: &Attributes) -> usize {
    attributes
        .iter()
        .find(|(n, _)| n == "POSITION")
        .or(attributes.first())
        .map_or(0, |(_, d)| d.count())
}

/// A primitive's indices, or `0..vertices` if it has none.
fn index_list(row: &Primitive) -> Vec<u32> {
    match &row.indices {
        Some(data) => (0..data.values.len())
            .map(|i| data.values.get(i) as u32)
            .collect(),
        None => (0..vertex_count(&row.attributes) as u32).collect(),
    }
}

/// `vectors` (3 floats each, from `width`-wide elements) mapped by `f`, other components kept.
fn map_vectors(values: &mut [f32], width: usize, f: impl Fn(Vec3) -> Vec3) {
    for element in values.chunks_exact_mut(width) {
        let v = f(Vec3::new(element[0], element[1], element[2]));
        element[..3].copy_from_slice(&v.to_array());
    }
}

/// Moves a primitive's geometry by `matrix`: positions, normals, tangents and their morph
/// deltas; a mirroring matrix reverses its triangles.
pub(crate) fn transform_primitive(row: &mut Primitive, matrix: Mat4) {
    let linear = Mat3::from_mat4(matrix);
    let normal_matrix = linear.inverse().transpose();
    let mirrored = linear.determinant() < 0.0;
    let moved = |name: &str, data: &SharedData, delta: bool| -> Option<SharedData> {
        let width = data.encoding.kind.components();
        if width < 3 {
            return None;
        }
        let mut values = floats(data);
        match name {
            "POSITION" if delta => map_vectors(&mut values, width, |v| linear * v),
            "POSITION" => map_vectors(&mut values, width, |v| matrix.transform_point3(v)),
            "NORMAL" if delta => map_vectors(&mut values, width, |v| normal_matrix * v),
            "NORMAL" => map_vectors(&mut values, width, |v| {
                (normal_matrix * v).normalize_or_zero()
            }),
            "TANGENT" if delta => map_vectors(&mut values, width, |v| linear * v),
            "TANGENT" => {
                map_vectors(&mut values, width, |v| (linear * v).normalize_or_zero());
                if mirrored && width == 4 {
                    for element in values.chunks_exact_mut(4) {
                        element[3] = -element[3];
                    }
                }
            }
            _ => return None,
        }
        Some(float_data(data.encoding.kind, values))
    };
    let attributes: Attributes = row
        .attributes
        .iter()
        .map(|(name, data)| {
            (
                name.clone(),
                moved(name, data, false).unwrap_or_else(|| data.clone()),
            )
        })
        .collect();
    let targets: Vec<Attributes> = row
        .targets
        .iter()
        .map(|target| {
            target
                .iter()
                .map(|(name, data)| {
                    (
                        name.clone(),
                        moved(name, data, true).unwrap_or_else(|| data.clone()),
                    )
                })
                .collect()
        })
        .collect();
    row.attributes = Arc::new(attributes);
    row.targets = Arc::new(targets);
    if mirrored
        && matches!(
            row.mode,
            PrimitiveMode::Triangles | PrimitiveMode::TriangleStrip | PrimitiveMode::TriangleFan
        )
    {
        let reversed: Vec<u32> = triangles(row.mode, &index_list(row))
            .into_iter()
            .flat_map(|[a, b, c]| [a, c, b])
            .collect();
        row.indices = Some(index_data(reversed, vertex_count(&row.attributes)));
        row.mode = PrimitiveMode::Triangles;
    }
}

/// Zero morph targets for a primitive of `vertices` vertices, shaped as `like`'s.
fn zero_targets(like: &[Attributes], vertices: usize) -> Vec<Attributes> {
    like.iter()
        .map(|target| {
            target
                .iter()
                .map(|(name, data)| {
                    let width = data.encoding.kind.components();
                    (
                        name.clone(),
                        float_data(data.encoding.kind, vec![0.0; vertices * width]),
                    )
                })
                .collect()
        })
        .collect()
}

/// A node's transform as translation, rotation and scale from a matrix.
fn set_local(
    tx: &mut Transaction<'_>,
    node: Handle<Node>,
    matrix: Mat4,
) -> Result<(), CommandError> {
    let (scale, rotation, translation): (Vec3, Quat, Vec3) = matrix.to_scale_rotation_translation();
    tx.set(Node::TRANSLATION, node, translation.to_array())?;
    tx.set(Node::ROTATION, node, rotation.normalize().to_array())?;
    tx.set(Node::SCALE, node, scale.to_array())?;
    Ok(())
}

/// The key after the last of `parent`'s children (or of `scene`'s roots).
fn last_child_key(read: &impl Read, parent: Handle<Node>) -> Result<OrderKey, CommandError> {
    let last = read
        .rows_by_ordered(Node::PARENT, parent, Node::ORDER)
        .last()
        .copied();
    Ok(match last {
        Some(n) => read.get(Node::ORDER, n)?.after(),
        None => OrderKey::first(),
    })
}

/// Moves `node`'s children up to its parent (or to the scene roots it's one of), keeping their
/// place in the world, before `node` goes.
fn lift_children(tx: &mut Transaction<'_>, node: Handle<Node>) -> Result<(), CommandError> {
    let children = tx.rows_by_ordered(Node::PARENT, node, Node::ORDER);
    if children.is_empty() {
        return Ok(());
    }
    let parent = *tx.get(Node::PARENT, node)?;
    let parent_world = parent.map_or(Mat4::IDENTITY, |p| world_matrix(tx, p));
    let roots: Vec<Handle<SceneRoot>> = tx.rows_by(SceneRoot::NODE, node).collect();
    for child in children {
        let world = world_matrix(tx, child);
        set_local(tx, child, parent_world.inverse() * world)?;
        match parent {
            Some(parent) => {
                let key = last_child_key(tx, parent)?;
                tx.set(Node::PARENT, child, Some(parent))?;
                tx.set(Node::ORDER, child, key)?;
            }
            None => {
                tx.set(Node::PARENT, child, None)?;
                for &root in &roots {
                    let Some(scene) = *tx.get(SceneRoot::SCENE, root)? else {
                        continue;
                    };
                    let last = tx
                        .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
                        .last()
                        .copied();
                    let order = match last {
                        Some(r) => tx.get(SceneRoot::ORDER, r)?.after(),
                        None => OrderKey::first(),
                    };
                    tx.insert_row(SceneRoot {
                        scene: Some(scene),
                        node: Some(child),
                        order,
                    });
                }
            }
        }
    }
    Ok(())
}

/// Gives `node` its own copy of its mesh, with the copy's primitives and variant mappings.
pub(crate) fn own_mesh(
    tx: &mut Transaction<'_>,
    node: Handle<Node>,
    mesh: Handle<Mesh>,
) -> Result<Handle<Mesh>, CommandError> {
    let table = tx
        .schema()
        .find(|t| t.name == "Mesh")
        .map(|t| t.id)
        .expect("a document table");
    // Copying a mesh copies what's attached to it: its primitives and variant mappings.
    let copy = Handle::<Mesh>::from_row(copy_with_attached(tx, table, mesh.row())?);
    tx.set(Node::MESH, node, Some(copy))?;
    Ok(copy)
}

/// The polygon form of `mesh`: its own, or its triangle primitives promoted, with the
/// primitives promotion would replace.
fn editable_form(
    read: &impl Read,
    mesh: Handle<Mesh>,
) -> Result<(EditableMesh, Vec<Handle<Primitive>>), CommandError> {
    if let Some(Polygons(editable)) = read.get(Mesh::POLYGONS, mesh)?.clone() {
        let derived: Vec<Handle<Primitive>> = primitives(read, mesh)
            .into_iter()
            .filter(|&p| {
                read.get(Primitive::MODE, p)
                    .is_ok_and(|&m| m == PrimitiveMode::Triangles)
            })
            .collect();
        return Ok(((*editable).clone(), derived));
    }
    Ok(promoted_form(read, mesh)?.unwrap_or_default())
}

/// An empty column like `values`.
fn empty_like(values: &AttributeValues) -> AttributeValues {
    match values {
        AttributeValues::F32(c) => AttributeValues::F32(Chunked::new(c.width())),
        AttributeValues::U32(c) => AttributeValues::U32(Chunked::new(c.width())),
        AttributeValues::I32(c) => AttributeValues::I32(Chunked::new(c.width())),
    }
}

/// Gives `target` (zero-filled) every attribute `source` has and it lacks, so appending keeps
/// them.
fn add_missing_attributes(target: &mut PolygonMesh, source: &PolygonMesh) {
    for attribute in source.attributes() {
        let has = target.attributes().iter().any(|a| {
            a.name == attribute.name && a.target == attribute.target && a.domain == attribute.domain
        });
        if !has {
            target.add_attribute(
                &attribute.name,
                attribute.domain,
                attribute.target,
                attribute.encoding,
                empty_like(&attribute.values),
            );
        }
    }
}

/// Joins the selected nodes' meshes into the active node's.
struct Join;

impl Command for Join {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.join",
            label: "Join",
            menu: Some("Node"),
            shortcuts: &["Ctrl+J"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.selection.len() > 1 && context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _: &Value,
    ) -> Result<(), CommandError> {
        let active = context
            .active()
            .filter(|&n| tx.contains(n))
            .ok_or_else(|| invalid("no node is active"))?;
        let mut mesh = (*tx.get(Node::MESH, active)?)
            .ok_or_else(|| invalid("the active node has no mesh to join into"))?;
        let joined: Vec<Handle<Node>> = context
            .selection
            .iter()
            .copied()
            .filter(|&n| n != active && tx.contains(n))
            .filter(|&n| tx.get(Node::MESH, n).is_ok_and(|m| m.is_some()))
            .collect();
        if joined.is_empty() {
            return Err(invalid("select another node with a mesh to join"));
        }

        // Skins and morph targets must agree.
        let skin = *tx.get(Node::SKIN, active)?;
        if joined
            .iter()
            .any(|&n| tx.get(Node::SKIN, n).is_ok_and(|s| *s != skin))
        {
            return Err(invalid(
                "the joined nodes must have the active node's skin, or all none",
            ));
        }
        let targets = target_count(tx, mesh);
        let names = explicit_target_names(tx, mesh);
        for &node in &joined {
            let other = tx.get(Node::MESH, node)?.expect("filtered");
            let count = target_count(tx, other);
            if count != 0 && count != targets {
                return Err(invalid(
                    "meshes with morph targets must have as many as the active node's mesh",
                ));
            }
            if count != 0
                && let (Some(a), Some(b)) = (&names, explicit_target_names(tx, other))
                && *a != b
            {
                return Err(invalid(
                    "meshes with morph targets must name them as the active node's mesh does",
                ));
            }
        }

        // Where each joined mesh goes in the active node's space, and what it is, before
        // anything changes (the active mesh may be one of them).
        let active_world = world_matrix(tx, active);
        let mut sources: Vec<(Handle<Mesh>, Mat4)> = Vec::new();
        for &node in &joined {
            let other = tx.get(Node::MESH, node)?.expect("filtered");
            let matrix = if skin.is_some() {
                Mat4::IDENTITY
            } else {
                active_world.inverse() * world_matrix(tx, node)
            };
            sources.push((other, matrix));
        }
        let polygons = std::iter::once(mesh)
            .chain(sources.iter().map(|&(m, _)| m))
            .any(|m| tx.get(Mesh::POLYGONS, m).is_ok_and(Option::is_some));
        let snapshots: Vec<(Vec<Primitive>, Vec<VariantMapping>, Option<EditableMesh>)> = sources
            .iter()
            .map(|&(m, _)| -> Result<_, CommandError> {
                let rows = primitives(tx, m)
                    .into_iter()
                    .map(|p| tx.get_row(p))
                    .collect::<Result<Vec<Primitive>, _>>()?;
                let maps = mappings(tx, m)
                    .into_iter()
                    .map(|v| tx.get_row(v))
                    .collect::<Result<Vec<VariantMapping>, _>>()?;
                let form = if polygons {
                    Some(editable_form(tx, m)?.0)
                } else {
                    None
                };
                Ok((rows, maps, form))
            })
            .collect::<Result<_, _>>()?;

        // The active node's mesh, its own if others use it.
        let joined_set: HashSet<Handle<Node>> = joined.iter().copied().collect();
        if users(tx, mesh)
            .iter()
            .any(|&u| u != active && !joined_set.contains(&u))
        {
            mesh = own_mesh(tx, active, mesh)?;
        }
        let like_targets: Vec<Attributes> = primitives(tx, mesh)
            .first()
            .map(|&p| tx.get(Primitive::TARGETS, p).map(|t| (**t).clone()))
            .transpose()?
            .unwrap_or_default();

        // A source primitive, moved and given morph targets, as a row of the active mesh.
        let prepare = |row: &Primitive, matrix: Mat4| -> Primitive {
            let mut row = row.clone();
            if matrix.abs_diff_eq(Mat4::IDENTITY, 1e-7) {
                // Unmoved: keep the encodings.
            } else {
                transform_primitive(&mut row, matrix);
            }
            if row.targets.is_empty() && targets > 0 {
                row.targets = Arc::new(zero_targets(&like_targets, vertex_count(&row.attributes)));
            }
            row.mesh = Some(mesh);
            row
        };
        let mut next_order = primitives(tx, mesh)
            .last()
            .map(|&p| tx.get(Primitive::ORDER, p).map(|k| k.after()))
            .transpose()?
            .unwrap_or_else(OrderKey::first);

        if polygons {
            let (mut editable, replaced) = editable_form(tx, mesh)?;
            for ((_, matrix), (rows, _, form)) in sources.iter().zip(&snapshots) {
                let form = form.as_ref().expect("taken with polygons");
                add_missing_attributes(&mut editable.form, &form.form);
                let offset = editable.slots.len() as u32;
                editable.slots.extend(form.slots.iter().cloned());
                let (_, faces) = mishmesh_mesh::polygon::shapes::append(
                    &mut editable.form,
                    &form.form,
                    matrix,
                    0,
                );
                for (face, made) in form.form.faces().zip(faces) {
                    editable
                        .form
                        .set_face_slot(made, offset + form.form.face_slot(face));
                }
                // Lines and points don't promote: they come as primitives.
                for row in rows.iter().filter(|r| !mishmesh_document::promotes(r.mode)) {
                    let mut row = prepare(row, *matrix);
                    row.order = next_order.clone();
                    next_order = next_order.after();
                    tx.insert_row(row);
                }
            }
            // The promoted primitives give way to the derived ones.
            for primitive in replaced {
                if tx.contains(primitive) {
                    tx.delete(primitive)?;
                }
            }
            editable.form.select_all(false);
            tx.set(Mesh::POLYGONS, mesh, Some(Polygons(Arc::new(editable))))?;
            derive_mesh(tx, mesh)?;
        } else {
            let mut position = primitives(tx, mesh).len() as u32;
            for ((_, matrix), (rows, maps, _)) in sources.iter().zip(&snapshots) {
                let base = position;
                for row in rows {
                    let mut row = prepare(row, *matrix);
                    row.order = next_order.clone();
                    next_order = next_order.after();
                    tx.insert_row(row);
                    position += 1;
                }
                for map in maps {
                    let mut map = map.clone();
                    map.mesh = Some(mesh);
                    map.primitive += base;
                    tx.insert_row(map);
                }
            }
        }

        // The joined nodes go; their children stay where they are in the world.
        for &node in &joined {
            if tx.contains(node) {
                lift_children(tx, node)?;
                tx.delete(node)?;
            }
        }
        selection::replace(tx, &[active]);
        Ok(())
    }
}

/// What must be equal for two primitives to merge.
#[derive(PartialEq)]
struct MergeKey {
    mode: PrimitiveMode,
    material: Option<Handle<Material>>,
    attributes: Vec<(String, Encoding)>,
    targets: Vec<Vec<(String, Encoding)>>,
    extras: Option<Value>,
    extensions: Option<serde_json::Map<String, Value>>,
    variants: Vec<String>,
}

fn shape(attributes: &Attributes) -> Vec<(String, Encoding)> {
    attributes
        .iter()
        .map(|(n, d)| (n.clone(), d.encoding))
        .collect()
}

/// Concatenates attribute data of one encoding.
fn concat(parts: &[&SharedData]) -> SharedData {
    let encoding = parts[0].encoding;
    let values = match &parts[0].values {
        Values::F32(_) => Values::F32(
            parts
                .iter()
                .flat_map(|d| match &d.values {
                    Values::F32(v) => v.clone(),
                    _ => unreachable!("one encoding"),
                })
                .collect(),
        ),
        Values::U32(_) => Values::U32(
            parts
                .iter()
                .flat_map(|d| match &d.values {
                    Values::U32(v) => v.clone(),
                    _ => unreachable!("one encoding"),
                })
                .collect(),
        ),
        Values::I32(_) => Values::I32(
            parts
                .iter()
                .flat_map(|d| match &d.values {
                    Values::I32(v) => v.clone(),
                    _ => unreachable!("one encoding"),
                })
                .collect(),
        ),
    };
    Arc::new(AttributeData { encoding, values })
}

/// Merges `rows` (of one key) into one primitive.
fn merged(rows: &[Primitive]) -> Primitive {
    let mut out = rows[0].clone();
    let attributes: Attributes = rows[0]
        .attributes
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            let parts: Vec<&SharedData> = rows.iter().map(|r| &r.attributes[i].1).collect();
            (name.clone(), concat(&parts))
        })
        .collect();
    let targets: Vec<Attributes> = (0..rows[0].targets.len())
        .map(|t| {
            rows[0].targets[t]
                .iter()
                .enumerate()
                .map(|(i, (name, _))| {
                    let parts: Vec<&SharedData> = rows.iter().map(|r| &r.targets[t][i].1).collect();
                    (name.clone(), concat(&parts))
                })
                .collect()
        })
        .collect();
    if rows.iter().any(|r| r.indices.is_some()) {
        let mut indices = Vec::new();
        let mut offset = 0u32;
        for row in rows {
            indices.extend(index_list(row).into_iter().map(|i| i + offset));
            offset += vertex_count(&row.attributes) as u32;
        }
        out.indices = Some(index_data(indices, offset as usize));
    }
    out.attributes = Arc::new(attributes);
    out.targets = Arc::new(targets);
    out
}

/// Merges `mesh`'s mergeable primitives; returns whether anything merged.
fn join_primitives_of(tx: &mut Transaction<'_>, mesh: Handle<Mesh>) -> Result<bool, CommandError> {
    let mut changed = false;
    // A polygon form: equal slots become one.
    if let Some(Polygons(editable)) = tx.get(Mesh::POLYGONS, mesh)?.clone() {
        let mut slots: Vec<Slot> = Vec::new();
        let mut remap: Vec<u32> = Vec::new();
        for slot in &editable.slots {
            let index = match slots.iter().position(|s| s == slot) {
                Some(i) => i,
                None => {
                    slots.push(slot.clone());
                    slots.len() - 1
                }
            };
            remap.push(index as u32);
        }
        if slots.len() < editable.slots.len() {
            let mut editable = (*editable).clone();
            let faces: Vec<u32> = editable.form.faces().collect();
            for face in faces {
                let slot = editable.form.face_slot(face);
                editable.form.set_face_slot(face, remap[slot as usize]);
            }
            editable.slots = slots;
            tx.set(Mesh::POLYGONS, mesh, Some(Polygons(Arc::new(editable))))?;
            derive_mesh(tx, mesh)?;
            changed = true;
        }
    }
    let polygons = tx.get(Mesh::POLYGONS, mesh)?.is_some();

    let handles = primitives(tx, mesh);
    let rows: Vec<Primitive> = handles
        .iter()
        .map(|&p| tx.get_row(p))
        .collect::<Result<_, _>>()?;
    let maps: Vec<VariantMapping> = mappings(tx, mesh)
        .into_iter()
        .map(|m| tx.get_row(m))
        .collect::<Result<_, _>>()?;
    let key = |i: usize| -> Option<MergeKey> {
        let row = &rows[i];
        let mergeable = matches!(
            row.mode,
            PrimitiveMode::Triangles | PrimitiveMode::Lines | PrimitiveMode::Points
        ) && !(polygons && row.mode == PrimitiveMode::Triangles);
        if !mergeable {
            return None;
        }
        let mut variants: Vec<String> = maps
            .iter()
            .filter(|m| m.primitive as usize == i)
            .map(|m| format!("{:?} {:?}", m.variant, m.material))
            .collect();
        variants.sort();
        Some(MergeKey {
            mode: row.mode,
            material: row.material,
            attributes: shape(&row.attributes),
            targets: row.targets.iter().map(shape).collect(),
            extras: row.extras.as_deref().cloned(),
            extensions: row.extensions.as_deref().cloned(),
            variants,
        })
    };
    let keys: Vec<Option<MergeKey>> = (0..rows.len()).map(key).collect();
    // Each primitive's group: the first primitive with an equal key.
    let mut group: Vec<usize> = (0..rows.len()).collect();
    for i in 0..rows.len() {
        if keys[i].is_none() {
            continue;
        }
        if let Some(j) = (0..i).find(|&j| group[j] == j && keys[j].is_some() && keys[j] == keys[i])
        {
            group[i] = j;
        }
    }
    if group.iter().enumerate().all(|(i, &g)| g == i) {
        return Ok(changed);
    }
    // New positions: the survivors, in order.
    let survivors: Vec<usize> = (0..rows.len()).filter(|&i| group[i] == i).collect();
    let position: HashMap<usize, u32> = survivors
        .iter()
        .enumerate()
        .map(|(new, &old)| (old, new as u32))
        .collect();
    for &first in &survivors {
        let members: Vec<usize> = (0..rows.len()).filter(|&i| group[i] == first).collect();
        if members.len() > 1 {
            let parts: Vec<Primitive> = members.iter().map(|&i| rows[i].clone()).collect();
            let out = merged(&parts);
            let handle = handles[first];
            tx.set(Primitive::ATTRIBUTES, handle, out.attributes)?;
            tx.set(Primitive::TARGETS, handle, out.targets)?;
            tx.set(Primitive::INDICES, handle, out.indices)?;
            for &i in &members[1..] {
                tx.delete(handles[i])?;
            }
        }
    }
    for mapping in mappings(tx, mesh) {
        let at = *tx.get(VariantMapping::PRIMITIVE, mapping)? as usize;
        match (group.get(at), position.get(&at)) {
            (Some(&g), Some(&new)) if g == at => tx.set(VariantMapping::PRIMITIVE, mapping, new)?,
            _ => tx.delete(mapping)?,
        }
    }
    Ok(true)
}

/// Merges the primitives of each selected node's mesh that can be one.
struct JoinPrimitives;

impl Command for JoinPrimitives {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.join_primitives",
            label: "Join Primitives",
            menu: Some("Node"),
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
        let mut meshes: Vec<Handle<Mesh>> = Vec::new();
        for &node in &context.selection {
            if tx.contains(node)
                && let Some(mesh) = *tx.get(Node::MESH, node)?
                && !meshes.contains(&mesh)
            {
                meshes.push(mesh);
            }
        }
        if meshes.is_empty() {
            return Err(invalid("no selected node has a mesh"));
        }
        let mut changed = false;
        for mesh in meshes {
            changed |= join_primitives_of(tx, mesh)?;
        }
        if !changed {
            return Err(invalid("no primitives can be joined"));
        }
        Ok(())
    }
}

/// One part a separated mesh splits into.
enum Part {
    /// A primitive.
    Primitive(Handle<Primitive>),
    /// A polygon form's material slot.
    Slot(u32),
}

/// `editable` with only the faces of `slot`, which becomes its only slot.
fn only_slot(editable: &EditableMesh, slot: u32) -> EditableMesh {
    let mut form = editable.form.clone();
    let others: Vec<u32> = form
        .faces()
        .filter(|&f| form.face_slot(f) != slot)
        .collect();
    form.select(SelectDomain::Face, &others, SelectOp::Replace);
    form.delete_selected(SelectDomain::Face);
    let faces: Vec<u32> = form.faces().collect();
    for face in faces {
        form.set_face_slot(face, 0);
    }
    form.select_all(false);
    EditableMesh {
        form,
        slots: vec![editable.slots[slot as usize].clone()],
    }
}

/// Gives each primitive after the first (or material slot) a mesh and node of its own.
struct Separate;

impl Command for Separate {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.separate",
            label: "Separate Primitives",
            menu: Some("Node"),
            shortcuts: &["P"],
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
        let mesh_table = tx
            .schema()
            .find(|t| t.name == "Mesh")
            .map(|t| t.id)
            .expect("a document table");
        let mut node_names = names(tx, Node::NAME);
        let mut mesh_names = names(tx, Mesh::NAME);
        let mut selected: Vec<Handle<Node>> = Vec::new();
        let mut separated = false;
        let nodes: Vec<Handle<Node>> = context
            .selection
            .iter()
            .copied()
            .filter(|&n| tx.contains(n))
            .collect();
        for node in nodes {
            selected.push(node);
            let Some(mut mesh) = *tx.get(Node::MESH, node)? else {
                continue;
            };
            let form = tx.get(Mesh::POLYGONS, mesh)?.clone();
            let mut parts: Vec<Part> = Vec::new();
            match &form {
                Some(Polygons(editable)) => {
                    let mut used: Vec<u32> = editable
                        .form
                        .faces()
                        .map(|f| editable.form.face_slot(f))
                        .collect();
                    used.sort_unstable();
                    used.dedup();
                    parts.extend(used.into_iter().map(Part::Slot));
                    for p in primitives(tx, mesh) {
                        if !mishmesh_document::promotes(*tx.get(Primitive::MODE, p)?) {
                            parts.push(Part::Primitive(p));
                        }
                    }
                }
                None => parts.extend(primitives(tx, mesh).into_iter().map(Part::Primitive)),
            }
            if parts.len() < 2 {
                continue;
            }
            separated = true;
            // Others using the mesh keep it whole: this node gets its own.
            let shared = users(tx, mesh).iter().any(|&u| u != node);
            if shared {
                mesh = own_mesh(tx, node, mesh)?;
                // The copy's parts, in the same order.
                if form.is_none() {
                    parts = primitives(tx, mesh)
                        .into_iter()
                        .map(Part::Primitive)
                        .collect();
                } else {
                    let lines: Vec<Handle<Primitive>> = primitives(tx, mesh)
                        .into_iter()
                        .filter(|&p| {
                            tx.get(Primitive::MODE, p)
                                .is_ok_and(|&m| !mishmesh_document::promotes(m))
                        })
                        .collect();
                    let mut lines = lines.into_iter();
                    for part in &mut parts {
                        if let Part::Primitive(p) = part {
                            *p = lines.next().expect("the copy's lines and points");
                        }
                    }
                }
            }
            let positions: HashMap<Handle<Primitive>, u32> = primitives(tx, mesh)
                .into_iter()
                .enumerate()
                .map(|(i, p)| (p, i as u32))
                .collect();
            let original_name = tx.get(Node::NAME, node)?.clone();
            let original_mesh_name = tx.get(Mesh::NAME, mesh)?.clone();
            let base = tx.get_row(node)?;
            let mut after = tx.get(Node::ORDER, node)?.clone();
            let parent = base.parent;
            let siblings: Vec<OrderKey> = match parent {
                Some(p) => tx
                    .rows_by_ordered(Node::PARENT, p, Node::ORDER)
                    .into_iter()
                    .map(|n| tx.get(Node::ORDER, n).cloned())
                    .collect::<Result<_, _>>()?,
                None => Vec::new(),
            };
            let roots: Vec<Handle<SceneRoot>> = tx.rows_by(SceneRoot::NODE, node).collect();
            let mut root_after: Vec<OrderKey> = roots
                .iter()
                .map(|&r| tx.get(SceneRoot::ORDER, r).cloned())
                .collect::<Result<_, _>>()?;
            let channels: Vec<Handle<AnimationChannel>> = if tx.has_table::<AnimationChannel>() {
                tx.rows_by(AnimationChannel::TARGET_NODE, node).collect()
            } else {
                Vec::new()
            };

            for part in &parts[1..] {
                // The part's mesh.
                let new_mesh = Handle::<Mesh>::from_row(tx.copy_row(mesh_table, mesh.row())?);
                tx.set(Mesh::POLYGONS, new_mesh, None)?;
                if let Some(name) = &original_mesh_name {
                    let name = numbered(name, &mesh_names);
                    mesh_names.insert(name.clone());
                    tx.set(Mesh::NAME, new_mesh, Some(name))?;
                }
                match part {
                    Part::Primitive(p) => {
                        let at = positions[p];
                        tx.set(Primitive::MESH, *p, Some(new_mesh))?;
                        tx.set(Primitive::ORDER, *p, OrderKey::first())?;
                        for mapping in mappings(tx, mesh) {
                            if *tx.get(VariantMapping::PRIMITIVE, mapping)? == at {
                                tx.set(VariantMapping::MESH, mapping, Some(new_mesh))?;
                                tx.set(VariantMapping::PRIMITIVE, mapping, 0)?;
                            }
                        }
                    }
                    Part::Slot(slot) => {
                        let Some(Polygons(editable)) = &form else {
                            unreachable!("slots come from a polygon form");
                        };
                        let own = only_slot(editable, *slot);
                        tx.set(Mesh::POLYGONS, new_mesh, Some(Polygons(Arc::new(own))))?;
                        derive_mesh(tx, new_mesh)?;
                    }
                }
                // The part's node, right after the last one.
                let mut row = base.clone();
                row.mesh = Some(new_mesh);
                row.name = original_name.as_ref().map(|name| {
                    let name = numbered(name, &node_names);
                    node_names.insert(name.clone());
                    name
                });
                row.extras = None;
                row.extensions = None;
                if parent.is_some() {
                    let next = siblings.iter().find(|k| **k > after);
                    row.order = OrderKey::between(Some(&after), next);
                    after = row.order.clone();
                }
                let new_node = tx.insert_row(row);
                for (i, &root) in roots.iter().enumerate() {
                    let Some(scene) = *tx.get(SceneRoot::SCENE, root)? else {
                        continue;
                    };
                    let keys: Vec<OrderKey> = tx
                        .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
                        .into_iter()
                        .map(|r| tx.get(SceneRoot::ORDER, r).cloned())
                        .collect::<Result<_, _>>()?;
                    let next = keys.iter().find(|k| **k > root_after[i]);
                    let order = OrderKey::between(Some(&root_after[i]), next);
                    root_after[i] = order.clone();
                    tx.insert_row(SceneRoot {
                        scene: Some(scene),
                        node: Some(new_node),
                        order,
                    });
                }
                // It moves and morphs along: copies of the node's channels, sharing samplers.
                for &channel in &channels {
                    let mut copy = tx.get_row(channel)?;
                    copy.target_node = Some(new_node);
                    copy.order = tx.get(AnimationChannel::ORDER, channel)?.after();
                    tx.insert_row(copy);
                }
                selected.push(new_node);
            }

            // The node keeps the first part.
            if let (Part::Slot(slot), Some(Polygons(editable))) = (&parts[0], &form) {
                let own = only_slot(editable, *slot);
                tx.set(Mesh::POLYGONS, mesh, Some(Polygons(Arc::new(own))))?;
                derive_mesh(tx, mesh)?;
            }
            // Its kept primitive is now the first.
            if let Part::Primitive(p) = parts[0] {
                let at = positions[&p];
                for mapping in mappings(tx, mesh) {
                    if *tx.get(VariantMapping::PRIMITIVE, mapping)? == at {
                        tx.set(VariantMapping::PRIMITIVE, mapping, 0)?;
                    }
                }
            } else {
                // Its lines and points went; with a polygon form, its derived triangles come
                // first and keep their mappings.
            }
        }
        if !separated {
            return Err(invalid(
                "no selected node's mesh has more than one primitive",
            ));
        }
        selection::replace(tx, &selected);
        Ok(())
    }
}

/// Moves edit mode's selected faces into a mesh and node of their own.
struct SeparateSelection;

impl Command for SeparateSelection {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.separate",
            label: "Separate Selection",
            menu: Some("Mesh"),
            // Blender's P; Separate Primitives has it in object mode.
            shortcuts: &["P"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _: &Value,
    ) -> Result<(), CommandError> {
        let edit = context.edit.ok_or(CommandError::Disabled(self.info().id))?;
        let Some(Polygons(editable)) = tx.get(Mesh::POLYGONS, edit.mesh)?.clone() else {
            return Err(invalid("the edited mesh has no polygon form"));
        };
        let form = &editable.form;
        let (taken, kept): (Vec<u32>, Vec<u32>) = form
            .faces()
            .partition(|&f| form.is_selected(SelectDomain::Face, f));
        if taken.is_empty() {
            return Err(invalid("select faces to separate"));
        }
        if kept.is_empty() {
            return Err(invalid(
                "that's the whole mesh: select only the faces to separate",
            ));
        }

        // The part: the selected faces, with only the material slots they use.
        let mut part = form.clone();
        part.select(SelectDomain::Face, &kept, SelectOp::Replace);
        let rim = part.delete_selected(SelectDomain::Face).unwrap_or_default();
        part.recompute_normals(&rim);
        let mut used: Vec<u32> = part.faces().map(|f| part.face_slot(f)).collect();
        used.sort_unstable();
        used.dedup();
        let faces: Vec<u32> = part.faces().collect();
        for face in faces {
            let slot = part.face_slot(face);
            part.set_face_slot(face, used.binary_search(&slot).expect("used") as u32);
        }
        part.select_all(false);
        let slots = used
            .iter()
            .map(|&slot| editable.slots[slot as usize].clone())
            .collect();

        // Its mesh: a copy of the edited one's row (weights, extras), with the part's form.
        let mesh_table = tx
            .schema()
            .find(|t| t.name == "Mesh")
            .map(|t| t.id)
            .expect("a document table");
        let new_mesh = Handle::<Mesh>::from_row(tx.copy_row(mesh_table, edit.mesh.row())?);
        if let Some(name) = tx.get(Mesh::NAME, edit.mesh)?.clone() {
            let name = numbered(&name, &names(tx, Mesh::NAME));
            tx.set(Mesh::NAME, new_mesh, Some(name))?;
        }
        tx.set(
            Mesh::POLYGONS,
            new_mesh,
            Some(Polygons(Arc::new(EditableMesh { form: part, slots }))),
        )?;
        derive_mesh(tx, new_mesh)?;

        // Its node, right after the edited one, moving and morphing as it does.
        sibling(tx, edit.node, new_mesh)?;

        // What's left keeps being edited.
        crate::edit::modify(tx, edit.mesh, |editable| {
            editable
                .form
                .select(SelectDomain::Face, &taken, SelectOp::Replace);
            let rim = editable
                .form
                .delete_selected(SelectDomain::Face)
                .unwrap_or_default();
            (
                (),
                crate::edit::Edited {
                    moved: rim,
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

/// A copy of `node` showing `mesh`, right after it among its siblings and scene roots, with its
/// transform, skin and copies of its animation channels; no children.
fn sibling(
    tx: &mut Transaction<'_>,
    node: Handle<Node>,
    mesh: Handle<Mesh>,
) -> Result<Handle<Node>, CommandError> {
    let mut row = tx.get_row(node)?;
    row.mesh = Some(mesh);
    row.name = row
        .name
        .as_ref()
        .map(|name| numbered(name, &names(tx, Node::NAME)));
    row.extras = None;
    row.extensions = None;
    if let Some(parent) = row.parent {
        let keys: Vec<OrderKey> = tx
            .rows_by_ordered(Node::PARENT, parent, Node::ORDER)
            .into_iter()
            .map(|n| tx.get(Node::ORDER, n).cloned())
            .collect::<Result<_, _>>()?;
        let next = keys.iter().find(|k| **k > row.order);
        row.order = OrderKey::between(Some(&row.order), next);
    }
    let new_node = tx.insert_row(row);
    let roots: Vec<Handle<SceneRoot>> = tx.rows_by(SceneRoot::NODE, node).collect();
    for root in roots {
        let Some(scene) = *tx.get(SceneRoot::SCENE, root)? else {
            continue;
        };
        let after = tx.get(SceneRoot::ORDER, root)?.clone();
        let keys: Vec<OrderKey> = tx
            .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
            .into_iter()
            .map(|r| tx.get(SceneRoot::ORDER, r).cloned())
            .collect::<Result<_, _>>()?;
        let next = keys.iter().find(|k| **k > after);
        tx.insert_row(SceneRoot {
            scene: Some(scene),
            node: Some(new_node),
            order: OrderKey::between(Some(&after), next),
        });
    }
    if tx.has_table::<AnimationChannel>() {
        let channels: Vec<Handle<AnimationChannel>> =
            tx.rows_by(AnimationChannel::TARGET_NODE, node).collect();
        for channel in channels {
            let mut copy = tx.get_row(channel)?;
            copy.target_node = Some(new_node);
            copy.order = tx.get(AnimationChannel::ORDER, channel)?.after();
            tx.insert_row(copy);
        }
    }
    Ok(new_node)
}

/// Uses one material in place of another everywhere: `{"from": handle, "to": handle}`.
struct ReplaceMaterial;

impl Command for ReplaceMaterial {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "material.replace",
            label: "Replace Material",
            menu: None,
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_none()
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let from: Handle<Material> = handle_arg(args, "from")?;
        let to: Handle<Material> = handle_arg(args, "to")?;
        if !tx.contains(from) || !tx.contains(to) {
            return Err(invalid("both materials must exist"));
        }
        if from == to {
            return Err(invalid("a material can't replace itself"));
        }
        let rows: Vec<Handle<Primitive>> = tx
            .rows::<Primitive>()
            .filter(|&p| {
                tx.get(Primitive::MATERIAL, p)
                    .is_ok_and(|m| *m == Some(from))
            })
            .collect();
        for row in rows {
            tx.set(Primitive::MATERIAL, row, Some(to))?;
        }
        let meshes: Vec<Handle<Mesh>> = tx.rows::<Mesh>().collect();
        for mesh in meshes {
            if let Some(Polygons(editable)) = tx.get(Mesh::POLYGONS, mesh)?.clone()
                && editable.slots.iter().any(|s| s.material == Some(from))
            {
                let mut editable = (*editable).clone();
                for slot in &mut editable.slots {
                    if slot.material == Some(from) {
                        slot.material = Some(to);
                    }
                }
                tx.set(Mesh::POLYGONS, mesh, Some(Polygons(Arc::new(editable))))?;
            }
        }
        if tx.has_table::<VariantMapping>() {
            let rows: Vec<Handle<VariantMapping>> =
                tx.rows_by(VariantMapping::MATERIAL, from).collect();
            for row in rows {
                tx.set(VariantMapping::MATERIAL, row, Some(to))?;
            }
        }
        Ok(())
    }
}
