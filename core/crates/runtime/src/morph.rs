//! Making and editing morph targets (glTF's blend shapes, Blender's shape keys). A mesh's targets
//! live in its polygon form as point attributes (`POSITION` and `NORMAL` deltas with a target
//! index); their names in the mesh's `extras.targetNames`, as glTF exporters write them; their
//! default weights in `Mesh::weights`.
//!
//! Each takes an optional `"mesh"`; without one it works on the edited mesh, or the active node's.
//!
//! - `morph.add`: `{"name"?}` adds an empty target.
//! - `morph.add_from_meshes`: adds a target to the active node's mesh for each other selected
//!   node whose mesh has as many points, shaped like it (Blender's Join as Shapes).
//! - `morph.add_from_mix`: adds a target shaped like the mesh at its current weights.
//! - `morph.remove`: `{"target": n}` removes a target; later ones move down.
//! - `morph.rename`: `{"target": n, "name": "…"}`.
//! - `morph.set_weight`: `{"target": n, "weight": w}` sets a default weight.
//! - `morph.edit`: `{"target": n | null}` in edit mode, edits a target's shape instead of the
//!   mesh's (or stops). The edited target shows fully applied: its deltas are folded into the
//!   positions, with the rest shape kept in a `_MISHMESH_REST_POSITION` attribute, and unfolded
//!   again when editing stops (or edit mode ends), its normal deltas recomputed.
//!
//! [`section`] is the inspector's Morph Targets section for a mesh.

use std::collections::HashMap;
use std::sync::Arc;

use mishmesh_document::{EditableMesh, Mesh, Node};
use mishmesh_mesh::polygon::{AttributeValues, Chunked, Domain, PolygonMesh};
use mishmesh_mesh::primitive::{ComponentType, ElementKind, Encoding};
use mishmesh_store::{Handle, Read, Table, Transaction};
use serde_json::{Value, json};

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};
use crate::edit::{Edited, editable, modify};

/// The attribute holding the rest positions while a target is edited.
pub const REST: &str = "_MISHMESH_REST_POSITION";

/// The target being edited, and its mesh. At most one row; session state.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct MorphEdit {
    pub mesh: Option<Handle<Mesh>>,
    pub target: u32,
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Add);
    registry.register(AddFromMeshes);
    registry.register(AddFromMix);
    registry.register(Remove);
    registry.register(Rename);
    registry.register(SetWeight);
    registry.register(EditTarget);
}

fn float3() -> Encoding {
    Encoding {
        component: ComponentType::F32,
        normalized: false,
        kind: ElementKind::Vec3,
    }
}

/// How many targets the form has.
pub fn target_count(form: &PolygonMesh) -> u32 {
    form.attributes()
        .iter()
        .filter_map(|a| a.target)
        .map(|t| t + 1)
        .max()
        .unwrap_or(0)
}

fn attribute_index(form: &PolygonMesh, name: &str, target: Option<u32>) -> Option<usize> {
    form.attributes()
        .iter()
        .position(|a| a.name == name && a.target == target)
}

fn vec3(values: Vec<f64>) -> [f32; 3] {
    [0, 1, 2].map(|i| values.get(i).copied().unwrap_or(0.0) as f32)
}

/// Target `t`'s position delta at each point.
fn deltas(form: &PolygonMesh, t: u32) -> HashMap<u32, [f32; 3]> {
    let Some(index) = attribute_index(form, "POSITION", Some(t)) else {
        return HashMap::new();
    };
    let values = &form.attributes()[index].values;
    form.points()
        .map(|p| (p, vec3(values.get_f64(p))))
        .collect()
}

/// Adds target number `target_count` with position deltas from `delta` (zero elsewhere) and
/// normal deltas to match. Returns its index.
fn push_target(form: &mut PolygonMesh, delta: &dyn Fn(u32) -> [f32; 3]) -> u32 {
    let t = target_count(form);
    let position = form.add_attribute(
        "POSITION",
        Domain::Point,
        Some(t),
        float3(),
        AttributeValues::F32(Chunked::new(3)),
    );
    form.add_attribute(
        "NORMAL",
        Domain::Point,
        Some(t),
        float3(),
        AttributeValues::F32(Chunked::new(3)),
    );
    let points: Vec<u32> = form.points().collect();
    if let AttributeValues::F32(values) = &mut form.attribute_at_mut(position).values {
        for &p in &points {
            values.set(p, &delta(p));
        }
    }
    normal_deltas(form, t);
    t
}

