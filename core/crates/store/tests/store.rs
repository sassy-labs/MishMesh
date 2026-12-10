use crate::common;

use std::sync::Arc;

use common::{Cache, Entry, Item};
use mishmesh_store::{
    ChangeSet, Column, CursorId, CursorRead, Handle, OrderKey, Origin, Read, Revision, Store,
    StoreError, Table, TableClass,
};

fn store() -> Store {
    let mut store = Store::new();
    store.register::<Item>();
    store.register::<Cache>();
    store.register::<Entry>();
    store
}

fn add(store: &mut Store, value: i64) -> Handle<Item> {
    let mut tx = store.begin("Add item");
    let item = tx.insert::<Item>();
    tx.set(Item::VALUE, item, value).unwrap();
    tx.commit();
    item
}

fn set(store: &mut Store, item: Handle<Item>, value: i64) {
    let mut tx = store.begin("Set value");
    tx.set(Item::VALUE, item, value).unwrap();
    tx.commit();
}

fn values(read: &impl Read) -> Vec<i64> {
    read.rows::<Item>()
        .map(|item| *read.get(Item::VALUE, item).unwrap())
        .collect()
}

fn changes(store: &mut Store, cursor: CursorId) -> Vec<Arc<ChangeSet>> {
    match store.read_cursor(cursor) {
        CursorRead::Changes(changes) => changes,
        CursorRead::Resync => panic!("unexpected resync"),
    }
}

#[test]
fn insert_get_set_delete() {
    let mut store = store();
    let a = add(&mut store, 1);
    let b = add(&mut store, 2);
    assert_eq!(values(&store), [1, 2]);
    assert_eq!(store.count::<Item>(), 2);
    assert_eq!(store.get(Item::LABEL, a).unwrap(), "");

    let mut tx = store.begin("Edit");
    tx.update(Item::VALUE, a, |value| *value += 10).unwrap();
    tx.set(Item::LABEL, b, "b".to_owned()).unwrap();
    assert_eq!(
        tx.get(Item::VALUE, a),
        Ok(&11),
        "a transaction reads its own writes"
    );
    tx.delete(b).unwrap();
    assert_eq!(
        tx.delete(b),
        Err(StoreError::StaleHandle {
            table: "Item",
            row: b.row()
        })
    );
    tx.commit();

    assert_eq!(values(&store), [11]);
    assert!(!store.contains(b));
    assert!(store.get(Item::VALUE, b).is_err());
}

#[test]
fn reused_slots_get_new_generations() {
    let mut store = store();
    let a = add(&mut store, 1);
    let mut tx = store.begin("Delete");
    tx.delete(a).unwrap();
    tx.commit();

    let b = add(&mut store, 2);
    assert_eq!(b.index(), a.index(), "the freed slot is reused");
    assert_ne!(b.generation(), a.generation());
    assert!(!store.contains(a));
    assert_eq!(store.get(Item::VALUE, b), Ok(&2));
}

#[test]
fn dropped_transaction_rolls_back() {
    let mut store = store();
    let a = add(&mut store, 1);
    let cursor = store.open_cursor(None);
    let revision = store.revision();

    let b = {
        let mut tx = store.begin("Abandoned");
        tx.set(Item::VALUE, a, 5).unwrap();
        let b = tx.insert::<Item>();
        tx.delete(a).unwrap();
        b
    };

    assert_eq!(values(&store), [1]);
    assert!(store.contains(a));
    assert!(!store.contains(b));
    assert_eq!(store.revision(), revision);
    assert!(changes(&mut store, cursor).is_empty());

    let c = add(&mut store, 3);
    assert_eq!(c.index(), b.index());
    assert!(
        !store.contains(b),
        "a handle from a rolled-back insert never matches a later row"
    );
}

#[test]
fn commit_reports_net_changes() {
    let mut store = store();
    let a = add(&mut store, 1);
    let b = add(&mut store, 2);
    let cursor = store.open_cursor(None);

    let mut tx = store.begin("Mixed");
    let c = tx.insert::<Item>();
    tx.set(Item::LABEL, a, "a".to_owned()).unwrap();
    tx.delete(b).unwrap();
    let transient = tx.insert::<Item>();
    tx.delete(transient).unwrap();
    let revision = tx.commit().unwrap();

    let sets = changes(&mut store, cursor);
    assert_eq!(sets.len(), 1);
    let set = &sets[0];
    assert_eq!(set.revision, revision);
    assert_eq!(set.origin, Origin::Edit);
    assert_eq!(&*set.label, "Mixed");
    let items = set.table(store.table_id::<Item>()).unwrap();
    assert_eq!(items.inserted, [c.row()]);
    assert_eq!(items.deleted, [b.row()]);
    assert_eq!(items.updated, [(a.row(), 1 << Item::LABEL.index())]);

    let unchanged = store.begin("Nothing");
    assert_eq!(unchanged.commit(), None);
    assert_eq!(store.revision(), revision);
}

