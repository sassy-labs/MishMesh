use std::sync::Arc;

use mishmesh_document::{Mesh, Node, Primitive};
use mishmesh_mesh::polygon::{SelectDomain, SelectOp};
use mishmesh_mesh::primitive::{
    AttributeData, ComponentType, ElementKind, Encoding, PrimitiveMode, Values,
};
use mishmesh_runtime::{CommandError, Document, SelectMode};
use mishmesh_store::{Handle, OrderKey, Read};
use serde_json::json;

fn data(kind: ElementKind, component: ComponentType, values: Values) -> Arc<AttributeData> {
    Arc::new(AttributeData {
        encoding: Encoding {
            component,
            normalized: false,
            kind,
        },
        values,
    })
}

/// A document with one node showing a unit square (two triangles, normals up), selected.
fn square() -> (Document, Handle<Node>, Handle<Mesh>) {
    let mut document = Document::new();
    document
        .run("node.add", &json!({ "name": "Square" }))
        .unwrap();
    let node = *document.selection().last().unwrap();
    let mesh = document.with_transaction("Add mesh", |tx| {
        let mesh = tx.insert_row(Mesh::default());
        tx.insert_row(Primitive {
            mesh: Some(mesh),
            order: OrderKey::first(),
            mode: PrimitiveMode::Triangles,
            attributes: Arc::new(vec![
                (
                    "NORMAL".into(),
                    data(
                        ElementKind::Vec3,
                        ComponentType::F32,
                        Values::F32([0.0, 1.0, 0.0].repeat(4)),
                    ),
                ),
                (
                    "POSITION".into(),
                    data(
                        ElementKind::Vec3,
                        ComponentType::F32,
                        Values::F32(vec![
                            0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0,
                        ]),
                    ),
                ),
            ]),
            indices: Some(data(
                ElementKind::Scalar,
                ComponentType::U16,
                Values::U32(vec![0, 1, 2, 0, 2, 3]),
            )),
            ..Primitive::default()
        });
        tx.set(Node::MESH, node, Some(mesh)).unwrap();
        mesh
    });
    document.update();
    (document, node, mesh)
}

fn primitive_positions(document: &Document, mesh: Handle<Mesh>) -> Vec<f64> {
    let store = document.store();
    let rows = store.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER);
    let row = store.get_row(rows[0]).unwrap();
    let positions = &row
        .attributes
        .iter()
        .find(|(n, _)| n == "POSITION")
        .unwrap()
        .1;
    (0..positions.values.len())
        .map(|i| positions.values.get(i))
        .collect()
}

#[test]
fn tab_promotes_and_toggles_edit_mode() {
    let (mut document, node, mesh) = square();
    assert!(document.edit_mode().is_none());
    assert_eq!(document.checked("mesh.edit"), Some(false));
    assert_eq!(document.checked("node.delete"), None, "not a mode");
    document.run("mesh.edit", &json!({})).unwrap();
    // Toolbars show the mode and the select mode from these.
    assert_eq!(document.checked("mesh.edit"), Some(true));
    assert_eq!(document.checked("mesh.select_points"), Some(true));
    assert_eq!(document.checked("mesh.select_faces"), Some(false));
    let state = document.edit_mode().expect("in edit mode");
    assert_eq!(
        (state.node, state.mesh, state.domain),
        (node, mesh, SelectDomain::Point)
    );
    assert_eq!(
        document.undo_label(),
        Some("Edit Mode"),
        "promotion is an undo step"
    );
    assert_eq!(
        document.editable().unwrap().form.face_count(),
        1,
        "one quad"
    );

    // Node deletion stands aside for element deletion in edit mode.
    assert_eq!(
        document.run("node.delete", &json!({})),
        Err(CommandError::Disabled("node.delete"))
    );

    document.run("mesh.select_faces", &json!({})).unwrap();
    assert_eq!(document.edit_mode().unwrap().domain, SelectDomain::Face);
    assert_eq!(document.checked("mesh.select_faces"), Some(true));
    assert_eq!(document.checked("mesh.select_points"), Some(false));

    document.run("mesh.edit", &json!({})).unwrap();
    assert!(document.edit_mode().is_none());
    document.run("mesh.edit", &json!({})).unwrap();
    assert!(
        document.edit_mode().is_some(),
        "re-entering doesn't promote again"
    );
    assert_eq!(document.undo_label(), Some("Edit Mode"));
}

