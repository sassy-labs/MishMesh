//! UV editing (ADR-0023): moving islands and packing a UV set into a new one, rebaking the
//! textures that read it.
//!
//! - `uv.translate`: `{"mesh": id, "set": n?, "faces": [face, ...], "offset": [du, dv]}` moves the
//!   UVs of those faces of the mesh's polygon form (set 0 by default).
//! - `uv.pack`: `{"mesh": id, "set": n?, "size": px?, "margin": px?}` packs set `n`'s islands into
//!   a new set and rebakes every texture of the mesh's materials that reads set `n` into a new
//!   image `size` texels square (default: the largest of those textures, as a power of two),
//!   with islands `margin` texels apart (default 4). Materials other meshes use are copied first.

use std::collections::HashMap;

use mishmesh_document::{
    Image, Material, Mesh, Primitive, Sampler, Texture, TextureRef, TextureTransform,
};
use mishmesh_mesh::polygon::uv;
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};
use crate::edit::{Edited, editable, modify};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Translate);
    registry.register(Pack);
}

/// A material's own texture slots (not its extensions'), with their names.
pub const MATERIAL_TEXTURES: [(&str, mishmesh_store::Column<Material, Option<TextureRef>>); 5] = [
    ("Base Color", Material::BASE_COLOR_TEXTURE),
    ("Metallic Roughness", Material::METALLIC_ROUGHNESS_TEXTURE),
    ("Normal", Material::NORMAL_TEXTURE),
    ("Occlusion", Material::OCCLUSION_TEXTURE),
    ("Emissive", Material::EMISSIVE_TEXTURE),
];

/// The UV set a texture reference reads: its transform's override, else its own.
pub fn reads_set(reference: &TextureRef) -> u32 {
    reference
        .transform
        .and_then(|t| t.tex_coord)
        .unwrap_or(reference.tex_coord)
}

/// A texture one of `mesh`'s materials uses, for showing behind its UVs.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshTexture {
    pub material: Handle<Material>,
    pub texture: Handle<Texture>,
    /// Material and slot: "ToyCar · Base Color".
    pub label: String,
    pub set: u32,
}

/// The textures of `mesh`'s materials (its polygon form's slots, else its primitives'), each
/// once per material slot that uses it.
pub fn mesh_textures(read: &impl Read, mesh: Handle<Mesh>) -> Vec<MeshTexture> {
    let mut materials: Vec<Handle<Material>> = match editable(read, mesh) {
        Some(editable) => editable.slots.iter().filter_map(|s| s.material).collect(),
        None => read
            .rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER)
            .into_iter()
            .filter_map(|p| read.get(Primitive::MATERIAL, p).ok().copied().flatten())
            .collect(),
    };
    materials.dedup();
    let mut out = Vec::new();
    for material in materials {
        let name = read
            .get(Material::NAME, material)
            .ok()
            .cloned()
            .flatten()
            .unwrap_or_else(|| "Material".to_owned());
        for (slot, column) in MATERIAL_TEXTURES {
            if let Some(reference) = read.get(column, material).ok().cloned().flatten() {
                out.push(MeshTexture {
                    material,
                    texture: reference.texture,
                    label: format!("{name} · {slot}"),
                    set: reads_set(&reference),
                });
            }
        }
    }
    out
}

struct Translate;

impl Command for Translate {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "uv.translate",
            label: "Move UVs",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let mesh: Handle<Mesh> = handle_arg(args, "mesh")?;
        let set = set_arg(args)?;
        let faces: Vec<u32> = args
            .get("faces")
            .and_then(Value::as_array)
            .ok_or_else(|| CommandError::InvalidArguments("`faces` must be a list".into()))?
            .iter()
            .filter_map(|f| f.as_u64().map(|f| f as u32))
            .collect();
        let offset = crate::command::floats_arg::<2>(args, "offset")?
            .ok_or_else(|| CommandError::InvalidArguments("`offset` is required".into()))?;
        let name = uv::set_name(set);
        mishmesh_document::promote_mesh(tx, mesh)?;
        let moved = modify(tx, mesh, |editable| {
            let found = uv::translate(&mut editable.form, &name, &faces, offset);
            (
                found,
                Edited {
                    geometry: found,
                    ..Edited::default()
                },
            )
        })?;
        match moved {
            None => Err(CommandError::InvalidArguments(
                "the mesh has no polygon form".into(),
            )),
            Some(false) => Err(CommandError::InvalidArguments(format!(
                "the mesh has no {name}"
            ))),
            Some(true) => Ok(()),
        }
    }
}

