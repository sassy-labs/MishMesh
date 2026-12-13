//! Which glTF extensions a document uses, and removing one (ADR-0035).
//!
//! Supported extensions (ADR-0017) are typed data: export lists them where the document has that
//! data, so [`extensions_in_use`] asks the same questions export does, without encoding anything.
//! Unknown extensions are JSON on the objects that carry them plus the asset's `extensionsUsed`
//! and `extensionsRequired` entries. MishMesh's own `MISHMESH_` extensions are how Save keeps its
//! data, so they're neither listed nor removable.

use std::collections::HashSet;
use std::sync::Arc;

use mishmesh_document::{self as doc, Asset};
use mishmesh_mesh::primitive::{AttributeData, Attributes, ComponentType, Encoding, Values};
use mishmesh_store::{
    Dynamic, Handle, Read, RowRef, StoreError, Table, TableClass, TableId, Transaction,
};

use crate::khr;

/// One extension the document uses, as export would list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionUse {
    pub name: String,
    /// Listed in `extensionsRequired`: viewers without it can't show the file.
    pub required: bool,
    /// MishMesh implements it (its data is typed); otherwise it's kept as JSON.
    pub supported: bool,
}

/// Whether `name` is one of MishMesh's own extensions, which aren't listed or removed.
pub fn is_own_extension(name: &str) -> bool {
    name.starts_with("MISHMESH_")
}

fn any_row<T: Table>(read: &impl Read) -> bool {
    read.has_table::<T>() && read.count::<T>() > 0
}

/// Every extension the document uses, sorted by name: the `extensionsUsed` export writes with
/// default options, less MishMesh's own.
pub fn extensions_in_use(read: &impl Read) -> Vec<ExtensionUse> {
    let mut used: Vec<(&str, bool)> = Vec::new();
    let mut add = |name: &'static str, condition: bool, required: bool| {
        if condition {
            used.push((name, required));
        }
    };
    add(
        khr::EMISSIVE_STRENGTH,
        any_row::<doc::MaterialEmissiveStrength>(read),
        false,
    );
    add(khr::UNLIT, any_row::<doc::MaterialUnlit>(read), false);
    for extension in crate::materials::EXTENSIONS {
        let used = read
            .table_named(extension.table)
            .is_some_and(|table| read.rows_of(table).next().is_some());
        add(extension.name, used, false);
    }
    add(khr::TEXTURE_TRANSFORM, any_texture_transform(read), false);
    if read.has_table::<doc::TextureWebp>() {
        let mut webp = false;
        let mut required = false;
        for row in read.rows::<doc::TextureWebp>() {
            let Ok(entry) = read.get_row(row) else {
                continue;
            };
            let (Some(texture), Some(_)) = (entry.texture, entry.source) else {
                continue;
            };
            webp = true;
            required |= read.get(doc::Texture::SOURCE, texture).ok() == Some(&None);
        }
        add(khr::WEBP, webp, required);
    }
    add(khr::LIGHTS, any_row::<doc::Light>(read), false);
    add(khr::INSTANCING, any_row::<doc::MeshInstances>(read), false);
    add(khr::VARIANTS, any_row::<doc::MaterialVariant>(read), false);
    add(
        khr::NODE_VISIBILITY,
        any_row::<doc::NodeVisibility>(read),
        false,
    );
    add(
        khr::NODE_SELECTABILITY,
        any_row::<doc::NodeSelectability>(read),
        false,
    );
    add(
        khr::NODE_HOVERABILITY,
        any_row::<doc::NodeHoverability>(read),
        false,
    );
    add(khr::XMP, any_row::<doc::XmpPacket>(read), false);
    add(khr::SPLATS, any_row::<doc::PrimitiveSplats>(read), false);
    add(
        crate::pointer::ANIMATION_POINTER,
        pointer_channels(read).next().is_some(),
        false,
    );
    // glTF 2.1 files have shapes in the core (ADR-0063).
    add(
        crate::physics::SHAPES,
        any_row::<doc::Shape>(read) && !crate::writes_gltf_2_1(read),
        false,
    );
    add(
        crate::physics::RIGID_BODIES,
        [
            any_row::<doc::RigidBody>(read),
            any_row::<doc::Collider>(read),
            any_row::<doc::Trigger>(read),
            any_row::<doc::NodeJoint>(read),
        ]
        .contains(&true),
        false,
    );
    add(khr::MESH_QUANTIZATION, any_quantized(read), true);

    let mut uses: Vec<ExtensionUse> = used
        .into_iter()
        .map(|(name, required)| ExtensionUse {
            name: name.to_owned(),
            required,
            supported: true,
        })
        .collect();
    if let Some(asset) = read
        .rows::<Asset>()
        .next()
        .and_then(|a| read.get_row(a).ok())
    {
        for name in &asset.extensions_used {
            if is_own_extension(name) || uses.iter().any(|u| &u.name == name) {
                continue;
            }
            uses.push(ExtensionUse {
                name: name.clone(),
                required: asset.extensions_required.contains(name),
                supported: false,
            });
        }
    }
    uses.sort_by(|a, b| a.name.cmp(&b.name));
    uses
}