/// Each point's normal: its corners' `NORMAL` averaged, or its faces' if there are none.
fn point_normals(form: &PolygonMesh) -> HashMap<u32, glam::Vec3> {
    let normals = attribute_index(form, "NORMAL", None)
        .filter(|&i| form.attributes()[i].domain == Domain::Corner);
    form.points()
        .map(|p| {
            let sum: glam::Vec3 = form
                .point_corners(p)
                .into_iter()
                .map(|c| match normals {
                    Some(i) => glam::Vec3::from(vec3(form.attributes()[i].values.get_f64(c))),
                    None => form.face_normal(form.corner_face(c)),
                })
                .sum();
            (p, sum.normalize_or_zero())
        })
        .collect()
}

/// Recomputes target `t`'s normal deltas from its shape: the shaped mesh's normals less the rest
/// shape's.
fn normal_deltas(form: &mut PolygonMesh, t: u32) {
    let Some(normal) = attribute_index(form, "NORMAL", Some(t)) else {
        return;
    };
    let rest = point_normals(form);
    let delta = deltas(form, t);
    let mut shaped = form.clone();
    for (&p, d) in &delta {
        let at = shaped.position(p);
        shaped.set_position(p, [at[0] + d[0], at[1] + d[1], at[2] + d[2]]);
    }
    let all: Vec<u32> = shaped.points().collect();
    shaped.recompute_normals(&all);
    let moved = point_normals(&shaped);
    if let AttributeValues::F32(values) = &mut form.attribute_at_mut(normal).values {
        for (p, n) in rest {
            let difference = moved.get(&p).copied().unwrap_or(n) - n;
            values.set(p, &difference.to_array());
        }
    }
}

/// The mesh's target names (`extras.targetNames`), padded to `count`.
pub fn names(read: &impl Read, mesh: Handle<Mesh>, count: u32) -> Vec<String> {
    let extras = read.get(Mesh::EXTRAS, mesh).ok().cloned().flatten();
    let listed: Vec<String> = extras
        .as_deref()
        .and_then(|e| e.get("targetNames"))
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .map(|n| n.as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default();
    (0..count as usize)
        .map(|i| {
            listed
                .get(i)
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("Target {i}"))
        })
        .collect()
}

fn set_names(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
    names: &[String],
) -> Result<(), CommandError> {
    let mut extras = tx
        .get(Mesh::EXTRAS, mesh)?
        .as_deref()
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !extras.is_object() {
        extras = json!({});
    }
    extras["targetNames"] = json!(names);
    tx.set(Mesh::EXTRAS, mesh, Some(Arc::new(extras)))?;
    Ok(())
}

fn weights(read: &impl Read, mesh: Handle<Mesh>, count: u32) -> Vec<f32> {
    let mut weights = read
        .get(Mesh::WEIGHTS, mesh)
        .ok()
        .cloned()
        .flatten()
        .map(|w| w.to_vec())
        .unwrap_or_default();
    weights.resize(count as usize, 0.0);
    weights
}

fn set_weights(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
    weights: Vec<f32>,
) -> Result<(), CommandError> {
    let value = (!weights.is_empty()).then(|| Arc::new(weights));
    tx.set(Mesh::WEIGHTS, mesh, value)?;
    Ok(())
}

/// The mesh a morph command works on: `args`' `mesh`, else the edited one, else the active
/// node's (promoted).
fn mesh_arg(
    tx: &mut Transaction<'_>,
    context: &Context,
    args: &Value,
) -> Result<Handle<Mesh>, CommandError> {
    let given = match args.get("mesh") {
        Some(Value::Null) | None => None,
        Some(_) => Some(crate::command::handle_arg::<Mesh>(args, "mesh")?),
    };
    let mesh = given
        .filter(|&m| tx.contains(m))
        .or(context.edit.map(|e| e.mesh))
        .or(context.active_mesh)
        .ok_or_else(|| CommandError::InvalidArguments("select a node with a mesh".into()))?;
    mishmesh_document::promote_mesh(tx, mesh)?;
    if editable(tx, mesh).is_none() {
        return Err(CommandError::InvalidArguments(
            "the mesh has no triangles to shape".into(),
        ));
    }
    Ok(mesh)
}

