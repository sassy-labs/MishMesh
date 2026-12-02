use std::any::type_name;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::column::{ColumnData, ErasedColumn};
use crate::handle::{Revision, RowRef};
use crate::schema::{ColumnDef, IndexDef, TableClass, Value};

/// A registered table's definition, shared by every state of the table.
#[derive(Debug)]
pub(crate) struct TableDef {
    pub name: &'static str,
    pub class: TableClass,
    pub chunk_rows: u32,
    pub columns: Vec<ColumnDef>,
    pub indexes: Vec<IndexDef>,
    /// Defined at run time (ADR-0015) rather than by a Rust type.
    pub dynamic: bool,
}

/// A foreign-key index: referenced row → rows referencing it. Copied on write like a chunk; a
/// persistent map can replace the plain one once large tables need indexes.
#[derive(Clone)]
struct Index {
    def: IndexDef,
    rows: Arc<BTreeMap<RowRef, BTreeSet<RowRef>>>,
}

impl Index {
    fn insert(&mut self, key: RowRef, row: RowRef) {
        Arc::make_mut(&mut self.rows)
            .entry(key)
            .or_default()
            .insert(row);
    }

    fn remove(&mut self, key: RowRef, row: RowRef) {
        let rows = Arc::make_mut(&mut self.rows);
        if let Some(set) = rows.get_mut(&key) {
            set.remove(&row);
            if set.is_empty() {
                rows.remove(&key);
            }
        }
    }
}

/// One state of a table. Cloning it only copies chunk pointers, so transactions, undo records and
/// snapshots can each keep a state cheaply; they share every chunk nobody has written to since.
pub(crate) struct TableData {
    pub def: Arc<TableDef>,
    columns: Vec<Box<dyn ErasedColumn>>,
    /// Per slot: odd while it holds a row, even while it's free.
    generations: ColumnData<u32>,
    indexes: Vec<Index>,
    free: Vec<u32>,
    slots: u32,
    live: u32,
}

impl Clone for TableData {
    fn clone(&self) -> Self {
        Self {
            def: self.def.clone(),
            columns: self.columns.iter().map(|c| c.clone_box()).collect(),
            generations: self.generations.clone(),
            indexes: self.indexes.clone(),
            free: self.free.clone(),
            slots: self.slots,
            live: self.live,
        }
    }
}

impl TableData {
    pub fn new(def: Arc<TableDef>) -> Self {
        let columns = def
            .columns
            .iter()
            .map(|c| (c.make)(def.chunk_rows))
            .collect();
        let generations = ColumnData::new(def.chunk_rows);
        let indexes = def
            .indexes
            .iter()
            .map(|&def| Index {
                def,
                rows: Arc::default(),
            })
            .collect();
        Self {
            def,
            columns,
            generations,
            indexes,
            free: Vec::new(),
            slots: 0,
            live: 0,
        }
    }

    /// Switches to `def`, which has the columns of the current one plus more at the end (a table
    /// defined at run time growing), filling those in for every row with `defaults`.
    pub fn add_columns(
        &mut self,
        def: Arc<TableDef>,
        defaults: &[crate::Dynamic],
        revision: Revision,
    ) {
        let first = self.columns.len();
        for (column, default) in def.columns[first..].iter().zip(defaults) {
            let mut data = (column.make)(def.chunk_rows);
            data.grow_to(self.slots, revision);
            for row in 0..self.slots {
                data.set_dynamic(row, revision, default)
                    .expect("defaults fit their columns");
            }
            self.columns.push(data);
        }
        for index in &def.indexes[self.indexes.len()..] {
            self.indexes.push(Index {
                def: *index,
                rows: Arc::default(),
            });
        }
        self.def = def;
    }

    /// Generation of the row in slot `index`, if the slot holds one.
    pub fn live_generation(&self, index: u32) -> Option<u32> {
        (index < self.slots)
            .then(|| *self.generations.get(index))
            .filter(|generation| generation % 2 == 1)
    }

    pub fn is_live(&self, row: RowRef) -> bool {
        self.live_generation(row.index) == Some(row.generation)
    }

    pub fn live_count(&self) -> u32 {
        self.live
    }

