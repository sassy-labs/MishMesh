//! File → Import (ADR-0043): a file's model, materials or XMP metadata into the open document,
//! each as one undo step. Images come in through `object.new` (a texture with its image).
//!
//! - `import.model` (`{"data": base64 glTF binary}`) adds the default scene's roots to the shown
//!   scene as Paste does (ADR-0042): with what they need, equal assets reused, animation channels
//!   joining animations of the same name, taken names numbered; they become the selection.
//! - `import.materials` (`{"data": base64 glTF binary}`) copies every material of the file, with
//!   its textures, images and samplers; equal ones are reused, new ones with a taken name get
//!   Blender's numbering.
//! - `import.xmp` (`{"packet": {JSON-LD object with "@context"}}`) adds a `KHR_xmp_json_ld`
//!   packet, which becomes the document's own if it has none.
//!
//! A `.gltf` with files of its own goes to the commands packed into one binary ([`package_file`]).

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use mishmesh_document::{Asset, AssetXmp, Material, XmpPacket};
use mishmesh_store::{Handle, Read, RowRef, Transaction};
use serde_json::Value;

use crate::clipboard::{add_scene, number_copies, open_package};
use crate::command::{Command, CommandError, CommandInfo, Context, Registry};
use crate::duplicate::names;
use crate::transfer::Copier;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(ImportModel);
    registry.register(ImportMaterials);
    registry.register(ImportXmp);
}

/// A `.gltf` or `.glb` file, with the files it references, as one glTF binary for
/// `import.model` and `import.materials`.
pub fn package_file(path: &Path) -> Result<Vec<u8>, String> {
    Ok(crate::files::open(path)?.export_glb())
}

fn package_arg(args: &Value) -> Result<crate::Document, CommandError> {
    let bytes = args
        .get("data")
        .and_then(Value::as_str)
        .and_then(mishmesh_gltf::base64_decode)
        .ok_or_else(|| CommandError::InvalidArguments("`data` must be base64".into()))?;
    open_package(&bytes)
}

/// Adds a file's default scene: `{"data": base64 glTF binary}`.
struct ImportModel;

impl Command for ImportModel {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "import.model",
            label: "Import Model",
            menu: None,
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let package = package_arg(args)?;
        add_scene(tx, context, package.store())
    }
}

/// Copies every material of a file: `{"data": base64 glTF binary}`.
struct ImportMaterials;

impl Command for ImportMaterials {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "import.materials",
            label: "Import Materials",
            menu: None,
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let package = package_arg(args)?;
        let from = package.store();
        let materials: Vec<Handle<Material>> = from.rows::<Material>().collect();
        if materials.is_empty() {
            return Err(CommandError::InvalidArguments(
                "the file has no materials".into(),
            ));
        }
        let before: HashSet<Handle<Material>> = tx.rows::<Material>().collect();
        let taken = names(tx, Material::NAME);
        let mut copier = Copier::new(from);
        copier.nodes = Some(HashSet::new());
        copier.reuse = true;
        for material in materials {
            copier.copy(tx, "Material", material.row())?;
        }
        // Only new materials are renamed; reused ones are the document's.
        let mut copies: Vec<((&'static str, RowRef), RowRef)> = copier
            .copies
            .iter()
            .filter(|&(&(table, _), &copy)| {
                table == "Material" && !before.contains(&Handle::<Material>::from_row(copy))
            })
            .map(|(&k, &v)| (k, v))
            .collect();
        copies.sort_by_key(|&((table, row), _)| (table, row.index));
        number_copies(tx, Material::NAME, "Material", &copies, taken)
    }
}

/// Adds an XMP metadata packet: `{"packet": {"@context": …, …}}`.
struct ImportXmp;

impl Command for ImportXmp {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "import.xmp",
            label: "Import XMP Metadata",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let packet = args
            .get("packet")
            .filter(|p| p.get("@context").is_some_and(Value::is_object))
            .ok_or_else(|| {
                CommandError::InvalidArguments(
                    "an XMP packet is a JSON-LD object with an `@context` object".into(),
                )
            })?;
        let packet = tx.insert_row(XmpPacket {
            packet: Some(Arc::new(packet.clone())),
        });
        let asset = tx.rows::<Asset>().next();
        let has_own = tx.rows::<AssetXmp>().any(|r| {
            tx.get(AssetXmp::PACKET, r)
                .is_ok_and(|p| p.is_some_and(|p| tx.contains(p)))
        });
        if let Some(asset) = asset
            && !has_own
        {
            let existing: Vec<Handle<AssetXmp>> = tx.rows_by(AssetXmp::OWNER, asset).collect();
            match existing.first() {
                Some(&row) => tx.set(AssetXmp::PACKET, row, Some(packet))?,
                None => {
                    tx.insert_row(AssetXmp {
                        owner: Some(asset),
                        packet: Some(packet),
                    });
                }
            }
        }
        Ok(())
    }
}
