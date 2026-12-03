//! Generating UV sets and removing vertex attributes (ADR-0040).
//!
//! - `uv.generate`: `{"mesh": id, "method": "smart" | "cube", "set": n?, "angle": degrees?,
//!   "margin": uv?, "size": metres?}` writes a UV set made from the geometry: Smart UV Project
//!   (`angle` limit, default 66°, charts `margin` apart, default 0.004) or Cube Projection (`size`
//!   metres to one UV unit, default 1). Into set `n`, replacing it, or by default a new set (the
//!   first free number). The mesh is promoted to its polygon form first.
//! - `mesh.remove_attribute`: `{"mesh": id, "name": "COLOR_0"}` (or `"primitive": id` for its
//!   mesh) removes a vertex attribute from
//!   every primitive of the mesh, with its morph target deltas. `JOINTS_n` and `WEIGHTS_n` go
//!   together. Indexed sets above it move down a number, as glTF wants them numbered without
//!   gaps, and so do the UV sets the mesh's materials read.

use std::sync::Arc;

use mishmesh_document::{
    Material, Mesh, Node, Primitive, VariantMapping, material_textures, renumber_texture_sets,
    texture_set,
};
use mishmesh_mesh::polygon::{unwrap, uv};
use mishmesh_mesh::primitive::Attributes;
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::Value;

use crate::bake::polygons;
use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};
use crate::edit::{Edited, modify};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Generate);
    registry.register(RemoveAttribute);
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::InvalidArguments(message.into())
}

struct Generate;

impl Command for Generate {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "uv.generate",
            label: "Generate UVs",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let mesh: Handle<Mesh> = handle_arg(args, "mesh")?;
        let triangles = tx.rows_by(Primitive::MESH, mesh).any(|p| {
            tx.get(Primitive::MODE, p)
                .is_ok_and(|&mode| mishmesh_document::promotes(mode))
        });
        if !triangles && crate::edit::editable(tx, mesh).is_none() {
            return Err(invalid("the mesh has no faces to lay out"));
        }
        let shared = polygons(tx, mesh)?;
        let form = &shared.form;
        let sets = uv::sets(form);
        let free = (0..).find(|k| !sets.contains(k)).expect("a free set");
        let set = match args.get("set") {
            None | Some(Value::Null) => free,
            Some(v) => {
                let set = v
                    .as_u64()
                    .ok_or_else(|| invalid("`set` must be a number"))?
                    as u32;
                if set > free {
                    return Err(invalid(format!(
                        "UV sets are numbered without gaps: the next one is {}",
                        uv::set_name(free)
                    )));
                }
                set
            }
        };
        let number = |name: &str, default: f64| -> Result<f32, CommandError> {
            match args.get(name) {
                None | Some(Value::Null) => Ok(default as f32),
                Some(v) => v
                    .as_f64()
                    .filter(|x| x.is_finite() && *x >= 0.0)
                    .map(|x| x as f32)
                    .ok_or_else(|| invalid(format!("`{name}` must be a number, 0 or more"))),
            }
        };
        let values = match args
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("smart")
        {
            "smart" => {
                let angle = number("angle", 66.0)?.clamp(1.0, 89.0);
                let margin = number("margin", 0.004)?.min(0.2);
                unwrap::smart_project(form, angle.to_radians(), margin)
            }
            "cube" => {
                let size = number("size", 1.0)?;
                if size <= 0.0 {
                    return Err(invalid("`size` must be more than 0"));
                }
                unwrap::cube_project(form, size)
            }
            other => return Err(invalid(format!("no UV method `{other}` (smart or cube)"))),
        };
        crate::uv::finish_mesh(
            tx,
            mesh,
            Some((uv::set_name(set), values.into_iter().collect())),
            &Default::default(),
        )
    }
}

/// `TEXCOORD_3` → `("TEXCOORD_", 3)`, for glTF's indexed semantics.
fn indexed(name: &str) -> Option<(&'static str, u32)> {
    ["TEXCOORD_", "COLOR_", "JOINTS_", "WEIGHTS_"]
        .into_iter()
        .find_map(|prefix| Some((prefix, name.strip_prefix(prefix)?.parse().ok()?)))
}