#[test]
fn moving_points_derives_the_primitives_and_undoes() {
    let (mut document, _, mesh) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    let form = document.editable().unwrap().form.clone();
    let corner = form
        .points()
        .find(|&p| form.position(p) == [1.0, 0.0, 1.0])
        .unwrap();
    assert!(document.select_elements(&[corner], SelectOp::Replace));
    assert_eq!(
        document.editable().unwrap().form.selected_points(),
        [corner]
    );

    assert!(document.move_points(&[(corner, [1.0, 1.0, 1.0])]));
    assert!(
        primitive_positions(&document, mesh)
            .chunks(3)
            .any(|p| p == [1.0, 1.0, 1.0])
    );
    // The lifted corner tilts the face, and its normals follow.
    let editable = document.editable().unwrap();
    let normal = editable.form.attribute("NORMAL").unwrap();
    let tilted = editable
        .form
        .faces()
        .next()
        .map(|f| editable.form.face_normal(f))
        .unwrap();
    assert!(tilted.y < 0.99);
    let c = editable
        .form
        .face_corners(editable.form.faces().next().unwrap())
        .next()
        .unwrap();
    let n = normal.values.get_f64(c);
    assert!((n[1] as f32 - tilted.y).abs() < 1e-5, "{n:?} vs {tilted}");

    document.undo();
    assert!(
        primitive_positions(&document, mesh)
            .chunks(3)
            .all(|p| p[1] == 0.0)
    );
    document.undo();
    assert!(
        document
            .editable()
            .unwrap()
            .form
            .selected_points()
            .is_empty(),
        "selection undoes too"
    );
}

#[test]
fn undoing_the_promotion_leaves_edit_mode() {
    let (mut document, node, _) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    document.update();
    document.undo();
    let changes = document.update();
    assert!(changes.selection);
    assert!(document.edit_mode().is_none());
    // And the node is still selected, ready to enter again.
    assert_eq!(document.selection(), [node]);
    document.select(&[node], SelectMode::Replace);
    document.run("mesh.edit", &json!({})).unwrap();
    assert!(document.edit_mode().is_some());
}

#[test]
fn select_all_and_none() {
    let (mut document, _, _) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    document.run("mesh.select_all", &json!({})).unwrap();
    assert_eq!(document.editable().unwrap().form.selected_points().len(), 4);
    document.run("mesh.select_none", &json!({})).unwrap();
    assert!(!document.editable().unwrap().form.has_selection());
    let info = document
        .commands()
        .find(|c| c.id == "mesh.select_all")
        .unwrap();
    assert_eq!(
        info.shortcuts,
        ["A", "Ctrl+A"],
        "Blender's key and the Mac's"
    );
}

#[test]
fn delete_removes_selected_elements_and_undoes() {
    let (mut document, node, mesh) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    let info = document.commands().find(|c| c.id == "mesh.delete").unwrap();
    assert_eq!(
        info.shortcuts,
        ["X", "Backspace", "Ctrl+Backspace", "Del"],
        "Blender's key, the Mac's delete and ⌘⌫, and forward delete"
    );

    // Nothing selected: nothing changes, and no undo step.
    document.run("mesh.delete", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Edit Mode"));

    // One corner takes the quad and its two edges, leaving a bent line of three points.
    let form = document.editable().unwrap().form.clone();
    let corner = form
        .points()
        .find(|&p| form.position(p) == [1.0, 0.0, 1.0])
        .unwrap();
    document.select_elements(&[corner], SelectOp::Replace);
    document.run("mesh.delete", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Delete"));
    let form = document.editable().unwrap().form.clone();
    form.validate().unwrap();
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (3, 2, 0)
    );
    let store = document.store();
    assert!(
        store
            .rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER)
            .is_empty(),
        "no faces, no triangles"
    );
    assert_eq!(document.edit_mode().unwrap().node, node, "still editing");

    document.undo();
    assert_eq!(document.editable().unwrap().form.face_count(), 1);
    assert_eq!(primitive_positions(&document, mesh).len(), 12);

    // In face mode the face goes with its edges and points, which nothing else used.
    document.run("mesh.select_faces", &json!({})).unwrap();
    document.run("mesh.select_all", &json!({})).unwrap();
    document.run("mesh.delete", &json!({})).unwrap();
    let form = document.editable().unwrap().form.clone();
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (0, 0, 0)
    );
}