fn set_arg(args: &Value) -> Result<u32, CommandError> {
    match args.get("set") {
        None | Some(Value::Null) => Ok(0),
        Some(value) => value
            .as_u64()
            .map(|v| v as u32)
            .ok_or_else(|| CommandError::InvalidArguments("`set` must be a number".into())),
    }
}

struct Pack;

impl Command for Pack {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "uv.pack",
            label: "Pack UVs and Rebake",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let mesh: Handle<Mesh> = handle_arg(args, "mesh")?;
        let set = set_arg(args)?;
        mishmesh_document::promote_mesh(tx, mesh)?;
        let shared = editable(tx, mesh)
            .ok_or_else(|| CommandError::InvalidArguments("the mesh has no polygon form".into()))?;
        let form = &shared.form;
        let name = uv::set_name(set);
        let attribute = form
            .attribute(&name)
            .ok_or_else(|| CommandError::InvalidArguments(format!("the mesh has no {name}")))?;
        // glTF numbers UV sets from 0 without gaps: the new set takes the first free number.
        let sets = uv::sets(form);
        let packed_set = (0..).find(|k| !sets.contains(k)).expect("a free set");

        let materials = slot_materials(&shared);
        let sources = sources_reading(tx, &materials, set)?;
        let size = bake_size(args, &sources);
        let margin = margin_arg(args);

        // Where every corner goes, and each face's triangles from the old UVs to the new.
        let placements = uv::pack(form, &name, margin / size as f32);
        let mut packed: HashMap<u32, [f32; 2]> = HashMap::new();
        let mut triangles = Vec::new();
        for (faces, placement) in &placements {
            for &face in faces {
                let corners: Vec<u32> = form.face_corners(face).collect();
                let old: Vec<[f32; 2]> = corners
                    .iter()
                    .map(|&c| uv::corner_uv(form, attribute, c))
                    .collect();
                let new: Vec<[f32; 2]> = old
                    .iter()
                    .map(|uv| {
                        [
                            (uv[0] - placement.from[0]) * placement.scale + placement.to[0],
                            (uv[1] - placement.from[1]) * placement.scale + placement.to[1],
                        ]
                    })
                    .collect();
                for (&corner, &uv) in corners.iter().zip(&new) {
                    packed.insert(corner, uv);
                }
                for i in 1..corners.len().saturating_sub(1) {
                    triangles.push(BakeTriangle {
                        source: [old[0], old[i], old[i + 1]],
                        target: [new[0], new[i], new[i + 1]],
                        from: 0,
                    });
                }
            }
        }

        let copies = rebake_materials(
            tx,
            mesh,
            &materials,
            set,
            packed_set,
            &sources,
            &triangles,
            size,
            margin as u32,
            "packed",
        )?;

        finish_mesh(tx, mesh, Some((uv::set_name(packed_set), packed)), &copies)?;
        Ok(())
    }
}

/// The distinct materials of a polygon form's slots.
pub(crate) fn slot_materials(editable: &mishmesh_document::EditableMesh) -> Vec<Handle<Material>> {
    let mut materials: Vec<Handle<Material>> =
        editable.slots.iter().filter_map(|s| s.material).collect();
    materials.sort_unstable_by_key(|m| m.to_bits());
    materials.dedup();
    materials
}

/// The textures of `materials` that read UV set `set`, decoded (`None` where they can't be).
pub(crate) fn sources_reading(
    read: &impl Read,
    materials: &[Handle<Material>],
    set: u32,
) -> Result<HashMap<Handle<Texture>, Option<Source>>, CommandError> {
    let mut sources = HashMap::new();
    for &material in materials {
        for (_, column) in MATERIAL_TEXTURES {
            if let Some(reference) = read.get(column, material)?.clone()
                && reads_set(&reference) == set
            {
                sources
                    .entry(reference.texture)
                    .or_insert_with(|| Source::load(read, reference.texture));
            }
        }
    }
    Ok(sources)
}

