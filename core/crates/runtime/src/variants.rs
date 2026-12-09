//! Material variants (`KHR_materials_variants`): which one the viewports show, and which
//! material each of a mesh's primitives shows in each one.
//!
//! The shown variant is viewing state, like the playback time: switching isn't undoable, doesn't
//! modify the file and isn't saved, and files open showing their default materials. Mapping a
//! primitive to a material in a variant (`variant.map`) is an edit, listed per mesh in the
//! inspector's Material Variants section ([`section`]), where `variant.remove` deletes one.

use mishmesh_document::{Material, MaterialVariant, Mesh, Primitive, VariantMapping};
use mishmesh_store::{Handle, Read, Table, Transaction};
use serde_json::{Value, json};

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};

/// The shown variant. At most one row; none (or no variant in it) shows the default materials.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct ShownVariant {
    #[index]
    pub variant: Option<Handle<MaterialVariant>>,
}

/// The variant the viewports show, if any.
pub fn shown_variant(read: &impl Read) -> Option<Handle<MaterialVariant>> {
    if !read.has_table::<ShownVariant>() {
        return None;
    }
    let row = read.rows::<ShownVariant>().next()?;
    read.get(ShownVariant::VARIANT, row)
        .ok()
        .copied()
        .flatten()
        .filter(|&variant| read.contains(variant))
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(ShowVariant);
    registry.register(MapVariant);
    registry.register(RemoveVariant);
}

/// Removes a material variant and every primitive's mapping to it: `{"variant": <packed id>}`.
/// If the viewports showed it, they show the default materials again.
struct RemoveVariant;

impl Command for RemoveVariant {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "variant.remove",
            label: "Remove Material Variant",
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
        let variant: Handle<MaterialVariant> = handle_arg(args, "variant")?;
        if !tx.contains(variant) {
            return Err(CommandError::Stale("that variant no longer exists".into()));
        }
        if tx.has_table::<VariantMapping>() {
            let mappings: Vec<_> = tx.rows_by(VariantMapping::VARIANT, variant).collect();
            for row in mappings {
                tx.delete(row)?;
            }
        }
        if tx.has_table::<ShownVariant>() {
            let shown: Vec<_> = tx.rows_by(ShownVariant::VARIANT, variant).collect();
            for row in shown {
                tx.set(ShownVariant::VARIANT, row, None)?;
            }
        }
        tx.delete(variant)?;
        Ok(())
    }
}

/// The inspector's Material Variants section for `mesh`: every variant of the document, each
/// with the material it gives each of the mesh's primitives (`null` where it keeps the
/// primitive's own), and the primitives with their own materials:
///
/// ```json
/// {"kind": "variants", "table": "Mesh", "row": id, "title": "Material Variants",
///  "variants": [{"id", "name", "shown", "materials": [{"$table": "Material", "$id"} | null]}],
///  "primitives": [{"index", "title", "material": {...} | null, "material_name"}]}
/// ```
pub fn section(read: &impl Read, mesh: Handle<Mesh>) -> Value {
    let reference = |material: Option<Handle<Material>>| match material {
        Some(material) => json!({ "$table": "Material", "$id": packed(material) }),
        None => Value::Null,
    };
    let primitives: Vec<_> = read
        .rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER)
        .into_iter()
        .map(|primitive| {
            read.get(Primitive::MATERIAL, primitive)
                .ok()
                .copied()
                .flatten()
        })
        .collect();
    let shown = shown_variant(read);
    let variants: Vec<Value> = read
        .rows::<MaterialVariant>()
        .enumerate()
        .map(|(index, variant)| {
            let materials: Vec<Value> = (0..primitives.len() as u32)
                .map(|primitive| {
                    reference(mishmesh_document::variant_material(
                        read, mesh, primitive, variant,
                    ))
                })
                .collect();
            json!({
                "id": packed(variant),
                "name": read
                    .get(MaterialVariant::NAME, variant)
                    .ok()
                    .cloned()
                    .flatten()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("Variant {index}")),
                "shown": shown == Some(variant),
                "materials": materials,
            })
        })
        .collect();
    let primitives: Vec<Value> = primitives
        .into_iter()
        .enumerate()
        .map(|(index, material)| {
            json!({
                "index": index,
                "title": format!("Primitive {index}"),
                "material": reference(material),
                "material_name": material.map(|m| {
                    crate::inspector::name(read, "Material", m.row())
                        .unwrap_or_else(|| "Material".to_owned())
                }),
            })
        })
        .collect();
    json!({
        "kind": "variants",
        "table": "Mesh",
        "row": packed(mesh),
        "title": "Material Variants",
        "variants": variants,
        "primitives": primitives,
    })
}

