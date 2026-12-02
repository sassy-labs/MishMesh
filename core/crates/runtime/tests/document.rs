use mishmesh_document::Node;
use mishmesh_runtime::{
    Changes, CommandError, Document, OutlinerKind, SelectMode, math::euler_degrees_from_quat, pack,
};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn add(document: &mut Document, name: &str) -> Handle<Node> {
    document.run("node.add", &json!({ "name": name })).unwrap();
    *document
        .selection()
        .last()
        .expect("node.add selects the new node")
}

fn outline(document: &Document) -> Vec<(u32, String)> {
    document
        .outliner()
        .into_iter()
        .map(|row| (row.depth, row.label))
        .collect()
}

fn get<V: mishmesh_store::Value>(
    document: &Document,
    column: mishmesh_store::Column<Node, V>,
    node: Handle<Node>,
) -> V {
    document.store().get(column, node).unwrap().clone()
}

#[test]
fn new_document_has_one_scene() {
    let document = Document::new();
    assert_eq!(outline(&document), [(0, "Scene".to_owned())]);
    assert!(
        !document.store().can_undo(),
        "creating the document isn't an undo step"
    );
    assert!(!document.is_modified());
}

#[test]
fn add_nests_under_the_active_node_and_selects() {
    let mut document = Document::new();
    let a = add(&mut document, "A");
    let b = add(&mut document, "B");
    document.select(&[a], SelectMode::Replace);
    let c = add(&mut document, "C");
    assert_eq!(document.selection(), [c]);
    assert_eq!(get(&document, Node::PARENT, b), Some(a));
    assert_eq!(get(&document, Node::PARENT, c), Some(a));

    let changes = document.update();
    assert!(changes.document && changes.outliner && changes.selection);
    assert_eq!(
        outline(&document),
        [
            (0, "Scene".into()),
            (1, "A".into()),
            (2, "B".into()),
            (2, "C".into())
        ]
    );
    assert_eq!(document.update(), Changes::default(), "nothing new");
}

#[test]
fn delete_removes_subtrees_and_undo_restores_them() {
    let mut document = Document::new();
    let a = add(&mut document, "A");
    let b = add(&mut document, "B");
    document.select(&[a], SelectMode::Replace);
    document.run("node.delete", &json!({})).unwrap();
    assert!(!document.store().contains(a) && !document.store().contains(b));
    assert!(
        document.selection().is_empty(),
        "deleted nodes leave the selection"
    );
    assert!(matches!(
        document.run("node.delete", &json!({})),
        Err(CommandError::Disabled("node.delete"))
    ));
    assert!(!document.can_run("node.delete"));

    assert_eq!(document.undo_label(), Some("Delete"));
    document.undo();
    assert!(document.store().contains(a) && document.store().contains(b));
    document.update();
    assert_eq!(outline(&document).len(), 3);
}

#[test]
fn undoing_an_add_prunes_the_selection() {
    let mut document = Document::new();
    let a = add(&mut document, "A");
    document.update();
    document.undo();
    let changes = document.update();
    assert!(changes.selection && changes.outliner);
    assert!(document.selection().is_empty());
    assert!(!document.store().contains(a));
    assert_eq!(
        document.redo_label(),
        Some("Add Empty"),
        "pruning doesn't touch the redo stack"
    );
}

#[test]
fn rename_and_transform() {
    let mut document = Document::new();
    let a = add(&mut document, "A");
    let node = pack(a);
    document
        .run("node.rename", &json!({"node": node, "name": "Renamed"}))
        .unwrap();
    assert_eq!(get(&document, Node::NAME, a).as_deref(), Some("Renamed"));

    document
        .run(
            "node.set_transform",
            &json!({"node": node, "translation": [1, 2, 3], "rotation_euler": [0, 90, 0]}),
        )
        .unwrap();
    assert_eq!(get(&document, Node::TRANSLATION, a), [1.0, 2.0, 3.0]);
    let euler = euler_degrees_from_quat(get(&document, Node::ROTATION, a));
    assert!((euler[1] - 90.0).abs() < 1e-3, "{euler:?}");
    assert_eq!(get(&document, Node::SCALE, a), [1.0; 3], "untouched");

    assert!(matches!(
        document.run(
            "node.set_transform",
            &json!({"node": node, "scale": [1, 2]})
        ),
        Err(CommandError::InvalidArguments(_))
    ));
    assert!(matches!(
        document.run("node.nope", &json!({})),
        Err(CommandError::UnknownCommand(_))
    ));
    document.select(&[a], SelectMode::Replace);
    document.run("node.delete", &json!({})).unwrap();
    assert!(matches!(
        document.run("node.rename", &json!({"node": node, "name": "x"})),
        Err(CommandError::Stale(_))
    ));
}

