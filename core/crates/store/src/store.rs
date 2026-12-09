use std::any::TypeId;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use crate::changes::{ChangeSet, Origin, TouchedRows, diff_rows};
use crate::dynamic::{ColumnKind, TableSpec};
use crate::handle::{Handle, Revision, RowRef, TableId};
use crate::journal::{CursorId, CursorRead, Journal};
use crate::order::OrderKey;
use crate::reflect::{Dynamic, ReflectError};
use crate::schema::{Column, ColumnDef, IndexDef, Key, Table, TableClass, Value};
use crate::table::{TableData, TableDef};

/// Errors from reading or writing rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// The row was deleted (its slot may hold a newer row by now).
    StaleHandle { table: &'static str, row: RowRef },
    /// A table has no column with that index.
    NoSuchColumn { table: &'static str, column: u16 },
    /// A dynamic value couldn't become the column's value.
    Reflect(ReflectError),
    /// A table definition was refused (ADR-0015).
    Definition(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleHandle { table, row } => write!(
                f,
                "{table} row {}v{} no longer exists",
                row.index, row.generation
            ),
            Self::NoSuchColumn { table, column } => write!(f, "{table} has no column {column}"),
            Self::Reflect(error) => error.fmt(f),
            Self::Definition(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// The application state: registered tables, the change journal and the undo history.
///
/// One writer at a time: [`Store::begin`] borrows the store mutably for the transaction's
/// lifetime. Readers on other threads use [`Snapshot`]s.
pub struct Store {
    tables: Vec<TableData>,
    /// Per table and slot: the highest generation ever issued. Not part of the table state, so
    /// undo and rollback never reissue a generation (see `TableData::allocate`).
    issued: Vec<Vec<u32>>,
    ids: Arc<HashMap<TypeId, TableId>>,
    revision: Revision,
    journal: Journal,
    undo: Vec<UndoRecord>,
    redo: Vec<UndoRecord>,
    group: Option<Group>,
    undo_limit: usize,
    /// Changes whenever the undo history does (see [`Store::undo_serial`]).
    undo_serial: u64,
    /// Per table: called inside the transaction after one of its rows is deleted.
    on_delete: Vec<Vec<Observer>>,
}

/// An in-transaction hook. Core code only: deterministic, no I/O, never crosses a binding.
type Observer = Arc<dyn Fn(&mut Transaction<'_>, RowRef) + Send + Sync>;

/// One undo (or redo) step: the undoable tables as they were before the step, and the rows the
/// step touched. The saved states share every chunk the step didn't write.
struct UndoRecord {
    label: Arc<str>,
    before: BTreeMap<TableId, TableData>,
    touched: BTreeMap<TableId, TouchedRows>,
}

struct Group {
    label: Arc<str>,
    record: Option<UndoRecord>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    pub fn new() -> Self {
        Self {
            tables: Vec::new(),
            issued: Vec::new(),
            ids: Arc::default(),
            revision: Revision::default(),
            journal: Journal::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            group: None,
            undo_limit: 256,
            undo_serial: 0,
            on_delete: Vec::new(),
        }
    }

    pub fn is_registered<T: Table>(&self) -> bool {
        self.ids.contains_key(&TypeId::of::<T>())
    }

    /// Registers table `T` (once; later calls return the same id).
    pub fn register<T: Table>(&mut self) -> TableId {
        if let Some(&id) = self.ids.get(&TypeId::of::<T>()) {
            return id;
        }
        let columns = T::columns();
        assert!(
            columns.len() <= 64,
            "table {} has more than 64 columns",
            T::TABLE_NAME
        );
        assert!(
            T::CHUNK_ROWS > 0,
            "table {} has CHUNK_ROWS = 0",
            T::TABLE_NAME
        );
        let indexes = T::indexes();
        for index in &indexes {
            assert!(
                usize::from(index.column) < columns.len(),
                "table {} indexes missing column {}",
                T::TABLE_NAME,
                index.column
            );
        }
        let id = TableId(u32::try_from(self.tables.len()).expect("fewer than 2^32 tables"));
        self.tables.push(TableData::new(Arc::new(TableDef {
            name: T::TABLE_NAME,
            class: T::TABLE_CLASS,
            chunk_rows: T::CHUNK_ROWS,
            columns,
            indexes,
            dynamic: false,
        })));
        self.issued.push(Vec::new());
        self.on_delete.push(Vec::new());
        Arc::make_mut(&mut self.ids).insert(TypeId::of::<T>(), id);
        id
    }

    /// Calls `observer` inside the transaction whenever a row of `T` is deleted. It runs after the
    /// row is gone and may write within the same transaction, e.g. to cascade or clean up.
    pub fn on_delete<T: Table>(
        &mut self,
        observer: impl Fn(&mut Transaction<'_>, Handle<T>) + Send + Sync + 'static,
    ) {
        let id = self.view().id::<T>();
        self.on_delete[id.index()]
            .push(Arc::new(move |tx, row| observer(tx, Handle::from_row(row))));
    }

    /// Deletes the rows of `T` whose indexed foreign key `column` references a deleted row, so
    /// e.g. deleting a node deletes its children (recursively, if they cascade too).
    pub fn cascade_delete<T: Table, V: Key>(&mut self, column: Column<T, V>)
    where
        V::Target: Table,
    {
        self.on_delete::<V::Target>(move |tx, deleted| {
            let referencing: Vec<Handle<T>> = tx.rows_by(column, deleted).collect();
            for row in referencing {
                // An earlier cascade in this loop may already have deleted it.
                let _ = tx.delete(row);
            }
        });
    }

    /// Defines a table at run time (ADR-0015), outside any transaction, or extends one defined
    /// before: columns the definition adds are added, with their defaults in existing rows (and
    /// in the table's states in the undo history). A column whose type changed, or one it lacks,
    /// refuses the definition and changes nothing.
    pub fn define_table(&mut self, spec: &TableSpec) -> Result<TableId, StoreError> {
        let refuse = |reason: String| Err(StoreError::Definition(reason));
        let name = spec.name.as_str();
        if !name.contains('.') || name.starts_with('.') || name.ends_with('.') {
            return refuse(format!(
                "{name}: tables defined at run time are named like \"extension.Table\""
            ));
        }
        if !crate::dynamic::allowed(spec.class) {
            return refuse(format!("{name}: only authored and session tables"));
        }
        if spec.columns.len() > 64 {
            return refuse(format!("{name}: more than 64 columns"));
        }
        for (i, (column, kind)) in spec.columns.iter().enumerate() {
            if column.is_empty() || spec.columns[..i].iter().any(|(c, _)| c == column) {
                return refuse(format!("{name}: column names must be unique and not empty"));
            }
            if let ColumnKind::Ref { table, .. } = kind
                && table != name
                && self.view().named(table).is_none()
            {
                return refuse(format!("{name}.{column}: no table {table}"));
            }
        }

        let existing = self.view().named(name);
        let id = match existing {
            Some(id) => {
                let def = self.tables[id.index()].def.clone();
                if !def.dynamic {
                    return refuse(format!("{name} is a core table"));
                }
                if def.class != spec.class {
                    return refuse(format!("{name} was defined as another class of table"));
                }
                for column in &def.columns {
                    match spec.columns.iter().find(|(c, _)| c == column.name()) {
                        Some((_, kind)) if Some(kind) == column.kind() => {}
                        Some(_) => {
                            return refuse(format!(
                                "{name}.{}: its type differs from the table's",
                                column.name()
                            ));
                        }
                        None => {
                            return refuse(format!(
                                "{name}: the definition lacks column {}",
                                column.name()
                            ));
                        }
                    }
                }
                id
            }
            None => {
                let id = TableId(u32::try_from(self.tables.len()).expect("fewer than 2^32 tables"));
                self.tables.push(TableData::new(Arc::new(TableDef {
                    name: crate::dynamic::leak(name),
                    class: spec.class,
                    chunk_rows: 64,
                    columns: Vec::new(),
                    indexes: Vec::new(),
                    dynamic: true,
                })));
                self.issued.push(Vec::new());
                self.on_delete.push(Vec::new());
                id
            }
        };

        // The columns it doesn't have yet.
        let def = self.tables[id.index()].def.clone();
        let added: Vec<&(String, ColumnKind)> = spec
            .columns
            .iter()
            .filter(|(c, _)| !def.columns.iter().any(|d| d.name() == c))
            .collect();
        let hint = |column: &str| {
            spec.hints
                .iter()
                .find(|(c, _)| c == column)
                .map(|(_, h)| h.clone())
        };
        let mut columns = def.columns.clone();
        let mut hints_changed = false;
        for column in &mut columns {
            if let Some(hint) = hint(column.name())
                && column.hint.as_ref() != Some(&hint)
            {
                column.hint = Some(hint);
                hints_changed = true;
            }
        }
        if added.is_empty() && !hints_changed {
            return Ok(id);
        }
        let mut indexes = def.indexes.clone();
        let mut cascades = Vec::new();
        for (column, kind) in &added {
            let index = columns.len() as u16;
            if let ColumnKind::Ref { table, cascade } = kind {
                indexes.push(crate::dynamic::ref_index(index));
                if *cascade {
                    cascades.push((table.clone(), index));
                }
            }
            let mut def = crate::dynamic::column_def(crate::dynamic::leak(column), kind.clone());
            def.hint = hint(column);
            columns.push(def);
        }
        let defaults: Vec<Dynamic> = added.iter().map(|(_, k)| k.default_value()).collect();
        let new_def = Arc::new(TableDef {
            name: def.name,
            class: def.class,
            chunk_rows: def.chunk_rows,
            columns,
            indexes,
            dynamic: true,
        });
        let revision = self.revision;
        self.tables[id.index()].add_columns(new_def.clone(), &defaults, revision);
        // Saved states in the undo history get the columns too, so undo can restore them.
        let group = self.group.as_mut().and_then(|g| g.record.as_mut());
        for record in self
            .undo
            .iter_mut()
            .chain(self.redo.iter_mut())
            .chain(group)
        {
            if let Some(state) = record.before.get_mut(&id) {
                state.add_columns(new_def.clone(), &defaults, revision);
            }
        }
        // Rows go when the row their cascading reference points at does.
        for (target, column) in cascades {
            let target = self.view().named(&target).expect("checked above");
            self.on_delete[target.index()].push(Arc::new(move |tx, deleted| {
                let referencing: Vec<RowRef> = tx.view().tables[id.index()]
                    .referencing(column, deleted)
                    .into_iter()
                    .flatten()
                    .collect();
                for row in referencing {
                    // An earlier cascade may already have deleted it.
                    let _ = tx.delete_row(id, row);
                }
            }));
        }
        Ok(id)
    }

    /// Starts the single write transaction. Dropping it without [`Transaction::commit`] rolls
    /// it back.
    pub fn begin(&mut self, label: &str) -> Transaction<'_> {
        let revision = self.revision.next();
        Transaction {
            store: self,
            label: label.into(),
            revision,
            before: BTreeMap::new(),
            touched: BTreeMap::new(),
            finished: false,
        }
    }

    /// An immutable copy of the current state that can move to other threads. Taking one only
    /// copies chunk pointers.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            tables: self.tables.clone().into(),
            ids: self.ids.clone(),
            revision: self.revision,
        }
    }

    // --- Journal ---------------------------------------------------------------------------

    /// Opens a journal cursor that sees every later change set, or only those touching `tables`.
    pub fn open_cursor(&mut self, tables: Option<&[TableId]>) -> CursorId {
        self.journal
            .open(tables.map(<[TableId]>::to_vec), self.revision)
    }

    /// Returns the change sets committed since the cursor's last read.
    pub fn read_cursor(&mut self, cursor: CursorId) -> CursorRead {
        self.journal.read(cursor, self.revision)
    }

    pub fn close_cursor(&mut self, cursor: CursorId) {
        self.journal.close(cursor);
    }

    /// How many change sets the journal keeps for slow cursors before they get a resync.
    pub fn set_journal_capacity(&mut self, entries: usize) {
        self.journal.set_capacity(entries);
    }

    // --- Undo ------------------------------------------------------------------------------

    /// A number that changes whenever the undo history does: a step recorded (or added to the
    /// open group), undone, redone, cancelled or cleared. Edits that can't be undone (session and
    /// derived tables) leave it alone, so it tells whether the last step is still the one a caller
    /// saw.
    pub fn undo_serial(&self) -> u64 {
        self.undo_serial
    }

    pub fn can_undo(&self) -> bool {
        self.undo_label().is_some()
    }

    pub fn can_redo(&self) -> bool {
        self.redo_label().is_some()
    }

    /// Label of the step [`Store::undo`] would revert.
    pub fn undo_label(&self) -> Option<&str> {
        self.group
            .as_ref()
            .and_then(|group| group.record.as_ref())
            .or(self.undo.last())
            .map(|record| &*record.label)
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|record| &*record.label)
    }

    /// Reverts the last undo step (closing an open undo group first). The revert is a commit
    /// of its own, with [`Origin::Undo`].
    pub fn undo(&mut self) -> Option<Revision> {
        self.end_undo_group();
        let record = self.undo.pop()?;
        self.undo_serial += 1;
        let (revision, inverse) = self.apply(record, Origin::Undo);
        self.redo.push(inverse);
        Some(revision)
    }

    pub fn redo(&mut self) -> Option<Revision> {
        self.end_undo_group();
        let record = self.redo.pop()?;
        self.undo_serial += 1;
        let (revision, inverse) = self.apply(record, Origin::Redo);
        self.undo.push(inverse);
        Some(revision)
    }

    /// Starts coalescing commits into one undo step, e.g. for a gizmo drag that commits every
    /// frame. An open group is closed first.
    pub fn begin_undo_group(&mut self, label: &str) {
        self.end_undo_group();
        self.group = Some(Group {
            label: label.into(),
            record: None,
        });
    }

    pub fn end_undo_group(&mut self) {
        if let Some(Group {
            record: Some(record),
            ..
        }) = self.group.take()
        {
            self.push_undo(record);
        }
    }

    /// Closes the open group and reverts everything it recorded, without a redo step (Esc
    /// during a drag).
    pub fn cancel_undo_group(&mut self) -> Option<Revision> {
        let record = self.group.take()?.record?;
        self.undo_serial += 1;
        Some(self.apply(record, Origin::Undo).0)
    }

    pub fn clear_undo(&mut self) {
        self.undo_serial += 1;
        self.undo.clear();
        self.redo.clear();
        if let Some(group) = &mut self.group {
            group.record = None;
        }
    }

    pub fn set_undo_limit(&mut self, steps: usize) {
        self.undo_limit = steps.max(1);
        let excess = self.undo.len().saturating_sub(self.undo_limit);
        self.undo.drain(..excess);
    }

    fn push_undo(&mut self, record: UndoRecord) {
        self.undo.push(record);
        if self.undo.len() > self.undo_limit {
            self.undo.remove(0);
        }
    }

    fn record_undo(
        &mut self,
        label: Arc<str>,
        before: BTreeMap<TableId, TableData>,
        touched: BTreeMap<TableId, TouchedRows>,
    ) {
        self.redo.clear();
        self.undo_serial += 1;
        let Some(group) = &mut self.group else {
            self.push_undo(UndoRecord {
                label,
                before,
                touched,
            });
            return;
        };
        let Some(record) = &mut group.record else {
            group.record = Some(UndoRecord {
                label: group.label.clone(),
                before,
                touched,
            });
            return;
        };
        // The first state of each table wins: the group reverts to before its first commit.
        for (table, state) in before {
            record.before.entry(table).or_insert(state);
        }
        for (table, rows) in touched {
            let merged = record.touched.entry(table).or_default();
            for (index, mask) in rows {
                *merged.entry(index).or_default() |= mask;
            }
        }
    }

    /// Swaps the record's table states in as a new commit and returns the inverse record.
    fn apply(&mut self, record: UndoRecord, origin: Origin) -> (Revision, UndoRecord) {
        let revision = self.revision.next();
        let mut inverse = BTreeMap::new();
        let mut tables = Vec::new();
        for (id, mut restored) in record.before {
            let current = &self.tables[id.index()];
            restored.stamp_changed_from(current, revision);
            if let Some(touched) = record.touched.get(&id) {
                tables.extend(diff_rows(id, current, &restored, touched));
            }
            inverse.insert(
                id,
                std::mem::replace(&mut self.tables[id.index()], restored),
            );
        }
        self.revision = revision;
        self.journal.append(Arc::new(ChangeSet {
            revision,
            origin,
            label: record.label.clone(),
            tables,
        }));
        let inverse = UndoRecord {
            label: record.label,
            before: inverse,
            touched: record.touched,
        };
        (revision, inverse)
    }

    fn view(&self) -> View<'_> {
        View {
            tables: &self.tables,
            ids: &self.ids,
            revision: self.revision,
        }
    }
}

/// A table's row as a plain struct, for inserting and reading all columns at once. Generated by
/// `#[derive(Table)]`.
pub trait Row: Table + Sized {
    fn insert_into(self, tx: &mut Transaction<'_>) -> Handle<Self>;

    fn read_from<R: Read + ?Sized>(read: &R, handle: Handle<Self>) -> Result<Self, StoreError>;
}

/// The single write transaction. Reads see its own writes. Dropping it without
/// [`Transaction::commit`] restores every table it touched.
pub struct Transaction<'s> {
    store: &'s mut Store,
    label: Arc<str>,
    revision: Revision,
    /// Each touched table as it was when the transaction first wrote to it.
    before: BTreeMap<TableId, TableData>,
    touched: BTreeMap<TableId, TouchedRows>,
    finished: bool,
}

impl Transaction<'_> {
    /// Inserts a row with all its values.
    pub fn insert_row<T: Row>(&mut self, row: T) -> Handle<T> {
        row.insert_into(self)
    }

    /// Inserts a row with default values.
    pub fn insert<T: Table>(&mut self) -> Handle<T> {
        let id = self.view().id::<T>();
        let revision = self.revision;
        self.save_before(id);
        let store = &mut *self.store;
        let row = store.tables[id.index()].allocate(revision, &mut store.issued[id.index()]);
        self.touch(id, row.index, 0);
        Handle::from_row(row)
    }

    pub fn delete<T: Table>(&mut self, handle: Handle<T>) -> Result<(), StoreError> {
        let id = self.view().live::<T>(handle)?;
        self.delete_row(id, handle.row())
    }

    /// Deletes a row by table id, for tables without a Rust type (ADR-0015).
    pub fn delete_row(&mut self, table: TableId, row: RowRef) -> Result<(), StoreError> {
        let data = &self.view().tables[table.index()];
        if !data.is_live(row) {
            return Err(StoreError::StaleHandle {
                table: data.def.name,
                row,
            });
        }
        let revision = self.revision;
        self.table_mut(table).release(row, revision);
        self.touch(table, row.index, 0);
        let observers = self.store.on_delete[table.index()].clone();
        for observer in observers {
            observer(self, row);
        }
        Ok(())
    }

    /// Inserts a copy of `row` of `table`, any table: each column's value cloned (bulk data
    /// shared, as values share it), indexes updated.
    pub fn copy_row(&mut self, table: TableId, row: RowRef) -> Result<RowRef, StoreError> {
        let data = &self.view().tables[table.index()];
        if !data.is_live(row) {
            return Err(StoreError::StaleHandle {
                table: data.def.name,
                row,
            });
        }
        let columns = data.def.columns.len() as u16;
        let revision = self.revision;
        self.save_before(table);
        let store = &mut *self.store;
        let data = &mut store.tables[table.index()];
        let copy = data.allocate(revision, &mut store.issued[table.index()]);
        for column in 0..columns {
            let old_key = data.index_key(column, copy.index);
            data.erased_mut(column)
                .copy_value(row.index, copy.index, revision);
            if let Some(old_key) = old_key {
                data.reindex(column, copy, old_key);
            }
        }
        self.touch(table, copy.index, 0);
        Ok(copy)
    }

    /// Copies `row` of `table` of another store (`from`, a store or a read of one) into the
    /// table of the same name here, each column's value cloned: bulk data is shared as values
    /// share it. References are copied as they are, naming rows of `from`; the caller points
    /// them at rows here. The two tables must have the same column types.
    pub fn copy_row_from(
        &mut self,
        from: &impl Read,
        table: TableId,
        row: RowRef,
    ) -> Result<RowRef, StoreError> {
        let view = from.view();
        let source = &view.tables[table.index()];
        if !source.is_live(row) {
            return Err(StoreError::StaleHandle {
                table: source.def.name,
                row,
            });
        }
        let name = source.def.name;
        let mismatch =
            || StoreError::Definition(format!("{name} differs between the two documents"));
        let here = self.view().named(name).ok_or_else(mismatch)?;
        let columns = source.def.columns.len() as u16;
        let target = &self.view().tables[here.index()];
        let same = target.def.columns.len() as u16 == columns
            && (0..columns).all(|c| {
                target.erased(c).as_any().type_id() == source.erased(c).as_any().type_id()
            });
        if !same {
            return Err(mismatch());
        }
        let revision = self.revision;
        self.save_before(here);
        let store = &mut *self.store;
        let data = &mut store.tables[here.index()];
        let copy = data.allocate(revision, &mut store.issued[here.index()]);
        for column in 0..columns {
            let old_key = data.index_key(column, copy.index);
            let copied = data.erased_mut(column).copy_value_from(
                source.erased(column),
                row.index,
                copy.index,
                revision,
            );
            debug_assert!(copied, "the column types were checked");
            if let Some(old_key) = old_key {
                data.reindex(column, copy, old_key);
            }
        }
        self.touch(here, copy.index, 0);
        Ok(copy)
    }

    /// Inserts a row into a table defined at run time, with each column's default.
    pub fn insert_dynamic(&mut self, table: TableId) -> Result<RowRef, StoreError> {
        let def = self.view().tables[table.index()].def.clone();
        if !def.dynamic {
            return Err(StoreError::Definition(format!(
                "{} is a core table; its own commands insert rows",
                def.name
            )));
        }
        let revision = self.revision;
        self.save_before(table);
        let store = &mut *self.store;
        let data = &mut store.tables[table.index()];
        let row = data.allocate(revision, &mut store.issued[table.index()]);
        for (index, column) in def.columns.iter().enumerate() {
            let default = column
                .kind()
                .expect("run-time columns have types")
                .default_value();
            data.erased_mut(index as u16)
                .set_dynamic(row.index, revision, &default)
                .expect("defaults fit their columns");
        }
        self.touch(table, row.index, 0);
        Ok(row)
    }

    pub fn set<T: Table, V: Value>(
        &mut self,
        column: Column<T, V>,
        handle: Handle<T>,
        value: V,
    ) -> Result<(), StoreError> {
        self.update(column, handle, |slot| *slot = value)
    }

    /// Edits one value in place.
    pub fn update<T: Table, V: Value, R>(
        &mut self,
        column: Column<T, V>,
        handle: Handle<T>,
        edit: impl FnOnce(&mut V) -> R,
    ) -> Result<R, StoreError> {
        let id = self.view().live::<T>(handle)?;
        let revision = self.revision;
        let table = self.table_mut(id);
        let old_key = table.index_key(column.index(), handle.index());
        let result = edit(
            table
                .column_mut::<V>(column.index())
                .get_mut(handle.index(), revision),
        );
        if let Some(old_key) = old_key {
            table.reindex(column.index(), handle.row(), old_key);
        }
        self.touch(id, handle.index(), column.bit());
        Ok(result)
    }

    /// Reflection: sets column `column` of `row` in `table` from a dynamic value, if the column's
    /// type can be set that way (ADR-0014).
    pub fn set_dynamic(
        &mut self,
        table: TableId,
        row: RowRef,
        column: u16,
        value: &Dynamic,
    ) -> Result<(), StoreError> {
        let data = &self.view().tables[table.index()];
        if !data.is_live(row) {
            return Err(StoreError::StaleHandle {
                table: data.def.name,
                row,
            });
        }
        if usize::from(column) >= data.def.columns.len() {
            return Err(StoreError::NoSuchColumn {
                table: data.def.name,
                column,
            });
        }
        // Run-time columns check what they're given (ADR-0015); references must be live.
        let checked;
        let value = match data.def.columns[usize::from(column)].kind() {
            Some(kind) => {
                checked = kind.check(value).map_err(StoreError::Reflect)?;
                if let Dynamic::Handle { table: target, id } = &checked {
                    let target = self.view().named(target).expect("checked by the column");
                    let target_data = &self.view().tables[target.index()];
                    let row = RowRef {
                        index: (id >> 32) as u32,
                        generation: *id as u32,
                    };
                    if !target_data.is_live(row) {
                        return Err(StoreError::StaleHandle {
                            table: target_data.def.name,
                            row,
                        });
                    }
                }
                &checked
            }
            None => value,
        };
        let revision = self.revision;
        let data = self.table_mut(table);
        let old_key = data.index_key(column, row.index);
        data.erased_mut(column)
            .set_dynamic(row.index, revision, value)
            .map_err(StoreError::Reflect)?;
        if let Some(old_key) = old_key {
            data.reindex(column, row, old_key);
        }
        self.touch(table, row.index, 1 << column);
        Ok(())
    }

    /// Commits the transaction. Returns its revision, or `None` if nothing changed in the end.
    pub fn commit(mut self) -> Option<Revision> {
        self.finished = true;
        let mut touched = std::mem::take(&mut self.touched);
        let mut tables = Vec::new();
        let mut undo_before = BTreeMap::new();
        let mut undo_touched = BTreeMap::new();
        for (id, before) in std::mem::take(&mut self.before) {
            let rows = touched.remove(&id).unwrap_or_default();
            let current = &self.store.tables[id.index()];
            let Some(changes) = diff_rows(id, &before, current, &rows) else {
                continue;
            };
            tables.push(changes);
            if current.def.class.is_undoable() {
                undo_before.insert(id, before);
                undo_touched.insert(id, rows);
            }
        }
        if tables.is_empty() {
            return None;
        }
        self.store.revision = self.revision;
        self.store.journal.append(Arc::new(ChangeSet {
            revision: self.revision,
            origin: Origin::Edit,
            label: self.label.clone(),
            tables,
        }));
        if !undo_before.is_empty() {
            self.store
                .record_undo(self.label.clone(), undo_before, undo_touched);
        }
        Some(self.revision)
    }

    /// Discards every write. Same as dropping the transaction.
    pub fn rollback(self) {}

    fn table_mut(&mut self, id: TableId) -> &mut TableData {
        self.save_before(id);
        &mut self.store.tables[id.index()]
    }

    /// Keeps the table's state from before the transaction's first write to it.
    fn save_before(&mut self, id: TableId) {
        let table = &self.store.tables[id.index()];
        self.before.entry(id).or_insert_with(|| table.clone());
    }

    fn touch(&mut self, id: TableId, index: u32, columns: u64) {
        *self
            .touched
            .entry(id)
            .or_default()
            .entry(index)
            .or_default() |= columns;
    }

    fn view(&self) -> View<'_> {
        self.store.view()
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        for (id, table) in std::mem::take(&mut self.before) {
            self.store.tables[id.index()] = table;
        }
    }
}