#[test]
fn undo_redo_round_trip() {
    let mut store = store();
    let a = add(&mut store, 1);
    let b = add(&mut store, 2);
    set(&mut store, a, 10);
    assert_eq!(store.undo_label(), Some("Set value"));

    store.undo().unwrap();
    assert_eq!(values(&store), [1, 2]);
    store.undo().unwrap();
    assert_eq!(values(&store), [1]);
    assert!(!store.contains(b));
    assert_eq!(store.redo_label(), Some("Add item"));

    store.redo().unwrap();
    assert!(
        store.contains(b),
        "redo brings back the same row and handle"
    );
    store.redo().unwrap();
    assert_eq!(values(&store), [10, 2]);
    assert_eq!(store.redo(), None);

    store.undo().unwrap();
    add(&mut store, 3);
    assert!(!store.can_redo(), "a new commit clears the redo stack");
}

#[test]
fn undo_and_redo_are_journaled_as_inverse_changes() {
    let mut store = store();
    let cursor = store.open_cursor(None);
    let item = add(&mut store, 1);

    let undo = store.undo().unwrap();
    store.redo().unwrap();
    let sets = changes(&mut store, cursor);
    assert_eq!(sets.len(), 3);
    let table = store.table_id::<Item>();

    assert_eq!(sets[1].revision, undo);
    assert_eq!(sets[1].origin, Origin::Undo);
    assert_eq!(sets[1].table(table).unwrap().deleted, [item.row()]);
    assert_eq!(sets[2].origin, Origin::Redo);
    assert_eq!(sets[2].table(table).unwrap().inserted, [item.row()]);
}

#[test]
fn undo_group_coalesces_commits() {
    let mut store = store();
    let item = add(&mut store, 0);
    let cursor = store.open_cursor(None);

    store.begin_undo_group("Drag");
    for value in 1..=3 {
        set(&mut store, item, value);
    }
    store.end_undo_group();
    assert_eq!(
        changes(&mut store, cursor).len(),
        3,
        "every frame is visible"
    );
    assert_eq!(store.undo_label(), Some("Drag"));

    store.undo().unwrap();
    assert_eq!(values(&store), [0], "one undo reverts the whole drag");
    assert_eq!(store.undo_label(), Some("Add item"));
}

#[test]
fn cancel_undo_group_reverts_without_redo() {
    let mut store = store();
    let item = add(&mut store, 0);
    store.begin_undo_group("Drag");
    set(&mut store, item, 5);
    set(&mut store, item, 6);

    store.cancel_undo_group().unwrap();
    assert_eq!(values(&store), [0]);
    assert!(!store.can_redo());
    assert_eq!(store.undo_label(), Some("Add item"));
}

#[test]
fn derived_tables_are_not_undone() {
    let mut store = store();
    let mut tx = store.begin("Add both");
    let item = tx.insert::<Item>();
    let cached = tx.insert::<Cache>();
    tx.set(Cache::VALUE, cached, 7).unwrap();
    tx.commit();
    let cursor = store.open_cursor(None);

    store.undo().unwrap();
    assert!(!store.contains(item));
    assert_eq!(store.get(Cache::VALUE, cached), Ok(&7));
    let sets = changes(&mut store, cursor);
    assert!(sets[0].table(store.table_id::<Cache>()).is_none());

    let mut tx = store.begin("Cache only");
    tx.set(Cache::VALUE, cached, 8).unwrap();
    tx.commit();
    assert!(!store.can_undo(), "derived-only commits leave no undo step");
}

#[test]
fn snapshots_are_isolated_and_shareable() {
    let mut store = store();
    let item = add(&mut store, 1);
    let snapshot = store.snapshot();

    set(&mut store, item, 2);
    add(&mut store, 3);

    assert_eq!(values(&snapshot), [1]);
    assert_eq!(values(&store), [2, 3]);
    let from_thread = std::thread::spawn(move || values(&snapshot))
        .join()
        .unwrap();
    assert_eq!(from_thread, [1]);
}

