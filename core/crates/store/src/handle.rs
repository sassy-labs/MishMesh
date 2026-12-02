use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;

/// Identifies a registered table within one [`Store`](crate::Store).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TableId(pub(crate) u32);

impl TableId {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// Store revision. Every commit that changes something, including undo and redo, gets the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Revision(pub u64);

impl Revision {
    pub(crate) fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// One row for its whole life: a slot index plus the slot's generation while the row lived.
///
/// Generations are odd while a slot holds a row and even while it's free, so a reference to a
/// deleted row never matches a later row in the same slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RowRef {
    pub index: u32,
    pub generation: u32,
}

/// Typed reference to a row of table `T`.
pub struct Handle<T> {
    row: RowRef,
    table: PhantomData<fn() -> T>,
}

impl<T> Handle<T> {
    /// A handle for a row reported by the journal. It may already be stale.
    pub fn from_row(row: RowRef) -> Self {
        Self {
            row,
            table: PhantomData,
        }
    }

    /// The handle packed into a `u64`: index in the high half, generation in the low half. For
    /// bindings and reflection.
    pub fn to_bits(self) -> u64 {
        (u64::from(self.row.index) << 32) | u64::from(self.row.generation)
    }

    pub fn from_bits(bits: u64) -> Self {
        Self::from_row(RowRef {
            index: (bits >> 32) as u32,
            generation: bits as u32,
        })
    }

    pub fn row(self) -> RowRef {
        self.row
    }

    pub fn index(self) -> u32 {
        self.row.index
    }

    pub fn generation(self) -> u32 {
        self.row.generation
    }
}

impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Handle<T> {}

impl<T> PartialEq for Handle<T> {
    fn eq(&self, other: &Self) -> bool {
        self.row == other.row
    }
}

impl<T> Eq for Handle<T> {}

impl<T> PartialOrd for Handle<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Handle<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.row.cmp(&other.row)
    }
}

impl<T> Hash for Handle<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.row.hash(state);
    }
}

impl<T> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Handle({}v{})", self.row.index, self.row.generation)
    }
}

/// Untyped reference to a row of any table, e.g. for selections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AnyHandle {
    pub table: TableId,
    pub row: RowRef,
}
