//! glTF's PBR material extensions (ADR-0018) between their JSON and their attached tables in
//! `mishmesh_document`. Each extension is described once, field by field, and read and written
//! through the store's reflection, so adding one is adding its description.

use mishmesh_document as doc;
use mishmesh_document::{Material, TextureRef};
use mishmesh_store::{Dynamic, Handle, Read, Reflect, RowRef, TableId, Transaction};
use serde_json::{Map, Value};

use crate::{ImportError, json};

/// What a field is, and its default (left out on export).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Number(f32),
    /// A number whose absence means something (an infinite distance).
    OptionalNumber,
    Color([f32; 3]),
    Texture,
    /// A normal texture: its `scale` goes in the named column.
    NormalTexture(&'static str),
}

pub(crate) struct Field {
    pub json: &'static str,
    pub column: &'static str,
    pub kind: Kind,
}

/// One extension: its name, its table, how to insert a row for a material, and its fields.
pub(crate) struct Extension {
    pub name: &'static str,
    pub table: &'static str,
    insert: fn(&mut Transaction<'_>, Handle<Material>) -> RowRef,
    pub fields: &'static [Field],
}

macro_rules! field {
    ($json:literal, $column:literal, $kind:expr) => {
        Field {
            json: $json,
            column: $column,
            kind: $kind,
        }
    };
}

macro_rules! extension {
    ($name:literal, $table:ident, [$($field:expr),* $(,)?]) => {
        Extension {
            name: $name,
            table: <doc::$table as mishmesh_store::Table>::TABLE_NAME,
            insert: |tx, material| {
                tx.insert_row(doc::$table {
                    material: Some(material),
                    ..Default::default()
                })
                .row()
            },
            fields: &[$($field),*],
        }
    };
}

use Kind::{Color, NormalTexture, Number, OptionalNumber, Texture as Tex};

pub(crate) const EXTENSIONS: &[Extension] = &[
    extension!(
        "KHR_materials_ior",
        MaterialIor,
        [field!("ior", "ior", Number(1.5))]
    ),
    extension!(
        "KHR_materials_specular",
        MaterialSpecular,
        [
            field!("specularFactor", "specular_factor", Number(1.0)),
            field!("specularTexture", "specular_texture", Tex),
            field!(
                "specularColorFactor",
                "specular_color_factor",
                Color([1.0; 3])
            ),
            field!("specularColorTexture", "specular_color_texture", Tex),
        ]
    ),
    extension!(
        "KHR_materials_clearcoat",
        MaterialClearcoat,
        [
            field!("clearcoatFactor", "clearcoat_factor", Number(0.0)),
            field!("clearcoatTexture", "clearcoat_texture", Tex),
            field!(
                "clearcoatRoughnessFactor",
                "clearcoat_roughness_factor",
                Number(0.0)
            ),
            field!(
                "clearcoatRoughnessTexture",
                "clearcoat_roughness_texture",
                Tex
            ),
            field!(
                "clearcoatNormalTexture",
                "clearcoat_normal_texture",
                NormalTexture("clearcoat_normal_scale")
            ),
        ]
    ),
    extension!(
        "KHR_materials_sheen",
        MaterialSheen,
        [
            field!("sheenColorFactor", "sheen_color_factor", Color([0.0; 3])),
            field!("sheenColorTexture", "sheen_color_texture", Tex),
            field!(
                "sheenRoughnessFactor",
                "sheen_roughness_factor",
                Number(0.0)
            ),
            field!("sheenRoughnessTexture", "sheen_roughness_texture", Tex),
        ]
    ),
    extension!(
        "KHR_materials_transmission",
        MaterialTransmission,
        [
            field!("transmissionFactor", "transmission_factor", Number(0.0)),
            field!("transmissionTexture", "transmission_texture", Tex),
        ]
    ),
    extension!(
        "KHR_materials_volume",
        MaterialVolume,
        [
            field!("thicknessFactor", "thickness_factor", Number(0.0)),
            field!("thicknessTexture", "thickness_texture", Tex),
            field!(
                "attenuationDistance",
                "attenuation_distance",
                OptionalNumber
            ),
            field!("attenuationColor", "attenuation_color", Color([1.0; 3])),
        ]
    ),
    extension!(
        "KHR_materials_iridescence",
        MaterialIridescence,
        [
            field!("iridescenceFactor", "iridescence_factor", Number(0.0)),
            field!("iridescenceTexture", "iridescence_texture", Tex),
            field!("iridescenceIor", "iridescence_ior", Number(1.3)),
            field!(
                "iridescenceThicknessMinimum",
                "iridescence_thickness_minimum",
                Number(100.0)
            ),
            field!(
                "iridescenceThicknessMaximum",
                "iridescence_thickness_maximum",
                Number(400.0)
            ),
            field!(
                "iridescenceThicknessTexture",
                "iridescence_thickness_texture",
                Tex
            ),
        ]
    ),
    extension!(
        "KHR_materials_anisotropy",
        MaterialAnisotropy,
        [
            field!("anisotropyStrength", "anisotropy_strength", Number(0.0)),
            field!("anisotropyRotation", "anisotropy_rotation", Number(0.0)),
            field!("anisotropyTexture", "anisotropy_texture", Tex),
        ]
    ),
    extension!(
        "KHR_materials_dispersion",
        MaterialDispersion,
        [field!("dispersion", "dispersion", Number(0.0)),]
    ),
    extension!(
        "KHR_materials_diffuse_transmission",
        MaterialDiffuseTransmission,
        [
            field!(
                "diffuseTransmissionFactor",
                "diffuse_transmission_factor",
                Number(0.0)
            ),
            field!(
                "diffuseTransmissionTexture",
                "diffuse_transmission_texture",
                Tex
            ),
            field!(
                "diffuseTransmissionColorFactor",
                "diffuse_transmission_color_factor",
                Color([1.0; 3])
            ),
            field!(
                "diffuseTransmissionColorTexture",
                "diffuse_transmission_color_texture",
                Tex
            ),
        ]
    ),
];

/// A table's id and a column's index, by name.
fn column(read: &impl Read, table: &str, column: &str) -> (TableId, u16) {
    let info = read
        .schema()
        .find(|t| t.name == table)
        .expect("material extension tables are registered");
    let index = info
        .columns
        .iter()
        .position(|c| c.name() == column)
        .expect("described columns exist");
    (info.id, index as u16)
}

/// Takes the material extensions in `extensions` out and inserts their rows for `material`.
/// `texture_ref` reads a texture info as the core material's are read.
pub(crate) fn import(
    tx: &mut Transaction<'_>,
    material: Handle<Material>,
    extensions: &mut json::Extensions,
    texture_ref: &dyn Fn(&json::TextureInfo) -> Result<TextureRef, ImportError>,
) -> Result<(), ImportError> {
    for extension in EXTENSIONS {
        let Some(value) = crate::khr::take(extensions, extension.name) else {
            continue;
        };
        let invalid =
            |field: &str| ImportError::Invalid(format!("{}.{field} is malformed", extension.name));
        let row = (extension.insert)(tx, material);
        for field in extension.fields {
            let Some(json) = value.get(field.json) else {
                continue;
            };
            let (table, column_index) = column(tx, extension.table, field.column);
            let mut set = |column_index: u16, dynamic: Dynamic| {
                tx.set_dynamic(table, row, column_index, &dynamic)
                    .map_err(|_| invalid(field.json))
            };
            match field.kind {
                Number(_) | OptionalNumber => set(
                    column_index,
                    Dynamic::Float(json.as_f64().ok_or_else(|| invalid(field.json))?),
                )?,
                Color(_) => {
                    let channels = json
                        .as_array()
                        .filter(|c| c.len() == 3)
                        .and_then(|c| c.iter().map(|v| v.as_f64().map(Dynamic::Float)).collect())
                        .ok_or_else(|| invalid(field.json))?;
                    set(column_index, Dynamic::List(channels))?
                }
                Tex | NormalTexture(_) => {
                    let info: json::TextureInfo =
                        serde_json::from_value(json.clone()).map_err(|_| invalid(field.json))?;
                    set(column_index, texture_ref(&info)?.reflect())?;
                    if let (NormalTexture(scale), Some(value)) = (field.kind, info.scale) {
                        let (_, scale_index) = column(tx, extension.table, scale);
                        tx.set_dynamic(table, row, scale_index, &Dynamic::Float(value.into()))
                            .map_err(|_| invalid(field.json))?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Writes `material`'s extension rows into its `extensions`, returning the extensions written.
/// `texture_info` writes a texture reference as the core material's are written.
pub(crate) fn export(
    read: &impl Read,
    material: Handle<Material>,
    extensions: &mut json::Extensions,
    texture_info: &mut dyn FnMut(&TextureRef) -> Option<json::TextureInfo>,
) -> Vec<&'static str> {
    let mut written = Vec::new();
    for extension in EXTENSIONS {
        let (table, material_column) = column(read, extension.table, "material");
        let Some(row) = read.rows_of(table).find(|&row| {
            read.reflect(table, row, material_column).ok()
                == Some(Handle::<Material>::reflect(&material))
        }) else {
            continue;
        };
        let value = |name: &str| {
            let (_, index) = column(read, extension.table, name);
            read.reflect(table, row, index).unwrap_or_default()
        };
        let number = |dynamic: &Dynamic| match dynamic {
            Dynamic::Float(v) => Some(*v as f32),
            Dynamic::Int(v) => Some(*v as f32),
            _ => None,
        };
        let mut map = Map::new();
        for field in extension.fields {
            let dynamic = value(field.column);
            let json = match field.kind {
                Number(default) => number(&dynamic).filter(|&v| v != default).map(Value::from),
                OptionalNumber => number(&dynamic).map(Value::from),
                Color(default) => <[f32; 3]>::from_dynamic(&dynamic)
                    .ok()
                    .filter(|&c| c != default)
                    .map(|c| Value::from(c.to_vec())),
                Tex | NormalTexture(_) => Option::<TextureRef>::from_dynamic(&dynamic)
                    .ok()
                    .flatten()
                    .and_then(|t| texture_info(&t))
                    .map(|mut info| {
                        if let NormalTexture(scale) = field.kind {
                            info.scale = number(&value(scale)).filter(|&s| s != 1.0);
                        }
                        serde_json::to_value(info).expect("texture infos serialize")
                    }),
            };
            if let Some(json) = json {
                map.insert(field.json.to_owned(), json);
            }
        }
        extensions
            .get_or_insert_with(Map::new)
            .insert(extension.name.to_owned(), Value::Object(map));
        written.push(extension.name);
    }
    written
}

/// The extensions' texture fields that hold colour (sRGB); the others hold linear data.
const COLOR_TEXTURES: &[&str] = &[
    "specularColorTexture",
    "sheenColorTexture",
    "diffuseTransmissionColorTexture",
];

/// Every texture `material` shows, core slots and extensions', each with whether the slot holds
/// colour (sRGB) rather than linear data.
pub(crate) fn texture_uses(
    read: &impl Read,
    handle: Handle<Material>,
    material: &Material,
) -> Vec<(Handle<doc::Texture>, bool)> {
    let mut uses: Vec<_> = [
        (&material.base_color_texture, true),
        (&material.metallic_roughness_texture, false),
        (&material.normal_texture, false),
        (&material.occlusion_texture, false),
        (&material.emissive_texture, true),
    ]
    .into_iter()
    .filter_map(|(slot, srgb)| slot.as_ref().map(|t| (t.texture, srgb)))
    .collect();
    for extension in EXTENSIONS {
        if !read.schema().any(|t| t.name == extension.table) {
            continue;
        }
        let (table, material_column) = column(read, extension.table, "material");
        let Some(row) = read.rows_of(table).find(|&row| {
            read.reflect(table, row, material_column).ok() == Some(Handle::reflect(&handle))
        }) else {
            continue;
        };
        for field in extension.fields {
            if !matches!(field.kind, Tex | NormalTexture(_)) {
                continue;
            }
            let (_, index) = column(read, extension.table, field.column);
            let dynamic = read.reflect(table, row, index).unwrap_or_default();
            if let Ok(Some(texture)) = Option::<TextureRef>::from_dynamic(&dynamic) {
                uses.push((texture.texture, COLOR_TEXTURES.contains(&field.json)));
            }
        }
    }
    uses
}
