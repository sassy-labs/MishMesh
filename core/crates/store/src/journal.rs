use std::collections::VecDeque;
use std::sync::Arc;

use crate::changes::ChangeSet;
use crate::handle::{Revision, TableId};

/// A journal consumer, from [`Store::open_cursor`](crate::Store::open_cursor).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CursorId(u32);

/// Result of reading a cursor.
#[derive(Debug)]
pub enum CursorRead {
    /// Change sets since the last read, oldest first. With a table filter, only those touching
    /// one of the cursor's tables.
    Changes(Vec<Arc<ChangeSet>>),
    /// The cursor fell further behind than the journal keeps. Rebuild from the current state;
    /// the next read continues from here.
    Resync,
}

struct Cursor {
    next: Revision,
    tables: Option<Vec<TableId>>,
}

/// Append-only log of change sets. Entries are dropped once every cursor has read them, or when
/// the journal grows past its capacity (the cursors that missed them then get a resync).
pub(crate) struct Journal {
    entries: VecDeque<Arc<ChangeSet>>,
    cursors: Vec<Option<Cursor>>,
    capacity: usize,
}

impl Journal {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            cursors: Vec::new(),
            capacity: 1024,
        }
    }

    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.max(1);
        self.trim();
    }

    /// Opens a cursor that sees every change after `head`.
    pub fn open(&mut self, tables: Option<Vec<TableId>>, head: Revision) -> CursorId {
        let cursor = Cursor {
            next: head.next(),
            tables,
        };
        let slot = match self.cursors.iter().position(Option::is_none) {
            Some(slot) => {
                self.cursors[slot] = Some(cursor);
                slot
            }
            None => {
                self.cursors.push(Some(cursor));
                self.cursors.len() - 1
            }
        };
        CursorId(u32::try_from(slot).expect("fewer than 2^32 cursors"))
    }

    pub fn close(&mut self, id: CursorId) {
        if let Some(slot) = self.cursors.get_mut(id.0 as usize) {
            *slot = None;
        }
        self.trim();
    }

    pub fn append(&mut self, set: Arc<ChangeSet>) {
        self.entries.push_back(set);
        self.trim();
    }

    pub fn read(&mut self, id: CursorId, head: Revision) -> CursorRead {
        let cursor = self
            .cursors
            .get_mut(id.0 as usize)
            .and_then(Option::as_mut)
            .unwrap_or_else(|| panic!("cursor {id:?} is closed"));
        let oldest = self.entries.front().map_or(head.next(), |set| set.revision);
        let read = if cursor.next < oldest {
            CursorRead::Resync
        } else {
            let skip = usize::try_from(cursor.next.0 - oldest.0).unwrap_or(usize::MAX);
            let tables = cursor.tables.as_deref();
            CursorRead::Changes(
                self.entries
                    .iter()
                    .skip(skip)
                    .filter(|set| {
                        tables.is_none_or(|tables| {
                            set.tables.iter().any(|t| tables.contains(&t.table))
                        })
                    })
                    .cloned()
                    .collect(),
            )
        };
        cursor.next = head.next();
        self.trim();
        read
    }

    fn trim(&mut self) {
        let oldest_unread = self.cursors.iter().flatten().map(|c| c.next).min();
        while let Some(front) = self.entries.front() {
            let needed = oldest_unread.is_some_and(|next| front.revision >= next);
            if needed && self.entries.len() <= self.capacity {
                break;
            }
            self.entries.pop_front();
        }
    }
}
