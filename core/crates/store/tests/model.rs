//! Property test: random sequences of transactions, rollbacks, undo, redo, undo groups and
//! snapshots, checked step by step against a simple reference model.
//!
//! After every step, the store must match the model (rows, values, undo/redo availability), a
//! mirror rebuilt only from journal change sets must match the store's live rows, and earlier
//! snapshots must be unchanged. Every insert must return a handle never issued before, even
//! after rollbacks and undos. Items carry an indexed parent link with cascading deletes; the index
//! must match a brute-force scan after every step.

use crate::common;

use std::collections::{BTreeMap, BTreeSet};

use common::{Cache, Item};
use mishmesh_store::{
    CursorId, CursorRead, Handle, Read, Revision, RowRef, Snapshot, Store, Transaction,
};
use proptest::collection::vec;
use proptest::prelude::*;

type Rows = BTreeMap<RowRef, i64>;
/// Item rows: value and parent.
type Items = BTreeMap<RowRef, (i64, Option<RowRef>)>;

#[derive(Clone, Debug)]
enum Write {
    Insert {
        derived: bool,
        value: i64,
    },
    Set {
        derived: bool,
        pick: usize,
        value: i64,
    },
    Delete {
        derived: bool,
        pick: usize,
    },
    SetParent {
        pick: usize,
        parent: Option<usize>,
    },
}

#[derive(Clone, Debug)]
enum Step {
    Transaction { writes: Vec<Write>, commit: bool },
    Undo,
    Redo,
    BeginGroup,
    EndGroup,
    CancelGroup,
    Snapshot,
}

fn write() -> impl Strategy<Value = Write> {
    prop_oneof![
        (any::<bool>(), -9i64..10).prop_map(|(derived, value)| Write::Insert { derived, value }),
        (any::<bool>(), any::<usize>(), -9i64..10).prop_map(|(derived, pick, value)| Write::Set {
            derived,
            pick,
            value
        }),
        (any::<bool>(), any::<usize>()).prop_map(|(derived, pick)| Write::Delete { derived, pick }),
        (any::<usize>(), proptest::option::of(any::<usize>()))
            .prop_map(|(pick, parent)| Write::SetParent { pick, parent }),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        6 => (vec(write(), 0..6), proptest::bool::weighted(0.8))
            .prop_map(|(writes, commit)| Step::Transaction { writes, commit }),
        2 => Just(Step::Undo),
        2 => Just(Step::Redo),
        1 => Just(Step::BeginGroup),
        1 => Just(Step::EndGroup),
        1 => Just(Step::CancelGroup),
        1 => Just(Step::Snapshot),
    ]
}

/// The reference: plain maps, and whole copies of the undoable table for undo and redo.
#[derive(Default)]
struct Model {
    items: Items,
    cache: Rows,
    undo: Vec<Items>,
    redo: Vec<Items>,
    /// `Some(None)`: a group is open but hasn't recorded anything yet.
    group: Option<Option<Items>>,
}

/// Deletes `row` and, like the store's cascade, every item whose parent it is.
fn delete_cascading(items: &mut Items, row: RowRef) {
    if items.remove(&row).is_none() {
        return;
    }
    let children: Vec<RowRef> = items
        .iter()
        .filter(|(_, (_, parent))| *parent == Some(row))
        .map(|(child, _)| *child)
        .collect();
    for child in children {
        delete_cascading(items, child);
    }
}

impl Model {
    fn end_group(&mut self) {
        if let Some(Some(before)) = self.group.take() {
            self.undo.push(before);
        }
    }

    fn can_undo(&self) -> bool {
        !self.undo.is_empty() || matches!(self.group, Some(Some(_)))
    }
}

struct Harness {
    store: Store,
    model: Model,
    /// Every row ever handed out, live or not, so writes also hit stale handles.
    seen_items: Vec<RowRef>,
    seen_cache: Vec<RowRef>,
    cursor: CursorId,
    mirror_items: BTreeSet<RowRef>,
    mirror_cache: BTreeSet<RowRef>,
    last_revision: Revision,
    snapshots: Vec<(Snapshot, Items, Rows)>,
}

impl Harness {
    fn new() -> Self {
        let mut store = Store::new();
        store.register::<Item>();
        store.register::<Cache>();
        store.cascade_delete(Item::PARENT);
        let cursor = store.open_cursor(None);
        Self {
            store,
            model: Model::default(),
            seen_items: Vec::new(),
            seen_cache: Vec::new(),
            cursor,
            mirror_items: BTreeSet::new(),
            mirror_cache: BTreeSet::new(),
            last_revision: Revision(0),
            snapshots: Vec::new(),
        }
    }