#[test]
fn extrude_adds_side_faces_selected_and_undoes() {
    let (mut document, _, mesh) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    let info = document
        .commands()
        .find(|c| c.id == "mesh.extrude")
        .unwrap();
    assert_eq!(info.shortcuts, ["E"]);

    // Nothing selected: nothing changes, and no undo step.
    document.run("mesh.extrude", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Edit Mode"));

    document.run("mesh.select_faces", &json!({})).unwrap();
    document.run("mesh.select_all", &json!({})).unwrap();
    document.run("mesh.extrude", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Extrude"));
    let form = document.editable().unwrap().form.clone();
    form.validate().unwrap();
    // The square and its four sides: an open box, still flat until the top is moved.
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (8, 12, 5)
    );
    let top = form.selected_points();
    assert_eq!(top.len(), 4);
    assert!(
        document.move_points(
            &top.iter()
                .map(|&p| {
                    let [x, y, z] = form.position(p);
                    (p, [x, y + 1.0, z])
                })
                .collect::<Vec<_>>()
        )
    );
    let positions = primitive_positions(&document, mesh);
    assert!(positions.chunks(3).any(|p| p[1] == 1.0), "derived");
    // The square has no sharp edges, so the box comes out smooth: its eight corners shared.
    assert_eq!(positions.len() / 3, 8);

    document.undo();
    document.undo();
    assert_eq!(document.editable().unwrap().form.face_count(), 1);
    assert_eq!(primitive_positions(&document, mesh).len(), 12);
}

#[test]
fn inset_with_a_width_and_undo() {
    let (mut document, _, mesh) = square();
    assert!(
        document.can_run("anim.insert_key"),
        "outside edit mode, I keys"
    );
    document.run("mesh.edit", &json!({})).unwrap();
    assert!(
        !document.can_run("anim.insert_key"),
        "in edit mode, I insets"
    );
    // No faces selected: nothing changes.
    document
        .run("mesh.inset", &json!({ "width": 0.25 }))
        .unwrap();
    assert_eq!(document.undo_label(), Some("Edit Mode"));
    assert!(matches!(
        document.run("mesh.inset", &json!({ "width": "wide" })),
        Err(CommandError::InvalidArguments(_))
    ));

    document.run("mesh.select_faces", &json!({})).unwrap();
    document.run("mesh.select_all", &json!({})).unwrap();
    document
        .run("mesh.inset", &json!({ "width": 0.25 }))
        .unwrap();
    assert_eq!(document.undo_label(), Some("Inset"));
    let form = document.editable().unwrap().form.clone();
    form.validate().unwrap();
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (8, 12, 5)
    );
    let mut inner: Vec<[f32; 3]> = form
        .selected_points()
        .iter()
        .map(|&p| form.position(p))
        .collect();
    inner.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(
        inner,
        [
            [0.25, 0.0, 0.25],
            [0.25, 0.0, 0.75],
            [0.75, 0.0, 0.25],
            [0.75, 0.0, 0.75]
        ]
    );
    // All flat and smooth: the eight points, shared by the five faces' triangles.
    assert_eq!(primitive_positions(&document, mesh).len(), 8 * 3);

    document.undo();
    assert_eq!(document.editable().unwrap().form.face_count(), 1);
}

#[test]
fn loop_cut_through_an_edge_and_undo() {
    let (mut document, _, mesh) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    let info = document
        .commands()
        .find(|c| c.id == "mesh.loop_cut")
        .unwrap();
    assert_eq!(
        info.shortcuts,
        ["Ctrl+R"],
        "Ctrl+R, which Qt makes Cmd+R on macOS"
    );
    assert!(matches!(
        document.run("mesh.loop_cut", &json!({})),
        Err(CommandError::InvalidArguments(_))
    ));
    assert!(matches!(
        document.run("mesh.loop_cut", &json!({ "edge": 999 })),
        Err(CommandError::InvalidArguments(_))
    ));

    let form = document.editable().unwrap().form.clone();
    let point = |at: [f32; 3]| form.points().find(|&p| form.position(p) == at).unwrap();
    let edge = form
        .edge_between(point([0.0, 0.0, 0.0]), point([1.0, 0.0, 0.0]))
        .unwrap();
    document
        .run("mesh.loop_cut", &json!({ "edge": edge, "cuts": 2 }))
        .unwrap();
    assert_eq!(document.undo_label(), Some("Loop Cut"));
    let form = document.editable().unwrap().form.clone();
    form.validate().unwrap();
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (8, 10, 3)
    );
    assert_eq!(form.selected_points().len(), 4, "the two new loops");
    assert_eq!(primitive_positions(&document, mesh).len(), 8 * 3);

    document.undo();
    assert_eq!(document.editable().unwrap().form.face_count(), 1);
}

