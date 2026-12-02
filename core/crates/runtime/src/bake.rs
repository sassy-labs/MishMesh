//! Working with a mesh's UV sets (ADR-0023): copying one, packing its islands, and baking the
//! textures that read one set onto another.
//!
//! - `uv.duplicate`: `{"mesh": id, "set": n}` copies set `n` into a new set (the first free
//!   number), to lay out again without touching the original.
//! - `uv.pack_islands`: `{"mesh": id, "set": n, "margin": uv?}` lays set `n`'s islands out again
//!   in the unit square, without overlaps, in place (textures aren't rebaked: pack a copy, then
//!   bake onto it).
//! - `uv.bake`: `{"mesh": id, "from": n, "to": m, "size": px?, "margin": px?, "infos": [{"material":
//!   id, "slot": k, "bake": bool}], "copy_shared": bool?}` points each listed texture info (slot
//!   `k` of [`MATERIAL_TEXTURES`] in a material) at set `m`, with its texture baked from set
//!   `n`'s layout onto set `m`'s first where `bake` is set. With `copy_shared` (the default), a
//!   material other meshes use that lack set `m` is copied for this mesh first, so they don't end
//!   up reading a set they don't have.
//!
//! [`bake_plan`] says what `uv.bake` can do for a mesh, and [`bake_preview`] shows one texture
//! baked, for a frontend to offer before running it.

use std::collections::HashMap;

use mishmesh_document::{Material, Mesh, Primitive, Texture, TextureRef};
use mishmesh_mesh::polygon::{PolygonMesh, uv};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::{Value, json};

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};
use crate::edit::editable;
use crate::pack;
use crate::uv::{
    BakeKey, BakeTriangle, MATERIAL_TEXTURES, Source, apply_transform, bake_by, insert_texture,
    reads_set, sample, slot_materials, transform_key,
};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Duplicate);
    registry.register(PackIslands);
    registry.register(Bake);
}

fn number(args: &Value, name: &str) -> Result<u32, CommandError> {
    args.get(name)
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .ok_or_else(|| CommandError::InvalidArguments(format!("`{name}` must be a number")))
}

fn missing(set: u32) -> CommandError {
    CommandError::InvalidArguments(format!("the mesh has no {}", uv::set_name(set)))
}

/// The mesh's polygon form, promoting it first if it has none.
pub(crate) fn polygons(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
) -> Result<std::sync::Arc<mishmesh_document::EditableMesh>, CommandError> {
    mishmesh_document::promote_mesh(tx, mesh)?;
    editable(tx, mesh)
        .ok_or_else(|| CommandError::InvalidArguments("the mesh has no polygon form".into()))
}

/// Writes `values` (by corner) into UV set `name`, replacing it, in one edit.
fn write_set(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
    name: String,
    values: HashMap<u32, [f32; 2]>,
    copies: &HashMap<Handle<Material>, Handle<Material>>,
) -> Result<(), CommandError> {
    crate::uv::finish_mesh(tx, mesh, Some((name, values)), copies)
}

/// Every live corner's UV in `attribute`.
fn corner_uvs(
    form: &PolygonMesh,
    attribute: &mishmesh_mesh::polygon::Attribute,
) -> HashMap<u32, [f32; 2]> {
    form.faces()
        .flat_map(|f| form.face_corners(f).collect::<Vec<_>>())
        .map(|c| (c, uv::corner_uv(form, attribute, c)))
        .collect()
}

struct Duplicate;

impl Command for Duplicate {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "uv.duplicate",
            label: "Duplicate UV Set",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let mesh: Handle<Mesh> = handle_arg(args, "mesh")?;
        let set = number(args, "set")?;
        let shared = polygons(tx, mesh)?;
        let form = &shared.form;
        let attribute = form
            .attribute(&uv::set_name(set))
            .ok_or_else(|| missing(set))?;
        let sets = uv::sets(form);
        let copy = (0..).find(|k| !sets.contains(k)).expect("a free set");
        let values = corner_uvs(form, attribute);
        write_set(tx, mesh, uv::set_name(copy), values, &HashMap::new())
    }
}