    fn run(&mut self, step: &Step) {
        match step {
            Step::Transaction { writes, commit } => self.transaction(writes, *commit),
            Step::Undo => {
                self.model.end_group();
                let expected = self.model.undo.pop();
                let undone = self.store.undo();
                assert_eq!(undone.is_some(), expected.is_some());
                if let Some(before) = expected {
                    let current = std::mem::replace(&mut self.model.items, before);
                    self.model.redo.push(current);
                }
            }
            Step::Redo => {
                self.model.end_group();
                let expected = self.model.redo.pop();
                let redone = self.store.redo();
                assert_eq!(redone.is_some(), expected.is_some());
                if let Some(after) = expected {
                    let current = std::mem::replace(&mut self.model.items, after);
                    self.model.undo.push(current);
                }
            }
            Step::BeginGroup => {
                self.model.end_group();
                self.model.group = Some(None);
                self.store.begin_undo_group("Group");
            }
            Step::EndGroup => {
                self.model.end_group();
                self.store.end_undo_group();
            }
            Step::CancelGroup => {
                let expected = self.model.group.take().flatten();
                let cancelled = self.store.cancel_undo_group();
                assert_eq!(cancelled.is_some(), expected.is_some());
                if let Some(before) = expected {
                    self.model.items = before;
                }
            }
            Step::Snapshot => self.snapshots.push((
                self.store.snapshot(),
                self.model.items.clone(),
                self.model.cache.clone(),
            )),
        }
        self.check();
    }

    fn transaction(&mut self, writes: &[Write], commit: bool) {
        let items_before = self.model.items.clone();
        let mut items = self.model.items.clone();
        let mut cache = self.model.cache.clone();
        let mut set_items = BTreeSet::new();

        let mut tx = self.store.begin("Step");
        for write in writes {
            match *write {
                Write::Insert {
                    derived: false,
                    value,
                } => {
                    let row = insert::<Item>(&mut tx, Item::VALUE, value);
                    assert!(!self.seen_items.contains(&row), "{row:?} was issued before");
                    self.seen_items.push(row);
                    items.insert(row, (value, None));
                }
                Write::Insert {
                    derived: true,
                    value,
                } => {
                    let row = insert::<Cache>(&mut tx, Cache::VALUE, value);
                    assert!(!self.seen_cache.contains(&row), "{row:?} was issued before");
                    self.seen_cache.push(row);
                    cache.insert(row, value);
                }
                Write::Set {
                    derived: false,
                    pick,
                    value,
                } => {
                    if let Some(row) = pick_row(&self.seen_items, pick) {
                        let result = tx.set(Item::VALUE, Handle::from_row(row), value);
                        assert_eq!(result.is_ok(), items.contains_key(&row));
                        if let Some(item) = items.get_mut(&row) {
                            item.0 = value;
                            set_items.insert(row);
                        }
                    }
                }
                Write::Set {
                    derived: true,
                    pick,
                    value,
                } => {
                    if let Some(row) = pick_row(&self.seen_cache, pick) {
                        let result = tx.set(Cache::VALUE, Handle::from_row(row), value);
                        assert_eq!(result.is_ok(), cache.contains_key(&row));
                        if result.is_ok() {
                            cache.insert(row, value);
                        }
                    }
                }
                Write::Delete {
                    derived: false,
                    pick,
                } => {
                    if let Some(row) = pick_row(&self.seen_items, pick) {
                        let result = tx.delete(Handle::<Item>::from_row(row));
                        assert_eq!(result.is_ok(), items.contains_key(&row));
                        delete_cascading(&mut items, row);
                    }
                }
                Write::Delete {
                    derived: true,
                    pick,
                } => {
                    if let Some(row) = pick_row(&self.seen_cache, pick) {
                        let result = tx.delete(Handle::<Cache>::from_row(row));
                        assert_eq!(result.is_ok(), cache.remove(&row).is_some());
                    }
                }
                Write::SetParent { pick, parent } => {
                    let Some(row) = pick_row(&self.seen_items, pick) else {
                        continue;
                    };
                    // Parents may be stale: the store doesn't validate foreign keys.
                    let parent = parent.and_then(|parent| pick_row(&self.seen_items, parent));
                    let result = tx.set(
                        Item::PARENT,
                        Handle::from_row(row),
                        parent.map(Handle::from_row),
                    );
                    assert_eq!(result.is_ok(), items.contains_key(&row));
                    if let Some(item) = items.get_mut(&row) {
                        item.1 = parent;
                        set_items.insert(row);
                    }
                }
            }
        }

        if !commit {
            tx.rollback();
            return;
        }
        tx.commit();

        // The store records an undo step when the undoable table changed: rows came or went, or
        // a surviving row was written.
        let undoable = !items_before.keys().eq(items.keys())
            || set_items
                .iter()
                .any(|row| items_before.contains_key(row) && items.contains_key(row));
        if undoable {
            self.model.redo.clear();
            match &mut self.model.group {
                None => self.model.undo.push(items_before),
                Some(record @ None) => *record = Some(items_before),
                Some(Some(_)) => {}
            }
        }
        self.model.items = items;
        self.model.cache = cache;
    }