/// Whether any texture reference anywhere has a `KHR_texture_transform`.
fn any_texture_transform(read: &impl Read) -> bool {
    authored_tables(read).into_iter().any(|(table, columns)| {
        read.rows_of(table).any(|row| {
            columns.iter().any(|&column| {
                read.reflect(table, row, column)
                    .is_ok_and(|value| has_transform(&value))
            })
        })
    })
}

fn has_transform(value: &Dynamic) -> bool {
    match value {
        Dynamic::Map(fields) => {
            (is_texture_ref(fields)
                && fields
                    .iter()
                    .any(|(k, v)| k == "transform" && *v != Dynamic::None))
                || fields.iter().any(|(_, v)| has_transform(v))
        }
        Dynamic::List(items) => items.iter().any(has_transform),
        _ => false,
    }
}

fn is_texture_ref(fields: &[(String, Dynamic)]) -> bool {
    fields.iter().any(|(k, v)| {
        k == "texture"
            && matches!(
                v,
                Dynamic::Handle {
                    table: "Texture",
                    ..
                }
            )
    }) && fields.iter().any(|(k, _)| k == "transform")
}

/// Channels that animate through `KHR_animation_pointer`.
fn pointer_channels(read: &impl Read) -> impl Iterator<Item = Handle<doc::AnimationChannel>> + '_ {
    let with_rows: HashSet<_> = if read.has_table::<doc::ChannelPointer>() {
        read.rows::<doc::ChannelPointer>()
            .filter_map(|row| *read.get(doc::ChannelPointer::CHANNEL, row).ok()?)
            .collect()
    } else {
        HashSet::new()
    };
    read.rows::<doc::AnimationChannel>()
        .filter(move |&channel| {
            with_rows.contains(&channel)
                || read
                    .get(doc::AnimationChannel::TARGET_PATH, channel)
                    .is_ok_and(|path| *path == doc::TargetPath::Other("pointer".to_owned()))
                || read
                    .get(doc::AnimationChannel::TARGET_EXTENSIONS, channel)
                    .ok()
                    .and_then(|e| e.as_ref())
                    .is_some_and(|e| e.contains_key(crate::pointer::ANIMATION_POINTER))
        })
}

/// Whether any vertex attribute or morph target is stored in a quantized encoding.
fn any_quantized(read: &impl Read) -> bool {
    read.rows::<doc::Primitive>().any(|primitive| {
        let Ok(p) = read.get_row(primitive) else {
            return false;
        };
        let quantized = |attributes: &Attributes, target: bool| {
            attributes
                .iter()
                .any(|(name, data)| khr::needs_quantization(name, data.encoding, target))
        };
        quantized(&p.attributes, false) || p.targets.iter().any(|t| quantized(t, true))
    })
}