#[test]
fn writes_stamp_only_their_chunk() {
    let mut store = store();
    let items: Vec<_> = (0..12).map(|value| add(&mut store, value)).collect();
    let before = store.chunk_revisions(Item::VALUE).to_vec();
    let labels_before = store.chunk_revisions(Item::LABEL).to_vec();
    assert_eq!(before.len(), 3, "12 rows in chunks of 4");

    set(&mut store, items[5], 50);
    let after = store.chunk_revisions(Item::VALUE);
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1], store.revision());
    assert_eq!(after[2], before[2]);
    assert_eq!(
        store.chunk_revisions(Item::LABEL),
        labels_before.as_slice(),
        "other columns untouched"
    );

    let undo = store.undo().unwrap();
    let restored = store.chunk_revisions(Item::VALUE);
    assert_eq!(
        restored[1], undo,
        "undo stamps the chunks it restores, so bulk consumers notice"
    );
    assert_eq!(restored[0], before[0]);
}

#[test]
fn lagging_cursor_resyncs() {
    let mut store = store();
    store.set_journal_capacity(2);
    let cursor = store.open_cursor(None);
    for value in 0..3 {
        add(&mut store, value);
    }
    assert!(matches!(store.read_cursor(cursor), CursorRead::Resync));

    add(&mut store, 3);
    assert_eq!(changes(&mut store, cursor).len(), 1);
}

#[test]
fn cursor_filters_by_table() {
    let mut store = store();
    let caches = store.open_cursor(Some(&[store.table_id::<Cache>()]));
    add(&mut store, 1);
    let mut tx = store.begin("Cache");
    tx.insert::<Cache>();
    tx.commit();

    let sets = changes(&mut store, caches);
    assert_eq!(sets.len(), 1);
    assert_eq!(&*sets[0].label, "Cache");
    assert_eq!(sets[0].revision, Revision(2));
}

#[test]
fn schema_lists_tables_and_columns() {
    let store = store();
    let tables: Vec<_> = store.schema().collect();
    assert_eq!(tables.len(), 3);
    assert_eq!(tables[0].name, "Item");
    assert_eq!(tables[0].class, TableClass::Authored);
    let columns: Vec<_> = tables[0]
        .columns
        .iter()
        .map(|column| (column.name(), column.type_name()))
        .collect();
    assert_eq!(
        columns[..2],
        [("value", "i64"), ("label", "alloc::string::String")]
    );
    assert_eq!(columns[2].0, "parent");
    assert_eq!(tables[1].class, TableClass::Derived);
}

#[test]
#[should_panic(expected = "column Item.value holds i64, not f32")]
fn mistyped_column_key_panics() {
    let mut store = store();
    let item = add(&mut store, 1);
    let wrong: Column<Item, f32> = Column::new(0);
    let _ = store.get(wrong, item);
}

#[test]
fn store_types_are_thread_safe() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Store>();
    assert_send_sync::<mishmesh_store::Snapshot>();
}

fn child(store: &mut Store, parent: Handle<Item>) -> Handle<Item> {
    let mut tx = store.begin("Add child");
    let item = tx.insert::<Item>();
    tx.set(Item::PARENT, item, Some(parent)).unwrap();
    tx.commit();
    item
}

fn children(read: &impl Read, parent: Handle<Item>) -> Vec<Handle<Item>> {
    read.rows_by(Item::PARENT, parent).collect()
}

#[test]
fn index_follows_writes_rollback_and_undo() {
    let mut store = store();
    let a = add(&mut store, 1);
    let b = add(&mut store, 2);
    let c = child(&mut store, a);
    assert_eq!(children(&store, a), [c]);

    let mut tx = store.begin("Reparent");
    tx.set(Item::PARENT, c, Some(b)).unwrap();
    assert!(
        children(&tx, a).is_empty(),
        "the transaction sees its own index updates"
    );
    assert_eq!(children(&tx, b), [c]);
    tx.rollback();
    assert_eq!(children(&store, a), [c], "rollback restores the index");

    let mut tx = store.begin("Reparent");
    tx.update(Item::PARENT, c, |parent| *parent = Some(b))
        .unwrap();
    tx.commit();
    assert_eq!(children(&store, b), [c]);

    let mut tx = store.begin("Delete child");
    tx.delete(c).unwrap();
    tx.commit();
    assert!(children(&store, b).is_empty());

    store.undo().unwrap();
    assert_eq!(children(&store, b), [c], "undo restores the index");
    store.undo().unwrap();
    assert_eq!(children(&store, a), [c]);
}