struct PackIslands;

impl Command for PackIslands {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "uv.pack_islands",
            label: "Pack UV Islands",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let mesh: Handle<Mesh> = handle_arg(args, "mesh")?;
        let set = number(args, "set")?;
        let margin = args.get("margin").and_then(Value::as_f64).unwrap_or(0.004) as f32;
        let shared = polygons(tx, mesh)?;
        let form = &shared.form;
        let name = uv::set_name(set);
        let attribute = form.attribute(&name).ok_or_else(|| missing(set))?;
        let mut values = HashMap::new();
        for (faces, placement) in uv::pack(form, &name, margin) {
            for &face in &faces {
                for corner in form.face_corners(face) {
                    let [u, v] = uv::corner_uv(form, attribute, corner);
                    values.insert(
                        corner,
                        [
                            (u - placement.from[0]) * placement.scale + placement.to[0],
                            (v - placement.from[1]) * placement.scale + placement.to[1],
                        ],
                    );
                }
            }
        }
        write_set(tx, mesh, name, values, &HashMap::new())
    }
}

/// The UV sets `mesh` has: its polygon form's, else its primitives'.
fn mesh_sets(read: &impl Read, mesh: Handle<Mesh>) -> Vec<u32> {
    if let Some(form) = editable(read, mesh) {
        return uv::sets(&form.form);
    }
    let mut sets: Vec<u32> = read
        .rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER)
        .into_iter()
        .filter_map(|p| read.get(Primitive::ATTRIBUTES, p).ok())
        .flat_map(|attributes| {
            attributes
                .iter()
                .filter_map(|(name, _)| name.strip_prefix("TEXCOORD_")?.parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect();
    sets.sort_unstable();
    sets.dedup();
    sets
}

/// The other meshes using `material` that don't have UV set `set`.
fn meshes_without(
    read: &impl Read,
    material: Handle<Material>,
    mesh: Handle<Mesh>,
    set: u32,
) -> Vec<Handle<Mesh>> {
    let mut meshes: Vec<Handle<Mesh>> = read
        .rows::<Primitive>()
        .filter(|&p| read.get(Primitive::MATERIAL, p).ok().copied().flatten() == Some(material))
        .filter_map(|p| read.get(Primitive::MESH, p).ok().copied().flatten())
        .filter(|&m| m != mesh)
        .collect();
    meshes.sort_unstable_by_key(|m| m.to_bits());
    meshes.dedup();
    meshes.retain(|&m| !mesh_sets(read, m).contains(&set));
    meshes
}

fn name_of<T: mishmesh_store::Table>(
    read: &impl Read,
    column: mishmesh_store::Column<T, Option<String>>,
    row: Handle<T>,
    fallback: &str,
) -> String {
    read.get(column, row)
        .ok()
        .cloned()
        .flatten()
        .unwrap_or_else(|| fallback.to_owned())
}

/// What `uv.bake` can do for `mesh` from set `from` to set `to`, as JSON: the mesh's sets, each
/// texture info of its materials (`material`, `material_name`, `slot`, `slot_name`, `texture`,
/// `texture_name`, `set` it reads), and the materials other meshes without set `to` also use
/// (`conflicts`: `material`, `name`, `meshes` by name). Ids are strings.
pub fn bake_plan(read: &impl Read, mesh: Handle<Mesh>, to: u32) -> Value {
    let materials: Vec<Handle<Material>> = match editable(read, mesh) {
        Some(form) => slot_materials(&form),
        None => {
            let mut materials: Vec<Handle<Material>> = read
                .rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER)
                .into_iter()
                .filter_map(|p| read.get(Primitive::MATERIAL, p).ok().copied().flatten())
                .collect();
            materials.sort_unstable_by_key(|m| m.to_bits());
            materials.dedup();
            materials
        }
    };
    let mut infos = Vec::new();
    let mut conflicts = Vec::new();
    for &material in &materials {
        let material_name = name_of(read, Material::NAME, material, "Material");
        for (slot, (slot_name, column)) in MATERIAL_TEXTURES.iter().enumerate() {
            let Some(reference) = read.get(*column, material).ok().cloned().flatten() else {
                continue;
            };
            infos.push(json!({
                "material": pack(material).to_string(),
                "material_name": material_name,
                "slot": slot,
                "slot_name": slot_name,
                "texture": pack(reference.texture).to_string(),
                "texture_name": name_of(read, Texture::NAME, reference.texture, "Texture"),
                "set": reads_set(&reference),
            }));
        }
        let without = meshes_without(read, material, mesh, to);
        if !without.is_empty() {
            conflicts.push(json!({
                "material": pack(material).to_string(),
                "name": material_name,
                "meshes": without.iter().map(|&m| name_of(read, Mesh::NAME, m, "Mesh")).collect::<Vec<_>>(),
            }));
        }
    }
    json!({ "sets": mesh_sets(read, mesh), "infos": infos, "conflicts": conflicts })
}

/// The triangles from set `from`'s layout to set `to`'s, a face's fan at a time.
fn triangles(form: &PolygonMesh, from: u32, to: u32) -> Result<Vec<BakeTriangle>, CommandError> {
    let source = form
        .attribute(&uv::set_name(from))
        .ok_or_else(|| missing(from))?;
    let target = form
        .attribute(&uv::set_name(to))
        .ok_or_else(|| missing(to))?;
    let mut triangles = Vec::new();
    for face in form.faces() {
        let corners: Vec<u32> = form.face_corners(face).collect();
        let old: Vec<[f32; 2]> = corners
            .iter()
            .map(|&c| uv::corner_uv(form, source, c))
            .collect();
        let new: Vec<[f32; 2]> = corners
            .iter()
            .map(|&c| uv::corner_uv(form, target, c))
            .collect();
        for i in 1..corners.len().saturating_sub(1) {
            triangles.push(BakeTriangle {
                source: [old[0], old[i], old[i + 1]],
                target: [new[0], new[i], new[i + 1]],
                from: 0,
            });
        }
    }
    Ok(triangles)
}

/// Bakes `source` (read through `transform`) through `triangles` into a `size` square image.
fn bake_source(
    source: &Source,
    transform: Option<mishmesh_document::TextureTransform>,
    triangles: &[BakeTriangle],
    size: u32,
    margin: u32,
) -> image::RgbaImage {
    bake_by(triangles, size, margin, |_, uv| {
        let uv = transform.map_or(uv, |t| apply_transform(t, uv));
        sample(&source.image, source.wrap, uv)
    })
}

/// Texture info `slot` of `material` baked from set `from` onto set `to` of `mesh`, `size`
/// texels square, RGBA8 rows top to bottom; `None` where there's nothing to bake. For previews:
/// the mesh's polygon form is read as promotion would make it, without storing anything.
pub fn bake_preview(
    read: &impl Read,
    mesh: Handle<Mesh>,
    from: u32,
    to: u32,
    material: Handle<Material>,
    slot: usize,
    size: u32,
) -> Option<Vec<u8>> {
    let form = match editable(read, mesh) {
        Some(form) => form.form.clone(),
        None => mishmesh_document::promoted_form(read, mesh).ok()??.0.form,
    };
    let triangles = triangles(&form, from, to).ok()?;
    let reference = read
        .get(MATERIAL_TEXTURES.get(slot)?.1, material)
        .ok()?
        .clone()?;
    let source = Source::load(read, reference.texture)?;
    Some(bake_source(&source, reference.transform, &triangles, size, 2).into_raw())
}

struct Bake;

impl Command for Bake {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "uv.bake",
            label: "Bake Textures",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let mesh: Handle<Mesh> = handle_arg(args, "mesh")?;
        let (from, to) = (number(args, "from")?, number(args, "to")?);
        if from == to {
            return Err(CommandError::InvalidArguments(
                "`from` and `to` must differ".into(),
            ));
        }
        let copy_shared = args
            .get("copy_shared")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let margin = crate::uv::margin_arg(args) as u32;
        let shared = polygons(tx, mesh)?;
        let triangles = triangles(&shared.form, from, to)?;
        let materials = slot_materials(&shared);

        // The texture infos to change: (material, slot, bake).
        let mut infos: Vec<(Handle<Material>, usize, bool)> = Vec::new();
        for info in args
            .get("infos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let material: Handle<Material> = handle_arg(info, "material")?;
            let slot = info.get("slot").and_then(Value::as_u64).unwrap_or(u64::MAX) as usize;
            if slot >= MATERIAL_TEXTURES.len() || !materials.contains(&material) {
                return Err(CommandError::InvalidArguments(
                    "an info names a texture slot of a material the mesh doesn't use".into(),
                ));
            }
            infos.push((
                material,
                slot,
                info.get("bake").and_then(Value::as_bool).unwrap_or(true),
            ));
        }
        if infos.is_empty() {
            return Err(CommandError::InvalidArguments(
                "no texture infos to bake".into(),
            ));
        }

        // The sources, decoded once, and the size: given, or the largest source's.
        let mut sources: HashMap<Handle<Texture>, Option<Source>> = HashMap::new();
        for &(material, slot, bake) in &infos {
            if let (true, Some(reference)) =
                (bake, tx.get(MATERIAL_TEXTURES[slot].1, material)?.clone())
            {
                sources
                    .entry(reference.texture)
                    .or_insert_with(|| Source::load(tx, reference.texture));
            }
        }
        let size = crate::uv::bake_size(args, &sources);

        // Materials that other meshes without the target set use get a copy for this mesh.
        let mut copies: HashMap<Handle<Material>, Handle<Material>> = HashMap::new();
        if copy_shared {
            let mut touched: Vec<Handle<Material>> = infos.iter().map(|&(m, _, _)| m).collect();
            touched.sort_unstable_by_key(|m| m.to_bits());
            touched.dedup();
            let table = tx
                .schema()
                .find(|t| t.name == "Material")
                .map(|t| t.id)
                .expect("the document has materials");
            for material in touched {
                if !meshes_without(tx, material, mesh, to).is_empty() {
                    let copy = crate::inspector::copy_with_attached(tx, table, material.row())?;
                    copies.insert(material, Handle::from_row(copy));
                }
            }
        }

        let mut baked: HashMap<BakeKey, Handle<Texture>> = HashMap::new();
        for (material, slot, bake) in infos {
            let column = MATERIAL_TEXTURES[slot].1;
            let target = copies.get(&material).copied().unwrap_or(material);
            let Some(reference) = tx.get(column, target)?.clone() else {
                continue;
            };
            let texture = match (bake, sources.get(&reference.texture)) {
                (true, Some(Some(source))) => {
                    let key = (reference.texture, reference.transform.map(transform_key));
                    match baked.get(&key) {
                        Some(&texture) => texture,
                        None => {
                            let pixels =
                                bake_source(source, reference.transform, &triangles, size, margin);
                            let name = format!("{} ({})", source.name, uv::set_name(to));
                            let texture = insert_texture(tx, &pixels, name, source.sampler)?;
                            baked.insert(key, texture);
                            texture
                        }
                    }
                }
                _ => reference.texture,
            };
            // Baked, the texture needs no transform any more; otherwise it keeps its own, now
            // reading the new set.
            let transform = if texture == reference.texture {
                reference
                    .transform
                    .map(|t| mishmesh_document::TextureTransform {
                        tex_coord: None,
                        ..t
                    })
            } else {
                None
            };
            tx.set(
                column,
                target,
                Some(TextureRef {
                    texture,
                    tex_coord: to,
                    transform,
                    ..reference
                }),
            )?;
        }
        crate::uv::finish_mesh(tx, mesh, None, &copies)
    }
}