/// Authored tables and their columns.
fn authored_tables(read: &impl Read) -> Vec<(TableId, Vec<u16>)> {
    read.schema()
        .filter(|t| t.class == TableClass::Authored)
        .map(|t| (t.id, (0..t.columns.len() as u16).collect()))
        .collect()
}

/// Removes extension `name` from the document: its data, the JSON that carries it, and its
/// `extensionsUsed` and `extensionsRequired` entries. What removing each supported extension does
/// is in ADR-0035. Returns whether anything changed; MishMesh's own extensions are left alone.
pub fn remove_extension(tx: &mut Transaction<'_>, name: &str) -> Result<bool, StoreError> {
    if is_own_extension(name) {
        return Ok(false);
    }
    let mut changed = false;
    if let Some(extension) = crate::materials::EXTENSIONS.iter().find(|e| e.name == name) {
        if let Some(table) = tx.table_named(extension.table) {
            changed |= clear_table(tx, table)?;
        }
    }
    match name {
        khr::EMISSIVE_STRENGTH => changed |= clear::<doc::MaterialEmissiveStrength>(tx)?,
        khr::UNLIT => changed |= clear::<doc::MaterialUnlit>(tx)?,
        khr::LIGHTS => {
            changed |= clear::<doc::NodeLight>(tx)?;
            changed |= clear::<doc::Light>(tx)?;
        }
        khr::INSTANCING => changed |= clear::<doc::MeshInstances>(tx)?,
        khr::VARIANTS => {
            changed |= clear::<doc::VariantMapping>(tx)?;
            changed |= clear::<doc::MaterialVariant>(tx)?;
        }
        khr::NODE_VISIBILITY => changed |= clear::<doc::NodeVisibility>(tx)?,
        khr::NODE_SELECTABILITY => changed |= clear::<doc::NodeSelectability>(tx)?,
        khr::NODE_HOVERABILITY => changed |= clear::<doc::NodeHoverability>(tx)?,
        khr::XMP => {
            changed |= clear::<doc::AssetXmp>(tx)?;
            changed |= clear::<doc::SceneXmp>(tx)?;
            changed |= clear::<doc::NodeXmp>(tx)?;
            changed |= clear::<doc::MeshXmp>(tx)?;
            changed |= clear::<doc::MaterialXmp>(tx)?;
            changed |= clear::<doc::ImageXmp>(tx)?;
            changed |= clear::<doc::AnimationXmp>(tx)?;
            changed |= clear::<doc::XmpPacket>(tx)?;
        }
        khr::SPLATS => {
            changed |= clear::<doc::PrimitiveSplats>(tx)?;
            changed |= drop_prefixed_attributes(tx, &format!("{name}:"))?;
        }
        khr::WEBP => changed |= remove_webp(tx)?,
        khr::TEXTURE_TRANSFORM => {
            changed |= rewrite(tx, &mut |_, value| drop_transforms(value))?;
        }
        khr::MESH_QUANTIZATION => changed |= dequantize(tx)?,
        crate::pointer::ANIMATION_POINTER => changed |= remove_pointer_channels(tx)?,
        crate::physics::SHAPES => {
            // Colliders and triggers shaped by an implicit shape have no geometry without it.
            changed |= delete_where::<doc::Collider>(tx, |c| c.shape.is_some())?;
            changed |= delete_where::<doc::Trigger>(tx, |t| t.shape.is_some())?;
            changed |= clear::<doc::Shape>(tx)?;
        }
        crate::physics::RIGID_BODIES => {
            changed |= clear::<doc::NodeJoint>(tx)?;
            changed |= clear::<doc::Trigger>(tx)?;
            changed |= clear::<doc::Collider>(tx)?;
            changed |= clear::<doc::RigidBody>(tx)?;
            changed |= clear::<doc::PhysicsJoint>(tx)?;
            changed |= clear::<doc::CollisionFilter>(tx)?;
            changed |= clear::<doc::PhysicsMaterial>(tx)?;
        }
        _ => {}
    }
    // Its JSON wherever it's kept (unknown extensions, and pointers MishMesh couldn't resolve).
    changed |= rewrite(tx, &mut |column, value| strip_json(name, column, value))?;
    let asset = tx.rows::<Asset>().next();
    if let Some(asset) = asset {
        for list in [Asset::EXTENSIONS_USED, Asset::EXTENSIONS_REQUIRED] {
            if tx.get(list, asset)?.iter().any(|e| e == name) {
                tx.update(list, asset, |names| names.retain(|e| e != name))?;
                changed = true;
            }
        }
    }
    Ok(changed)
}