#[test]
fn interactions_undo_as_one_step() {
    let mut document = Document::new();
    let a = add(&mut document, "A");
    let node = pack(a);
    document.begin_interaction("Move");
    for x in 1..=5 {
        document
            .run(
                "node.set_transform",
                &json!({"node": node, "translation": [x, 0, 0]}),
            )
            .unwrap();
        assert!(document.update().document, "every step is visible");
    }
    document.end_interaction();
    assert_eq!(document.undo_label(), Some("Move"));
    document.undo();
    assert_eq!(get(&document, Node::TRANSLATION, a), [0.0; 3]);
    assert_eq!(document.undo_label(), Some("Add Empty"));

    document.begin_interaction("Move");
    document
        .run(
            "node.set_transform",
            &json!({"node": node, "translation": [9, 9, 9]}),
        )
        .unwrap();
    document.cancel_interaction();
    assert_eq!(get(&document, Node::TRANSLATION, a), [0.0; 3]);
    assert!(
        !document.store().can_redo(),
        "cancelling leaves nothing to redo"
    );
}

#[test]
fn selection_modes() {
    let mut document = Document::new();
    let a = add(&mut document, "A");
    document.select(&[], SelectMode::Replace);
    let b = add(&mut document, "B");
    document.select(&[a], SelectMode::Add);
    assert_eq!(document.selection(), [b, a], "active last");
    document.select(&[b], SelectMode::Add);
    assert_eq!(document.selection(), [a, b], "re-selecting makes it active");
    document.select(&[a], SelectMode::Toggle);
    assert_eq!(document.selection(), [b]);
    document.update();
    document.select(&[a], SelectMode::Replace);
    let changes = document.update();
    assert!(changes.selection && !changes.document && !changes.outliner);
    assert!(
        !document.store().can_redo() || document.store().can_undo(),
        "selection isn't undoable"
    );
}

#[test]
fn modified_tracks_document_changes_only() {
    let mut document = Document::new();
    let a = add(&mut document, "A");
    document.update();
    assert!(document.is_modified());
    document.mark_saved();
    document.select(&[a], SelectMode::Replace);
    document.update();
    assert!(
        !document.is_modified(),
        "selection doesn't modify the document"
    );
}

#[test]
fn outliner_shows_scenes_and_orphans_of_opened_files() {
    let gltf = br#"{"asset":{"version":"2.0"},"scene":0,
        "scenes":[{"name":"One","nodes":[0]},{"nodes":[2]}],
        "nodes":[{"name":"root","children":[1]},{"name":"child"},{"name":"other"},{"name":"loose"}]}"#;
    let document = Document::open(gltf, &mut |_| Err(String::new())).unwrap();
    let rows = document.outliner();
    let summary: Vec<_> = rows
        .iter()
        .map(|r| (r.depth, r.label.as_str(), r.kind))
        .collect();
    assert_eq!(
        summary,
        [
            (0, "One", OutlinerKind::Scene),
            (1, "root", OutlinerKind::Node),
            (2, "child", OutlinerKind::Node),
            (0, "Scene 1", OutlinerKind::Scene),
            (1, "other", OutlinerKind::Node),
            (0, "loose", OutlinerKind::Orphan),
        ]
    );
    assert!(rows[1].has_children && !rows[2].has_children);
    assert!(
        !document.store().can_undo(),
        "opening a file isn't an undo step"
    );
}

