//! Adjust Last Operation and command parameters (ADR-0049).

use mishmesh_runtime::{Document, ParamKind, SelectMode, units};
use mishmesh_store::Read;
use serde_json::json;

/// A cube in edit mode with everything selected.
fn edited_cube() -> Document {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    document.run("mesh.edit", &json!({})).unwrap();
    document.run("mesh.select_all", &json!({})).unwrap();
    document
}

fn faces(document: &Document) -> usize {
    document.editable().unwrap().form.faces().count()
}

fn extent(document: &Document) -> f32 {
    let editable = document.editable().unwrap();
    let form = &editable.form;
    form.points()
        .map(|p| form.position(p)[0].abs())
        .fold(0.0, f32::max)
}

#[test]
fn commands_list_their_parameters() {
    let document = Document::new();
    let bevel = document.command_params("mesh.bevel");
    assert_eq!(bevel.len(), 1);
    assert_eq!(bevel[0].name, "width");
    assert_eq!(bevel[0].kind, ParamKind::Length);
    assert_eq!(
        document.command_params("mesh.subdivide")[0].kind,
        ParamKind::Count
    );
    assert_eq!(
        document.command_params("mesh.decimate")[0].kind,
        ParamKind::Factor
    );
    assert_eq!(
        document.command_params("mesh.extrude")[0].kind,
        ParamKind::Vector
    );
    assert!(document.command_params("node.delete").is_empty());
    assert!(document.command_params("no.such").is_empty());
}

#[test]
fn adjusting_reruns_the_last_operation_as_one_step() {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let last = document.last_operation().unwrap();
    assert_eq!(last.id, "mesh.add_cube");
    assert_eq!(last.label, "Cube");

    document.run("mesh.edit", &json!({})).unwrap();
    assert!(extent(&document) > 0.99 && extent(&document) < 1.01);
    // Edit mode changes what an adjusted run would see.
    assert!(document.last_operation().is_none());
    document.run("mesh.edit", &json!({})).unwrap();

    document.undo();
    document.undo();
    let nodes = document.store().count::<mishmesh_document::Node>();
    document.run("mesh.add_cube", &json!({})).unwrap();
    document.adjust_last(&json!({"size": 4.0})).unwrap();
    document.adjust_last(&json!({"cuts": 2})).unwrap();
    // Still one cube, now 4 m with two cuts, and the size is kept from the earlier adjustment.
    assert_eq!(
        document.store().count::<mishmesh_document::Node>(),
        nodes + 1
    );
    assert_eq!(
        document.last_operation().unwrap().args,
        json!({"size": 4.0, "cuts": 2})
    );
    document.run("mesh.edit", &json!({})).unwrap();
    assert!(extent(&document) > 1.99 && extent(&document) < 2.01);
    assert_eq!(faces(&document), 24);
    document.run("mesh.edit", &json!({})).unwrap();

    // One undo goes back to before the cube.
    document.undo();
    document.undo();
    document.undo();
    assert_eq!(document.store().count::<mishmesh_document::Node>(), nodes);
}

#[test]
fn bevel_width_can_be_adjusted() {
    let mut document = edited_cube();
    document.run("mesh.bevel", &json!({"width": 0.2})).unwrap();
    assert_eq!(faces(&document), 26);
    document.adjust_last(&json!({"width": 0.5})).unwrap();
    assert_eq!(faces(&document), 26);
    assert_eq!(
        document.last_operation().unwrap().args,
        json!({"width": 0.5})
    );
    // The bevelled faces sit 0.5 in from the corners, not 0.2.
    let editable = document.editable().unwrap();
    let form = &editable.form;
    let inner = form
        .points()
        .map(|p| form.position(p))
        .filter(|at| (at[0] - 1.0).abs() < 1e-4 && (at[1] - 1.0).abs() > 1e-4)
        .map(|at| at[1].abs())
        .fold(0.0, f32::max);
    assert!((inner - 0.5).abs() < 1e-3, "{inner}");
    document.undo();
    assert_eq!(faces(&document), 6);
}

#[test]
fn other_changes_end_the_last_operation() {
    let mut document = edited_cube();
    document.run("mesh.bevel", &json!({"width": 0.2})).unwrap();
    assert!(document.last_operation().is_some());
    document.undo();
    assert!(document.last_operation().is_none());
    assert!(document.adjust_last(&json!({"width": 0.1})).is_err());

    document.run("mesh.bevel", &json!({"width": 0.2})).unwrap();
    document.run("mesh.select_none", &json!({})).unwrap();
    assert!(document.last_operation().is_none());

    // Selecting other nodes isn't undoable, but ends it too.
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    document.select(&[], SelectMode::Replace);
    assert!(document.last_operation().is_none());
}

#[test]
fn a_failing_adjustment_keeps_the_old_result() {
    let mut document = edited_cube();
    document
        .run("mesh.subdivide", &json!({"levels": 1}))
        .unwrap();
    let before = faces(&document);
    assert!(document.adjust_last(&json!({"levels": "many"})).is_err());
    assert_eq!(faces(&document), before);
    assert!(document.last_operation().is_some());
    document.adjust_last(&json!({"levels": 2})).unwrap();
    assert_eq!(faces(&document), 96);
}