fn clear<T: Table>(tx: &mut Transaction<'_>) -> Result<bool, StoreError> {
    if !tx.has_table::<T>() {
        return Ok(false);
    }
    let table = tx.table_id::<T>();
    clear_table(tx, table)
}

fn clear_table(tx: &mut Transaction<'_>, table: TableId) -> Result<bool, StoreError> {
    let rows: Vec<RowRef> = tx.rows_of(table).collect();
    for &row in &rows {
        // A cascade may have taken it already.
        if tx.rows_of(table).any(|r| r == row) {
            tx.delete_row(table, row)?;
        }
    }
    Ok(!rows.is_empty())
}

fn delete_where<T: mishmesh_store::Row>(
    tx: &mut Transaction<'_>,
    condition: impl Fn(&T) -> bool,
) -> Result<bool, StoreError> {
    if !tx.has_table::<T>() {
        return Ok(false);
    }
    let rows: Vec<Handle<T>> = tx
        .rows::<T>()
        .filter(|&row| tx.get_row(row).is_ok_and(|r| condition(&r)))
        .collect();
    for &row in &rows {
        if tx.contains(row) {
            tx.delete(row)?;
        }
    }
    Ok(!rows.is_empty())
}

/// Sets every value of every authored table that `edit` changes (it's given the column's name).
fn rewrite(
    tx: &mut Transaction<'_>,
    edit: &mut dyn FnMut(&str, &mut Dynamic) -> bool,
) -> Result<bool, StoreError> {
    let tables: Vec<(TableId, Vec<(u16, &'static str)>)> = tx
        .schema()
        .filter(|t| t.class == TableClass::Authored)
        .map(|t| {
            let columns = t
                .columns
                .iter()
                .enumerate()
                .map(|(i, c)| (i as u16, c.name()))
                .collect();
            (t.id, columns)
        })
        .collect();
    let mut changed = false;
    for (table, columns) in tables {
        let rows: Vec<RowRef> = tx.rows_of(table).collect();
        for row in rows {
            for &(column, name) in &columns {
                let mut value = tx.reflect(table, row, column)?;
                if edit(name, &mut value) {
                    tx.set_dynamic(table, row, column, &value)?;
                    changed = true;
                }
            }
        }
    }
    Ok(changed)
}

/// A field holding an extensions object: `extensions`, or one of a row's other ones
/// (`pbr_extensions`, `target_extensions`, `root_extensions`).
fn is_extensions(key: &str) -> bool {
    key == "extensions" || key.ends_with("_extensions")
}

/// Takes `name` out of every extensions object in `value` (the value of field `key`), nested
/// ones included. Objects left empty become absent.
fn strip_json(name: &str, key: &str, value: &mut Dynamic) -> bool {
    let mut changed = false;
    if is_extensions(key)
        && let Dynamic::Map(fields) = value
    {
        let before = fields.len();
        fields.retain(|(k, _)| k != name);
        if fields.len() != before {
            changed = true;
            if fields.is_empty() {
                *value = Dynamic::None;
                return true;
            }
        }
    }
    match value {
        Dynamic::Map(fields) => {
            for (k, v) in fields {
                changed |= strip_json(name, k, v);
            }
        }
        Dynamic::List(items) => {
            for v in items {
                changed |= strip_json(name, "", v);
            }
        }
        _ => {}
    }
    changed
}

/// Drops every texture reference's `KHR_texture_transform` in `value`.
fn drop_transforms(value: &mut Dynamic) -> bool {
    let mut changed = false;
    match value {
        Dynamic::Map(fields) => {
            if is_texture_ref(fields) {
                for (k, v) in fields.iter_mut() {
                    if k == "transform" && *v != Dynamic::None {
                        *v = Dynamic::None;
                        changed = true;
                    }
                }
            }
            for (_, v) in fields {
                changed |= drop_transforms(v);
            }
        }
        Dynamic::List(items) => {
            for v in items {
                changed |= drop_transforms(v);
            }
        }
        _ => {}
    }
    changed
}

/// `EXT_texture_webp` removed: a texture with only a WebP image keeps it as its source,
/// converted to PNG (core glTF has no WebP); WebP images left unused go.
fn remove_webp(tx: &mut Transaction<'_>) -> Result<bool, StoreError> {
    if !tx.has_table::<doc::TextureWebp>() {
        return Ok(false);
    }
    let rows: Vec<_> = tx.rows::<doc::TextureWebp>().collect();
    let mut webp_images = Vec::new();
    for &row in &rows {
        let entry = tx.get_row(row)?;
        if let Some(source) = entry.source {
            webp_images.push(source);
            if let Some(texture) = entry.texture
                && tx.contains(texture)
                && tx.get(doc::Texture::SOURCE, texture)?.is_none()
            {
                tx.set(doc::Texture::SOURCE, texture, Some(source))?;
            }
        }
        tx.delete(row)?;
    }
    let sources: HashSet<Handle<doc::Image>> = tx
        .rows::<doc::Texture>()
        .filter_map(|t| *tx.get(doc::Texture::SOURCE, t).ok()?)
        .collect();
    for image in webp_images {
        if !tx.contains(image) {
            continue;
        }
        if !sources.contains(&image) {
            tx.delete(image)?;
            continue;
        }
        let row = tx.get_row(image)?;
        let is_webp = row.mime_type.as_deref() == Some("image/webp")
            || row.data.get(8..12) == Some(b"WEBP".as_slice());
        if is_webp && let Ok(decoded) = image::load_from_memory(&row.data) {
            let mut png = std::io::Cursor::new(Vec::new());
            if decoded.write_to(&mut png, image::ImageFormat::Png).is_ok() {
                tx.set(doc::Image::DATA, image, Arc::new(png.into_inner()))?;
                tx.set(doc::Image::MIME_TYPE, image, Some("image/png".to_owned()))?;
                if let Some(uri) = row.uri.filter(|u| !u.starts_with("data:")) {
                    let stem = uri.rsplit_once('.').map_or(uri.as_str(), |(stem, _)| stem);
                    tx.set(doc::Image::URI, image, Some(format!("{stem}.png")))?;
                }
            }
        }
    }
    Ok(!rows.is_empty())
}

/// Takes attributes named for an extension (`KHR_gaussian_splatting:ROTATION`) out of every
/// primitive: without the extension they're names core glTF doesn't allow.
fn drop_prefixed_attributes(tx: &mut Transaction<'_>, prefix: &str) -> Result<bool, StoreError> {
    let keep = |attributes: &Attributes| -> Option<Attributes> {
        attributes
            .iter()
            .any(|(n, _)| n.starts_with(prefix))
            .then(|| {
                attributes
                    .iter()
                    .filter(|(n, _)| !n.starts_with(prefix))
                    .cloned()
                    .collect()
            })
    };
    let mut changed = false;
    let primitives: Vec<_> = tx.rows::<doc::Primitive>().collect();
    for primitive in primitives {
        let p = tx.get_row(primitive)?;
        if let Some(attributes) = keep(&p.attributes) {
            tx.set(doc::Primitive::ATTRIBUTES, primitive, Arc::new(attributes))?;
            changed = true;
        }
        if p.targets.iter().any(|t| keep(t).is_some()) {
            let targets = p
                .targets
                .iter()
                .map(|t| keep(t).unwrap_or_else(|| t.clone()))
                .collect();
            tx.set(doc::Primitive::TARGETS, primitive, Arc::new(targets))?;
            changed = true;
        }
    }
    Ok(changed)
}

/// `KHR_mesh_quantization` removed: quantized vertex attributes and morph targets become floats.
/// Their values are already decoded; only the encoding changes.
fn dequantize(tx: &mut Transaction<'_>) -> Result<bool, StoreError> {
    let float = |data: &Arc<AttributeData>| {
        Arc::new(AttributeData {
            encoding: Encoding {
                component: ComponentType::F32,
                normalized: false,
                kind: data.encoding.kind,
            },
            values: match &data.values {
                Values::F32(values) => Values::F32(values.clone()),
                other => Values::F32((0..other.len()).map(|i| other.get(i) as f32).collect()),
            },
        })
    };
    let convert = |attributes: &Attributes, target: bool| -> Option<Attributes> {
        attributes
            .iter()
            .any(|(n, d)| khr::needs_quantization(n, d.encoding, target))
            .then(|| {
                attributes
                    .iter()
                    .map(|(name, data)| {
                        if khr::needs_quantization(name, data.encoding, target) {
                            (name.clone(), float(data))
                        } else {
                            (name.clone(), data.clone())
                        }
                    })
                    .collect()
            })
    };
    let mut changed = false;
    let primitives: Vec<_> = tx.rows::<doc::Primitive>().collect();
    for primitive in primitives {
        let p = tx.get_row(primitive)?;
        if let Some(attributes) = convert(&p.attributes, false) {
            tx.set(doc::Primitive::ATTRIBUTES, primitive, Arc::new(attributes))?;
            changed = true;
        }
        let targets: Vec<Option<Attributes>> = p.targets.iter().map(|t| convert(t, true)).collect();
        if targets.iter().any(Option::is_some) {
            let targets = targets
                .into_iter()
                .zip(p.targets.iter())
                .map(|(new, old)| new.unwrap_or_else(|| old.clone()))
                .collect();
            tx.set(doc::Primitive::TARGETS, primitive, Arc::new(targets))?;
            changed = true;
        }
    }
    Ok(changed)
}

/// `KHR_animation_pointer` removed: the channels that animate through a pointer go, then
/// samplers no channel uses, then animations left without channels (glTF requires one).
fn remove_pointer_channels(tx: &mut Transaction<'_>) -> Result<bool, StoreError> {
    let channels: Vec<_> = pointer_channels(tx).collect();
    if channels.is_empty() {
        return Ok(false);
    }
    let animations: HashSet<_> = channels
        .iter()
        .filter_map(|&c| *tx.get(doc::AnimationChannel::ANIMATION, c).ok()?)
        .collect();
    for channel in channels {
        tx.delete(channel)?;
    }
    clear::<doc::ChannelPointer>(tx)?;
    for animation in animations {
        let remaining = tx.rows_by(doc::AnimationChannel::ANIMATION, animation);
        let used: HashSet<_> = remaining
            .filter_map(|c| *tx.get(doc::AnimationChannel::SAMPLER, c).ok()?)
            .collect();
        if used.is_empty() {
            tx.delete(animation)?;
            continue;
        }
        let samplers: Vec<_> = tx
            .rows_by(doc::AnimationSampler::ANIMATION, animation)
            .filter(|s| !used.contains(s))
            .collect();
        for sampler in samplers {
            tx.delete(sampler)?;
        }
    }
    Ok(true)
}
