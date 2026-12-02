//! The glTF extensions MishMesh supports (ADR-0017): which may be required, and their JSON as
//! typed document data and back.

use mishmesh_document::{Light, LightKind, TextureTransform};
use mishmesh_mesh::primitive::{ComponentType, Encoding};
use serde_json::{Map, Value, json};

use crate::json;

pub const MESH_QUANTIZATION: &str = "KHR_mesh_quantization";
pub const TEXTURE_TRANSFORM: &str = "KHR_texture_transform";
pub const EMISSIVE_STRENGTH: &str = "KHR_materials_emissive_strength";
pub const UNLIT: &str = "KHR_materials_unlit";
pub const LIGHTS: &str = "KHR_lights_punctual";
pub const INSTANCING: &str = "EXT_mesh_gpu_instancing";
pub const NODE_VISIBILITY: &str = "KHR_node_visibility";
pub const NODE_SELECTABILITY: &str = "KHR_node_selectability";
pub const NODE_HOVERABILITY: &str = "KHR_node_hoverability";
pub const XMP: &str = "KHR_xmp_json_ld";
pub const WEBP: &str = "EXT_texture_webp";
pub const SPLATS: &str = "KHR_gaussian_splatting";
pub const VARIANTS: &str = "KHR_materials_variants";

/// Extensions a file may require and still open: the ones MishMesh implements.
pub const SUPPORTED: &[&str] = &[
    MESH_QUANTIZATION,
    TEXTURE_TRANSFORM,
    EMISSIVE_STRENGTH,
    UNLIT,
    LIGHTS,
    INSTANCING,
    VARIANTS,
    NODE_VISIBILITY,
    NODE_SELECTABILITY,
    NODE_HOVERABILITY,
    XMP,
    WEBP,
    SPLATS,
    crate::pointer::ANIMATION_POINTER,
    crate::physics::SHAPES,
    crate::physics::RIGID_BODIES,
    crate::spec_gloss::SPEC_GLOSS,
    "KHR_materials_ior",
    "KHR_materials_specular",
    "KHR_materials_clearcoat",
    "KHR_materials_sheen",
    "KHR_materials_transmission",
    "KHR_materials_volume",
    "KHR_materials_iridescence",
    "KHR_materials_anisotropy",
    "KHR_materials_dispersion",
    "KHR_materials_diffuse_transmission",
    crate::compression::MESHOPT_EXT,
    crate::compression::MESHOPT_KHR,
    crate::compression::DRACO,
    crate::compression::BASISU,
];

/// Extensions MishMesh keeps as they came without implementing them (ADR-0019): files that
/// require them open, and their JSON and `extensionsUsed`/`Required` entries save unchanged.
pub const PRESERVED: &[&str] = &["KHR_interactivity"];

/// The extensions export decides on itself: dropped from the imported `extensionsUsed` and
/// `extensionsRequired` lists and listed again where the document uses them (compression never:
/// export writes uncompressed data).
pub const MANAGED: &[&str] = SUPPORTED;

/// Takes `KHR_texture_transform` out of a texture info's extensions.
pub(crate) fn take_texture_transform(
    extensions: &mut json::Extensions,
) -> Option<TextureTransform> {
    let value = take(extensions, TEXTURE_TRANSFORM)?;
    let defaults = TextureTransform::default();
    let pair = |name: &str, default: [f32; 2]| {
        value
            .get(name)
            .and_then(Value::as_array)
            .filter(|a| a.len() == 2)
            .and_then(|a| Some([a[0].as_f64()? as f32, a[1].as_f64()? as f32]))
            .unwrap_or(default)
    };
    Some(TextureTransform {
        offset: pair("offset", defaults.offset),
        rotation: value
            .get("rotation")
            .and_then(Value::as_f64)
            .map_or(defaults.rotation, |r| r as f32),
        scale: pair("scale", defaults.scale),
        tex_coord: value
            .get("texCoord")
            .and_then(Value::as_u64)
            .and_then(|t| u32::try_from(t).ok()),
    })
}

/// `KHR_texture_transform`'s JSON, defaults left out.
pub(crate) fn texture_transform_json(transform: &TextureTransform) -> Value {
    let defaults = TextureTransform::default();
    let mut map = Map::new();
    if transform.offset != defaults.offset {
        map.insert("offset".into(), json!(transform.offset));
    }
    if transform.rotation != defaults.rotation {
        map.insert("rotation".into(), json!(transform.rotation));
    }
    if transform.scale != defaults.scale {
        map.insert("scale".into(), json!(transform.scale));
    }
    if let Some(tex_coord) = transform.tex_coord {
        map.insert("texCoord".into(), json!(tex_coord));
    }
    Value::Object(map)
}