fn target_arg(args: &Value, count: u32) -> Result<u32, CommandError> {
    args.get("target")
        .and_then(Value::as_u64)
        .filter(|&t| t < u64::from(count))
        .map(|t| t as u32)
        .ok_or_else(|| CommandError::InvalidArguments("no such morph target".into()))
}

/// The target being edited, if its mesh still exists.
pub fn editing(read: &impl Read) -> Option<(Handle<Mesh>, u32)> {
    if !read.has_table::<MorphEdit>() {
        return None;
    }
    let row = read.rows::<MorphEdit>().next()?;
    let edit = read.get_row(row).ok()?;
    let mesh = edit.mesh.filter(|&m| read.contains(m))?;
    Some((mesh, edit.target))
}

/// Adds a target, named `name`, to `mesh`, with deltas from `delta`; extends the names and
/// weights. Returns its index.
fn add_target(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
    name: String,
    delta: &dyn Fn(&EditableMesh, u32) -> [f32; 3],
) -> Result<u32, CommandError> {
    let before = editable(tx, mesh).map_or(0, |e| target_count(&e.form));
    let mut names = names(tx, mesh, before);
    let mut weights = weights(tx, mesh, before);
    let t = modify(tx, mesh, |editable| {
        let snapshot = editable.clone();
        let t = push_target(&mut editable.form, &|p| delta(&snapshot, p));
        (
            t,
            Edited {
                moved: Vec::new(),
                geometry: true,
            },
        )
    })?
    .expect("promoted");
    names.push(name);
    weights.push(0.0);
    set_names(tx, mesh, &names)?;
    set_weights(tx, mesh, weights)?;
    Ok(t)
}

struct Add;

impl Command for Add {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "morph.add",
            label: "Add Morph Target",
            menu: Some("Mesh/Morph Targets"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some() || context.active_mesh.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let mesh = mesh_arg(tx, context, args)?;
        let count = editable(tx, mesh).map_or(0, |e| target_count(&e.form));
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map_or_else(|| format!("Target {count}"), str::to_owned);
        add_target(tx, mesh, name, &|_, _| [0.0; 3])?;
        Ok(())
    }
}

struct AddFromMeshes;

impl Command for AddFromMeshes {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "morph.add_from_meshes",
            label: "Morph Targets from Selected Meshes",
            menu: Some("Mesh/Morph Targets"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_none() && context.active_mesh.is_some() && context.selection.len() > 1
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let mesh = mesh_arg(tx, context, args)?;
        let base = editable(tx, mesh).expect("promoted");
        let mut base_points: Vec<u32> = base.form.points().collect();
        base_points.sort_unstable();
        let active = context.active();
        let mut added = 0;
        for &node in &context.selection {
            if Some(node) == active || !tx.contains(node) {
                continue;
            }
            let Some(source) = tx.get(Node::MESH, node)?.filter(|&m| m != mesh) else {
                continue;
            };
            mishmesh_document::promote_mesh(tx, source)?;
            let Some(shape) = editable(tx, source) else {
                continue;
            };
            let mut points: Vec<u32> = shape.form.points().collect();
            points.sort_unstable();
            if points.len() != base_points.len() {
                continue;
            }
            // Points pair up in order: meshes copied from one another keep their numbering.
            let pairs: HashMap<u32, [f32; 3]> = base_points
                .iter()
                .zip(&points)
                .map(|(&b, &s)| {
                    let (from, to) = (base.form.position(b), shape.form.position(s));
                    (b, [to[0] - from[0], to[1] - from[1], to[2] - from[2]])
                })
                .collect();
            let name = tx
                .get(Node::NAME, node)?
                .clone()
                .unwrap_or_else(|| "Shape".into());
            add_target(tx, mesh, name, &|_, p| {
                pairs.get(&p).copied().unwrap_or([0.0; 3])
            })?;
            added += 1;
        }
        if added == 0 {
            return Err(CommandError::InvalidArguments(
                "select meshes with as many points as the active one's".into(),
            ));
        }
        Ok(())
    }
}

