//! `KHR_animation_pointer` (ADR-0018): JSON pointers to animatable properties, as glTF's object
//! model lists them, and the document columns they name.

use mishmesh_document as doc;
use mishmesh_document::TargetPath;
use mishmesh_store::{Read, Table, Transaction};
use serde_json::{Map, Value};

use crate::materials::{EXTENSIONS, Kind};

pub const ANIMATION_POINTER: &str = "KHR_animation_pointer";

/// The kind of object a pointer reaches into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Node,
    Material,
    Light,
    Camera,
    /// A mesh's default morph weights.
    Mesh,
}

/// The object a channel's pointer reaches into, and which kind it is.
pub fn owner(pointer: &doc::ChannelPointer) -> Option<(Owner, mishmesh_store::RowRef)> {
    Some(if let Some(h) = pointer.node {
        (Owner::Node, h.row())
    } else if let Some(h) = pointer.material {
        (Owner::Material, h.row())
    } else if let Some(h) = pointer.light {
        (Owner::Light, h.row())
    } else if let Some(h) = pointer.mesh {
        (Owner::Mesh, h.row())
    } else {
        (Owner::Camera, pointer.camera?.row())
    })
}

/// A pointer to `path` below the object, for no channel yet.
pub fn pointing(owner: Owner, row: mishmesh_store::RowRef, path: &str) -> doc::ChannelPointer {
    use mishmesh_store::Handle;
    let mut pointer = doc::ChannelPointer {
        path: path.to_owned(),
        ..Default::default()
    };
    match owner {
        Owner::Node => pointer.node = Some(Handle::from_row(row)),
        Owner::Material => pointer.material = Some(Handle::from_row(row)),
        Owner::Light => pointer.light = Some(Handle::from_row(row)),
        Owner::Camera => pointer.camera = Some(Handle::from_row(row)),
        Owner::Mesh => pointer.mesh = Some(Handle::from_row(row)),
    }
    pointer
}

/// The table an owner is a row of.
pub fn owner_table(owner: Owner) -> &'static str {
    match owner {
        Owner::Node => "Node",
        Owner::Material => "Material",
        Owner::Light => "Light",
        Owner::Camera => "Camera",
        Owner::Mesh => "Mesh",
    }
}

/// What an animatable property is in the document.
#[derive(Clone, Debug, PartialEq)]
pub enum Property {
    /// A node's translation, rotation, scale or morph weights, which the pose layer holds.
    Node(TargetPath),
    /// One of a node's morph weights.
    Weight(usize),
    /// A value in a column: of the owner's own row (`key` none), or of the row of an extension
    /// table whose `key` column names the owner. `fields` lead to the value within the
    /// column's (reflected) value.
    Column {
        table: &'static str,
        key: Option<&'static str>,
        column: &'static str,
        fields: Vec<&'static str>,
    },
}

/// The owner, its index and the path below it, of a pointer to an object MishMesh resolves.
pub fn parse(pointer: &str) -> Option<(Owner, u32, &str)> {
    let rest = pointer.strip_prefix('/')?;
    let (owner, rest) = if let Some(rest) = rest.strip_prefix("nodes/") {
        (Owner::Node, rest)
    } else if let Some(rest) = rest.strip_prefix("materials/") {
        (Owner::Material, rest)
    } else if let Some(rest) = rest.strip_prefix("cameras/") {
        (Owner::Camera, rest)
    } else if let Some(rest) = rest.strip_prefix("meshes/") {
        (Owner::Mesh, rest)
    } else {
        let rest = rest.strip_prefix("extensions/KHR_lights_punctual/lights/")?;
        (Owner::Light, rest)
    };
    let (index, path) = rest.split_once('/')?;
    Some((owner, index.parse().ok()?, path))
}