/// A `KHR_lights_punctual` light from its JSON.
pub(crate) fn light(value: &Value) -> Result<Light, String> {
    let defaults = Light::default();
    let number = |object: &Value, name: &str, default: f32| {
        object
            .get(name)
            .and_then(Value::as_f64)
            .map_or(default, |v| v as f32)
    };
    let kind = match value.get("type").and_then(Value::as_str) {
        Some("directional") => LightKind::Directional,
        Some("point") => LightKind::Point,
        Some("spot") => LightKind::Spot,
        other => return Err(format!("unknown light type {other:?}")),
    };
    let spot = value.get("spot").cloned().unwrap_or(Value::Null);
    let color = value
        .get("color")
        .and_then(Value::as_array)
        .filter(|c| c.len() == 3)
        .and_then(|c| {
            Some([
                c[0].as_f64()? as f32,
                c[1].as_f64()? as f32,
                c[2].as_f64()? as f32,
            ])
        })
        .unwrap_or(defaults.color);
    Ok(Light {
        name: value.get("name").and_then(Value::as_str).map(str::to_owned),
        kind,
        color,
        intensity: number(value, "intensity", defaults.intensity),
        range: value.get("range").and_then(Value::as_f64).map(|r| r as f32),
        inner_cone_angle: number(&spot, "innerConeAngle", defaults.inner_cone_angle),
        outer_cone_angle: number(&spot, "outerConeAngle", defaults.outer_cone_angle),
        extras: value.get("extras").cloned().map(std::sync::Arc::new),
        extensions: value
            .get("extensions")
            .and_then(Value::as_object)
            .cloned()
            .map(std::sync::Arc::new),
    })
}

/// A light's `KHR_lights_punctual` JSON, defaults left out.
pub(crate) fn light_json(light: &Light) -> Value {
    let defaults = Light::default();
    let mut map = Map::new();
    if let Some(name) = &light.name {
        map.insert("name".into(), json!(name));
    }
    let kind = match light.kind {
        LightKind::Directional => "directional",
        LightKind::Point => "point",
        LightKind::Spot => "spot",
    };
    map.insert("type".into(), json!(kind));
    if light.color != defaults.color {
        map.insert("color".into(), json!(light.color));
    }
    if light.intensity != defaults.intensity {
        map.insert("intensity".into(), json!(light.intensity));
    }
    // Range and cone only exist for the kinds they apply to.
    if let Some(range) = light.range.filter(|_| light.kind != LightKind::Directional) {
        map.insert("range".into(), json!(range));
    }
    if light.kind == LightKind::Spot {
        let mut spot = Map::new();
        if light.inner_cone_angle != defaults.inner_cone_angle {
            spot.insert("innerConeAngle".into(), json!(light.inner_cone_angle));
        }
        if light.outer_cone_angle != defaults.outer_cone_angle {
            spot.insert("outerConeAngle".into(), json!(light.outer_cone_angle));
        }
        map.insert("spot".into(), Value::Object(spot));
    }
    if let Some(extras) = &light.extras {
        map.insert("extras".into(), (**extras).clone());
    }
    if let Some(extensions) = &light.extensions {
        map.insert("extensions".into(), Value::Object((**extensions).clone()));
    }
    Value::Object(map)
}

/// Takes the material extensions MishMesh supports out of a material's extensions: emissive
/// strength (if given) and whether it's unlit.
pub(crate) fn take_material_extensions(extensions: &mut json::Extensions) -> (Option<f32>, bool) {
    let strength = take(extensions, EMISSIVE_STRENGTH).map(|value| {
        value
            .get("emissiveStrength")
            .and_then(Value::as_f64)
            .map_or(1.0, |s| s as f32)
    });
    let unlit = take(extensions, UNLIT).is_some();
    (strength, unlit)
}

/// Removes `name` from an extensions object (dropping the object when it's left empty).
pub(crate) fn take(extensions: &mut json::Extensions, name: &str) -> Option<Value> {
    let map = extensions.as_mut()?;
    let value = map.remove(name);
    if map.is_empty() {
        *extensions = None;
    }
    value
}

/// Whether a vertex attribute (or morph target delta, `target`) stored with `encoding` needs
/// `KHR_mesh_quantization`: core glTF only allows floats for positions, normals and tangents,
/// and floats or normalized unsigned bytes and shorts for texture coordinates.
pub(crate) fn needs_quantization(name: &str, encoding: Encoding, target: bool) -> bool {
    let float = encoding.component == ComponentType::F32;
    let unsigned_normalized =
        encoding.normalized && matches!(encoding.component, ComponentType::U8 | ComponentType::U16);
    match name {
        "POSITION" | "NORMAL" | "TANGENT" => !float,
        _ if name.starts_with("TEXCOORD_") => !(float || (!target && unsigned_normalized)),
        _ => false,
    }
}

