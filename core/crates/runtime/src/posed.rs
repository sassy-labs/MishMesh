//! The posed lookup (ADR-0018): a [`Read`] that shows animated properties at their pose. Node
//! transforms and morph weights have their own pose readers (`anim::posed_trs`); every other
//! property an animation pointer animates is overlaid here on the column it lives in, so display
//! code reads rows through `Posed` exactly as it reads the store.

use std::any::Any;
use std::collections::HashMap;
use std::sync::OnceLock;

use mishmesh_store::{
    Column, Dynamic, Handle, Read, Reflect, RowRef, StoreError, Table, TableId, Value, View,
};

use crate::anim::PropertyPose;

/// One posed column value: as reflected, and as the column's type once something reads it.
struct Overlay {
    value: Dynamic,
    typed: OnceLock<Box<dyn Any + Send + Sync>>,
}

/// `read` with the animation pointers' property poses applied.
pub struct Posed<'r, R: Read> {
    read: &'r R,
    overlays: HashMap<(TableId, RowRef, u16), Overlay>,
}

impl<'r, R: Read> Posed<'r, R> {
    pub fn new(read: &'r R) -> Self {
        let mut overlays: HashMap<(TableId, RowRef, u16), Overlay> = HashMap::new();
        if read.has_table::<PropertyPose>() {
            for row in read.rows::<PropertyPose>() {
                let Ok(pose) = read.get_row(row) else {
                    continue;
                };
                let Some(table) = read.table_named(&pose.table) else {
                    continue;
                };
                let Some(column) = read
                    .schema()
                    .find(|t| t.id == table)
                    .and_then(|t| t.columns.iter().position(|c| c.name() == pose.column))
                else {
                    continue;
                };
                let column = column as u16;
                let row = RowRef {
                    index: (pose.row >> 32) as u32,
                    generation: pose.row as u32,
                };
                let key = (table, row, column);
                let mut value = match overlays.remove(&key) {
                    Some(overlay) => overlay.value,
                    None => match read.reflect(table, row, column) {
                        Ok(value) => value,
                        Err(_) => continue,
                    },
                };
                if apply(&mut value, &pose.fields, &pose.value) {
                    overlays.insert(
                        key,
                        Overlay {
                            value,
                            typed: OnceLock::new(),
                        },
                    );
                }
            }
        }
        Self { read, overlays }
    }

    /// Whether any property is posed (so `Posed` reads exactly like the store when not).
    pub fn is_empty(&self) -> bool {
        self.overlays.is_empty()
    }
}

/// Sets the value at `fields` within `value` to `animated`, shaped like what's there. A texture
/// reference without a transform gets the default one first. False if the fields don't lead
/// anywhere (a perspective field of an orthographic camera, a texture reference that's unset).
fn apply(value: &mut Dynamic, fields: &[String], animated: &[f32]) -> bool {
    let Some((field, rest)) = fields.split_first() else {
        *value = leaf(value, animated);
        return true;
    };
    let Dynamic::Map(entries) = value else {
        return false;
    };
    let Some((_, inner)) = entries.iter_mut().find(|(name, _)| name == field) else {
        return false;
    };
    if field == "transform" && matches!(inner, Dynamic::None) {
        *inner = mishmesh_document::TextureTransform::default().reflect();
    }
    apply(inner, rest, animated)
}

fn leaf(old: &Dynamic, animated: &[f32]) -> Dynamic {
    let float = |i: usize| Dynamic::Float(f64::from(animated.get(i).copied().unwrap_or(0.0)));
    match old {
        // Booleans animate as unsigned bytes: anything but 0 is true.
        Dynamic::Bool(_) => Dynamic::Bool(animated.first().is_some_and(|&v| v != 0.0)),
        Dynamic::Int(_) => Dynamic::Int(animated.first().map_or(0, |&v| v as i64)),
        Dynamic::List(items) => Dynamic::List((0..items.len()).map(float).collect()),
        // A number, or an unset optional one.
        _ if animated.len() == 1 => float(0),
        _ => Dynamic::List((0..animated.len()).map(float).collect()),
    }
}

impl<R: Read> Read for Posed<'_, R> {
    fn view(&self) -> View<'_> {
        self.read.view()
    }

    fn get<T: Table, V: Value>(
        &self,
        column: Column<T, V>,
        handle: Handle<T>,
    ) -> Result<&V, StoreError> {
        if !self.overlays.is_empty()
            && let Some(overlay) =
                self.overlays
                    .get(&(self.table_id::<T>(), handle.row(), column.index()))
        {
            let typed = overlay
                .typed
                .get_or_init(|| Box::new(V::from_dynamic(&overlay.value).ok()));
            if let Some(Some(value)) = typed.downcast_ref::<Option<V>>() {
                return Ok(value);
            }
        }
        self.read.get(column, handle)
    }

    fn reflect(&self, table: TableId, row: RowRef, column: u16) -> Result<Dynamic, StoreError> {
        match self.overlays.get(&(table, row, column)) {
            Some(overlay) => Ok(overlay.value.clone()),
            None => self.read.reflect(table, row, column),
        }
    }
}