#[test]
fn transform_edits_leave_the_outliner_alone() {
    let mut document = Document::new();
    let a = add(&mut document, "A");
    document.update();
    let node = pack(a);
    document
        .run(
            "node.set_transform",
            &json!({"node": node, "translation": [1, 2, 3]}),
        )
        .unwrap();
    let changes = document.update();
    assert!(changes.document && !changes.outliner, "{changes:?}");
    document
        .run("node.rename", &json!({"node": node, "name": "B"}))
        .unwrap();
    assert!(document.update().outliner);
}

#[test]
fn lights_are_added_at_the_placement_point() {
    let mut document = Document::new();
    assert!(
        document
            .menus()
            .any(|m| m.path == "Add" && m.shortcuts == ["Shift+A"]),
        "the Add menu pops up on Shift+A"
    );
    document.set_placement([1.0, 2.0, 3.0]);
    document.run("light.add_spot", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Add Spot Light"));
    let node = *document.selection().last().unwrap();
    let store = document.store();
    let row: mishmesh_document::Node = store.get_row(node).unwrap();
    assert_eq!(row.translation, [1.0, 2.0, 3.0]);
    assert_eq!(row.parent, None, "lights go in at the scene root");
    let light = mishmesh_document::light_of(store, node).expect("a light on the node");
    let light: mishmesh_document::Light = store.get_row(light).unwrap();
    assert_eq!(light.kind, mishmesh_document::LightKind::Spot);
    // It points down: the node's -Z turned to -Y, a quarter turn about -X.
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let [x, y, z, w] = row.rotation;
    assert!(
        (x + half).abs() < 1e-6 && y == 0.0 && z == 0.0 && (w - half).abs() < 1e-6,
        "{:?}",
        row.rotation
    );

    // The properties panel edits lights through `table.set`: kinds by name, no range as null.
    let light_row =
        mishmesh_runtime::pack(mishmesh_document::light_of(document.store(), node).unwrap());
    for (column, value) in [
        ("kind", json!("Directional")),
        ("range", json!(4.5)),
        ("range", json!(null)),
    ] {
        document
            .run("table.set", &json!({ "table": "Light", "row": light_row.to_string(), "column": column, "value": value }))
            .unwrap();
    }
    let edited: mishmesh_document::Light = document
        .store()
        .get_row(mishmesh_document::light_of(document.store(), node).unwrap())
        .unwrap();
    assert_eq!(
        (edited.kind, edited.range),
        (mishmesh_document::LightKind::Directional, None)
    );
    for _ in 0..3 {
        document.undo();
    }

    document.run("light.add_point", &json!({})).unwrap();
    let point = *document.selection().last().unwrap();
    let point_row: mishmesh_document::Node = document.store().get_row(point).unwrap();
    assert_eq!(
        point_row.rotation,
        [0.0, 0.0, 0.0, 1.0],
        "point lights stay unturned"
    );
    document.undo();
    document.undo();
    assert_eq!(document.store().count::<mishmesh_document::Light>(), 0);
    assert_eq!(document.store().count::<mishmesh_document::NodeLight>(), 0);
}

#[test]
fn showing_a_material_variant_is_viewing_state() {
    let file = json!({
        "asset": { "version": "2.0" },
        "extensions": { "KHR_materials_variants": { "variants": [{ "name": "Red" }] } },
        "materials": [{}, {}],
        "meshes": [{ "primitives": [{ "attributes": {}, "material": 0, "extensions": {
            "KHR_materials_variants": { "mappings": [{ "material": 1, "variants": [0] }] }
        } }] }]
    });
    let mut document =
        Document::open(file.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
    document.update();
    let variant = document
        .store()
        .rows::<mishmesh_document::MaterialVariant>()
        .next()
        .unwrap();
    assert_eq!(
        mishmesh_runtime::variants::shown_variant(document.store()),
        None,
        "files open on the defaults"
    );

    document
        .run(
            "variant.show",
            &json!({ "variant": mishmesh_runtime::pack(variant).to_string() }),
        )
        .unwrap();
    let changes = document.update();
    assert!(
        changes.pose && !changes.document,
        "a redraw, not a document change"
    );
    assert!(!document.is_modified());
    assert_eq!(document.undo_label(), None, "nothing to undo");
    assert_eq!(
        mishmesh_runtime::variants::shown_variant(document.store()),
        Some(variant)
    );

    document
        .run("variant.show", &json!({ "variant": null }))
        .unwrap();
    assert_eq!(
        mishmesh_runtime::variants::shown_variant(document.store()),
        None
    );

    document
        .run(
            "variant.show",
            &json!({ "variant": mishmesh_runtime::pack(variant).to_string() }),
        )
        .unwrap();
    document.with_transaction("Delete variant", |tx| tx.delete(variant).unwrap());
    assert_eq!(
        mishmesh_runtime::variants::shown_variant(document.store()),
        None,
        "back to the defaults"
    );
    assert!(
        document
            .run(
                "variant.show",
                &json!({ "variant": mishmesh_runtime::pack(variant).to_string() })
            )
            .is_err(),
        "a deleted variant"
    );
}

#[test]
fn deleting_objects_graphs_may_name_is_reported() {
    let open = |graphs: bool| {
        let mut json = json!({
            "asset": { "version": "2.0" },
            "scenes": [{ "nodes": [0, 1] }],
            "nodes": [{ "name": "A" }, { "name": "B" }]
        });
        if graphs {
            json["extensionsUsed"] = json!(["KHR_interactivity"]);
            json["extensions"] = json!({ "KHR_interactivity": { "graphs": [{ "nodes": [] }] } });
        }
        let mut document =
            Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
        document.update();
        document
    };
    let mut document = open(true);
    assert!(document.has_interactivity());
    let a = document.store().rows::<Node>().next().unwrap();
    add(&mut document, "C");
    assert!(!document.update().interactivity, "adding shifts nothing");
    document.select(&[a], SelectMode::Replace);
    document.run("node.delete", &json!({})).unwrap();
    assert!(document.update().interactivity);
    document.undo();
    assert!(
        !document.update().interactivity,
        "undo restores what was there"
    );

    let mut plain = open(false);
    assert!(!plain.has_interactivity());
    let a = plain.store().rows::<Node>().next().unwrap();
    plain.select(&[a], SelectMode::Replace);
    plain.run("node.delete", &json!({})).unwrap();
    assert!(!plain.update().interactivity);
}

#[test]
fn viewing_another_scene_leaves_the_file_alone() {
    use mishmesh_document::{Scene, SceneRoot};
    use mishmesh_runtime::scenes::shown_scene;
    let json = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "name": "Day", "nodes": [0] }, { "name": "Night", "nodes": [1] }],
        "nodes": [{ "name": "Sun" }, { "name": "Moon" }]
    });
    let mut document =
        Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
    document.update();
    let scenes: Vec<Handle<Scene>> = document.store().rows::<Scene>().collect();
    let (day, night) = (scenes[0], scenes[1]);
    assert_eq!(
        shown_scene(document.store()),
        Some(day),
        "files open on their default scene"
    );

    document
        .run("scene.view", &json!({ "scene": pack(night) }))
        .unwrap();
    let changes = document.update();
    assert!(
        changes.pose && changes.outliner,
        "the viewports and outliner follow"
    );
    assert!(
        !changes.document && !document.is_modified(),
        "viewing doesn't edit the file"
    );
    assert_eq!(document.undo_label(), None, "nor is it undoable");
    assert_eq!(shown_scene(document.store()), Some(night));
    let marked: Vec<(String, bool, bool)> = document
        .outliner()
        .into_iter()
        .filter(|row| row.kind == OutlinerKind::Scene)
        .map(|row| (row.label, row.default_scene, row.viewed))
        .collect();
    assert_eq!(
        marked,
        [("Day".into(), true, false), ("Night".into(), false, true)]
    );

    // New nodes go into the scene being looked at.
    document.select(&[], SelectMode::Replace);
    let star = add(&mut document, "Star");
    let in_night = document
        .store()
        .rows_by(SceneRoot::SCENE, night)
        .any(|root| *document.store().get(SceneRoot::NODE, root).unwrap() == Some(star));
    assert!(in_night);

    // Saving keeps Day as the default; the copy opens on it.
    let reopened = Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap();
    let first = reopened.store().rows::<Scene>().next();
    assert_eq!(shown_scene(reopened.store()), first);

    // Null goes back to the default scene.
    document
        .run("scene.view", &json!({ "scene": null }))
        .unwrap();
    assert_eq!(shown_scene(document.store()), Some(day));
}
