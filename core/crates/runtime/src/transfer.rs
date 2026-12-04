//! Moving objects between documents: an asset dragged from one window, or one app, into another
//! (ADR-0026). The dragged object goes as a small glTF binary of its own, holding it and what it
//! needs (a material's textures, their images and samplers, its extensions; a mesh's primitives
//! and their materials), which the receiving document reads and copies in.
//!
//! [`package`] makes that binary; `object.receive` (`{"table", "data": base64}`) copies its object
//! into the document as one undo step. Copying works row by row: each row's values cloned (so bulk
//! data such as image bytes and vertex buffers comes along), with references followed and pointed
//! at the copies, and rows attached to a copied row (a
//! material's extensions, a mesh's primitives) copied along. Material variant mappings stay
//! behind: variants are the document's own.

use std::collections::{HashMap, HashSet};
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

pub(crate) fn packed(row: RowRef) -> u64 {
    u64::from(row.index) << 32 | u64::from(row.generation)
}

pub(crate) fn unpacked(id: u64) -> RowRef {
    RowRef {
        index: (id >> 32) as u32,
        generation: id as u32,
    }
}

fn store_error(error: mishmesh_store::StoreError) -> CommandError {
    CommandError::InvalidArguments(error.to_string())
}

/// Copies rows of one document into another, each once.
pub(crate) struct Copier<'a, R: Read> {
    pub(crate) from: &'a R,
    /// What each copied (table, row) became.
    pub(crate) copies: HashMap<(&'static str, RowRef), RowRef>,
    /// The nodes that may be copied, if not all: references to others are dropped, and so are
    /// skins with joints outside.
    pub(crate) nodes: Option<HashSet<RowRef>>,
    /// Whether an image, sampler, texture or material equal to one the document has is that
    /// one, and an animation the document's of the same name (pasting).
    pub(crate) reuse: bool,
    /// Attached tables not followed, besides [`LEFT_BEHIND`].
    pub(crate) skip_attached: &'static [&'static str],
    /// Rows of the document each (table, row) is equal to, as found.
    equal: HashMap<(&'static str, RowRef), Option<RowRef>>,
}

/// Tables whose rows are reused when equal (see [`Copier::reuse`]).
const REUSABLE: &[&str] = &["Image", "Sampler", "Texture", "Material"];

impl<'a, R: Read> Copier<'a, R> {
    pub(crate) fn new(from: &'a R) -> Self {
        Self {
            from,
            copies: HashMap::new(),
            nodes: None,
            reuse: false,
            skip_attached: &[],
            equal: HashMap::new(),
        }
    }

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

    /// Whether `node` may be copied.
    fn node_inside(&self, node: RowRef) -> bool {
        self.nodes.as_ref().is_none_or(|n| n.contains(&node))
    }

    /// Whether `skin`'s joints and skeleton may all be copied.
    fn skin_inside(&self, skin: RowRef) -> bool {
        if self.nodes.is_none() {
            return true;
        }
        let skin: Handle<doc::Skin> = Handle::from_row(skin);
        let skeleton = self
            .from
            .get(doc::Skin::SKELETON, skin)
            .ok()
            .copied()
            .flatten();
        skeleton.is_none_or(|n| self.node_inside(n.row()))
            && self.from.rows_by(doc::SkinJoint::SKIN, skin).all(|j| {
                self.from
                    .get(doc::SkinJoint::NODE, j)
                    .ok()
                    .copied()
                    .flatten()
                    .is_some_and(|n| self.node_inside(n.row()))
            })
    }