/// The pointer to `path` below the `index`th object of its kind.
pub fn format(owner: Owner, index: u32, path: &str) -> String {
    let collection = match owner {
        Owner::Node => "nodes",
        Owner::Material => "materials",
        Owner::Camera => "cameras",
        Owner::Mesh => "meshes",
        Owner::Light => "extensions/KHR_lights_punctual/lights",
    };
    format!("/{collection}/{index}/{path}")
}

fn column(table: &'static str, column: &'static str) -> Property {
    Property::Column {
        table,
        key: None,
        column,
        fields: Vec::new(),
    }
}

/// `KHR_texture_transform` on a texture reference in `column`: `path` is what follows the
/// texture info.
fn transform(
    table: &'static str,
    key: Option<&'static str>,
    column: &'static str,
    path: &str,
) -> Option<Property> {
    let field = match path.strip_prefix("extensions/KHR_texture_transform/")? {
        "offset" => "offset",
        "rotation" => "rotation",
        "scale" => "scale",
        _ => return None,
    };
    Some(Property::Column {
        table,
        key,
        column,
        fields: vec!["transform", field],
    })
}

/// The document property `path` names below an object of kind `owner`, if it's one glTF's
/// object model lets animations change.
pub fn property(owner: Owner, path: &str) -> Option<Property> {
    match owner {
        Owner::Node => node_property(path),
        Owner::Material => material_property(path),
        Owner::Mesh => (path == "weights").then(|| column(doc::Mesh::TABLE_NAME, "weights")),
        Owner::Light => {
            let light = doc::Light::TABLE_NAME;
            Some(match path {
                "color" => column(light, "color"),
                "intensity" => column(light, "intensity"),
                "range" => column(light, "range"),
                "spot/innerConeAngle" => column(light, "inner_cone_angle"),
                "spot/outerConeAngle" => column(light, "outer_cone_angle"),
                _ => return None,
            })
        }
        Owner::Camera => {
            let (projection, field) = path.split_once('/')?;
            let field = match (projection, field) {
                ("perspective", "aspectRatio") => "aspect_ratio",
                ("perspective", "yfov") => "yfov",
                ("perspective" | "orthographic", "zfar") => "zfar",
                ("perspective" | "orthographic", "znear") => "znear",
                ("orthographic", "xmag") => "xmag",
                ("orthographic", "ymag") => "ymag",
                _ => return None,
            };
            Some(Property::Column {
                table: doc::Camera::TABLE_NAME,
                key: None,
                column: "projection",
                fields: vec![field],
            })
        }
    }
}

/// The pointer paths below an object of kind `owner` that animations may change, as glTF's object
/// model lists them (for materials, every extension MishMesh knows; whether the object has it is
/// for the caller to check). Single morph weights (`weights/n`) are left out: `weights` animates
/// them all.
pub fn candidates(owner: Owner) -> Vec<String> {
    let all = |paths: &[&str]| paths.iter().map(|&p| p.to_owned()).collect::<Vec<_>>();
    match owner {
        Owner::Node => all(&[
            "translation",
            "rotation",
            "scale",
            "weights",
            "extensions/KHR_node_visibility/visible",
            "extensions/KHR_node_selectability/selectable",
            "extensions/KHR_node_hoverability/hoverable",
        ]),
        Owner::Material => {
            let mut paths = all(&[
                "pbrMetallicRoughness/baseColorFactor",
                "pbrMetallicRoughness/metallicFactor",
                "pbrMetallicRoughness/roughnessFactor",
                "emissiveFactor",
                "alphaCutoff",
                "normalTexture/scale",
                "occlusionTexture/strength",
            ]);
            paths.push(format!(
                "extensions/{}/emissiveStrength",
                crate::khr::EMISSIVE_STRENGTH
            ));
            for extension in EXTENSIONS {
                for field in extension.fields {
                    match field.kind {
                        Kind::Number(_) | Kind::OptionalNumber | Kind::Color(_) => {
                            paths.push(format!("extensions/{}/{}", extension.name, field.json));
                        }
                        Kind::NormalTexture(_) => {
                            paths.push(format!(
                                "extensions/{}/{}/scale",
                                extension.name, field.json
                            ));
                        }
                        Kind::Texture => {}
                    }
                }
            }
            for info in [
                "pbrMetallicRoughness/baseColorTexture",
                "pbrMetallicRoughness/metallicRoughnessTexture",
                "normalTexture",
                "occlusionTexture",
                "emissiveTexture",
            ] {
                for field in ["offset", "rotation", "scale"] {
                    paths.push(format!("{info}/extensions/KHR_texture_transform/{field}"));
                }
            }
            paths
        }
        Owner::Mesh => all(&["weights"]),
        Owner::Light => all(&[
            "color",
            "intensity",
            "range",
            "spot/innerConeAngle",
            "spot/outerConeAngle",
        ]),
        Owner::Camera => all(&[
            "perspective/yfov",
            "perspective/aspectRatio",
            "perspective/znear",
            "perspective/zfar",
            "orthographic/xmag",
            "orthographic/ymag",
            "orthographic/znear",
            "orthographic/zfar",
        ]),
    }
}

