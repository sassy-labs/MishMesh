//! Moving objects between documents: an asset dragged from one window, or one app, into another
//! (ADR-0026). The dragged object goes as a small glTF binary of its own, holding it and what it
//! needs (a material's textures, their images and samplers, its extensions; a mesh's primitives
//! and their materials), which the receiving document reads and copies in.
//!
//! [`package`] makes that binary; `object.receive` (`{"table", "data": base64}`) copies its object
//! into the document as one undo step. Copying works table by table: typed for the document's
//! tables holding bulk data (images, meshes and their primitives), column by column for the rest,
//! with references followed and pointed at the copies, and rows attached to a copied row (a
//! material's extensions, a mesh's primitives) copied along. Material variant mappings stay
//! behind: variants are the document's own.

use std::collections::HashMap;
use std::sync::Arc;

use mishmesh_document as doc;
use mishmesh_store::{Dynamic, Handle, Read, RowRef, TableClass, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};
use crate::document::Document;

/// Tables an object can be dragged as.
pub const TRANSFERABLE: &[&str] = &[
    "Image", "Texture", "Sampler", "Material", "Mesh", "Camera", "Light",
];

/// Attached tables that stay behind.
const LEFT_BEHIND: &[&str] = &["VariantMapping"];

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Receive);
}

fn packed(row: RowRef) -> u64 {
    u64::from(row.index) << 32 | u64::from(row.generation)
}

fn unpacked(id: u64) -> RowRef {
    RowRef {
        index: (id >> 32) as u32,
        generation: id as u32,
    }
}

fn store_error(error: mishmesh_store::StoreError) -> CommandError {
    CommandError::InvalidArguments(error.to_string())
}

/// Copies rows of one document into another, each once.
struct Copier<'a, R: Read> {
    from: &'a R,
    copies: HashMap<(&'static str, RowRef), RowRef>,
}

impl<R: Read> Copier<'_, R> {
    fn handle<T>(
        &mut self,
        to: &mut Transaction<'_>,
        table: &'static str,
        handle: Handle<T>,
    ) -> Result<Handle<T>, CommandError> {
        Ok(Handle::from_row(self.copy(to, table, handle.row())?))
    }

    fn option<T>(
        &mut self,
        to: &mut Transaction<'_>,
        table: &'static str,
        handle: Option<Handle<T>>,
    ) -> Result<Option<Handle<T>>, CommandError> {
        handle.map(|h| self.handle(to, table, h)).transpose()
    }

    /// A reflected value with its references pointed at copies.
    fn value(&mut self, to: &mut Transaction<'_>, value: Dynamic) -> Result<Dynamic, CommandError> {
        Ok(match value {
            Dynamic::Handle { table, id } => Dynamic::Handle {
                table,
                id: packed(self.copy(to, table, unpacked(id))?),
            },
            Dynamic::List(items) => Dynamic::List(
                items
                    .into_iter()
                    .map(|item| self.value(to, item))
                    .collect::<Result<_, _>>()?,
            ),
            Dynamic::Map(entries) => Dynamic::Map(
                entries
                    .into_iter()
                    .map(|(k, v)| Ok((k, self.value(to, v)?)))
                    .collect::<Result<_, CommandError>>()?,
            ),
            other => other,
        })
    }

    /// The copy of `row` of `table`, made (with what it references and what's attached to it)
    /// if there's none yet.
    fn copy(
        &mut self,
        to: &mut Transaction<'_>,
        table: &'static str,
        row: RowRef,
    ) -> Result<RowRef, CommandError> {
        if let Some(&copy) = self.copies.get(&(table, row)) {
            return Ok(copy);
        }
        let stale = || CommandError::Stale("that object no longer exists".into());
        let id = to
            .table_named(table)
            .ok_or_else(|| CommandError::InvalidArguments(format!("no table {table} here")))?;
        // The row as it is (typed, so bulk data comes along), with references fixed below.
        macro_rules! typed {
            ($($t:ident),*) => {
                match table {
                    $(stringify!($t) => Some(
                        to.insert_row(self.from.get_row(Handle::<doc::$t>::from_row(row)).map_err(|_| stale())?).row()
                    ),)*
                    _ => None,
                }
            };
        }
        let typed = typed!(
            Mesh,
            Primitive,
            Material,
            Light,
            Camera,
            Texture,
            Sampler,
            Image,
            MaterialIor,
            MaterialSpecular,
            MaterialClearcoat,
            MaterialSheen,
            MaterialTransmission,
            MaterialVolume,
            MaterialIridescence,
            MaterialAnisotropy,
            MaterialDispersion,
            MaterialDiffuseTransmission,
            MaterialEmissiveStrength,
            MaterialUnlit,
            PrimitiveSplats,
            TextureWebp,
            MaterialVariant
        );
        let copy = match typed {
            Some(copy) => copy,
            // A table the document doesn't define (Python's): column by column.
            None => {
                let info = self
                    .from
                    .schema()
                    .find(|t| t.name == table)
                    .ok_or_else(|| CommandError::InvalidArguments(format!("no table {table}")))?;
                let copy = to.insert_dynamic(id).map_err(store_error)?;
                for column in 0..info.columns.len() as u16 {
                    let value = self
                        .from
                        .reflect(info.id, row, column)
                        .map_err(|_| stale())?;
                    if !matches!(value, Dynamic::Data { .. }) {
                        to.set_dynamic(id, copy, column, &value)
                            .map_err(store_error)?;
                    }
                }
                copy
            }
        };
        self.copies.insert((table, row), copy);
        // References point at copies: columns (a primitive's material, a texture slot's texture)
        // through reflection, and a polygon form's material slots by hand.
        let columns = to
            .schema()
            .find(|t| t.id == id)
            .map_or(0, |t| t.columns.len());
        for column in 0..columns as u16 {
            let value = to.reflect(id, copy, column).map_err(store_error)?;
            if has_handle(&value) {
                let value = self.value(to, value)?;
                to.set_dynamic(id, copy, column, &value)
                    .map_err(store_error)?;
            }
        }
        if table == "Mesh" {
            let mesh: Handle<doc::Mesh> = Handle::from_row(copy);
            if let Some(polygons) = to
                .get(doc::Mesh::POLYGONS, mesh)
                .map_err(store_error)?
                .clone()
            {
                let mut editable = (*polygons.0).clone();
                for slot in &mut editable.slots {
                    slot.material = self.option(to, "Material", slot.material)?;
                }
                to.set(
                    doc::Mesh::POLYGONS,
                    mesh,
                    Some(doc::Polygons(Arc::new(editable))),
                )
                .map_err(store_error)?;
            }
        }
        self.copies.insert((table, row), copy);
        // Rows attached to it: a material's extensions, a mesh's primitives.
        let attached: Vec<(&'static str, Vec<RowRef>)> = self
            .from
            .schema()
            .filter(|t| t.class == TableClass::Authored && !LEFT_BEHIND.contains(&t.name))
            .map(|t| {
                (
                    t.name,
                    crate::inspector::attached_rows(self.from, &t, table, row),
                )
            })
            .filter(|(_, rows)| !rows.is_empty())
            .collect();
        for (other, rows) in attached {
            for attached in rows {
                self.copy(to, other, attached)?;
            }
        }
        Ok(copy)
    }
}

