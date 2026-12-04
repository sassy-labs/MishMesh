use std::any::Any;
use std::sync::Arc;

use crate::handle::Revision;
use crate::reflect::{Dynamic, ReflectError};
use crate::schema::Value;

/// One column: fixed-size chunks behind `Arc`, copied on first write while something else (a
/// snapshot, an undo record) still shares them. Each chunk is stamped with the revision of its
/// last write, so bulk consumers can find what changed without reading the journal row by row.
#[derive(Clone)]
pub(crate) struct ColumnData<V> {
    chunk_rows: u32,
    chunks: Vec<Arc<Vec<V>>>,
    stamps: Vec<Revision>,
}

impl<V: Value> ColumnData<V> {
    pub(crate) fn new(chunk_rows: u32) -> Self {
        Self {
            chunk_rows,
            chunks: Vec::new(),
            stamps: Vec::new(),
        }
    }

    fn locate(&self, index: u32) -> (usize, usize) {
        (
            (index / self.chunk_rows) as usize,
            (index % self.chunk_rows) as usize,
        )
    }

    pub(crate) fn get(&self, index: u32) -> &V {
        let (chunk, offset) = self.locate(index);
        &self.chunks[chunk][offset]
    }

    /// Mutable access to one value. Copies its chunk first if anything else shares it.
    pub(crate) fn get_mut(&mut self, index: u32, revision: Revision) -> &mut V {
        let (chunk, offset) = self.locate(index);
        self.stamps[chunk] = revision;
        &mut Arc::make_mut(&mut self.chunks[chunk])[offset]
    }

    /// Adds default-filled chunks until `slots` rows fit.
    pub(crate) fn grow_to(&mut self, slots: u32, revision: Revision) {
        while (self.chunks.len() as u64) * u64::from(self.chunk_rows) < u64::from(slots) {
            self.chunks
                .push(Arc::new(vec![V::default(); self.chunk_rows as usize]));
            self.stamps.push(revision);
        }
    }

    /// Stamps every chunk not shared with `current` with `revision`. Used when an older state is
    /// restored, so the restored chunks count as changed now.
    pub(crate) fn stamp_changed_from(&mut self, current: &Self, revision: Revision) {
        for (index, chunk) in self.chunks.iter().enumerate() {
            if current
                .chunks
                .get(index)
                .is_none_or(|other| !Arc::ptr_eq(chunk, other))
            {
                self.stamps[index] = revision;
            }
        }
    }

    pub(crate) fn stamps(&self) -> &[Revision] {
        &self.stamps
    }
}

/// A column with its value type erased, so a table can hold columns of different types.
pub(crate) trait ErasedColumn: Send + Sync {
    fn clone_box(&self) -> Box<dyn ErasedColumn>;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn grow_to(&mut self, slots: u32, revision: Revision);
    /// Writes the default value into a row, for a reused slot.
    fn reset(&mut self, index: u32, revision: Revision);
    /// See [`ColumnData::stamp_changed_from`]. `current` must be the same column.
    fn stamp_changed_from(&mut self, current: &dyn ErasedColumn, revision: Revision);
    fn stamps(&self) -> &[Revision];
    fn reflect(&self, index: u32) -> Dynamic;
    /// Copies the value in row `from` into row `to`.
    fn copy_value(&mut self, from: u32, to: u32, revision: Revision);
    /// Copies the value in row `from` of `other`, a column of another store, into row `to`;
    /// false if `other` holds another type.
    fn copy_value_from(
        &mut self,
        other: &dyn ErasedColumn,
        from: u32,
        to: u32,
        revision: Revision,
    ) -> bool;
    /// Sets a value from a dynamic one, if the column's type allows it.
    fn set_dynamic(
        &mut self,
        index: u32,
        revision: Revision,
        value: &Dynamic,
    ) -> Result<(), ReflectError>;
}

impl<V: Value> ErasedColumn for ColumnData<V> {
    fn clone_box(&self) -> Box<dyn ErasedColumn> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn grow_to(&mut self, slots: u32, revision: Revision) {
        ColumnData::grow_to(self, slots, revision);
    }

    fn reset(&mut self, index: u32, revision: Revision) {
        *self.get_mut(index, revision) = V::default();
    }

    fn stamp_changed_from(&mut self, current: &dyn ErasedColumn, revision: Revision) {
        let current = current
            .as_any()
            .downcast_ref::<Self>()
            .expect("restored column has the same type as the current one");
        ColumnData::stamp_changed_from(self, current, revision);
    }

    fn stamps(&self) -> &[Revision] {
        ColumnData::stamps(self)
    }

    fn reflect(&self, index: u32) -> Dynamic {
        self.get(index).reflect()
    }

    fn copy_value(&mut self, from: u32, to: u32, revision: Revision) {
        let value = self.get(from).clone();
        *self.get_mut(to, revision) = value;
    }

    fn copy_value_from(
        &mut self,
        other: &dyn ErasedColumn,
        from: u32,
        to: u32,
        revision: Revision,
    ) -> bool {
        let Some(other) = other.as_any().downcast_ref::<Self>() else {
            return false;
        };
        *self.get_mut(to, revision) = other.get(from).clone();
        true
    }

    fn set_dynamic(
        &mut self,
        index: u32,
        revision: Revision,
        value: &Dynamic,
    ) -> Result<(), ReflectError> {
        let value = V::from_dynamic(value)?;
        *self.get_mut(index, revision) = value;
        Ok(())
    }
}