/// What removing an attribute does to names: `None` removes it, `Some` is its new name.
fn renamed(name: &str, removed: &[(&str, u32)], plain: &str) -> Option<String> {
    if name == plain {
        return None;
    }
    match indexed(name) {
        Some((prefix, n)) => match removed.iter().find(|(p, _)| *p == prefix) {
            Some(&(_, k)) if n == k => None,
            Some(&(_, k)) if n > k => Some(format!("{prefix}{}", n - 1)),
            _ => Some(name.to_owned()),
        },
        None => Some(name.to_owned()),
    }
}

fn rename_all(attributes: &Attributes, removed: &[(&str, u32)], plain: &str) -> Attributes {
    let mut out: Attributes = attributes
        .iter()
        .filter_map(|(name, data)| Some((renamed(name, removed, plain)?, data.clone())))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The materials `mesh` draws with: its polygon form's slots, its primitives', and its variant
/// mappings'.
fn mesh_materials(read: &impl Read, mesh: Handle<Mesh>) -> Vec<Handle<Material>> {
    let mut out: Vec<Handle<Material>> = Vec::new();
    if let Some(editable) = crate::edit::editable(read, mesh) {
        out.extend(editable.slots.iter().filter_map(|s| s.material));
    }
    for primitive in read.rows_by(Primitive::MESH, mesh) {
        out.extend(
            read.get(Primitive::MATERIAL, primitive)
                .ok()
                .copied()
                .flatten(),
        );
    }
    if read.has_table::<VariantMapping>() {
        for mapping in read.rows_by(VariantMapping::MESH, mesh) {
            out.extend(
                read.get(VariantMapping::MATERIAL, mapping)
                    .ok()
                    .copied()
                    .flatten(),
            );
        }
    }
    out.sort_unstable_by_key(|m| m.to_bits());
    out.dedup();
    out
}

/// Whether another mesh draws with `material`.
fn shared_with_other_meshes(
    read: &impl Read,
    material: Handle<Material>,
    mesh: Handle<Mesh>,
) -> bool {
    let other = |m: Option<Handle<Mesh>>| m.is_some_and(|m| m != mesh);
    read.rows::<Primitive>().any(|p| {
        read.get(Primitive::MATERIAL, p).ok().copied().flatten() == Some(material)
            && other(read.get(Primitive::MESH, p).ok().copied().flatten())
    }) || (read.has_table::<VariantMapping>()
        && read
            .rows_by(VariantMapping::MATERIAL, material)
            .any(|v| other(read.get(VariantMapping::MESH, v).ok().copied().flatten())))
}

fn material_name(read: &impl Read, material: Handle<Material>) -> String {
    read.get(Material::NAME, material)
        .ok()
        .cloned()
        .flatten()
        .unwrap_or_else(|| "a material".to_owned())
}

struct RemoveAttribute;

impl Command for RemoveAttribute {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "mesh.remove_attribute",
            label: "Remove Attribute",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let mesh: Handle<Mesh> = if args.get("primitive").is_some() {
            let primitive: Handle<Primitive> = handle_arg(args, "primitive")?;
            tx.get(Primitive::MESH, primitive)?
                .ok_or_else(|| invalid("the primitive belongs to no mesh"))?
        } else {
            handle_arg(args, "mesh")?
        };
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("`name` must be an attribute name"))?;
        if name == "POSITION" {
            return Err(invalid("a mesh can't do without its positions"));
        }
        let editable = crate::edit::editable(tx, mesh);
        let primitives: Vec<Handle<Primitive>> = tx.rows_by(Primitive::MESH, mesh).collect();
        let has = |n: &str| {
            editable
                .as_ref()
                .is_some_and(|e| e.form.attribute(n).is_some())
                || primitives.iter().any(|&p| {
                    tx.get(Primitive::ATTRIBUTES, p)
                        .is_ok_and(|a| a.iter().any(|(m, _)| m == n))
                })
        };
        if !has(name) {
            return Err(invalid(format!("the mesh has no {name}")));
        }

        // Joints and weights go in pairs.
        let mut removed: Vec<(&str, u32)> = Vec::new();
        if let Some((prefix, n)) = indexed(name) {
            removed.push((prefix, n));
            match prefix {
                "JOINTS_" => removed.push(("WEIGHTS_", n)),
                "WEIGHTS_" => removed.push(("JOINTS_", n)),
                _ => {}
            }
            if matches!(prefix, "JOINTS_" | "WEIGHTS_")
                && !has(&format!("JOINTS_{}", n + 1))
                && n == 0
                && tx.rows::<Node>().any(|node| {
                    tx.get(Node::MESH, node).ok().copied().flatten() == Some(mesh)
                        && tx.get(Node::SKIN, node).ok().copied().flatten().is_some()
                })
            {
                return Err(invalid(
                    "a node skins this mesh: remove its skin before the mesh's joints and weights",
                ));
            }
        }

        // UV sets: no texture may read the removed one, and those that read later ones move
        // down, which other meshes sharing the material wouldn't want.
        if let Some(&("TEXCOORD_", set)) = removed.first() {
            let mut renumber = Vec::new();
            for material in mesh_materials(tx, mesh) {
                let mut reads = Vec::new();
                material_textures(tx, material, |slot, r| reads.push((slot, texture_set(r))));
                if let Some((slot, _)) = reads.iter().find(|(_, s)| *s == set) {
                    return Err(invalid(format!(
                        "{}'s {slot} texture reads {name}",
                        material_name(tx, material)
                    )));
                }
                if reads.iter().any(|(_, s)| *s > set) {
                    if shared_with_other_meshes(tx, material, mesh) {
                        return Err(invalid(format!(
                            "{} reads a later UV set and other meshes use it too: make it single-user first",
                            material_name(tx, material)
                        )));
                    }
                    renumber.push(material);
                }
            }
            for material in renumber {
                renumber_texture_sets(tx, material, |s| if s > set { s - 1 } else { s })?;
            }
        }

        let plain = if indexed(name).is_some() { "" } else { name };
        for primitive in primitives {
            let attributes = tx.get(Primitive::ATTRIBUTES, primitive)?.clone();
            let targets = tx.get(Primitive::TARGETS, primitive)?.clone();
            let new_attributes = rename_all(&attributes, &removed, plain);
            let new_targets: Vec<Attributes> = targets
                .iter()
                .map(|t| rename_all(t, &removed, plain))
                .collect();
            if new_attributes != *attributes {
                tx.set(Primitive::ATTRIBUTES, primitive, Arc::new(new_attributes))?;
            }
            if new_targets != *targets {
                tx.set(Primitive::TARGETS, primitive, Arc::new(new_targets))?;
            }
        }
        modify(tx, mesh, |editable| {
            let form = &mut editable.form;
            let mut i = 0;
            while i < form.attributes().len() {
                match renamed(&form.attributes()[i].name, &removed, plain) {
                    None => {
                        form.remove_attribute(i);
                    }
                    Some(new) => {
                        form.attribute_at_mut(i).name = new;
                        i += 1;
                    }
                }
            }
            (
                (),
                Edited {
                    geometry: true,
                    ..Edited::default()
                },
            )
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_renumbers_later_sets_of_the_same_kind() {
        let removed = [("JOINTS_", 0), ("WEIGHTS_", 0)];
        assert_eq!(renamed("JOINTS_0", &removed, ""), None);
        assert_eq!(
            renamed("WEIGHTS_1", &removed, "").as_deref(),
            Some("WEIGHTS_0")
        );
        assert_eq!(
            renamed("TEXCOORD_1", &removed, "").as_deref(),
            Some("TEXCOORD_1")
        );
        assert_eq!(renamed("NORMAL", &[], "NORMAL"), None);
        assert_eq!(
            renamed("_CUSTOM", &[], "NORMAL").as_deref(),
            Some("_CUSTOM")
        );
    }
}