/// Whether a vertex attribute holds geometry that quantized files store as integers but every
/// consumer reads as floats: decoded to float values that keep their integer encoding.
pub(crate) fn float_attribute(name: &str) -> bool {
    matches!(name, "POSITION" | "NORMAL" | "TANGENT") || name.starts_with("TEXCOORD_")
}

/// `KHR_gaussian_splatting` on a primitive, as its table's row (the primitive left unset).
pub(crate) fn take_splats(
    extensions: &mut json::Extensions,
) -> Option<mishmesh_document::PrimitiveSplats> {
    let value = take(extensions, SPLATS)?;
    let defaults = mishmesh_document::PrimitiveSplats::default();
    let text = |name: &str, default: String| {
        value
            .get(name)
            .and_then(Value::as_str)
            .map_or(default, str::to_owned)
    };
    Some(mishmesh_document::PrimitiveSplats {
        primitive: None,
        kernel: text("kernel", defaults.kernel),
        color_space: text("colorSpace", defaults.color_space),
        projection: text("projection", defaults.projection),
        sorting_method: text("sortingMethod", defaults.sorting_method),
        extensions: value
            .get("extensions")
            .and_then(Value::as_object)
            .map(|map| std::sync::Arc::new(map.clone())),
    })
}

/// `KHR_gaussian_splatting`'s JSON for a primitive's splat settings.
pub(crate) fn splats_json(splats: &mishmesh_document::PrimitiveSplats) -> Value {
    let mut map = Map::new();
    map.insert("kernel".into(), Value::from(splats.kernel.clone()));
    map.insert("colorSpace".into(), Value::from(splats.color_space.clone()));
    if splats.projection != "perspective" {
        map.insert("projection".into(), Value::from(splats.projection.clone()));
    }
    if splats.sorting_method != "cameraDistance" {
        map.insert(
            "sortingMethod".into(),
            Value::from(splats.sorting_method.clone()),
        );
    }
    if let Some(extensions) = &splats.extensions {
        map.insert("extensions".into(), Value::Object((**extensions).clone()));
    }
    Value::Object(map)
}

/// `KHR_xmp_json_ld` on import: the root's packets become `XmpPacket` rows, and each object's
/// reference to one a row of its owner's reference table. References to packets that don't
/// exist stay in the object's extensions.
pub(crate) fn import_xmp(tx: &mut mishmesh_store::Transaction<'_>) {
    use mishmesh_document as doc;
    use mishmesh_store::Read;
    let Some(asset) = tx.rows::<doc::Asset>().next() else {
        return;
    };
    let Some(mut root) = tx
        .get(doc::Asset::ROOT_EXTENSIONS, asset)
        .ok()
        .cloned()
        .flatten()
        .map(|map| (*map).clone())
    else {
        return;
    };
    let Some(packets) = root.remove(XMP) else {
        return;
    };
    let packets: Vec<_> = packets
        .get("packets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|packet| {
            tx.insert_row(doc::XmpPacket {
                packet: Some(std::sync::Arc::new(packet.clone())),
            })
        })
        .collect();
    tx.set(
        doc::Asset::ROOT_EXTENSIONS,
        asset,
        (!root.is_empty()).then(|| std::sync::Arc::new(root)),
    )
    .expect("asset is live");
    macro_rules! references {
        ($($owner:ident => $table:ident),*) => {$(
            let rows: Vec<_> = tx.rows::<doc::$owner>().collect();
            for row in rows {
                let Some(mut map) = tx
                    .get(doc::$owner::EXTENSIONS, row)
                    .ok()
                    .cloned()
                    .flatten()
                    .map(|map| (*map).clone())
                else {
                    continue;
                };
                let packet = map
                    .get(XMP)
                    .and_then(|v| v.get("packet"))
                    .and_then(Value::as_u64)
                    .and_then(|index| packets.get(index as usize).copied());
                let Some(packet) = packet else {
                    continue;
                };
                map.remove(XMP);
                tx.insert_row(doc::$table {
                    owner: Some(row),
                    packet: Some(packet),
                });
                tx.set(
                    doc::$owner::EXTENSIONS,
                    row,
                    (!map.is_empty()).then(|| std::sync::Arc::new(map)),
                )
                .expect("row is live");
            }
        )*};
    }
    references!(
        Asset => AssetXmp,
        Scene => SceneXmp,
        Node => NodeXmp,
        Mesh => MeshXmp,
        Material => MaterialXmp,
        Image => ImageXmp,
        Animation => AnimationXmp
    );
}

