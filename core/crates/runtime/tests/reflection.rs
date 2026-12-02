//! Reading any table generically and setting simple columns through `table.set` (ADR-0014).

use mishmesh_document::{Material, Node};
use mishmesh_runtime::reflect::to_json;
use mishmesh_runtime::{CommandError, Document, pack};
use mishmesh_store::{Read, TableClass};
use serde_json::json;

#[test]
fn tables_read_generically() {
    let mut document = Document::new();
    document.run("node.add", &json!({ "name": "Box" })).unwrap();
    let store = document.store();
    let table = store.table_named("Node").unwrap();
    let info = store.schema().find(|t| t.id == table).unwrap();
    assert_eq!(info.class, TableClass::Authored);
    let name = info
        .columns
        .iter()
        .position(|c| c.name() == "name")
        .unwrap() as u16;
    let rows: Vec<_> = store.rows_of(table).collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        to_json(&store.reflect(table, rows[0], name).unwrap()),
        json!("Box")
    );
    // Every column of every table reflects, handles naming their table.
    for info in store.schema() {
        for row in store.rows_of(info.id).collect::<Vec<_>>() {
            for column in 0..info.columns.len() as u16 {
                store.reflect(info.id, row, column).unwrap();
            }
        }
    }
    let root = store.table_named("SceneRoot").unwrap();
    let info = store.schema().find(|t| t.id == root).unwrap();
    let node = info
        .columns
        .iter()
        .position(|c| c.name() == "node")
        .unwrap() as u16;
    let row = store.rows_of(root).next().unwrap();
    assert_eq!(
        to_json(&store.reflect(root, row, node).unwrap())["$table"],
        "Node"
    );
}

#[test]
fn table_set_writes_simple_columns_undoably() {
    let mut document = Document::new();
    document.run("node.add", &json!({ "name": "Box" })).unwrap();
    let node = *document.selection().last().unwrap();
    let id = pack(node).to_string();

    document
        .run(
            "table.set",
            &json!({ "table": "Node", "row": id, "column": "translation", "value": [1, 2, 3.5] }),
        )
        .unwrap();
    assert_eq!(
        *document.store().get(Node::TRANSLATION, node).unwrap(),
        [1.0, 2.0, 3.5]
    );
    assert_eq!(document.undo_label(), Some("Set Value"));
    document.undo();
    assert_eq!(
        *document.store().get(Node::TRANSLATION, node).unwrap(),
        [0.0; 3]
    );

    // Handles go in as {"$table", "$id"}.
    let material = document.with_transaction("Add material", |tx| tx.insert::<Material>());
    let mesh = document.with_transaction("Add mesh", |tx| tx.insert::<mishmesh_document::Mesh>());
    document
        .run(
            "table.set",
            &json!({
                "table": "Node", "row": id, "column": "mesh",
                "value": { "$table": "Mesh", "$id": pack(mesh).to_string() },
            }),
        )
        .unwrap();
    assert_eq!(*document.store().get(Node::MESH, node).unwrap(), Some(mesh));

    let refused = |document: &mut Document, args: serde_json::Value| {
        assert!(
            matches!(
                document.run("table.set", &args),
                Err(CommandError::InvalidArguments(_))
            ),
            "{args}"
        );
    };
    // A handle to the wrong table, a foreign key that shapes the document, bulk data, a
    // session table, a missing column, a value of the wrong kind.
    refused(
        &mut document,
        json!({ "table": "Node", "row": id, "column": "mesh",
                "value": { "$table": "Material", "$id": pack(material) } }),
    );
    refused(
        &mut document,
        json!({ "table": "Node", "row": id, "column": "parent", "value": null }),
    );
    refused(
        &mut document,
        json!({ "table": "Node", "row": id, "column": "order", "value": [1] }),
    );
    refused(
        &mut document,
        json!({ "table": "SelectedNode", "row": 0, "column": "node", "value": null }),
    );
    refused(
        &mut document,
        json!({ "table": "Node", "row": id, "column": "colour", "value": 1 }),
    );
    refused(
        &mut document,
        json!({ "table": "Node", "row": id, "column": "name", "value": 5 }),
    );
    // A row that's gone is stale.
    document.run("node.delete", &json!({})).unwrap();
    assert!(matches!(
        document.run(
            "table.set",
            &json!({ "table": "Node", "row": id, "column": "name", "value": "x" })
        ),
        Err(CommandError::Stale(_))
    ));
}