struct AddFromMix;

impl Command for AddFromMix {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "morph.add_from_mix",
            label: "Morph Target from Mix",
            menu: Some("Mesh/Morph Targets"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some() || context.active_mesh.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let mesh = mesh_arg(tx, context, args)?;
        let count = editable(tx, mesh).map_or(0, |e| target_count(&e.form));
        // The weights it shows now: animated, or else the defaults.
        let shown = context
            .active()
            .and_then(|node| crate::anim::posed_weights(tx, node))
            .map(|w| w.to_vec());
        let mut mix = shown.unwrap_or_else(|| weights(tx, mesh, count));
        mix.resize(count as usize, 0.0);
        add_target(tx, mesh, "Mix".into(), &|editable, p| {
            let mut sum = [0.0f32; 3];
            for (t, &w) in mix.iter().enumerate() {
                if w == 0.0 {
                    continue;
                }
                if let Some(i) = attribute_index(&editable.form, "POSITION", Some(t as u32)) {
                    let d = vec3(editable.form.attributes()[i].values.get_f64(p));
                    for k in 0..3 {
                        sum[k] += d[k] * w;
                    }
                }
            }
            sum
        })?;
        Ok(())
    }
}

struct Remove;

impl Command for Remove {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "morph.remove",
            label: "Remove Morph Target",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let mesh = mesh_arg(tx, context, args)?;
        if editing(tx).is_some_and(|(m, _)| m == mesh) {
            return Err(CommandError::InvalidArguments(
                "stop editing the target first".into(),
            ));
        }
        let count = editable(tx, mesh).map_or(0, |e| target_count(&e.form));
        let t = target_arg(args, count)?;
        let mut names = names(tx, mesh, count);
        let mut weights = weights(tx, mesh, count);
        modify(tx, mesh, |editable| {
            let form = &mut editable.form;
            while let Some(i) = form.attributes().iter().position(|a| a.target == Some(t)) {
                form.remove_attribute(i);
            }
            for i in 0..form.attributes().len() {
                let attribute = form.attribute_at_mut(i);
                if let Some(other) = attribute.target.filter(|&o| o > t) {
                    attribute.target = Some(other - 1);
                }
            }
            (
                (),
                Edited {
                    moved: Vec::new(),
                    geometry: true,
                },
            )
        })?;
        names.remove(t as usize);
        weights.remove(t as usize);
        set_names(tx, mesh, &names)?;
        set_weights(tx, mesh, weights)?;
        Ok(())
    }
}

struct Rename;

impl Command for Rename {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "morph.rename",
            label: "Rename Morph Target",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let mesh = mesh_arg(tx, context, args)?;
        let count = editable(tx, mesh).map_or(0, |e| target_count(&e.form));
        let t = target_arg(args, count)?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| CommandError::InvalidArguments("`name` must be text".into()))?;
        let mut names = names(tx, mesh, count);
        names[t as usize] = name.to_owned();
        set_names(tx, mesh, &names)
    }
}

struct SetWeight;

impl Command for SetWeight {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "morph.set_weight",
            label: "Set Morph Weight",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let mesh = mesh_arg(tx, context, args)?;
        let count = editable(tx, mesh).map_or(0, |e| target_count(&e.form));
        let t = target_arg(args, count)?;
        let weight = args
            .get("weight")
            .and_then(Value::as_f64)
            .filter(|w| w.is_finite())
            .ok_or_else(|| CommandError::InvalidArguments("`weight` must be a number".into()))?;
        let mut weights = weights(tx, mesh, count);
        weights[t as usize] = weight as f32;
        set_weights(tx, mesh, weights)
    }
}