/// `KHR_xmp_json_ld` on export: every packet at the root, and each object's reference by the
/// packet's position. `indices` gives each exported object's position by its table and row.
pub(crate) fn export_xmp(
    read: &impl mishmesh_store::Read,
    root: &mut crate::json::Root,
    indices: &crate::tables::CoreIndices,
) {
    use mishmesh_document as doc;
    use mishmesh_store::Table;
    if !read.has_table::<doc::XmpPacket>() || read.count::<doc::XmpPacket>() == 0 {
        return;
    }
    let packets: Vec<_> = read.rows::<doc::XmpPacket>().collect();
    let position: std::collections::HashMap<_, _> = packets
        .iter()
        .enumerate()
        .map(|(i, &p)| (p, i as u32))
        .collect();
    let json_packets: Vec<Value> = packets
        .iter()
        .map(|&p| {
            read.get(doc::XmpPacket::PACKET, p)
                .ok()
                .cloned()
                .flatten()
                .map_or(Value::Object(Map::new()), |v| (*v).clone())
        })
        .collect();
    root.extensions.get_or_insert_with(Map::new).insert(
        XMP.to_owned(),
        serde_json::json!({ "packets": json_packets }),
    );
    root.extensions_used.push(XMP.to_owned());
    let reference = |packet: Option<mishmesh_store::Handle<doc::XmpPacket>>| {
        let index = position.get(&packet?)?;
        Some(serde_json::json!({ "packet": index }))
    };
    let add = |extensions: &mut crate::json::Extensions, value: Value| {
        extensions
            .get_or_insert_with(Map::new)
            .insert(XMP.to_owned(), value);
    };
    for row in read.rows::<doc::AssetXmp>() {
        if let Some(value) = reference(read.get(doc::AssetXmp::PACKET, row).ok().copied().flatten())
        {
            add(&mut root.asset.extensions, value);
        }
    }
    macro_rules! references {
        ($($owner:ident => $table:ident in $list:ident),*) => {$(
            for row in read.rows::<doc::$table>() {
                let Ok(xmp) = read.get_row::<doc::$table>(row) else { continue };
                let index = xmp
                    .owner
                    .and_then(|owner| indices.get(<doc::$owner as Table>::TABLE_NAME)?.get(&owner.row()).copied());
                if let (Some(index), Some(value)) = (index, reference(xmp.packet)) {
                    if let Some(object) = root.$list.get_mut(index as usize) {
                        add(&mut object.extensions, value);
                    }
                }
            }
        )*};
    }
    references!(
        Scene => SceneXmp in scenes,
        Node => NodeXmp in nodes,
        Mesh => MeshXmp in meshes,
        Material => MaterialXmp in materials,
        Image => ImageXmp in images,
        Animation => AnimationXmp in animations
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use mishmesh_mesh::primitive::ElementKind;

    #[test]
    fn quantized_encodings_are_recognized() {
        let encoding = |component, normalized| Encoding {
            component,
            normalized,
            kind: ElementKind::Vec3,
        };
        assert!(!needs_quantization(
            "POSITION",
            encoding(ComponentType::F32, false),
            false
        ));
        assert!(needs_quantization(
            "POSITION",
            encoding(ComponentType::I16, false),
            false
        ));
        assert!(needs_quantization(
            "NORMAL",
            encoding(ComponentType::I8, true),
            false
        ));
        assert!(!needs_quantization(
            "TEXCOORD_0",
            encoding(ComponentType::U16, true),
            false
        ));
        assert!(needs_quantization(
            "TEXCOORD_0",
            encoding(ComponentType::I16, true),
            false
        ));
        assert!(needs_quantization(
            "TEXCOORD_0",
            encoding(ComponentType::U16, false),
            false
        ));
        assert!(!needs_quantization(
            "COLOR_0",
            encoding(ComponentType::U8, true),
            false
        ));
        assert!(!needs_quantization(
            "JOINTS_0",
            encoding(ComponentType::U8, false),
            false
        ));
    }

    #[test]
    fn texture_transforms_round_trip_through_json() {
        let mut extensions: json::Extensions = Some(
            serde_json::from_value(json!({
                "KHR_texture_transform": { "offset": [0.5, 0], "rotation": 1.5, "texCoord": 1 },
                "OTHER": {}
            }))
            .unwrap(),
        );
        let transform = take_texture_transform(&mut extensions).unwrap();
        assert_eq!(transform.offset, [0.5, 0.0]);
        assert_eq!(transform.scale, [1.0, 1.0]);
        assert_eq!(transform.tex_coord, Some(1));
        assert!(extensions.as_ref().unwrap().contains_key("OTHER"));
        assert_eq!(
            texture_transform_json(&transform),
            json!({ "offset": [0.5, 0.0], "rotation": 1.5, "texCoord": 1 })
        );
    }
}
