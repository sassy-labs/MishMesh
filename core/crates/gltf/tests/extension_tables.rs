//! Extensions' tables (ADR-0015) travel in the `MISHMESH_tables` root extension.

use mishmesh_document as doc;
use mishmesh_gltf::{TABLES, export_glb, export_gltf_embedded, import, json};
use mishmesh_store::{ColumnKind, Dynamic, Read, RowRef, Store, TableClass, TableId, TableSpec};

fn id(row: RowRef) -> u64 {
    (u64::from(row.index) << 32) | u64::from(row.generation)
}

fn column(store: &Store, table: TableId, name: &str) -> u16 {
    let info = store.schema().find(|t| t.id == table).unwrap();
    info.columns.iter().position(|c| c.name() == name).unwrap() as u16
}

/// Two nodes; groups referencing each other's rows and tags referencing nodes and groups.
fn tagged() -> Store {
    let mut store = Store::new();
    doc::register(&mut store);
    let groups = store
        .define_table(&TableSpec {
            name: "ext.Groups".into(),
            class: TableClass::Authored,
            columns: vec![
                ("name".into(), ColumnKind::String),
                ("colour".into(), ColumnKind::Vector(3)),
            ],
            hints: Vec::new(),
        })
        .unwrap();
    let tags = store
        .define_table(&TableSpec {
            name: "ext.Tags".into(),
            class: TableClass::Authored,
            columns: vec![
                (
                    "node".into(),
                    ColumnKind::Ref {
                        table: "Node".into(),
                        cascade: true,
                    },
                ),
                (
                    "group".into(),
                    ColumnKind::Ref {
                        table: "ext.Groups".into(),
                        cascade: false,
                    },
                ),
                ("weight".into(), ColumnKind::Float),
                ("hidden".into(), ColumnKind::Bool),
                ("notes".into(), ColumnKind::Json),
            ],
            hints: Vec::new(),
        })
        .unwrap();
    store
        .define_table(&TableSpec {
            name: "ext.Scratch".into(),
            class: TableClass::Session,
            columns: vec![("x".into(), ColumnKind::Int)],
            hints: Vec::new(),
        })
        .unwrap();
    let mut tx = store.begin("Build");
    tx.insert_row(doc::Asset::default());
    let a = tx.insert_row(doc::Node {
        name: Some("A".into()),
        ..Default::default()
    });
    let b = tx.insert_row(doc::Node {
        name: Some("B".into()),
        ..Default::default()
    });
    let set = |tx: &mut mishmesh_store::Transaction<'_>, table, row, name: &str, value: Dynamic| {
        let column = {
            let info = tx.schema().find(|t| t.id == table).unwrap();
            info.columns.iter().position(|c| c.name() == name).unwrap() as u16
        };
        tx.set_dynamic(table, row, column, &value).unwrap();
    };
    let red = tx.insert_dynamic(groups).unwrap();
    set(&mut tx, groups, red, "name", Dynamic::String("red".into()));
    set(
        &mut tx,
        groups,
        red,
        "colour",
        Dynamic::List(vec![Dynamic::Float(1.0), Dynamic::Int(0), Dynamic::Int(0)]),
    );
    for (node, weight) in [(b, 0.5), (a, 2.0)] {
        let tag = tx.insert_dynamic(tags).unwrap();
        set(
            &mut tx,
            tags,
            tag,
            "node",
            Dynamic::Handle {
                table: "Node",
                id: id(node.row()),
            },
        );
        set(
            &mut tx,
            tags,
            tag,
            "group",
            Dynamic::Handle {
                table: "ext.Groups",
                id: id(red),
            },
        );
        set(&mut tx, tags, tag, "weight", Dynamic::Float(weight));
        set(
            &mut tx,
            tags,
            tag,
            "notes",
            Dynamic::map([("by", Dynamic::String("script".into()))]),
        );
    }
    tx.commit();
    store
}

fn load(bytes: &[u8]) -> Store {
    let mut store = Store::new();
    import(bytes, &mut |uri| Err(format!("no file {uri}")), &mut store).unwrap();
    store
}