/// Folds target `t`'s deltas into the positions, keeping the rest positions in [`REST`] and
/// zeroing the target while it's edited.
fn fold(form: &mut PolygonMesh, t: u32) {
    let Some(index) = attribute_index(form, "POSITION", Some(t)) else {
        return;
    };
    let rest = form.add_attribute(
        REST,
        Domain::Point,
        None,
        float3(),
        AttributeValues::F32(Chunked::new(3)),
    );
    let points: Vec<u32> = form.points().collect();
    for p in points {
        let at = form.position(p);
        let d = vec3(form.attributes()[index].values.get_f64(p));
        form.attribute_at_mut(rest)
            .values
            .set_f64(p, &at.map(f64::from));
        form.attribute_at_mut(index).values.set_f64(p, &[0.0; 3]);
        form.set_position(p, [at[0] + d[0], at[1] + d[1], at[2] + d[2]]);
    }
}

/// Undoes [`fold`]: the positions' differences from the rest become target `t`'s deltas.
fn unfold(form: &mut PolygonMesh, t: u32) {
    let Some(rest) = attribute_index(form, REST, None) else {
        return;
    };
    let Some(index) = attribute_index(form, "POSITION", Some(t)) else {
        form.remove_attribute(rest);
        return;
    };
    let points: Vec<u32> = form.points().collect();
    for p in points {
        let at = form.position(p);
        let base = vec3(form.attributes()[rest].values.get_f64(p));
        let delta = [at[0] - base[0], at[1] - base[1], at[2] - base[2]];
        form.attribute_at_mut(index)
            .values
            .set_f64(p, &delta.map(f64::from));
        form.set_position(p, base);
    }
    form.remove_attribute(rest);
    normal_deltas(form, t);
}

/// Stops editing a target, if one is: its shape goes back into its deltas.
pub(crate) fn stop_editing(tx: &mut Transaction<'_>) -> Result<(), CommandError> {
    let rows: Vec<Handle<MorphEdit>> = tx.rows().collect();
    if let Some((mesh, t)) = editing(tx) {
        modify(tx, mesh, |editable| {
            unfold(&mut editable.form, t);
            let all: Vec<u32> = editable.form.points().collect();
            (
                (),
                Edited {
                    moved: all,
                    geometry: true,
                },
            )
        })?;
    }
    for row in rows {
        tx.delete(row)?;
    }
    Ok(())
}

struct EditTarget;

impl Command for EditTarget {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "morph.edit",
            label: "Edit Morph Target",
            menu: None,
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let edit = context.edit.ok_or(CommandError::Disabled(self.info().id))?;
        stop_editing(tx)?;
        let Some(target) = args.get("target").filter(|t| !t.is_null()) else {
            return Ok(());
        };
        let count = editable(tx, edit.mesh).map_or(0, |e| target_count(&e.form));
        let t = target_arg(&json!({ "target": target }), count)?;
        modify(tx, edit.mesh, |editable| {
            fold(&mut editable.form, t);
            let all: Vec<u32> = editable.form.points().collect();
            (
                (),
                Edited {
                    moved: all,
                    geometry: true,
                },
            )
        })?;
        tx.insert_row(MorphEdit {
            mesh: Some(edit.mesh),
            target: t,
        });
        Ok(())
    }
}

