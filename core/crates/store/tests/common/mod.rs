//! Test tables shared by the store's integration tests.

// Each test binary uses a different subset of these.
#![allow(dead_code)]

use mishmesh_store::{Handle, OrderKey, Table};

/// An undoable table with small chunks, so a dozen rows already span several, and an indexed
/// parent link to itself.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored, chunk_rows = 4)]
pub struct Item {
    pub value: i64,
    pub label: String,
    #[index]
    pub parent: Option<Handle<Item>>,
}

/// A derived (never undone) table.
#[derive(Table)]
#[table(class = Derived, chunk_rows = 4)]
pub struct Cache {
    pub value: i64,
}

/// Ordered entries of a list owned by an item, as in scene roots or skin joints.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(name = "ListEntry", class = Authored)]
pub struct Entry {
    #[index]
    pub list: Option<Handle<Item>>,
    pub order: OrderKey,
    pub name: String,
}
