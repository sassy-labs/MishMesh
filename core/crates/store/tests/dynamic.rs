//! Tables defined at run time (ADR-0015).

use crate::common;

use common::Item;
use mishmesh_store::{
    ColumnKind, Dynamic, Read, RowRef, Store, StoreError, TableClass, TableId, TableSpec,
};

fn tags_spec() -> TableSpec {
    TableSpec {
        name: "ext.Tags".into(),
        class: TableClass::Authored,
        columns: vec![
            (
                "item".into(),
                ColumnKind::Ref {
                    table: "Item".into(),
                    cascade: true,
                },
            ),
            ("tag".into(), ColumnKind::String),
            ("weight".into(), ColumnKind::Float),
        ],
        hints: Vec::new(),
    }
}

fn column(store: &Store, table: TableId, name: &str) -> u16 {
    let info = store.schema().find(|t| t.id == table).unwrap();
    info.columns.iter().position(|c| c.name() == name).unwrap() as u16
}

fn handle(row: RowRef) -> u64 {
    (u64::from(row.index) << 32) | u64::from(row.generation)
}

#[test]
fn rows_start_with_defaults_and_writes_are_checked() {
    let mut store = Store::new();
    store.register::<Item>();
    let tags = store.define_table(&tags_spec()).unwrap();
    assert!(store.schema().find(|t| t.id == tags).unwrap().dynamic);
    let (tag, weight, item_col) = (
        column(&store, tags, "tag"),
        column(&store, tags, "weight"),
        column(&store, tags, "item"),
    );

    let mut tx = store.begin("Tag");
    let item = tx.insert::<Item>();
    let row = tx.insert_dynamic(tags).unwrap();
    assert_eq!(
        tx.reflect(tags, row, tag).unwrap(),
        Dynamic::String(String::new())
    );
    assert_eq!(tx.reflect(tags, row, weight).unwrap(), Dynamic::Float(0.0));
    tx.set_dynamic(tags, row, weight, &Dynamic::Int(2)).unwrap();
    assert_eq!(
        tx.reflect(tags, row, weight).unwrap(),
        Dynamic::Float(2.0),
        "ints widen"
    );
    assert!(matches!(
        tx.set_dynamic(tags, row, tag, &Dynamic::Int(1)),
        Err(StoreError::Reflect(_))
    ));
    let item_handle = Dynamic::Handle {
        table: "Item",
        id: handle(item.row()),
    };
    tx.set_dynamic(tags, row, item_col, &item_handle).unwrap();
    // A reference to a row that doesn't exist, or of another table, is refused.
    assert!(matches!(
        tx.set_dynamic(
            tags,
            row,
            item_col,
            &Dynamic::Handle {
                table: "Item",
                id: 99 << 32 | 1
            }
        ),
        Err(StoreError::StaleHandle { .. })
    ));
    assert!(
        tx.set_dynamic(
            tags,
            row,
            item_col,
            &Dynamic::Handle {
                table: "ext.Tags",
                id: 1
            }
        )
        .is_err()
    );
    // Core tables keep their own inserts.
    let items = tx.table_id::<Item>();
    assert!(matches!(
        tx.insert_dynamic(items),
        Err(StoreError::Definition(_))
    ));
    tx.commit();
    assert_eq!(store.reflect(tags, row, item_col).unwrap(), item_handle);
}

#[test]
fn cascading_references_follow_their_row_and_undo_brings_them_back() {
    let mut store = Store::new();
    store.register::<Item>();
    let tags = store.define_table(&tags_spec()).unwrap();
    let item_col = column(&store, tags, "item");
    let mut tx = store.begin("Tag");
    let item = tx.insert::<Item>();
    let other = tx.insert::<Item>();
    for target in [item, item, other] {
        let row = tx.insert_dynamic(tags).unwrap();
        tx.set_dynamic(
            tags,
            row,
            item_col,
            &Dynamic::Handle {
                table: "Item",
                id: handle(target.row()),
            },
        )
        .unwrap();
    }
    tx.commit();
    assert_eq!(store.rows_of(tags).count(), 3);

    let mut tx = store.begin("Delete item");
    tx.delete(item).unwrap();
    tx.commit();
    assert_eq!(store.rows_of(tags).count(), 1, "its two tags went with it");
    store.undo();
    assert_eq!(store.rows_of(tags).count(), 3);
}

#[test]
fn definitions_grow_but_dont_change() {
    let mut store = Store::new();
    store.register::<Item>();
    let tags = store.define_table(&tags_spec()).unwrap();
    let mut tx = store.begin("Tag");
    let row = tx.insert_dynamic(tags).unwrap();
    tx.commit();
    assert_eq!(
        store.define_table(&tags_spec()).unwrap(),
        tags,
        "the same definition again is fine"
    );

    let mut grown = tags_spec();
    grown.columns.push(("colour".into(), ColumnKind::Vector(3)));
    assert_eq!(store.define_table(&grown).unwrap(), tags);
    let colour = column(&store, tags, "colour");
    assert_eq!(
        store.reflect(tags, row, colour).unwrap(),
        Dynamic::List(vec![Dynamic::Float(0.0); 3]),
        "existing rows get the default"
    );
    // Undoing past the addition keeps the column: the saved states have it too.
    store.undo();
    assert_eq!(store.rows_of(tags).count(), 0);
    let mut tx = store.begin("Tag again");
    let fresh = tx.insert_dynamic(tags).unwrap();
    assert_eq!(
        tx.reflect(tags, fresh, colour).unwrap(),
        Dynamic::List(vec![Dynamic::Float(0.0); 3]),
        "the restored state has the column"
    );
    drop(tx);
    store.redo();
    assert_eq!(
        store.reflect(tags, row, colour).unwrap(),
        Dynamic::List(vec![Dynamic::Float(0.0); 3])
    );

    let refused = |spec: TableSpec, store: &mut Store| {
        assert!(
            matches!(store.define_table(&spec), Err(StoreError::Definition(_))),
            "{spec:?}"
        );
    };
    let mut changed = grown.clone();
    changed.columns[1].1 = ColumnKind::Int;
    refused(changed, &mut store);
    let mut fewer = grown.clone();
    fewer.columns.remove(1);
    refused(fewer, &mut store);
    let mut session = grown.clone();
    session.class = TableClass::Session;
    refused(session, &mut store);
    for name in ["Tags", "Item", ".x", "x."] {
        let mut spec = tags_spec();
        spec.name = name.into();
        refused(spec, &mut store);
    }
    let mut dangling = tags_spec();
    dangling.name = "ext.Other".into();
    dangling.columns[0].1 = ColumnKind::Ref {
        table: "Nope".into(),
        cascade: false,
    };
    refused(dangling, &mut store);
    let mut twice = tags_spec();
    twice.name = "ext.Twice".into();
    twice.columns.push(("tag".into(), ColumnKind::Bool));
    refused(twice, &mut store);
}