/// The inspector's Morph Targets section for `mesh`:
///
/// ```json
/// {"kind": "morphs", "table": "Mesh", "row": id, "title": "Morph Targets",
///  "targets": [{"index", "name", "weight", "editing"}], "can_edit": bool}
/// ```
///
/// `can_edit`: the mesh is in edit mode, so a target's shape can be edited.
pub fn section(read: &impl Read, mesh: Handle<Mesh>) -> Value {
    let count = editable(read, mesh).map_or_else(
        || {
            read.rows_by(mishmesh_document::Primitive::MESH, mesh)
                .filter_map(|p| read.get(mishmesh_document::Primitive::TARGETS, p).ok())
                .map(|t| t.len() as u32)
                .max()
                .unwrap_or(0)
        },
        |e| target_count(&e.form),
    );
    let names = names(read, mesh, count);
    let weights = weights(read, mesh, count);
    let edited = editing(read).filter(|(m, _)| *m == mesh).map(|(_, t)| t);
    let targets: Vec<Value> = (0..count)
        .map(|t| {
            json!({
                "index": t,
                "name": names[t as usize],
                "weight": weights[t as usize],
                "editing": edited == Some(t),
            })
        })
        .collect();
    json!({
        "kind": "morphs",
        "table": "Mesh",
        "row": crate::pack(mesh),
        "title": "Morph Targets",
        "targets": targets,
        "can_edit": crate::edit::current(read).is_some_and(|e| e.mesh == mesh),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;

    fn mesh(document: &Document) -> Handle<Mesh> {
        let node = *document.selection().last().unwrap();
        document.store().get(Node::MESH, node).unwrap().unwrap()
    }

    fn targets(document: &Document) -> usize {
        let read = document.store();
        read.rows_by(mishmesh_document::Primitive::MESH, mesh(document))
            .map(|p| {
                read.get(mishmesh_document::Primitive::TARGETS, p)
                    .unwrap()
                    .len()
            })
            .max()
            .unwrap()
    }

    #[test]
    fn targets_are_added_edited_and_removed() {
        let mut document = Document::new();
        document.run("mesh.add_cube", &json!({})).unwrap();
        document
            .run("morph.add", &json!({"name": "Squash"}))
            .unwrap();
        assert_eq!(targets(&document), 1);
        let m = mesh(&document);
        assert_eq!(names(document.store(), m, 1), ["Squash"]);

        // Edit its shape: move every point up by one, then stop.
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("morph.edit", &json!({"target": 0})).unwrap();
        let form = editable(document.store(), m).unwrap();
        let moved: Vec<(u32, [f32; 3])> = form
            .form
            .points()
            .map(|p| {
                let at = form.form.position(p);
                (p, [at[0], at[1] + 1.0, at[2]])
            })
            .collect();
        assert!(document.move_points(&moved));
        document
            .run("morph.edit", &json!({"target": null}))
            .unwrap();
        let form = editable(document.store(), m).unwrap();
        let p = form.form.points().next().unwrap();
        assert!(
            form.form.position(p)[1].abs() > 0.99,
            "the rest shape is back"
        );
        assert!(attribute_index(&form.form, REST, None).is_none());
        let d = deltas(&form.form, 0);
        assert!(d.values().all(|d| (d[1] - 1.0).abs() < 1e-5), "{d:?}");

        // From the mix: at weight one, the same shape again.
        document
            .run("morph.set_weight", &json!({"target": 0, "weight": 1.0}))
            .unwrap();
        document.run("morph.add_from_mix", &json!({})).unwrap();
        let form = editable(document.store(), m).unwrap();
        assert!(
            deltas(&form.form, 1)
                .values()
                .all(|d| (d[1] - 1.0).abs() < 1e-5)
        );
        assert_eq!(targets(&document), 2);

        document.run("morph.remove", &json!({"target": 0})).unwrap();
        assert_eq!(targets(&document), 1);
        assert_eq!(names(document.store(), m, 1), ["Mix"]);
        document.run("mesh.edit", &json!({})).unwrap();
    }

    #[test]
    fn leaving_edit_mode_stops_editing_a_target() {
        let mut document = Document::new();
        document.run("mesh.add_cube", &json!({})).unwrap();
        document.run("morph.add", &json!({})).unwrap();
        document.run("mesh.edit", &json!({})).unwrap();
        document.run("morph.edit", &json!({"target": 0})).unwrap();
        document.run("mesh.edit", &json!({})).unwrap();
        assert!(editing(document.store()).is_none());
        let form = editable(document.store(), mesh(&document)).unwrap();
        assert!(attribute_index(&form.form, REST, None).is_none());
    }

    #[test]
    fn join_as_shapes() {
        let mut document = Document::new();
        document.run("mesh.add_cube", &json!({})).unwrap();
        let first = *document.selection().last().unwrap();
        document
            .run("mesh.add_cube", &json!({"size": 4.0}))
            .unwrap();
        let second = *document.selection().last().unwrap();
        document.select(&[second, first], crate::SelectMode::Replace);
        document.run("morph.add_from_meshes", &json!({})).unwrap();
        let m = document.store().get(Node::MESH, first).unwrap().unwrap();
        let form = editable(document.store(), m).unwrap();
        // The big cube's corners are twice as far out: every delta is the corner itself.
        for (p, d) in deltas(&form.form, 0) {
            let at = form.form.position(p);
            assert!((d[0] - at[0]).abs() < 1e-5, "{at:?} {d:?}");
        }
    }
}