    /// A reflected value with its references pointed at copies (or dropped, for nodes outside
    /// [`Copier::nodes`] and skins reaching outside them).
    fn value(&mut self, to: &mut Transaction<'_>, value: Dynamic) -> Result<Dynamic, CommandError> {
        Ok(match value {
            Dynamic::Handle { table, id } => {
                let row = unpacked(id);
                if (table == "Node" && !self.node_inside(row))
                    || (table == "Skin" && !self.skin_inside(row))
                {
                    Dynamic::None
                } else {
                    Dynamic::Handle {
                        table,
                        id: packed(self.copy(to, table, row)?),
                    }
                }
            }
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
    /// if there's none yet, or the document's equal row when reusing.
    pub(crate) fn copy(
        &mut self,
        to: &mut Transaction<'_>,
        table: &'static str,
        row: RowRef,
    ) -> Result<RowRef, CommandError> {
        if let Some(&copy) = self.copies.get(&(table, row)) {
            return Ok(copy);
        }
        if self.reuse {
            let existing = if table == "Animation" {
                self.same_named_animation(to, row)
            } else if REUSABLE.contains(&table) {
                self.equal_row(to, table, row)
            } else {
                None
            };
            if let Some(existing) = existing {
                self.copies.insert((table, row), existing);
                return Ok(existing);
            }
        }
        let stale = || CommandError::Stale("that object no longer exists".into());
        let id = to
            .table_named(table)
            .ok_or_else(|| CommandError::InvalidArguments(format!("no table {table} here")))?;
        let from_id = self
            .from
            .table_named(table)
            .ok_or_else(|| CommandError::InvalidArguments(format!("no table {table}")))?;
        // The row as it is (so bulk data comes along), with references fixed below.
        let copy = match to.copy_row_from(self.from, from_id, row) {
            Ok(copy) => copy,
            Err(mishmesh_store::StoreError::StaleHandle { .. }) => return Err(stale()),
            // A table defined differently in the two (Python's): column by column.
            Err(_) => {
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
        // Rows attached to it: a material's extensions, a mesh's primitives, a node's light.
        for (other, rows) in self.attached(table, row) {
            for attached in rows {
                self.copy(to, other, attached)?;
            }
        }
        Ok(copy)
    }

    /// The rows of `from` attached to `row` of `table` that are followed, by table.
    fn attached(&self, table: &str, row: RowRef) -> Vec<(&'static str, Vec<RowRef>)> {
        self.from
            .schema()
            .filter(|t| {
                t.class == TableClass::Authored
                    && !LEFT_BEHIND.contains(&t.name)
                    && !self.skip_attached.contains(&t.name)
            })
            .map(|t| {
                (
                    t.name,
                    crate::inspector::attached_rows(self.from, &t, table, row),
                )
            })
            .filter(|(_, rows)| !rows.is_empty())
            .collect()
    }

    /// The document's animation named as `row` of `from`'s, if it has one.
    fn same_named_animation(&self, to: &Transaction<'_>, row: RowRef) -> Option<RowRef> {
        let name = self
            .from
            .get(doc::Animation::NAME, Handle::from_row(row))
            .ok()?
            .clone()?;
        to.rows::<doc::Animation>()
            .find(|&a| to.get(doc::Animation::NAME, a).ok() == Some(&Some(name.clone())))
            .map(|a| a.row())
    }

    /// A row of the document equal to `row` of `table` of `from`: the same values, references
    /// to equal rows, and equal attached rows.
    fn equal_row(
        &mut self,
        to: &Transaction<'_>,
        table: &'static str,
        row: RowRef,
    ) -> Option<RowRef> {
        if let Some(&found) = self.equal.get(&(table, row)) {
            return found;
        }
        // Not equal while being compared (a reference back to it).
        self.equal.insert((table, row), None);
        let id = to.table_named(table)?;
        let candidates: Vec<RowRef> = to.rows_of(id).collect();
        let found = candidates
            .into_iter()
            .find(|&candidate| self.rows_equal(to, table, row, candidate, false));
        self.equal.insert((table, row), found);
        found
    }

    /// Whether `row` of `from`'s `table` equals `candidate` of the document's, column by column
    /// (from the second on if `owned`: the first names the owner), with attached rows.
    fn rows_equal(
        &mut self,
        to: &Transaction<'_>,
        table: &'static str,
        row: RowRef,
        candidate: RowRef,
        owned: bool,
    ) -> bool {
        let (Some(from_id), Some(to_id)) = (self.from.table_named(table), to.table_named(table))
        else {
            return false;
        };
        let columns = self
            .from
            .schema()
            .find(|t| t.id == from_id)
            .map_or(0, |t| t.columns.len()) as u16;
        for column in u16::from(owned)..columns {
            let (Ok(ours), Ok(theirs)) = (
                self.from.reflect(from_id, row, column),
                to.reflect(to_id, candidate, column),
            ) else {
                return false;
            };
            let equal = match &ours {
                Dynamic::Data { .. } if table == "Image" => {
                    self.from.get(doc::Image::DATA, Handle::from_row(row)).ok()
                        == to.get(doc::Image::DATA, Handle::from_row(candidate)).ok()
                }
                Dynamic::Data { .. } => false,
                _ if has_handle(&ours) => self
                    .mapped_equal(to, &ours)
                    .is_some_and(|mapped| mapped == theirs),
                _ => ours == theirs,
            };
            if !equal {
                return false;
            }
        }
        // Attached rows: as many of each kind, each equal to one of the candidate's.
        let from = self.from;
        let kinds: Vec<_> = to
            .schema()
            .filter(|t| t.class == TableClass::Authored && !LEFT_BEHIND.contains(&t.name))
            .collect();
        for info in kinds {
            let theirs = crate::inspector::attached_rows(to, &info, table, candidate);
            let ours = from
                .schema()
                .find(|t| t.name == info.name)
                .map(|t| crate::inspector::attached_rows(from, &t, table, row))
                .unwrap_or_default();
            if ours.len() != theirs.len()
                || !ours.iter().all(|&a| {
                    theirs
                        .iter()
                        .any(|&b| self.rows_equal(to, info.name, a, b, true))
                })
            {
                return false;
            }
        }
        true
    }

    /// `value` with its references pointed at the document's equal rows; `None` if one has
    /// none.
    fn mapped_equal(&mut self, to: &Transaction<'_>, value: &Dynamic) -> Option<Dynamic> {
        Some(match value {
            Dynamic::Handle { table, id } => {
                let found = if REUSABLE.contains(table) {
                    self.equal_row(to, table, unpacked(*id))?
                } else {
                    return None;
                };
                Dynamic::Handle {
                    table,
                    id: packed(found),
                }
            }
            Dynamic::List(items) => Dynamic::List(
                items
                    .iter()
                    .map(|i| self.mapped_equal(to, i))
                    .collect::<Option<_>>()?,
            ),
            Dynamic::Map(entries) => Dynamic::Map(
                entries
                    .iter()
                    .map(|(k, v)| Some((k.clone(), self.mapped_equal(to, v)?)))
                    .collect::<Option<_>>()?,
            ),
            other => other.clone(),
        })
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
    Copier::new(from).copy(to, table, row)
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
