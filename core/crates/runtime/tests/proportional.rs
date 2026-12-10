//! Proportional editing (ADR-0054).

use mishmesh_runtime::Document;
use mishmesh_runtime::proportional::{Falloff, state};
use serde_json::json;

#[test]
fn falloffs_go_from_one_at_the_selection_to_none_at_the_radius() {
    for name in Falloff::NAMES {
        let falloff = Falloff::parse(name).unwrap();
        assert_eq!(falloff.name(), name);
        assert!((falloff.weight(0.0, 2.0) - 1.0).abs() < 1e-6, "{name}");
        assert_eq!(falloff.weight(2.0, 2.0), 0.0, "{name}");
        assert_eq!(falloff.weight(3.0, 2.0), 0.0, "{name}");
        let half = falloff.weight(1.0, 2.0);
        assert!((0.0..=1.0).contains(&half), "{name}");
    }
    assert!((Falloff::Linear.weight(1.0, 2.0) - 0.5).abs() < 1e-6);
    assert!((Falloff::Smooth.weight(1.0, 2.0) - 0.5).abs() < 1e-6);
    assert!((Falloff::Sharp.weight(1.0, 2.0) - 0.25).abs() < 1e-6);
    assert_eq!(Falloff::Constant.weight(1.9, 2.0), 1.0);
}

#[test]
fn o_toggles_it_in_edit_mode_and_moves_take_the_points_around_along() {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    assert!(!document.can_run("mesh.proportional"), "edit mode only");
    document.run("mesh.edit", &json!({})).unwrap();
    assert_eq!(document.checked("mesh.proportional"), Some(false));
    document.run("mesh.proportional", &json!({})).unwrap();
    assert_eq!(document.checked("mesh.proportional"), Some(true));
    assert!(state(document.store()).enabled);
    // A setting, not an edit.
    assert_ne!(document.undo_label(), Some("Proportional Editing"));
    assert!(
        document
            .run("proportional.set", &json!({"radius": 0.0}))
            .is_err()
    );
    assert!(
        document
            .run("proportional.set", &json!({"falloff": "wobbly"}))
            .is_err()
    );

    // The top face up by 1: with a linear falloff over 4, the bottom points (2 below) go half
    // as far. Without `proportional`, only the top moves.
    document.run("mesh.select_faces", &json!({})).unwrap();
    let form = |document: &Document| document.editable().unwrap().form.clone();
    let f = form(&document);
    let top: Vec<u32> = f.points().filter(|&p| f.position(p)[1] > 0.0).collect();
    let bottom: Vec<u32> = f.points().filter(|&p| f.position(p)[1] < 0.0).collect();
    let faces: Vec<u32> = f
        .faces()
        .filter(|&face| f.face_points(face).all(|p| top.contains(&p)))
        .collect();
    document.select_elements(&faces, mishmesh_mesh::polygon::SelectOp::Replace);
    document
        .run(
            "transform.move",
            &json!({"offset": [0.0, 1.0, 0.0],
                    "proportional": {"radius": 4.0, "falloff": "linear"}}),
        )
        .unwrap();
    let f = form(&document);
    assert!(top.iter().all(|&p| (f.position(p)[1] - 2.0).abs() < 1e-5));
    assert!(
        bottom
            .iter()
            .all(|&p| (f.position(p)[1] + 0.5).abs() < 1e-5)
    );
    document.undo();
    document
        .run("transform.move", &json!({"offset": [0.0, 1.0, 0.0]}))
        .unwrap();
    let f = form(&document);
    assert!(
        bottom
            .iter()
            .all(|&p| (f.position(p)[1] + 1.0).abs() < 1e-5)
    );
}

#[test]
fn soft_selected_points_move_part_of_the_way_and_the_falloff_starts_from_them() {
    use mishmesh_mesh::polygon::SelectOp;
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    document.run("mesh.edit", &json!({})).unwrap();
    let form = |document: &Document| document.editable().unwrap().form.clone();
    let f = form(&document);
    let top: Vec<u32> = f.points().filter(|&p| f.position(p)[1] > 0.0).collect();
    let bottom: Vec<u32> = f.points().filter(|&p| f.position(p)[1] < 0.0).collect();

    // Nothing hard selected, the top points half selected: a move takes them half way.
    document.select_elements(&[], SelectOp::Replace);
    let half: Vec<(u32, f32)> = top.iter().map(|&p| (p, 0.5)).collect();
    assert!(document.set_soft_amounts(&half));
    let f = form(&document);
    assert!(top.iter().all(|&p| f.amount(p) == 0.5));
    assert!(!f.has_selection());
    assert_eq!(f.weighted_points().len(), top.len());
    document
        .run("transform.move", &json!({"offset": [0.0, 1.0, 0.0]}))
        .unwrap();
    let f = form(&document);
    assert!(top.iter().all(|&p| (f.position(p)[1] - 1.5).abs() < 1e-5));
    assert!(
        bottom
            .iter()
            .all(|&p| (f.position(p)[1] + 1.0).abs() < 1e-5)
    );
    document.undo();

    // With proportional editing, the falloff starts from their amount: the bottom points, 2
    // away over a linear 4, get half of half.
    document
        .run(
            "transform.move",
            &json!({"offset": [0.0, 1.0, 0.0],
                    "proportional": {"radius": 4.0, "falloff": "linear"}}),
        )
        .unwrap();
    let f = form(&document);
    assert!(top.iter().all(|&p| (f.position(p)[1] - 1.5).abs() < 1e-5));
    assert!(
        bottom
            .iter()
            .all(|&p| (f.position(p)[1] + 0.75).abs() < 1e-5)
    );
    document.undo();

    // Amounts stay between 0 and 1; a new selection clears them.
    document.set_soft_amounts(&[(top[0], 3.0), (top[1], -1.0)]);
    let f = form(&document);
    assert_eq!((f.soft(top[0]), f.soft(top[1])), (1.0, 0.0));
    assert!(document.select_elements(&[], SelectOp::Replace));
    assert!(form(&document).weighted_points().is_empty());
}