/// An immutable state of the store that can be shared across threads.
#[derive(Clone)]
pub struct Snapshot {
    tables: Arc<[TableData]>,
    ids: Arc<HashMap<TypeId, TableId>>,
    revision: Revision,
}

/// Reflection data for one registered table.
#[derive(Clone, Copy, Debug)]
pub struct TableInfo<'a> {
    pub id: TableId,
    pub name: &'static str,
    pub class: TableClass,
    pub columns: &'a [ColumnDef],
    /// Indexed (foreign-key) columns.
    pub indexes: &'a [IndexDef],
    /// Defined at run time (ADR-0015).
    pub dynamic: bool,
}

/// Read access to one consistent state.
#[derive(Clone, Copy)]
pub struct View<'a> {
    tables: &'a [TableData],
    ids: &'a HashMap<TypeId, TableId>,
    revision: Revision,
}

impl<'a> View<'a> {
    fn named(self, name: &str) -> Option<TableId> {
        self.tables
            .iter()
            .position(|table| table.def.name == name)
            .map(|index| TableId(index as u32))
    }

    fn id<T: Table>(self) -> TableId {
        *self
            .ids
            .get(&TypeId::of::<T>())
            .unwrap_or_else(|| panic!("table {} is not registered", T::TABLE_NAME))
    }

