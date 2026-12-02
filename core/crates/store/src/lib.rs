//! The MishMesh data store.
//!
//! All application state lives here as fixed-schema, columnar tables:
//!
//! - rows are addressed by generational handles; foreign keys are handle columns,
//! - columns are stored as chunked copy-on-write arrays with per-chunk revision stamps,
//! - tables are classed as *Authored*, *Session* or *Derived* (persistence and undo policy),
//! - every write happens inside a single-writer transaction whose commit appends a change set to
//!   the journal, which consumers drain through their own cursors,
//! - snapshots are cheap and give background readers a consistent, lock-free view,
//! - undo and redo swap in earlier table states and are commits of their own; undo groups
//!   coalesce many commits into one step.
//!
//! ```
//! use mishmesh_store::{Handle, OrderKey, Read, Store, Table};
//!
//! /// One table: a column per field, `Column` constants (`Node::LABEL`, …), an index on `parent`.
//! #[derive(Table, Clone, Debug, PartialEq)]
//! #[table(class = Authored)]
//! pub struct Node {
//!     pub label: String,
//!     #[index]
//!     pub parent: Option<Handle<Node>>,
//!     pub order: OrderKey,
//!     pub translation: [f32; 3],
//! }
//!
//! let mut store = Store::new();
//! store.register::<Node>();
//! store.cascade_delete(Node::PARENT);
//!
//! let mut tx = store.begin("Add nodes");
//! let root = tx.insert_row(Node {
//!     label: "Root".into(),
//!     parent: None,
//!     order: OrderKey::first(),
//!     translation: [0.0; 3],
//! });
//! let child = tx.insert::<Node>(); // all defaults, then set columns one by one
//! tx.set(Node::PARENT, child, Some(root)).unwrap();
//! tx.set(Node::TRANSLATION, child, [0.0, 1.0, 0.0]).unwrap();
//! tx.commit();
//!
//! assert_eq!(store.get_row(root).unwrap().label, "Root");
//! assert_eq!(store.rows_by_ordered(Node::PARENT, root, Node::ORDER), [child]);
//! store.undo();
//! assert!(!store.contains(root));
//! ```
//!
//! Foreign-key columns (`Option<Handle<U>>`) can be indexed ([`IndexDef`], [`Read::rows_by`]), and
//! delete observers run inside the transaction ([`Store::on_delete`], [`Store::cascade_delete`]).
//!
//! Ordered relations use [`OrderKey`] columns and [`Read::rows_by_ordered`].
//!
//! Not here yet: range records for bulk changes. See `docs/architecture/02-data-model.md` and
//! `03-transactions-and-change-tracking.md` in the workspace repository.

mod changes;
mod column;
mod dynamic;
mod handle;
mod journal;
mod order;
mod reflect;
mod schema;
mod store;
mod table;

pub use changes::{ChangeSet, ColumnMask, Origin, TableChanges};
pub use dynamic::{ColumnKind, TableSpec};
pub use handle::{AnyHandle, Handle, Revision, RowRef, TableId};
pub use journal::{CursorId, CursorRead};
pub use order::OrderKey;
pub use reflect::{Dynamic, Reflect, ReflectError};
pub use schema::{Column, ColumnDef, Hint, IndexDef, Key, Table, TableClass, Value};
pub use store::{Read, Row, Snapshot, Store, StoreError, TableInfo, Transaction, View};

/// `#[derive(Table)]`: see the crate docs.
pub use mishmesh_store_derive::Table;