#[test]
fn interactions_nest_into_one_undo_step() {
    let mut document = Document::new();
    document.begin_interaction("Outer");
    document.run("node.add", &json!({ "name": "A" })).unwrap();
    document.begin_interaction("Inner");
    document.run("node.add", &json!({ "name": "B" })).unwrap();
    // A nested cancel can't revert on its own; the outer interaction carries on.
    document.cancel_interaction();
    assert!(document.interacting());
    document.end_interaction();
    assert!(!document.interacting());
    assert_eq!(document.undo_label(), Some("Outer"));
    document.undo();
    assert_eq!(document.store().count::<Node>(), 0, "both nodes, one step");

    // Cancelling the outer one reverts everything inside it.
    document.begin_interaction("Outer");
    document.begin_interaction("Inner");
    document.run("node.add", &json!({})).unwrap();
    document.end_interaction();
    document.cancel_interaction();
    assert_eq!(document.store().count::<Node>(), 0);
}

#[test]
fn commands_added_at_run_time_replace_each_other_but_not_built_ins() {
    use mishmesh_runtime::{Command, CommandInfo, Context};
    use mishmesh_store::Transaction;

    struct Added(&'static str, &'static str);
    impl Command for Added {
        fn info(&self) -> CommandInfo {
            CommandInfo {
                id: self.0,
                label: self.1,
                menu: Some("Tools"),
                shortcuts: &[],
            }
        }
        fn run(
            &self,
            _tx: &mut Transaction<'_>,
            _context: &Context,
            _args: &serde_json::Value,
        ) -> Result<(), CommandError> {
            Ok(())
        }
    }
    let mut document = Document::new();
    document.add_command(Added("tools.grid", "Grid")).unwrap();
    document.add_command(Added("tools.grid", "Grid 2")).unwrap();
    let labels: Vec<&str> = document
        .commands()
        .filter(|c| c.id == "tools.grid")
        .map(|c| c.label)
        .collect();
    assert_eq!(labels, ["Grid 2"]);
    assert!(matches!(
        document.add_command(Added("node.add", "Mine")),
        Err(CommandError::InvalidArguments(_))
    ));
}

#[test]
fn extension_tables_take_rows_through_commands() {
    use mishmesh_store::{ColumnKind, TableSpec};

    let mut document = Document::new();
    let spec = TableSpec {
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
            ("tag".into(), ColumnKind::String),
        ],
        hints: Vec::new(),
    };
    let tags = document.define_table(&spec).unwrap();
    document.run("node.add", &json!({ "name": "Box" })).unwrap();
    let node = *document.selection().last().unwrap();
    let node_ref = json!({ "$table": "Node", "$id": pack(node).to_string() });
    for tag in ["red", "big"] {
        document
            .run(
                "table.insert",
                &json!({ "table": "ext.Tags", "values": { "node": node_ref, "tag": tag } }),
            )
            .unwrap();
    }
    assert_eq!(document.undo_label(), Some("Add Row"));
    let rows: Vec<_> = document.store().rows_of(tags).collect();
    assert_eq!(rows.len(), 2);
    let tag = 1;
    assert_eq!(
        to_json(&document.store().reflect(tags, rows[0], tag).unwrap()),
        json!("red")
    );

    let id = ((u64::from(rows[1].index) << 32) | u64::from(rows[1].generation)).to_string();
    document
        .run("table.delete", &json!({ "table": "ext.Tags", "row": id }))
        .unwrap();
    assert_eq!(document.store().rows_of(tags).count(), 1);
    // Deleting the node takes its tags along; undo brings both back.
    document.run("node.delete", &json!({})).unwrap();
    assert_eq!(document.store().rows_of(tags).count(), 0);
    document.undo();
    assert_eq!(document.store().rows_of(tags).count(), 1);

    for args in [
        json!({ "table": "Node" }),
        json!({ "table": "ext.Tags", "values": { "colour": 1 } }),
        json!({ "table": "ext.Tags", "values": { "tag": 5 } }),
        json!({ "table": "ext.Tags", "values": 3 }),
    ] {
        assert!(
            matches!(
                document.run("table.insert", &args),
                Err(CommandError::InvalidArguments(_))
            ),
            "{args}"
        );
    }
    assert!(
        document
            .define_table(&TableSpec {
                name: "Tags".into(),
                ..spec
            })
            .is_err()
    );
}

#[test]
fn tables_defined_later_still_mark_the_document_modified() {
    use mishmesh_store::{ColumnKind, TableSpec};

    let mut document = Document::new();
    document.update();
    for (name, class, modifies) in [
        ("ext.Notes", TableClass::Authored, true),
        ("ext.Scratch", TableClass::Session, false),
    ] {
        document.mark_saved();
        document
            .define_table(&TableSpec {
                name: name.into(),
                class,
                columns: vec![("n".into(), ColumnKind::Int)],
                hints: Vec::new(),
            })
            .unwrap();
        document
            .run(
                "table.insert",
                &json!({ "table": name, "values": { "n": 1 } }),
            )
            .unwrap();
        let changes = document.update();
        assert_eq!(changes.document, modifies, "{name}");
        assert_eq!(document.is_modified(), modifies, "{name}");
    }
}