#[test]
fn extension_tables_save_and_open() {
    let store = tagged();
    let bytes = export_glb(&store);
    let opened = load(&bytes);

    let tags = opened.table_named("ext.Tags").expect("the table is back");
    let groups = opened.table_named("ext.Groups").unwrap();
    assert!(
        opened.table_named("ext.Scratch").is_none(),
        "session tables aren't saved"
    );
    let info = opened.schema().find(|t| t.id == tags).unwrap();
    assert!(info.dynamic);
    assert_eq!(info.columns.len(), 5);

    let rows: Vec<RowRef> = opened.rows_of(tags).collect();
    assert_eq!(rows.len(), 2);
    let node_name = |row: RowRef| {
        let Dynamic::Handle { table: "Node", id } = opened
            .reflect(tags, row, column(&opened, tags, "node"))
            .unwrap()
        else {
            panic!("a node reference");
        };
        let node = mishmesh_store::Handle::<doc::Node>::from_bits(id);
        opened.get(doc::Node::NAME, node).unwrap().clone()
    };
    assert_eq!(node_name(rows[0]).as_deref(), Some("B"));
    assert_eq!(node_name(rows[1]).as_deref(), Some("A"));
    assert_eq!(
        opened
            .reflect(tags, rows[1], column(&opened, tags, "weight"))
            .unwrap(),
        Dynamic::Float(2.0)
    );
    assert_eq!(
        opened
            .reflect(tags, rows[0], column(&opened, tags, "notes"))
            .unwrap(),
        Dynamic::map([("by", Dynamic::String("script".into()))])
    );
    let Dynamic::Handle { table, id } = opened
        .reflect(tags, rows[0], column(&opened, tags, "group"))
        .unwrap()
    else {
        panic!("a group reference");
    };
    assert_eq!(table, "ext.Groups");
    let group = RowRef {
        index: (id >> 32) as u32,
        generation: id as u32,
    };
    assert_eq!(
        opened
            .reflect(groups, group, column(&opened, groups, "colour"))
            .unwrap(),
        Dynamic::List(vec![
            Dynamic::Float(1.0),
            Dynamic::Float(0.0),
            Dynamic::Float(0.0)
        ])
    );

    // Saving again gives the same file, and the extension isn't also kept as unknown data.
    assert_eq!(export_glb(&opened), bytes);
    let asset = opened.rows::<doc::Asset>().next().unwrap();
    assert!(
        opened
            .get(doc::Asset::ROOT_EXTENSIONS, asset)
            .unwrap()
            .is_none()
    );
    let root: json::Root = serde_json::from_str(&export_gltf_embedded(&opened)).unwrap();
    assert_eq!(root.extensions_used, [TABLES]);
    assert!(root.extensions_required.is_empty());

    // Cascades still hold after opening: deleting node A takes its tag.
    let mut opened = opened;
    let a = opened
        .rows::<doc::Node>()
        .find(|&n| opened.get(doc::Node::NAME, n).unwrap().as_deref() == Some("A"))
        .unwrap();
    let mut tx = opened.begin("Delete A");
    tx.delete(a).unwrap();
    tx.commit();
    assert_eq!(opened.rows_of(tags).count(), 1);
}

#[test]
fn documents_without_extension_tables_have_no_extension() {
    let mut store = Store::new();
    doc::register(&mut store);
    let mut tx = store.begin("Build");
    tx.insert_row(doc::Asset::default());
    tx.commit();
    let root: json::Root = serde_json::from_str(&export_gltf_embedded(&store)).unwrap();
    assert!(root.extensions_used.is_empty());
    assert!(root.extensions.is_none_or(|e| !e.contains_key(TABLES)));
}

#[test]
fn tables_referencing_each_other_come_back() {
    let mut store = Store::new();
    doc::register(&mut store);
    let spec = |name: &str, other: &str| TableSpec {
        name: name.into(),
        class: TableClass::Authored,
        columns: vec![(
            "other".into(),
            ColumnKind::Ref {
                table: other.into(),
                cascade: false,
            },
        )],
        hints: Vec::new(),
    };
    // The first can only name the second once it exists: extend it afterwards.
    store
        .define_table(&TableSpec {
            columns: vec![],
            ..spec("ext.A", "ext.B")
        })
        .unwrap();
    let b = store.define_table(&spec("ext.B", "ext.A")).unwrap();
    let a = store.define_table(&spec("ext.A", "ext.B")).unwrap();
    let mut tx = store.begin("Build");
    tx.insert_row(doc::Asset::default());
    let (ra, rb) = (tx.insert_dynamic(a).unwrap(), tx.insert_dynamic(b).unwrap());
    tx.set_dynamic(
        a,
        ra,
        0,
        &Dynamic::Handle {
            table: "ext.B",
            id: id(rb),
        },
    )
    .unwrap();
    tx.set_dynamic(
        b,
        rb,
        0,
        &Dynamic::Handle {
            table: "ext.A",
            id: id(ra),
        },
    )
    .unwrap();
    tx.commit();

    let opened = load(&export_glb(&store));
    let (a, b) = (
        opened.table_named("ext.A").unwrap(),
        opened.table_named("ext.B").unwrap(),
    );
    let (ra, rb) = (
        opened.rows_of(a).next().unwrap(),
        opened.rows_of(b).next().unwrap(),
    );
    assert_eq!(
        opened.reflect(a, ra, column(&opened, a, "other")).unwrap(),
        Dynamic::Handle {
            table: "ext.B",
            id: id(rb)
        }
    );
    assert_eq!(
        opened.reflect(b, rb, column(&opened, b, "other")).unwrap(),
        Dynamic::Handle {
            table: "ext.A",
            id: id(ra)
        }
    );
}