fn packed<T>(handle: Handle<T>) -> u64 {
    let row = handle.row();
    u64::from(row.index) << 32 | u64::from(row.generation)
}

/// Sets the material a primitive shows in a variant:
/// `{"mesh", "primitive": <index>, "variant", "material": <id> | null}`; `null` removes the
/// mapping, so the primitive keeps its own material in that variant.
struct MapVariant;

impl Command for MapVariant {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "variant.map",
            label: "Map Material Variant",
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
        let mesh: Handle<Mesh> = handle_arg(args, "mesh")?;
        let variant: Handle<MaterialVariant> = handle_arg(args, "variant")?;
        let primitive = args
            .get("primitive")
            .and_then(Value::as_u64)
            .ok_or_else(|| CommandError::InvalidArguments("`primitive` must be an index".into()))?
            as u32;
        let material = match args.get("material") {
            None | Some(Value::Null) => None,
            Some(_) => Some(handle_arg::<Material>(args, "material")?),
        };
        if !tx.contains(mesh) || !tx.contains(variant) || material.is_some_and(|m| !tx.contains(m))
        {
            return Err(CommandError::Stale("that object no longer exists".into()));
        }
        let count = tx.rows_by(Primitive::MESH, mesh).count() as u32;
        if primitive >= count {
            return Err(CommandError::InvalidArguments(format!(
                "the mesh has {count} primitives"
            )));
        }
        let existing: Vec<_> = if tx.has_table::<VariantMapping>() {
            tx.rows_by(VariantMapping::VARIANT, variant)
                .filter(|&row| {
                    tx.get_row::<VariantMapping>(row)
                        .is_ok_and(|m| m.mesh == Some(mesh) && m.primitive == primitive)
                })
                .collect()
        } else {
            Vec::new()
        };
        match (material, existing.split_first()) {
            (Some(material), Some((&first, rest))) => {
                tx.set(VariantMapping::MATERIAL, first, Some(material))?;
                for &row in rest {
                    tx.delete(row)?;
                }
            }
            (Some(material), None) => {
                tx.insert_row(VariantMapping {
                    mesh: Some(mesh),
                    primitive,
                    variant: Some(variant),
                    material: Some(material),
                    name: None,
                });
            }
            (None, _) => {
                for &row in &existing {
                    tx.delete(row)?;
                }
            }
        }
        Ok(())
    }
}

/// Shows a material variant: `{"variant": <packed id>}`, or `null` for the default materials.
struct ShowVariant;

impl Command for ShowVariant {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "variant.show",
            label: "Show Variant",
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
        let variant = match args.get("variant") {
            None | Some(Value::Null) => None,
            Some(_) => {
                let variant: Handle<MaterialVariant> = handle_arg(args, "variant")?;
                if !tx.contains(variant) {
                    return Err(CommandError::Stale("that variant no longer exists".into()));
                }
                Some(variant)
            }
        };
        let existing = tx.rows::<ShownVariant>().next();
        let row = existing.unwrap_or_else(|| tx.insert_row(ShownVariant::default()));
        tx.set(ShownVariant::VARIANT, row, variant)?;
        Ok(())
    }
}
