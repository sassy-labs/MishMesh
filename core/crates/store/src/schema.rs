use std::any::type_name;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use crate::column::{ColumnData, ErasedColumn};
use crate::dynamic::ColumnKind;
use crate::handle::{Handle, RowRef};
use crate::reflect::Reflect;

/// Persistence and undo policy of a table (see `docs/architecture/02-data-model.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TableClass {
    /// Document data: saved and undoable.
    Authored,
    /// Editor state such as selection or viewport cameras: not saved with the document, and not
    /// undoable for now.
    Session,
    /// Caches written by systems: never saved, never undoable.
    Derived,
}

impl TableClass {
    pub fn is_undoable(self) -> bool {
        matches!(self, Self::Authored)
    }
}

/// Values that can live in a column. New rows start with `V::default()`. Every value reflects
/// (ADR-0014).
pub trait Value: Clone + Default + Send + Sync + Reflect + 'static {}

impl<V: Clone + Default + Send + Sync + Reflect + 'static> Value for V {}

/// A table definition. Usually generated with `#[derive(Table)]` (see the crate docs), which also
/// generates the [`Column`] keys and a [`Row`](crate::Row) impl.
pub trait Table: 'static {
    const TABLE_NAME: &'static str;
    const TABLE_CLASS: TableClass;
    /// Rows per storage chunk: small for document tables, large for mesh element tables.
    const CHUNK_ROWS: u32 = 64;

    /// The columns, in the order of their [`Column`] indices. At most 64.
    fn columns() -> Vec<ColumnDef>;

    /// Foreign-key columns to index, for [`Read::rows_by`](crate::Read::rows_by).
    fn indexes() -> Vec<IndexDef> {
        Vec::new()
    }
}

/// Column values that reference a row of another (or the same) table: foreign keys.
pub trait Key: Value {
    /// The referenced table.
    type Target: 'static;

    fn key(&self) -> Option<RowRef>;
}

impl<U: Table> Key for Option<Handle<U>> {
    type Target = U;

    fn key(&self) -> Option<RowRef> {
        self.map(Handle::row)
    }
}

/// Declares an index over a foreign-key column, mapping each referenced row to the rows that
/// reference it (e.g. a node's children). Indexes are part of the table state, so rollback, undo
/// and snapshots keep them consistent.
#[derive(Clone, Copy, Debug)]
pub struct IndexDef {
    pub(crate) column: u16,
    pub(crate) key: fn(&dyn ErasedColumn, u32) -> Option<RowRef>,
}

impl IndexDef {
    /// The indexed column's index.
    pub fn column(&self) -> u16 {
        self.column
    }

    pub fn new<T, V: Key>(column: Column<T, V>) -> Self {
        Self {
            column: column.index(),
            key: |column, index| {
                column
                    .as_any()
                    .downcast_ref::<ColumnData<V>>()
                    .expect("indexed column has the declared type")
                    .get(index)
                    .key()
            },
        }
    }
}

/// How frontends show a value (ADR-0020). Presentation only: values aren't checked against it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hint {
    /// Linear RGB or RGBA, shown as an sRGB colour.
    Color,
    /// Radians, shown in degrees.
    Angle,
    /// A whole number counting from 0, such as a UV set.
    Index,
    /// A number that can be unset, where unset means something (a camera's aspect ratio, from
    /// the viewport, or its far plane, infinitely far).
    Optional,
    /// One of these strings, such as an enum's variants.
    Choices(Arc<[String]>),
}

impl Hint {
    /// Choices from static names.
    pub fn choices(names: &[&str]) -> Self {
        Self::Choices(names.iter().map(|&n| n.to_owned()).collect())
    }
}

/// Runtime description of a column: its storage and reflection data.
#[derive(Clone, Debug)]
pub struct ColumnDef {
    name: &'static str,
    type_name: &'static str,
    pub(crate) make: fn(u32) -> Box<dyn ErasedColumn>,
    /// The checked type of a column of a table defined at run time; `None` for Rust columns.
    pub(crate) kind: Option<ColumnKind>,
    pub(crate) hint: Option<Hint>,
    nested: fn() -> Vec<(&'static str, Hint)>,
}

impl ColumnDef {
    /// A column of `V`s; an enum's variants are its choices.
    pub fn new<V: Value>(name: &'static str) -> Self {
        Self {
            name,
            type_name: type_name::<V>(),
            make: |chunk_rows| Box::new(ColumnData::<V>::new(chunk_rows)),
            kind: None,
            hint: V::choices().map(Hint::choices),
            nested: V::hints,
        }
    }

    /// The same column, shown as `hint` says.
    pub fn with_hint(mut self, hint: Hint) -> Self {
        self.hint = Some(hint);
        self
    }

    /// How the column's values are shown, if not plainly.
    pub fn hint(&self) -> Option<&Hint> {
        self.hint.as_ref()
    }

    /// How fields within structured values are shown, by path (`transform.rotation`).
    pub fn nested_hints(&self) -> Vec<(&'static str, Hint)> {
        (self.nested)()
    }

    /// For a column of a table defined at run time, its type (ADR-0015).
    pub fn kind(&self) -> Option<&ColumnKind> {
        self.kind.as_ref()
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn type_name(&self) -> &'static str {
        self.type_name
    }
}

/// Typed key of column `index` of table `T`, holding values of type `V`.
pub struct Column<T, V> {
    index: u16,
    marker: PhantomData<fn() -> (T, V)>,
}

impl<T, V> Column<T, V> {
    pub const fn new(index: u16) -> Self {
        Self {
            index,
            marker: PhantomData,
        }
    }

    pub const fn index(self) -> u16 {
        self.index
    }

    pub(crate) fn bit(self) -> u64 {
        1 << self.index
    }
}

impl<T, V> Clone for Column<T, V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T, V> Copy for Column<T, V> {}

impl<T, V> fmt::Debug for Column<T, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Column({})", self.index)
    }
}
