use std::collections::BTreeMap;
use std::sync::Arc;

use crate::handle::{Revision, RowRef, TableId};
use crate::table::TableData;

/// Bit `i` set: column `i` was written.
pub type ColumnMask = u64;

/// What produced a change set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    Edit,
    Undo,
    Redo,
}

/// Net changes to one table in one commit.
///
/// Row lists for now; bulk edits will get range records (see
/// `docs/architecture/03-transactions-and-change-tracking.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableChanges {
    pub table: TableId,
    /// Rows that exist now and didn't before.
    pub inserted: Vec<RowRef>,
    /// Rows that existed before and don't now. Their slots may already hold new rows.
    pub deleted: Vec<RowRef>,
    /// Rows that existed before and still do, with the columns that were written.
    pub updated: Vec<(RowRef, ColumnMask)>,
}

impl TableChanges {
    pub fn is_empty(&self) -> bool {
        self.inserted.is_empty() && self.deleted.is_empty() && self.updated.is_empty()
    }
}

/// Everything one commit changed. The journal holds these in revision order.
#[derive(Clone, Debug)]
pub struct ChangeSet {
    pub revision: Revision,
    pub origin: Origin,
    pub label: Arc<str>,
    pub tables: Vec<TableChanges>,
}

impl ChangeSet {
    pub fn table(&self, table: TableId) -> Option<&TableChanges> {
        self.tables.iter().find(|changes| changes.table == table)
    }
}

/// Rows written during a transaction or undo step, by slot index, with the columns written.
pub(crate) type TouchedRows = BTreeMap<u32, ColumnMask>;

/// Net changes between two states of a table, looking only at the touched rows.
pub(crate) fn diff_rows(
    table: TableId,
    before: &TableData,
    after: &TableData,
    touched: &TouchedRows,
) -> Option<TableChanges> {
    let mut changes = TableChanges {
        table,
        inserted: Vec::new(),
        deleted: Vec::new(),
        updated: Vec::new(),
    };
    for (&index, &mask) in touched {
        let row = |generation| RowRef { index, generation };
        match (before.live_generation(index), after.live_generation(index)) {
            (None, None) => {}
            (None, Some(new)) => changes.inserted.push(row(new)),
            (Some(old), None) => changes.deleted.push(row(old)),
            (Some(old), Some(new)) if old == new => {
                if mask != 0 {
                    changes.updated.push((row(new), mask));
                }
            }
            (Some(old), Some(new)) => {
                changes.deleted.push(row(old));
                changes.inserted.push(row(new));
            }
        }
    }
    (!changes.is_empty()).then_some(changes)
}