#[test]
fn knife_cuts_along_a_path_and_undoes() {
    let (mut document, _, mesh) = square();
    let shortcuts = |id: &str| {
        document
            .commands()
            .find(|c| c.id == id)
            .unwrap()
            .shortcuts
            .to_vec()
    };
    assert_eq!(
        shortcuts("mesh.knife"),
        ["K", "Ctrl+K"],
        "Blender's K, and Cmd+K"
    );
    assert!(
        shortcuts("mesh.bisect").is_empty(),
        "none in Blender either"
    );
    assert!(
        document.run("mesh.knife", &json!({"path": []})).is_err(),
        "not in edit mode"
    );
    document.run("mesh.edit", &json!({})).unwrap();
    for bad in [
        json!({}),
        json!({"path": [{"edge": 999, "t": 0.5}]}),
        json!({"path": [{"face": 0}]}),
        json!({"path": [{"nothing": 1}]}),
    ] {
        assert!(
            matches!(
                document.run("mesh.knife", &bad),
                Err(CommandError::InvalidArguments(_))
            ),
            "{bad}"
        );
    }

    let form = document.editable().unwrap().form.clone();
    let point = |at: [f32; 3]| form.points().find(|&p| form.position(p) == at).unwrap();
    let face = form.faces().next().unwrap();
    // A cut ending inside the face does nothing, not even an undo step.
    document
        .run(
            "mesh.knife",
            &json!({"path": [
                {"point": point([0.0, 0.0, 0.0])},
                {"face": face, "at": [0.5, 0.0, 0.5]},
            ], "direction": [0.0, -1.0, 0.0]}),
        )
        .unwrap();
    assert_eq!(document.undo_label(), Some("Edit Mode"));

    // Corner to the middle of the far edge, through a point inside, seen from above.
    let far = form
        .edge_between(point([1.0, 0.0, 1.0]), point([1.0, 0.0, 0.0]))
        .unwrap();
    document
        .run(
            "mesh.knife",
            &json!({"path": [
                {"point": point([0.0, 0.0, 0.0])},
                {"face": face, "at": [0.5, 0.0, 0.25]},
                {"edge": far, "t": 0.5},
            ], "eye": [0.5, 5.0, 0.5]}),
        )
        .unwrap();
    assert_eq!(document.undo_label(), Some("Knife"));
    let form = document.editable().unwrap().form.clone();
    form.validate().unwrap();
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (6, 7, 2),
        "two new points, the far edge split, a pentagon and a quad"
    );
    let cut = form
        .edges()
        .filter(|&e| form.is_selected(SelectDomain::Edge, e))
        .count();
    assert_eq!(cut, 2, "the cut is selected");
    // The derived primitives show it, normals up.
    assert_eq!(primitive_positions(&document, mesh).len(), 6 * 3);

    document.undo();
    assert_eq!(document.editable().unwrap().form.face_count(), 1);
}

#[test]
fn bisect_cuts_the_selection_with_a_plane() {
    let (mut document, _, _) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    assert!(matches!(
        document.run("mesh.bisect", &json!({"point": [0.0, 0.0, 0.0]})),
        Err(CommandError::InvalidArguments(_))
    ));
    assert!(matches!(
        document.run(
            "mesh.bisect",
            &json!({"point": [0, 0, 0], "normal": [0, 0, 0]})
        ),
        Err(CommandError::InvalidArguments(_))
    ));
    // Nothing selected, nothing cut.
    document.run("mesh.select_none", &json!({})).unwrap();
    document
        .run(
            "mesh.bisect",
            &json!({"point": [0.5, 0.0, 0.0], "normal": [1.0, 0.0, 0.0]}),
        )
        .unwrap();
    assert_eq!(document.undo_label(), Some("Select None"));

    document.run("mesh.select_all", &json!({})).unwrap();
    document
        .run(
            "mesh.bisect",
            &json!({"point": [0.5, 0.0, 0.0], "normal": [1.0, 0.0, 0.0]}),
        )
        .unwrap();
    assert_eq!(document.undo_label(), Some("Bisect"));
    let form = document.editable().unwrap().form.clone();
    form.validate().unwrap();
    assert_eq!((form.point_count(), form.face_count()), (6, 2));
    document.undo();

    // Clearing the outer side keeps the half behind the plane.
    document
        .run(
            "mesh.bisect",
            &json!({"point": [0.25, 0.0, 0.0], "normal": [1.0, 0.0, 0.0], "clear_outer": true}),
        )
        .unwrap();
    let form = document.editable().unwrap().form.clone();
    form.validate().unwrap();
    assert_eq!((form.point_count(), form.face_count()), (4, 1));
    assert!(form.points().all(|p| form.position(p)[0] <= 0.25 + 1e-6));
}