    pub fn live_rows(&self) -> impl Iterator<Item = RowRef> + '_ {
        (0..self.slots).filter_map(|index| {
            self.live_generation(index)
                .map(|generation| RowRef { index, generation })
        })
    }

    /// Allocates a row with default values, reusing the most recently freed slot.
    ///
    /// `issued` holds the highest generation ever handed out per slot. It lives outside the
    /// table state, so rollback and undo can't make a generation go backwards: a handle from an
    /// undone or rolled-back insert never matches a later row in the same slot.
    pub fn allocate(&mut self, revision: Revision, issued: &mut Vec<u32>) -> RowRef {
        let index = match self.free.pop() {
            Some(index) => {
                for column in &mut self.columns {
                    column.reset(index, revision);
                }
                index
            }
            None => {
                let index = self.slots;
                self.slots += 1;
                self.generations.grow_to(self.slots, revision);
                for column in &mut self.columns {
                    column.grow_to(self.slots, revision);
                }
                index
            }
        };
        let slot = index as usize;
        if issued.len() <= slot {
            issued.resize(slot + 1, 0);
        }
        let generation = self.generations.get_mut(index, revision);
        // The smallest odd generation above both the slot's and anything issued before.
        *generation = ((*generation).max(issued[slot]).wrapping_add(1)) | 1;
        issued[slot] = *generation;
        self.live += 1;
        RowRef {
            index,
            generation: *generation,
        }
    }

    /// Frees a live row's slot. Its values stay until the slot is reused.
    pub fn release(&mut self, row: RowRef, revision: Revision) {
        debug_assert!(self.is_live(row));
        for index in &mut self.indexes {
            if let Some(key) = (index.def.key)(
                self.columns[usize::from(index.def.column)].as_ref(),
                row.index,
            ) {
                index.remove(key, row);
            }
        }
        let generation = self.generations.get_mut(row.index, revision);
        *generation = generation.wrapping_add(1);
        self.free.push(row.index);
        self.live -= 1;
    }

    /// The key a live row has in `column`, if the column is indexed. Read it before writing to
    /// the column and pass it to [`TableData::reindex`] afterwards.
    pub fn index_key(&self, column: u16, slot: u32) -> Option<Option<RowRef>> {
        self.indexes
            .iter()
            .find(|index| index.def.column == column)
            .map(|index| (index.def.key)(self.erased(column), slot))
    }

    /// Moves `row` from its `old` key to its current key in the indexes over `column`.
    pub fn reindex(&mut self, column: u16, row: RowRef, old: Option<RowRef>) {
        for index in self.indexes.iter_mut().filter(|i| i.def.column == column) {
            let new = (index.def.key)(self.columns[usize::from(column)].as_ref(), row.index);
            if new == old {
                continue;
            }
            if let Some(old) = old {
                index.remove(old, row);
            }
            if let Some(new) = new {
                index.insert(new, row);
            }
        }
    }

    /// Rows whose indexed `column` references `key`, or `None` if the column isn't indexed.
    pub fn referencing(
        &self,
        column: u16,
        key: RowRef,
    ) -> Option<impl Iterator<Item = RowRef> + '_> {
        let index = self
            .indexes
            .iter()
            .find(|index| index.def.column == column)?;
        Some(index.rows.get(&key).into_iter().flatten().copied())
    }

    pub fn column<V: Value>(&self, index: u16) -> &ColumnData<V> {
        self.erased(index)
            .as_any()
            .downcast_ref()
            .unwrap_or_else(|| wrong_type::<V>(&self.def, index))
    }

    pub fn column_mut<V: Value>(&mut self, index: u16) -> &mut ColumnData<V> {
        let def = self.def.clone();
        self.columns
            .get_mut(usize::from(index))
            .unwrap_or_else(|| no_column(&def, index))
            .as_any_mut()
            .downcast_mut()
            .unwrap_or_else(|| wrong_type::<V>(&def, index))
    }

    pub fn erased_mut(&mut self, index: u16) -> &mut dyn ErasedColumn {
        let def = self.def.clone();
        self.columns
            .get_mut(usize::from(index))
            .unwrap_or_else(|| no_column(&def, index))
            .as_mut()
    }

    pub fn erased(&self, index: u16) -> &dyn ErasedColumn {
        self.columns
            .get(usize::from(index))
            .unwrap_or_else(|| no_column(&self.def, index))
            .as_ref()
    }

    /// Stamps every chunk that differs from `current` with `revision`. Used when this (older)
    /// state replaces `current` on undo or redo.
    pub fn stamp_changed_from(&mut self, current: &TableData, revision: Revision) {
        self.generations
            .stamp_changed_from(&current.generations, revision);
        for (column, current) in self.columns.iter_mut().zip(&current.columns) {
            column.stamp_changed_from(current.as_ref(), revision);
        }
    }
}

fn no_column(def: &TableDef, index: u16) -> ! {
    panic!("table {} has no column {index}", def.name)
}

fn wrong_type<V>(def: &TableDef, index: u16) -> ! {
    let column = &def.columns[usize::from(index)];
    panic!(
        "column {}.{} holds {}, not {}",
        def.name,
        column.name(),
        column.type_name(),
        type_name::<V>()
    )
}