#[test]
fn cascade_delete_removes_descendants() {
    let mut store = store();
    store.cascade_delete(Item::PARENT);
    let root = add(&mut store, 0);
    let child_a = child(&mut store, root);
    let grandchild = child(&mut store, child_a);
    let child_b = child(&mut store, root);
    let other = add(&mut store, 9);
    let cursor = store.open_cursor(None);

    let mut tx = store.begin("Delete root");
    tx.delete(root).unwrap();
    tx.commit();
    for gone in [root, child_a, grandchild, child_b] {
        assert!(!store.contains(gone));
    }
    assert!(store.contains(other));
    let sets = changes(&mut store, cursor);
    let mut deleted = sets[0]
        .table(store.table_id::<Item>())
        .unwrap()
        .deleted
        .clone();
    deleted.sort();
    let mut expected: Vec<_> = [root, child_a, grandchild, child_b]
        .iter()
        .map(|h| h.row())
        .collect();
    expected.sort();
    assert_eq!(deleted, expected, "one change set covers the whole cascade");

    store.undo().unwrap();
    assert_eq!(store.count::<Item>(), 5);
    assert_eq!(children(&store, root), [child_a, child_b]);
    assert_eq!(children(&store, child_a), [grandchild]);
}

#[test]
fn delete_observers_write_in_the_same_transaction() {
    let mut store = store();
    store.on_delete::<Item>(|tx, _deleted| {
        let log = tx.insert::<Cache>();
        tx.set(Cache::VALUE, log, 1).unwrap();
    });
    let item = add(&mut store, 1);
    let cursor = store.open_cursor(None);

    let mut tx = store.begin("Delete");
    tx.delete(item).unwrap();
    tx.commit();
    assert_eq!(store.count::<Cache>(), 1);
    let sets = changes(&mut store, cursor);
    assert_eq!(sets.len(), 1);
    assert!(sets[0].table(store.table_id::<Cache>()).is_some());
}

#[test]
fn derive_generates_schema_from_fields() {
    assert_eq!(
        Entry::TABLE_NAME,
        "ListEntry",
        "#[table(name = ...)] overrides the struct name"
    );
    assert_eq!(Item::TABLE_NAME, "Item");
    assert_eq!(Entry::CHUNK_ROWS, 64, "default chunk size");
    assert_eq!(Item::CHUNK_ROWS, 4);
    let names: Vec<_> = Entry::columns().iter().map(|c| c.name()).collect();
    assert_eq!(names, ["list", "order", "name"]);
    assert_eq!(
        (
            Entry::LIST.index(),
            Entry::ORDER.index(),
            Entry::NAME.index()
        ),
        (0, 1, 2)
    );
    assert_eq!(Entry::indexes().len(), 1);
}

#[test]
fn rows_insert_and_read_whole() {
    let mut store = store();
    let parent = add(&mut store, 0);
    let row = Item {
        value: 7,
        label: "seven".to_owned(),
        parent: Some(parent),
    };
    let mut tx = store.begin("Insert row");
    let item = tx.insert_row(row.clone());
    tx.commit();

    assert_eq!(store.get_row(item), Ok(row));
    assert_eq!(
        children(&store, parent),
        [item],
        "whole-row inserts maintain indexes"
    );
    store.undo();
    assert!(store.get_row::<Item>(item).is_err());
}

#[test]
fn ordered_relations_follow_order_keys() {
    let mut store = store();
    let list = add(&mut store, 0);
    let entry = |tx: &mut mishmesh_store::Transaction<'_>, name: &str, order: OrderKey| {
        tx.insert_row(Entry {
            list: Some(list),
            order,
            name: name.to_owned(),
        })
    };

    let mut tx = store.begin("Fill list");
    let a = entry(&mut tx, "a", OrderKey::first());
    let c = entry(&mut tx, "c", OrderKey::first().after());
    let b_key = OrderKey::between(
        Some(tx.get(Entry::ORDER, a).unwrap()),
        Some(tx.get(Entry::ORDER, c).unwrap()),
    );
    let b = entry(&mut tx, "b", b_key);
    tx.commit();
    assert_eq!(
        store.rows_by_ordered(Entry::LIST, list, Entry::ORDER),
        [a, b, c]
    );

    // Moving `c` to the front writes one row.
    let cursor = store.open_cursor(None);
    let front = store.get(Entry::ORDER, a).unwrap().before();
    let mut tx = store.begin("Move c first");
    tx.set(Entry::ORDER, c, front).unwrap();
    tx.commit();
    assert_eq!(
        store.rows_by_ordered(Entry::LIST, list, Entry::ORDER),
        [c, a, b]
    );
    let sets = changes(&mut store, cursor);
    let entries = sets[0].table(store.table_id::<Entry>()).unwrap();
    assert_eq!(entries.updated, [(c.row(), 1 << Entry::ORDER.index())]);
}