    fn table<T: Table>(self) -> &'a TableData {
        &self.tables[self.id::<T>().index()]
    }

    /// The table's id if `handle` is live, otherwise a stale-handle error.
    fn live<T: Table>(self, handle: Handle<T>) -> Result<TableId, StoreError> {
        let id = self.id::<T>();
        if self.tables[id.index()].is_live(handle.row()) {
            Ok(id)
        } else {
            Err(StoreError::StaleHandle {
                table: T::TABLE_NAME,
                row: handle.row(),
            })
        }
    }

    fn get<T: Table, V: Value>(
        self,
        column: Column<T, V>,
        handle: Handle<T>,
    ) -> Result<&'a V, StoreError> {
        let id = self.live(handle)?;
        Ok(self.tables[id.index()]
            .column::<V>(column.index())
            .get(handle.index()))
    }
}

/// Reading: implemented by [`Store`], [`Transaction`] (sees its own writes) and [`Snapshot`].
pub trait Read {
    #[doc(hidden)]
    fn view(&self) -> View<'_>;

    fn revision(&self) -> Revision {
        self.view().revision
    }

    fn table_id<T: Table>(&self) -> TableId {
        self.view().id::<T>()
    }

    /// Whether table `T` is registered (other calls about `T` panic if it isn't).
    fn has_table<T: Table>(&self) -> bool {
        self.view().ids.contains_key(&TypeId::of::<T>())
    }