    fn check(&mut self) {
        assert_eq!(items(&self.store), self.model.items);
        for &key in &self.seen_items {
            let indexed: Vec<RowRef> = self
                .store
                .rows_by(Item::PARENT, Handle::from_row(key))
                .map(Handle::row)
                .collect();
            let scanned: Vec<RowRef> = self
                .model
                .items
                .iter()
                .filter(|(_, (_, parent))| *parent == Some(key))
                .map(|(row, _)| *row)
                .collect();
            assert_eq!(indexed, scanned, "children of {key:?}");
        }
        assert_eq!(rows::<Cache>(&self.store, Cache::VALUE), self.model.cache);
        assert_eq!(self.store.count::<Item>(), self.model.items.len());
        assert_eq!(self.store.can_undo(), self.model.can_undo());
        assert_eq!(self.store.can_redo(), !self.model.redo.is_empty());

        let CursorRead::Changes(sets) = self.store.read_cursor(self.cursor) else {
            panic!("the journal's default capacity is never exceeded here");
        };
        let item_table = self.store.table_id::<Item>();
        for set in sets {
            assert_eq!(set.revision, Revision(self.last_revision.0 + 1));
            self.last_revision = set.revision;
            for changes in &set.tables {
                let mirror = if changes.table == item_table {
                    &mut self.mirror_items
                } else {
                    &mut self.mirror_cache
                };
                for row in &changes.deleted {
                    assert!(mirror.remove(row), "deleted row {row:?} wasn't live");
                }
                for row in &changes.inserted {
                    assert!(mirror.insert(*row), "inserted row {row:?} was already live");
                }
                for (row, _) in &changes.updated {
                    assert!(mirror.contains(row), "updated row {row:?} isn't live");
                }
            }
        }
        assert_eq!(self.last_revision, self.store.revision());
        assert!(self.mirror_items.iter().eq(self.model.items.keys()));
        assert!(self.mirror_cache.iter().eq(self.model.cache.keys()));

        for (snapshot, items, cache) in &self.snapshots {
            assert_eq!(&self::items(snapshot), items);
            assert_eq!(&rows::<Cache>(snapshot, Cache::VALUE), cache);
        }
    }
}

fn insert<T: mishmesh_store::Table>(
    tx: &mut Transaction<'_>,
    column: mishmesh_store::Column<T, i64>,
    value: i64,
) -> RowRef {
    let handle = tx.insert::<T>();
    tx.set(column, handle, value).unwrap();
    handle.row()
}

fn items(read: &impl Read) -> Items {
    read.rows::<Item>()
        .map(|item| {
            let value = *read.get(Item::VALUE, item).unwrap();
            let parent = read.get(Item::PARENT, item).unwrap().map(Handle::row);
            (item.row(), (value, parent))
        })
        .collect()
}

fn pick_row(seen: &[RowRef], pick: usize) -> Option<RowRef> {
    (!seen.is_empty()).then(|| seen[pick % seen.len()])
}

fn rows<T: mishmesh_store::Table>(
    read: &impl Read,
    column: mishmesh_store::Column<T, i64>,
) -> Rows {
    read.rows::<T>()
        .map(|handle| (handle.row(), *read.get(column, handle).unwrap()))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn store_matches_model(steps in vec(step(), 1..60)) {
        let mut harness = Harness::new();
        for step in &steps {
            harness.run(step);
        }
    }
}