/// A pointer path's name for people: `pbrMetallicRoughness/baseColorFactor` → `Base Color
/// Factor`, `normalTexture/extensions/KHR_texture_transform/offset` → `Normal Texture Offset`,
/// `extensions/KHR_materials_clearcoat/clearcoatFactor` → `Clearcoat Factor`.
pub fn label(path: &str) -> String {
    let words = |name: &str| {
        let mut out = String::new();
        for (i, c) in name.chars().enumerate() {
            if c.is_uppercase() && i > 0 {
                out.push(' ');
            }
            if i == 0 {
                out.extend(c.to_uppercase());
            } else {
                out.push(c);
            }
        }
        out
    };
    let mut parts: Vec<String> = Vec::new();
    let segments: Vec<&str> = path.split('/').collect();
    for (i, segment) in segments.iter().enumerate() {
        match *segment {
            "pbrMetallicRoughness" | "extensions" | "KHR_texture_transform" => {}
            // A node flag's field says it all (Visible, Selectable, Hoverable).
            name if name.starts_with("KHR_node_") => {}
            name if name.starts_with("KHR_") => {
                // An extension's name only when its field doesn't say it already.
                let short = name.rsplit('_').next().unwrap_or(name);
                let next = segments.get(i + 1).copied().unwrap_or_default();
                if !next.to_lowercase().starts_with(&short.to_lowercase()) {
                    parts.push(words(short));
                }
            }
            "perspective" | "orthographic" | "spot" => {}
            "ior" => parts.push("IOR".to_owned()),
            name => parts.push(words(name)),
        }
    }
    parts.join(" ")
}

fn node_property(path: &str) -> Option<Property> {
    let flag = |table, column| Property::Column {
        table,
        key: Some("node"),
        column,
        fields: Vec::new(),
    };
    Some(match path {
        "translation" => Property::Node(TargetPath::Translation),
        "rotation" => Property::Node(TargetPath::Rotation),
        "scale" => Property::Node(TargetPath::Scale),
        "weights" => Property::Node(TargetPath::Weights),
        "extensions/KHR_node_visibility/visible" => {
            flag(doc::NodeVisibility::TABLE_NAME, "visible")
        }
        "extensions/KHR_node_selectability/selectable" => {
            flag(doc::NodeSelectability::TABLE_NAME, "selectable")
        }
        "extensions/KHR_node_hoverability/hoverable" => {
            flag(doc::NodeHoverability::TABLE_NAME, "hoverable")
        }
        _ => Property::Weight(path.strip_prefix("weights/")?.parse().ok()?),
    })
}