    fn get<T: Table, V: Value>(
        &self,
        column: Column<T, V>,
        handle: Handle<T>,
    ) -> Result<&V, StoreError> {
        self.view().get(column, handle)
    }

    /// Reads all columns of a row.
    fn get_row<T: Row>(&self, handle: Handle<T>) -> Result<T, StoreError> {
        T::read_from(self, handle)
    }

    fn contains<T: Table>(&self, handle: Handle<T>) -> bool {
        self.view().live(handle).is_ok()
    }

    /// Number of live rows.
    fn count<T: Table>(&self) -> usize {
        self.view().table::<T>().live_count() as usize
    }

    /// Live rows in slot order.
    fn rows<T: Table>(&self) -> impl Iterator<Item = Handle<T>> + '_ {
        self.view().table::<T>().live_rows().map(Handle::from_row)
    }

    /// Live rows of `T` whose foreign key `column` references `key` (e.g. a node's children), in
    /// slot order. Panics if the column has no [`IndexDef`](crate::IndexDef).
    fn rows_by<T: Table, V: Key>(
        &self,
        column: Column<T, V>,
        key: Handle<V::Target>,
    ) -> impl Iterator<Item = Handle<T>> + '_ {
        self.view()
            .table::<T>()
            .referencing(column.index(), key.row())
            .unwrap_or_else(|| {
                panic!(
                    "column {} of table {} is not indexed",
                    column.index(),
                    T::TABLE_NAME
                )
            })
            .map(Handle::from_row)
    }

    /// Like [`Read::rows_by`], but sorted by the rows' `order` column (ties by handle): ordered
    /// children, scene roots, skin joints.
    fn rows_by_ordered<T: Table, V: Key>(
        &self,
        column: Column<T, V>,
        key: Handle<V::Target>,
        order: Column<T, OrderKey>,
    ) -> Vec<Handle<T>> {
        let mut rows: Vec<(&OrderKey, Handle<T>)> = self
            .rows_by(column, key)
            .map(|row| (self.get(order, row).expect("indexed rows are live"), row))
            .collect();
        rows.sort();
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Revision of the last write to each storage chunk of a column.
    fn chunk_revisions<T: Table, V: Value>(&self, column: Column<T, V>) -> &[Revision] {
        self.view().table::<T>().erased(column.index()).stamps()
    }

    /// Reflection: every registered table and its columns.
    fn schema(&self) -> impl Iterator<Item = TableInfo<'_>> + '_ {
        self.view()
            .tables
            .iter()
            .enumerate()
            .map(|(index, table)| TableInfo {
                id: TableId(index as u32),
                name: table.def.name,
                class: table.def.class,
                columns: &table.def.columns,
                indexes: &table.def.indexes,
                dynamic: table.def.dynamic,
            })
    }

    /// Reflection: the table called `name`.
    fn table_named(&self, name: &str) -> Option<TableId> {
        self.view()
            .tables
            .iter()
            .position(|table| table.def.name == name)
            .map(|index| TableId(index as u32))
    }

    /// Reflection: a table's live rows, in slot order.
    fn rows_of(&self, table: TableId) -> impl Iterator<Item = RowRef> + '_ {
        self.view().tables[table.index()].live_rows()
    }

    /// Reflection: one value, as a [`Dynamic`].
    fn reflect(&self, table: TableId, row: RowRef, column: u16) -> Result<Dynamic, StoreError> {
        let data = &self.view().tables[table.index()];
        if !data.is_live(row) {
            return Err(StoreError::StaleHandle {
                table: data.def.name,
                row,
            });
        }
        if usize::from(column) >= data.def.columns.len() {
            return Err(StoreError::NoSuchColumn {
                table: data.def.name,
                column,
            });
        }
        Ok(data.erased(column).reflect(row.index))
    }
}

impl Read for Store {
    fn view(&self) -> View<'_> {
        Store::view(self)
    }
}

impl Read for Transaction<'_> {
    fn view(&self) -> View<'_> {
        Transaction::view(self)
    }
}

impl Read for Snapshot {
    fn view(&self) -> View<'_> {
        View {
            tables: &self.tables,
            ids: &self.ids,
            revision: self.revision,
        }
    }
}