#[test]
fn merge_commands_live_in_a_submenu_on_m() {
    let (mut document, _, mesh) = square();
    assert!(document.menus().any(|menu| menu
        == mishmesh_runtime::MenuInfo {
            path: "Mesh/Merge",
            shortcuts: &["M"],
        }));
    let merges: Vec<&str> = document
        .commands()
        .filter(|c| c.menu == Some("Mesh/Merge"))
        .map(|c| c.id)
        .collect();
    assert_eq!(
        merges,
        [
            "mesh.merge_center",
            "mesh.merge_collapse",
            "mesh.merge_distance"
        ]
    );
    document.run("mesh.edit", &json!({})).unwrap();

    // Nothing within reach by default; far enough, the square's corners all weld.
    document.run("mesh.select_all", &json!({})).unwrap();
    document.run("mesh.merge_distance", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Select All"));
    assert!(matches!(
        document.run("mesh.merge_distance", &json!({ "distance": -1 })),
        Err(CommandError::InvalidArguments(_))
    ));
    document
        .run("mesh.merge_distance", &json!({ "distance": 2.0 }))
        .unwrap();
    assert_eq!(document.undo_label(), Some("Merge by Distance"));
    let form = document.editable().unwrap().form.clone();
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (1, 0, 0)
    );
    assert!(
        document
            .store()
            .rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER)
            .is_empty(),
        "no faces, no triangles"
    );
    document.undo();

    // Collapse one edge: the quad becomes a triangle.
    let form = document.editable().unwrap().form.clone();
    let point = |at: [f32; 3]| form.points().find(|&p| form.position(p) == at).unwrap();
    document.select_elements(
        &[point([0.0, 0.0, 0.0]), point([1.0, 0.0, 0.0])],
        SelectOp::Replace,
    );
    document.run("mesh.merge_collapse", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Collapse"));
    let form = document.editable().unwrap().form.clone();
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (3, 3, 1)
    );
    assert_eq!(primitive_positions(&document, mesh).len(), 9);
}

#[test]
fn dissolve_by_select_mode_and_undo() {
    let (mut document, _, mesh) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    let info = document
        .commands()
        .find(|c| c.id == "mesh.dissolve")
        .unwrap();
    assert_eq!(info.shortcuts, ["Ctrl+X"]);
    // Nothing selected: nothing changes.
    document.run("mesh.dissolve", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Edit Mode"));

    // Cut the square in two, then dissolve the cut: one quad again.
    let form = document.editable().unwrap().form.clone();
    let point = |at: [f32; 3]| form.points().find(|&p| form.position(p) == at).unwrap();
    let edge = form
        .edge_between(point([0.0, 0.0, 0.0]), point([1.0, 0.0, 0.0]))
        .unwrap();
    document
        .run("mesh.loop_cut", &json!({ "edge": edge }))
        .unwrap();
    document.run("mesh.select_edges", &json!({})).unwrap();
    document.run("mesh.dissolve", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Dissolve"));
    let form = document.editable().unwrap().form.clone();
    form.validate().unwrap();
    assert_eq!(
        (form.point_count(), form.edge_count(), form.face_count()),
        (4, 4, 1),
        "the cut's ends, left with two edges each, go too"
    );
    assert_eq!(primitive_positions(&document, mesh).len(), 12);
    document.undo();
    assert_eq!(document.editable().unwrap().form.face_count(), 2);
}

#[test]
fn saved_files_reopen_with_their_polygon_form() {
    let (mut document, _, _) = square();
    document.run("mesh.edit", &json!({})).unwrap();
    document.run("mesh.select_faces", &json!({})).unwrap();
    document.run("mesh.select_all", &json!({})).unwrap();
    document
        .run("mesh.inset", &json!({ "width": 0.25 }))
        .unwrap();
    let saved = document.editable().unwrap().form.to_flat();

    let bytes = document.export_glb();
    let mut reopened = Document::open(&bytes, &mut |_| Err(String::new())).unwrap();
    let node = reopened
        .store()
        .rows::<Node>()
        .find(|&n| reopened.store().get(Node::MESH, n).unwrap().is_some())
        .unwrap();
    reopened.select(&[node], SelectMode::Replace);
    let before = reopened.undo_label().map(str::to_owned);
    reopened.run("mesh.edit", &json!({})).unwrap();
    assert!(reopened.edit_mode().is_some());
    assert_eq!(
        reopened.undo_label().map(str::to_owned),
        before,
        "already editable: entering edit mode promotes nothing"
    );
    assert_eq!(reopened.editable().unwrap().form.to_flat(), saved);
    assert!(
        !reopened.editable().unwrap().form.has_selection(),
        "selection isn't saved"
    );
}