#[test]
fn loop_cut_keeps_its_edge_and_extrude_moves_by_its_offset() {
    let mut document = edited_cube();
    document
        .run("mesh.loop_cut", &json!({"edge": 0, "cuts": 1}))
        .unwrap();
    let one = faces(&document);
    document.adjust_last(&json!({"cuts": 3})).unwrap();
    assert_eq!(faces(&document), one + 8);
    assert_eq!(
        document.last_operation().unwrap().args,
        json!({"edge": 0, "cuts": 3})
    );

    let mut document = edited_cube();
    document.run("mesh.select_faces", &json!({})).unwrap();
    document.run("mesh.select_none", &json!({})).unwrap();
    document.select_elements(&[0], mishmesh_mesh::polygon::SelectOp::Replace);
    let centre = |document: &Document| {
        let editable = document.editable().unwrap();
        let points = editable.form.selected_points();
        points
            .iter()
            .map(|&p| glam::Vec3::from(editable.form.position(p)))
            .sum::<glam::Vec3>()
            / points.len() as f32
    };
    document.run("mesh.extrude", &json!({})).unwrap();
    let points = document.editable().unwrap().form.points().count();
    let start = centre(&document);
    document
        .adjust_last(&json!({"offset": [3.0, 0.0, 0.0]}))
        .unwrap();
    assert_eq!(document.editable().unwrap().form.points().count(), points);
    assert!((centre(&document) - start - glam::Vec3::X * 3.0).length() < 1e-4);
}

#[test]
fn a_modal_tool_remembers_its_result() {
    let mut document = edited_cube();
    document.run("mesh.select_faces", &json!({})).unwrap();
    document.run("mesh.select_none", &json!({})).unwrap();
    document.select_elements(&[0], mishmesh_mesh::polygon::SelectOp::Replace);
    // A tool that changed nothing isn't remembered: adjusting it would undo the selection.
    document.begin_interaction("Inset");
    document.end_interaction();
    document.remember_operation("mesh.inset", &json!({"width": 0.25}));
    assert!(document.last_operation().is_none());

    document.begin_interaction("Inset");
    document.run("mesh.inset", &json!({})).unwrap();
    document.end_interaction();
    document.remember_operation("mesh.inset", &json!({"width": 0.25}));
    assert_eq!(document.last_operation().unwrap().id, "mesh.inset");
    let faces_after = faces(&document);
    document.adjust_last(&json!({"width": 0.5})).unwrap();
    assert_eq!(faces(&document), faces_after);
    document.undo();
    assert_eq!(faces(&document), 6);
    assert_eq!(document.undo_label(), Some("Select"));
}

#[test]
fn typed_values_read_units() {
    assert_eq!(units::parse("5cm", ParamKind::Length), Some(0.05));
    assert_eq!(units::parse("50", ParamKind::Factor), Some(0.5));
    assert_eq!(units::parse("nope", ParamKind::Length), None);
}

#[test]
fn moving_turning_and_scaling_by_an_amount() {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let node = *document.selection().last().unwrap();
    let trs = |document: &Document| mishmesh_runtime::anim::posed_trs(document.store(), node);

    document
        .run("transform.move", &json!({"offset": [1.0, 2.0, 0.0]}))
        .unwrap();
    assert_eq!(trs(&document).0, [1.0, 2.0, 0.0]);
    document
        .adjust_last(&json!({"offset": [0.0, 0.0, 3.0]}))
        .unwrap();
    assert_eq!(trs(&document).0, [0.0, 0.0, 3.0]);

    document
        .run(
            "transform.rotate",
            &json!({"angle": 90.0, "axis": [0.0, 0.0, 1.0]}),
        )
        .unwrap();
    let turned = glam::Quat::from_array(trs(&document).1);
    assert!(turned.angle_between(glam::Quat::from_rotation_z(90f32.to_radians())) < 1e-4);
    document.adjust_last(&json!({"angle": 45.0})).unwrap();
    let turned = glam::Quat::from_array(trs(&document).1);
    assert!(turned.angle_between(glam::Quat::from_rotation_z(45f32.to_radians())) < 1e-4);

    document
        .run("transform.scale", &json!({"factors": [2.0, 1.0, 1.0]}))
        .unwrap();
    assert_eq!(trs(&document).2, [2.0, 1.0, 1.0]);

    // In edit mode the selected points move, about their centre.
    document.run("mesh.edit", &json!({})).unwrap();
    document.run("mesh.select_all", &json!({})).unwrap();
    document
        .run("transform.scale", &json!({"factors": [0.5, 0.5, 0.5]}))
        .unwrap();
    assert!(extent(&document) > 0.49 && extent(&document) < 0.51);
    document
        .adjust_last(&json!({"factors": [2.0, 2.0, 2.0]}))
        .unwrap();
    assert!(extent(&document) > 1.99 && extent(&document) < 2.01);
    assert_eq!(
        document.command_params("transform.rotate")[0].kind,
        ParamKind::Angle
    );
}

#[test]
fn bisects_clearing_is_switched_on_afterwards() {
    let mut document = edited_cube();
    let cut = json!({"point": [0.0, 0.0, 0.0], "normal": [1.0, 0.0, 0.0]});
    document.run("mesh.bisect", &cut).unwrap();
    let kinds: Vec<_> = document
        .command_params("mesh.bisect")
        .iter()
        .map(|p| (p.name, p.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("clear_inner", ParamKind::Toggle),
            ("clear_outer", ParamKind::Toggle)
        ]
    );
    let both_halves = faces(&document);
    assert_eq!(both_halves, 10, "the four side faces are each cut in two");

    // Clearing the inner half keeps the plane's cut and drops what lies behind it.
    document.adjust_last(&json!({"clear_inner": true})).unwrap();
    assert_eq!(document.last_operation().unwrap().id, "mesh.bisect");
    assert_eq!(faces(&document), 5);
    let editable = document.editable().unwrap();
    let form = &editable.form;
    assert!(form.points().all(|p| form.position(p)[0] > -1e-4));

    // Switched off again, both halves are back; one undo leaves the cube as it was.
    document
        .adjust_last(&json!({"clear_inner": false}))
        .unwrap();
    assert_eq!(faces(&document), both_halves);
    document.undo();
    assert_eq!(faces(&document), 6);
}