/// The `size` argument, or else the largest of `sources` as a power of two (256 to 4096).
pub(crate) fn bake_size(args: &Value, sources: &HashMap<Handle<Texture>, Option<Source>>) -> u32 {
    let largest = sources
        .values()
        .flatten()
        .map(|s| s.image.width().max(s.image.height()))
        .max()
        .unwrap_or(1024);
    match args.get("size").and_then(Value::as_u64) {
        Some(size) => (size as u32).clamp(16, 8192),
        None => largest.next_power_of_two().clamp(256, 4096),
    }
}

/// The `margin` argument in texels (default 4).
pub(crate) fn margin_arg(args: &Value) -> f32 {
    args.get("margin").and_then(Value::as_u64).unwrap_or(4) as f32
}

/// Rebakes each texture of `materials` that reads `set` through `triangles` (from `set`'s UVs to
/// `target_set`'s) and points the materials at the results through `target_set`. Materials
/// other meshes use are copied first; returns those copies, for the mesh's slots to take.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rebake_materials(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
    materials: &[Handle<Material>],
    set: u32,
    target_set: u32,
    sources: &HashMap<Handle<Texture>, Option<Source>>,
    triangles: &[BakeTriangle],
    size: u32,
    margin: u32,
    suffix: &str,
) -> Result<HashMap<Handle<Material>, Handle<Material>>, CommandError> {
    let materials = materials.to_vec();
    // Each texture once per transform, rebaked into a new image and texture.
    let mut baked: HashMap<BakeKey, Handle<Texture>> = HashMap::new();
    let mut copies: HashMap<Handle<Material>, Handle<Material>> = HashMap::new();
    for &material in &materials {
        let rebakes: Vec<_> = MATERIAL_TEXTURES
            .iter()
            .filter_map(|&(_, column)| {
                let reference = tx.get(column, material).ok()?.clone()?;
                (reads_set(&reference) == set
                    && sources.get(&reference.texture).is_some_and(Option::is_some))
                .then_some((column, reference))
            })
            .collect();
        if rebakes.is_empty() {
            continue;
        }
        // Other meshes keep the material as it was.
        let target = if used_elsewhere(tx, material, mesh) {
            let table = tx
                .schema()
                .find(|t| t.name == "Material")
                .map(|t| t.id)
                .expect("the document has materials");
            let copy = crate::inspector::copy_with_attached(tx, table, material.row())?;
            let copy = Handle::<Material>::from_row(copy);
            copies.insert(material, copy);
            copy
        } else {
            material
        };
        for (column, reference) in rebakes {
            let key = (reference.texture, reference.transform.map(transform_key));
            let texture = match baked.get(&key) {
                Some(&texture) => texture,
                None => {
                    let source = sources[&reference.texture]
                        .as_ref()
                        .expect("filtered above");
                    let texture = bake_texture(
                        tx,
                        source,
                        reference.transform,
                        triangles,
                        size,
                        margin,
                        suffix,
                    )?;
                    baked.insert(key, texture);
                    texture
                }
            };
            tx.set(
                column,
                target,
                Some(TextureRef {
                    texture,
                    tex_coord: target_set,
                    transform: None,
                    ..reference
                }),
            )?;
        }
    }

    Ok(copies)
}