fn material_property(path: &str) -> Option<Property> {
    let material = doc::Material::TABLE_NAME;
    let simple = match path {
        "pbrMetallicRoughness/baseColorFactor" => Some("base_color_factor"),
        "pbrMetallicRoughness/metallicFactor" => Some("metallic_factor"),
        "pbrMetallicRoughness/roughnessFactor" => Some("roughness_factor"),
        "emissiveFactor" => Some("emissive_factor"),
        "alphaCutoff" => Some("alpha_cutoff"),
        "normalTexture/scale" => Some("normal_scale"),
        "occlusionTexture/strength" => Some("occlusion_strength"),
        _ => None,
    };
    if let Some(name) = simple {
        return Some(column(material, name));
    }
    for (info, name) in [
        (
            "pbrMetallicRoughness/baseColorTexture/",
            "base_color_texture",
        ),
        (
            "pbrMetallicRoughness/metallicRoughnessTexture/",
            "metallic_roughness_texture",
        ),
        ("normalTexture/", "normal_texture"),
        ("occlusionTexture/", "occlusion_texture"),
        ("emissiveTexture/", "emissive_texture"),
    ] {
        if let Some(rest) = path.strip_prefix(info) {
            return transform(material, None, name, rest);
        }
    }
    let rest = path.strip_prefix("extensions/")?;
    let (name, rest) = rest.split_once('/')?;
    if name == crate::khr::EMISSIVE_STRENGTH {
        return (rest == "emissiveStrength").then(|| Property::Column {
            table: doc::MaterialEmissiveStrength::TABLE_NAME,
            key: Some("material"),
            column: "strength",
            fields: Vec::new(),
        });
    }
    let extension = EXTENSIONS.iter().find(|e| e.name == name)?;
    let key = Some("material");
    for field in extension.fields {
        match field.kind {
            Kind::Number(_) | Kind::OptionalNumber | Kind::Color(_) if rest == field.json => {
                return Some(Property::Column {
                    table: extension.table,
                    key,
                    column: field.column,
                    fields: Vec::new(),
                });
            }
            Kind::Texture | Kind::NormalTexture(_) => {
                let Some(below) = rest
                    .strip_prefix(field.json)
                    .and_then(|r| r.strip_prefix('/'))
                else {
                    continue;
                };
                if let (Kind::NormalTexture(scale), "scale") = (field.kind, below) {
                    return Some(Property::Column {
                        table: extension.table,
                        key,
                        column: scale,
                        fields: Vec::new(),
                    });
                }
                return transform(extension.table, key, field.column, below);
            }
            _ => {}
        }
    }
    None
}

/// On import: channels whose pointer names a property MishMesh resolves get a `ChannelPointer`
/// row, and the pointer leaves their target extensions. Indices are the import's row order.
/// The objects of one imported glTF file, by index, that pointers name.
pub(crate) struct Targets<'a> {
    pub channels: &'a [mishmesh_store::Handle<doc::AnimationChannel>],
    pub nodes: &'a [mishmesh_store::Handle<doc::Node>],
    pub materials: &'a [mishmesh_store::Handle<doc::Material>],
    pub lights: &'a [mishmesh_store::Handle<doc::Light>],
    pub cameras: &'a [mishmesh_store::Handle<doc::Camera>],
    pub meshes: &'a [mishmesh_store::Handle<doc::Mesh>],
}

