//! The glTF extensions a document uses, as the document's properties list them, and removing one
//! (ADR-0035).
//!
//! Command: `document.remove_extension` (`{"extension": "KHR_lights_punctual"}`).

use mishmesh_store::{Read, Transaction};
use serde_json::{Value, json};

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};

/// What removing a supported extension does to the document, for the remove button's tooltip.
pub fn removal_effect(name: &str) -> &'static str {
    match name {
        "KHR_texture_transform" => "Texture references lose their offset, rotation and scale.",
        "KHR_texture_basisu" => "Nothing in the document: KTX2 is an export option.",
        "EXT_texture_webp" => {
            "Textures with only a WebP image keep it as their image, converted to PNG; \
             WebP images textures don't need go."
        }
        "KHR_lights_punctual" => "Deletes every light.",
        "EXT_mesh_gpu_instancing" => "Instanced nodes draw their mesh once.",
        "KHR_materials_variants" => "Deletes the material variants and their mappings.",
        "KHR_node_visibility" => "Every node shows.",
        "KHR_node_selectability" | "KHR_node_hoverability" => "Every node is interactive again.",
        "KHR_xmp_json_ld" => "Deletes the XMP metadata.",
        "KHR_gaussian_splatting" => "Splat primitives become plain points.",
        "KHR_animation_pointer" => {
            "Deletes the animation channels that animate through pointers, and animations left \
             without channels."
        }
        "KHR_implicit_shapes" => {
            "Deletes the shapes, and the colliders and triggers they give geometry to."
        }
        "KHR_physics_rigid_bodies" => {
            "Deletes rigid bodies, colliders, triggers, joints and physics materials."
        }
        "KHR_mesh_quantization" => "Quantized vertex data is stored as floats: larger, unchanged.",
        name if name.starts_with("KHR_materials_") => {
            "Deletes the extension from every material that has it."
        }
        _ => "Deletes its data from every object that carries it.",
    }
}

/// The document's extensions section, for the asset's inspector.
pub(crate) fn section(read: &impl Read, row: u64) -> Value {
    let extensions: Vec<Value> = mishmesh_gltf::extensions_in_use(read)
        .into_iter()
        .map(|e| {
            json!({
                "name": e.name,
                "required": e.required,
                "supported": e.supported,
                "effect": if e.supported {
                    removal_effect(&e.name)
                } else {
                    "Kept as it came: MishMesh doesn't implement it. Deletes it from every object \
                     that carries it."
                },
            })
        })
        .collect();
    json!({
        "kind": "extensions",
        "title": "Extensions",
        "table": "Asset",
        "row": row,
        "extensions": extensions,
    })
}

struct RemoveExtension;

impl Command for RemoveExtension {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "document.remove_extension",
            label: "Remove Extension",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let name = args
            .get("extension")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CommandError::InvalidArguments("`extension` must be an extension name".into())
            })?;
        if mishmesh_gltf::is_own_extension(name) {
            return Err(CommandError::InvalidArguments(format!(
                "{name} is how MishMesh saves its own data"
            )));
        }
        let removed = mishmesh_gltf::remove_extension(tx, name)
            .map_err(|e| CommandError::Stale(e.to_string()))?;
        if removed {
            Ok(())
        } else {
            Err(CommandError::InvalidArguments(format!(
                "the document doesn't use {name}"
            )))
        }
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(RemoveExtension);
}