/// Gives `mesh`'s slots the material copies `rebake_materials` made, and with `set`, adds or
/// replaces a UV set (name and each corner's UV).
pub(crate) fn finish_mesh(
    tx: &mut Transaction<'_>,
    mesh: Handle<Mesh>,
    set: Option<(String, HashMap<u32, [f32; 2]>)>,
    copies: &HashMap<Handle<Material>, Handle<Material>>,
) -> Result<(), CommandError> {
    modify(tx, mesh, |editable| {
        if let Some((name, values)) = &set {
            uv::add_set(&mut editable.form, name, |corner| {
                values.get(&corner).copied().unwrap_or_default()
            });
        }
        for slot in &mut editable.slots {
            if let Some(copy) = slot.material.and_then(|m| copies.get(&m)) {
                slot.material = Some(*copy);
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

/// A texture and the transform it's read through, by its exact bits.
pub(crate) type BakeKey = (Handle<Texture>, Option<[u32; 5]>);

/// A transform's exact bits, to tell textures baked through different transforms apart.
pub(crate) fn transform_key(t: TextureTransform) -> [u32; 5] {
    [
        t.offset[0].to_bits(),
        t.offset[1].to_bits(),
        t.rotation.to_bits(),
        t.scale[0].to_bits(),
        t.scale[1].to_bits(),
    ]
}

/// Whether any primitive of another mesh uses `material`.
pub(crate) fn used_elsewhere(
    read: &impl Read,
    material: Handle<Material>,
    mesh: Handle<Mesh>,
) -> bool {
    read.rows::<Primitive>().any(|primitive| {
        read.get(Primitive::MATERIAL, primitive)
            .ok()
            .copied()
            .flatten()
            == Some(material)
            && read.get(Primitive::MESH, primitive).ok().copied().flatten() != Some(mesh)
    })
}

/// A texture to rebake: its pixels and how it wraps.
pub(crate) struct Source {
    pub name: String,
    pub sampler: Option<Handle<Sampler>>,
    pub image: image::RgbaImage,
    pub wrap: [u32; 2],
}

impl Source {
    pub fn load(read: &impl Read, texture: Handle<Texture>) -> Option<Self> {
        let row = read.get_row::<Texture>(texture).ok()?;
        let image = mishmesh_document::texture_image(read, &row, texture)?;
        let data = read.get(Image::DATA, image).ok()?;
        let pixels = image::load_from_memory(data).ok()?.to_rgba8();
        let wrap = row
            .sampler
            .and_then(|s| read.get_row::<Sampler>(s).ok())
            .map_or([Sampler::REPEAT; 2], |s| [s.wrap_s, s.wrap_t]);
        let name = row
            .name
            .clone()
            .or_else(|| read.get(Image::NAME, image).ok().cloned().flatten())
            .unwrap_or_else(|| "Texture".to_owned());
        Some(Self {
            name,
            sampler: row.sampler,
            image: pixels,
            wrap,
        })
    }
}

/// Bakes `source` through `triangles` into a new PNG image and a texture showing it.
fn bake_texture(
    tx: &mut Transaction<'_>,
    source: &Source,
    transform: Option<TextureTransform>,
    triangles: &[BakeTriangle],
    size: u32,
    margin: u32,
    suffix: &str,
) -> Result<Handle<Texture>, CommandError> {
    let transformed: Vec<BakeTriangle> = match transform {
        None => triangles.to_vec(),
        Some(t) => triangles
            .iter()
            .map(|tri| BakeTriangle {
                source: tri.source.map(|uv| apply_transform(t, uv)),
                ..*tri
            })
            .collect(),
    };
    let pixels = bake(&source.image, source.wrap, &transformed, size, margin);
    insert_texture(
        tx,
        &pixels,
        format!("{} ({suffix})", source.name),
        source.sampler,
    )
}

/// Adds `pixels` as a PNG image named `name` and a texture showing it.
pub(crate) fn insert_texture(
    tx: &mut Transaction<'_>,
    pixels: &image::RgbaImage,
    name: String,
    sampler: Option<Handle<Sampler>>,
) -> Result<Handle<Texture>, CommandError> {
    let mut png = Vec::new();
    pixels
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| {
            CommandError::InvalidArguments(format!("couldn't encode the baked image: {e}"))
        })?;
    let image = tx.insert_row(Image {
        name: Some(name.clone()),
        mime_type: Some("image/png".to_owned()),
        storage: Default::default(),
        uri: None,
        data: std::sync::Arc::new(png),
        extras: None,
        extensions: None,
    });
    Ok(tx.insert_row(Texture {
        name: Some(name),
        sampler,
        source: Some(image),
        extras: None,
        extensions: None,
    }))
}

/// `KHR_texture_transform`: offset · rotation · scale, applied to a UV.
pub fn apply_transform(t: TextureTransform, [u, v]: [f32; 2]) -> [f32; 2] {
    let (sin, cos) = t.rotation.sin_cos();
    let (u, v) = (u * t.scale[0], v * t.scale[1]);
    [
        cos * u + sin * v + t.offset[0],
        -sin * u + cos * v + t.offset[1],
    ]
}

/// One triangle to bake: its UVs in the texture read and in the texture written.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeTriangle {
    pub source: [[f32; 2]; 3],
    pub target: [[f32; 2]; 3],
    /// Which source it reads, for bakes from several (an atlas).
    pub from: usize,
}

/// Renders `source` (wrapping as glTF's `wrap` modes say) into a `size` × `size` image through
/// `triangles`: each texel a triangle covers in its target UVs samples the source bilinearly at
/// the matching source UV. Covered areas then grow by `margin` texels into the empty space
/// around them, which stays transparent beyond that.
pub fn bake(
    source: &image::RgbaImage,
    wrap: [u32; 2],
    triangles: &[BakeTriangle],
    size: u32,
    margin: u32,
) -> image::RgbaImage {
    bake_by(triangles, size, margin, |_, uv| sample(source, wrap, uv))
}

/// [`bake`] with each texel's colour from `colour(triangle.from, source UV)`.
pub fn bake_by(
    triangles: &[BakeTriangle],
    size: u32,
    margin: u32,
    colour: impl Fn(usize, [f32; 2]) -> [u8; 4],
) -> image::RgbaImage {
    let size = size.max(1);
    let mut out = image::RgbaImage::new(size, size);
    let mut covered = vec![false; (size * size) as usize];
    for (texel, from, uv) in coverage(triangles, size) {
        out.put_pixel(texel % size, texel / size, image::Rgba(colour(from, uv)));
        covered[texel as usize] = true;
    }
    grow_margin(&mut out, &mut covered, margin);
    out
}

/// The texels of a `size` × `size` image that `triangles` cover in their target UVs, in order
/// (a texel two triangles cover comes twice, the later one winning): each texel's index (row by
/// row), its triangle's `from` and the matching source UV.
pub fn coverage(triangles: &[BakeTriangle], size: u32) -> Vec<(u32, usize, [f32; 2])> {
    let size = size.max(1);
    let scale = size as f32;
    let mut texels = Vec::new();
    for triangle in triangles {
        let [a, b, c] = triangle.target.map(|[u, v]| [u * scale, v * scale]);
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
        if area.abs() < 1e-12 {
            continue;
        }
        let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as u32;
        let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as u32;
        let max_x = (a[0].max(b[0]).max(c[0]).ceil().max(0.0) as u32).min(size);
        let max_y = (a[1].max(b[1]).max(c[1]).ceil().max(0.0) as u32).min(size);
        for y in min_y..max_y {
            for x in min_x..max_x {
                let p = [x as f32 + 0.5, y as f32 + 0.5];
                let w0 = ((b[0] - p[0]) * (c[1] - p[1]) - (c[0] - p[0]) * (b[1] - p[1])) / area;
                let w1 = ((c[0] - p[0]) * (a[1] - p[1]) - (a[0] - p[0]) * (c[1] - p[1])) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                    continue;
                }
                let [s0, s1, s2] = triangle.source;
                let uv = [
                    s0[0] * w0 + s1[0] * w1 + s2[0] * w2,
                    s0[1] * w0 + s1[1] * w1 + s2[1] * w2,
                ];
                texels.push((y * size + x, triangle.from, uv));
            }
        }
    }
    texels
}

/// Grows the `covered` texels of `out` into the empty space around them by `margin` texels, a
/// texel a pass, each new texel the average of its covered neighbours.
pub fn grow_margin(out: &mut image::RgbaImage, covered: &mut [bool], margin: u32) {
    let size = out.width();
    for _ in 0..margin {
        let mut grown = Vec::new();
        for y in 0..size {
            for x in 0..size {
                if covered[(y * size + x) as usize] {
                    continue;
                }
                let mut sum = [0u32; 4];
                let mut count = 0;
                for (dx, dy) in [
                    (-1i32, 0i32),
                    (1, 0),
                    (0, -1),
                    (0, 1),
                    (-1, -1),
                    (1, -1),
                    (-1, 1),
                    (1, 1),
                ] {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= size as i32 || ny >= size as i32 {
                        continue;
                    }
                    if covered[(ny as u32 * size + nx as u32) as usize] {
                        let pixel = out.get_pixel(nx as u32, ny as u32).0;
                        for i in 0..4 {
                            sum[i] += u32::from(pixel[i]);
                        }
                        count += 1;
                    }
                }
                if count > 0 {
                    grown.push((x, y, sum.map(|s| (s / count) as u8)));
                }
            }
        }
        if grown.is_empty() {
            break;
        }
        for (x, y, pixel) in grown {
            out.put_pixel(x, y, image::Rgba(pixel));
            covered[(y * size + x) as usize] = true;
        }
    }
}

/// The source's colour at `uv`, bilinearly, wrapping as glTF's wrap modes say.
pub(crate) fn sample(source: &image::RgbaImage, wrap: [u32; 2], uv: [f32; 2]) -> [u8; 4] {
    let (width, height) = source.dimensions();
    if width == 0 || height == 0 {
        return [0; 4];
    }
    let fold = |i: i64, n: u32, mode: u32| -> u32 {
        let n = i64::from(n);
        match mode {
            // CLAMP_TO_EDGE
            33071 => i.clamp(0, n - 1) as u32,
            // MIRRORED_REPEAT
            33648 => {
                let period = i.rem_euclid(2 * n);
                (if period < n {
                    period
                } else {
                    2 * n - 1 - period
                }) as u32
            }
            _ => i.rem_euclid(n) as u32,
        }
    };
    let x = uv[0] * width as f32 - 0.5;
    let y = uv[1] * height as f32 - 0.5;
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let mut out = [0.0f32; 4];
    for (dx, dy, weight) in [
        (0, 0, (1.0 - fx) * (1.0 - fy)),
        (1, 0, fx * (1.0 - fy)),
        (0, 1, (1.0 - fx) * fy),
        (1, 1, fx * fy),
    ] {
        let px = fold(x0 as i64 + dx, width, wrap[0]);
        let py = fold(y0 as i64 + dy, height, wrap[1]);
        let pixel = source.get_pixel(px, py).0;
        for i in 0..4 {
            out[i] += f32::from(pixel[i]) * weight;
        }
    }
    out.map(|v| v.round().clamp(0.0, 255.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baking_a_moved_triangle_carries_its_colours() {
        // A source half red (left) and half blue (right).
        let source = image::RgbaImage::from_fn(8, 8, |x, _| {
            if x < 4 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        });
        // The red half's lower left triangle, moved to the target's right half.
        let triangle = BakeTriangle {
            source: [[0.0, 0.0], [0.5, 0.0], [0.0, 1.0]],
            target: [[0.5, 0.0], [1.0, 0.0], [0.5, 1.0]],
            from: 0,
        };
        let out = bake(&source, [33071, 33071], &[triangle], 8, 0);
        assert_eq!(out.get_pixel(4, 0).0, [255, 0, 0, 255]);
        assert_eq!(out.get_pixel(0, 0).0, [0, 0, 0, 0], "uncovered stays empty");
        let grown = bake(&source, [33071, 33071], &[triangle], 8, 2);
        assert_eq!(
            grown.get_pixel(3, 0).0[0],
            255,
            "the margin takes the edge's colour"
        );
    }

    #[test]
    fn wrap_modes_fold_coordinates() {
        let source =
            image::RgbaImage::from_fn(2, 1, |x, _| image::Rgba([x as u8 * 255, 0, 0, 255]));
        // Just past the right edge: repeat comes back to the left texel's colour, clamp stays.
        assert!(sample(&source, [Sampler::REPEAT, Sampler::REPEAT], [1.2, 0.5])[0] < 128);
        assert_eq!(sample(&source, [33071, 33071], [1.2, 0.5])[0], 255);
    }

    #[test]
    fn texture_transforms_offset_rotate_and_scale() {
        let t = TextureTransform {
            offset: [0.5, 0.0],
            rotation: std::f32::consts::FRAC_PI_2,
            scale: [2.0, 1.0],
            tex_coord: None,
        };
        let [u, v] = apply_transform(t, [1.0, 0.0]);
        assert!((u - 0.5).abs() < 1e-5 && (v + 2.0).abs() < 1e-5, "{u} {v}");
    }
}