#[test]
fn the_frame_rate_saves_when_it_isnt_the_default() {
    let mut store = Store::new();
    doc::register(&mut store);
    let mut tx = store.begin("Build");
    let asset = tx.insert_row(doc::Asset::default());
    tx.commit();
    let root: json::Root = serde_json::from_str(&export_gltf_embedded(&store)).unwrap();
    assert!(
        root.extensions_used.is_empty(),
        "30 fps is the default: nothing written"
    );

    let mut tx = store.begin("24 fps");
    tx.set(doc::Asset::FRAME_RATE, asset, 24.0).unwrap();
    tx.commit();
    let root: json::Root = serde_json::from_str(&export_gltf_embedded(&store)).unwrap();
    assert_eq!(root.extensions_used, [mishmesh_gltf::TIMELINE]);
    let opened = load(&export_glb(&store));
    let asset = opened.rows::<doc::Asset>().next().unwrap();
    assert_eq!(*opened.get(doc::Asset::FRAME_RATE, asset).unwrap(), 24.0);
    assert!(
        opened
            .get(doc::Asset::ROOT_EXTENSIONS, asset)
            .unwrap()
            .is_none()
    );
}

#[test]
fn column_hints_save_and_an_extension_s_own_win() {
    use mishmesh_store::Hint;
    let spec = |hints: Vec<(&str, Hint)>| TableSpec {
        name: "ext.Lamp".into(),
        class: TableClass::Authored,
        columns: vec![
            ("tint".into(), ColumnKind::Vector(3)),
            ("spread".into(), ColumnKind::Float),
            ("mode".into(), ColumnKind::String),
        ],
        hints: hints.into_iter().map(|(c, h)| (c.to_owned(), h)).collect(),
    };
    let hint = |store: &Store, column: &str| {
        let info = store.schema().find(|t| t.name == "ext.Lamp").unwrap();
        let column = info.columns.iter().find(|c| c.name() == column).unwrap();
        column.hint().cloned()
    };
    let mut store = Store::new();
    doc::register(&mut store);
    store
        .define_table(&spec(vec![
            ("tint", Hint::Color),
            ("spread", Hint::Angle),
            ("mode", Hint::choices(&["soft", "hard"])),
        ]))
        .unwrap();
    let bytes = export_glb(&store);

    // Opened without the extension: the file's hints.
    let opened = load(&bytes);
    assert_eq!(hint(&opened, "tint"), Some(Hint::Color));
    assert_eq!(hint(&opened, "spread"), Some(Hint::Angle));
    assert_eq!(
        hint(&opened, "mode"),
        Some(Hint::choices(&["soft", "hard"]))
    );

    // An extension that defined the table first keeps its own hints; the file fills in the rest.
    let mut newer = Store::new();
    doc::register(&mut newer);
    newer
        .define_table(&spec(vec![("spread", Hint::Index)]))
        .unwrap();
    import(&bytes, &mut |uri| Err(format!("no file {uri}")), &mut newer).unwrap();
    assert_eq!(hint(&newer, "spread"), Some(Hint::Index));
    assert_eq!(hint(&newer, "tint"), Some(Hint::Color));

    // Defining it again updates the hints the definition names.
    newer
        .define_table(&spec(vec![("tint", Hint::Angle)]))
        .unwrap();
    assert_eq!(hint(&newer, "tint"), Some(Hint::Angle));
    assert_eq!(hint(&newer, "spread"), Some(Hint::Index));
}