/// Resolves the `KHR_animation_pointer` channels of one imported file (an external asset is one
/// of its own) against that file's objects.
pub(crate) fn import(tx: &mut Transaction<'_>, targets: &Targets<'_>) {
    let Targets {
        nodes,
        materials,
        lights,
        cameras,
        meshes,
        ..
    } = *targets;
    for &channel in targets.channels {
        let Ok(c) = tx.get_row(channel) else { continue };
        if c.target_path != TargetPath::Other("pointer".into()) || c.target_node.is_some() {
            continue;
        }
        let Some(mut extensions) = c.target_extensions.as_deref().cloned() else {
            continue;
        };
        let Some(pointer) = extensions
            .get(ANIMATION_POINTER)
            .and_then(|e| e.get("pointer"))
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        let Some((owner, index, path)) = parse(&pointer) else {
            continue;
        };
        if property(owner, path).is_none() {
            continue;
        }
        let index = index as usize;
        let mut row = doc::ChannelPointer {
            channel: Some(channel),
            path: path.to_owned(),
            ..Default::default()
        };
        let found = match owner {
            Owner::Node => nodes.get(index).map(|&h| row.node = Some(h)),
            Owner::Material => materials.get(index).map(|&h| row.material = Some(h)),
            Owner::Light => lights.get(index).map(|&h| row.light = Some(h)),
            Owner::Camera => cameras.get(index).map(|&h| row.camera = Some(h)),
            Owner::Mesh => meshes.get(index).map(|&h| row.mesh = Some(h)),
        };
        if found.is_none() {
            continue;
        }
        tx.insert_row(row);
        extensions.remove(ANIMATION_POINTER);
        tx.set(
            doc::AnimationChannel::TARGET_EXTENSIONS,
            channel,
            (!extensions.is_empty()).then(|| std::sync::Arc::new(extensions)),
        )
        .expect("channel is live");
    }
}

/// The pointer a resolved channel saves as, given each exported object's position, or `None`
/// when its owner wasn't saved (it was deleted), so neither is the channel.
pub(crate) fn export(
    pointer: &doc::ChannelPointer,
    index: impl Fn(Owner, mishmesh_store::RowRef) -> Option<u32>,
) -> Option<Value> {
    let (owner, row) = owner(pointer)?;
    let pointer = format(owner, index(owner, row)?, &pointer.path);
    let mut map = Map::new();
    map.insert(
        ANIMATION_POINTER.to_owned(),
        serde_json::json!({ "pointer": pointer }),
    );
    Some(Value::Object(map))
}

/// The row a resolved property's value lives in, if the document has it: the owner's own, or
/// the extension row keyed to it. (A pointer into an extension the owner doesn't use names
/// nothing.)
pub fn target_row(
    read: &impl Read,
    pointer: &doc::ChannelPointer,
    table: &str,
    key: Option<&str>,
) -> Option<(mishmesh_store::TableId, mishmesh_store::RowRef)> {
    let (_, owner) = owner(pointer)?;
    let id = read.table_named(table)?;
    let Some(key) = key else {
        return Some((id, owner));
    };
    let info = read.schema().find(|t| t.id == id)?;
    let key = info.columns.iter().position(|c| c.name() == key)? as u16;
    read.rows_of(id)
        .find(|&row| {
            matches!(read.reflect(id, row, key), Ok(mishmesh_store::Dynamic::Handle { id, .. })
            if id == (u64::from(owner.index) << 32 | u64::from(owner.generation)))
        })
        .map(|row| (id, row))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_read_as_names() {
        assert_eq!(
            label("pbrMetallicRoughness/baseColorFactor"),
            "Base Color Factor"
        );
        assert_eq!(
            label("normalTexture/extensions/KHR_texture_transform/offset"),
            "Normal Texture Offset"
        );
        assert_eq!(
            label("extensions/KHR_materials_clearcoat/clearcoatFactor"),
            "Clearcoat Factor"
        );
        assert_eq!(label("extensions/KHR_materials_ior/ior"), "IOR");
        assert_eq!(label("extensions/KHR_node_visibility/visible"), "Visible");
        assert_eq!(label("spot/outerConeAngle"), "Outer Cone Angle");
        // Every candidate is one the pointer resolves.
        for owner in [
            Owner::Node,
            Owner::Material,
            Owner::Light,
            Owner::Camera,
            Owner::Mesh,
        ] {
            for path in candidates(owner) {
                assert!(property(owner, &path).is_some(), "{path}");
            }
        }
    }
}