fn has_handle(value: &Dynamic) -> bool {
    match value {
        Dynamic::Handle { .. } => true,
        Dynamic::List(items) => items.iter().any(has_handle),
        Dynamic::Map(entries) => entries.iter().any(|(_, v)| has_handle(v)),
        _ => false,
    }
}

/// Copies `row` of `table` of `from` (with what it needs) into `to`, returning the copy.
pub fn copy_into(
    from: &impl Read,
    to: &mut Transaction<'_>,
    table: &str,
    row: RowRef,
) -> Result<RowRef, CommandError> {
    let table = TRANSFERABLE.iter().find(|&&t| t == table).ok_or_else(|| {
        CommandError::InvalidArguments(format!("a {table} can't be moved to another document"))
    })?;
    Copier {
        from,
        copies: HashMap::new(),
    }
    .copy(to, table, row)
}

/// A glTF binary holding `row` (packed) of `table` and what it needs, for another document to
/// receive; `None` if it can't go (a scene, a node, a row that's gone).
pub fn package(from: &impl Read, table: &str, row: u64) -> Option<Vec<u8>> {
    let mut document = Document::new();
    let copied =
        document.with_transaction("Package", |tx| copy_into(from, tx, table, unpacked(row)));
    copied.ok()?;
    Some(document.export_glb())
}

/// Copies the object a package holds into the document: `{"table", "data": base64 glTF binary}`.
/// The package's one row of that table is the object.
struct Receive;

impl Command for Receive {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "object.receive",
            label: "Drop from Another Document",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let table = args
            .get("table")
            .and_then(Value::as_str)
            .ok_or_else(|| CommandError::InvalidArguments("`table` must be a name".into()))?;
        let bytes = args
            .get("data")
            .and_then(Value::as_str)
            .and_then(mishmesh_gltf::base64_decode)
            .ok_or_else(|| CommandError::InvalidArguments("`data` must be base64".into()))?;
        let package = Document::open(&bytes, &mut |_| Err("a package holds everything".into()))
            .map_err(|e| CommandError::InvalidArguments(format!("not a package: {e}")))?;
        let from = package.store();
        let id = from
            .table_named(table)
            .ok_or_else(|| CommandError::InvalidArguments(format!("no table {table}")))?;
        let row = from
            .rows_of(id)
            .next()
            .ok_or_else(|| CommandError::InvalidArguments(format!("the package has no {table}")))?;
        copy_into(from, tx, table, row)?;
        Ok(())
    }
}
