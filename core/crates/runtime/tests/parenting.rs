//! Reparenting and reordering nodes (ADR-0053).

use glam::{Mat4, Quat, Vec3};
use mishmesh_document as doc;
use mishmesh_runtime::{Document, pack};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn world(read: &impl Read, node: Handle<doc::Node>) -> Mat4 {
    let mut matrix = Mat4::IDENTITY;
    let mut at = Some(node);
    while let Some(n) = at {
        let local = Mat4::from_scale_rotation_translation(
            Vec3::from(*read.get(doc::Node::SCALE, n).unwrap()),
            Quat::from_array(*read.get(doc::Node::ROTATION, n).unwrap()),
            Vec3::from(*read.get(doc::Node::TRANSLATION, n).unwrap()),
        );
        matrix = local * matrix;
        at = *read.get(doc::Node::PARENT, n).unwrap();
    }
    matrix
}

fn cube(
    document: &mut Document,
    translation: [f32; 3],
    rotation: [f32; 3],
    scale: f32,
) -> Handle<doc::Node> {
    document.run("mesh.add_cube", &json!({})).unwrap();
    let node = document.selection()[0];
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(node), "translation": translation,
                    "rotation_euler": rotation, "scale": [scale, scale, scale]}),
        )
        .unwrap();
    node
}

/// The scene's roots, in order.
fn roots(read: &impl Read) -> Vec<Handle<doc::Node>> {
    let scene = read.rows::<doc::Scene>().next().unwrap();
    read.rows_by_ordered(doc::SceneRoot::SCENE, scene, doc::SceneRoot::ORDER)
        .into_iter()
        .map(|root| read.get(doc::SceneRoot::NODE, root).unwrap().unwrap())
        .collect()
}

fn children(read: &impl Read, node: Handle<doc::Node>) -> Vec<Handle<doc::Node>> {
    read.rows_by_ordered(doc::Node::PARENT, node, doc::Node::ORDER)
}

fn same(a: Mat4, b: Mat4) {
    assert!(a.abs_diff_eq(b, 1e-4), "{a} != {b}");
}

#[test]
fn reparenting_keeps_nodes_where_they_are_and_orders_them() {
    let mut document = Document::new();
    let a = cube(&mut document, [2.0, 0.0, 0.0], [0.0, 30.0, 0.0], 2.0);
    let b = cube(&mut document, [0.0, 3.0, 1.0], [45.0, 0.0, 0.0], 1.0);
    let c = cube(&mut document, [-1.0, 0.0, 4.0], [0.0, 0.0, 10.0], 0.5);
    let scene = document.store().rows::<doc::Scene>().next().unwrap();
    assert_eq!(roots(document.store()), [a, b, c]);
    let (world_b, world_c) = (world(document.store(), b), world(document.store(), c));

    // Onto a node: B and C become A's children, in the order given, and leave the scene's list.
    document
        .run(
            "node.reparent",
            &json!({"nodes": [pack(c), pack(b)], "parent": pack(a)}),
        )
        .unwrap();
    assert_eq!(document.undo_label(), Some("Reparent"));
    assert_eq!(children(document.store(), a), [c, b]);
    assert_eq!(roots(document.store()), [a]);
    same(world(document.store(), b), world_b);
    same(world(document.store(), c), world_c);

    // Between nodes: B goes in front of C.
    document
        .run(
            "node.reparent",
            &json!({"nodes": [pack(b)], "parent": pack(a), "before": pack(c)}),
        )
        .unwrap();
    assert_eq!(children(document.store(), a), [b, c]);

    // Not under itself or its own children.
    assert!(
        document
            .run(
                "node.reparent",
                &json!({"nodes": [pack(a)], "parent": pack(b)})
            )
            .is_err()
    );
    assert!(
        document
            .run(
                "node.reparent",
                &json!({"nodes": [pack(a)], "parent": pack(a)})
            )
            .is_err()
    );

    // Onto the scene: C is a root again, in front of A, where it was in the world.
    document
        .run(
            "node.reparent",
            &json!({"nodes": [pack(c)], "scene": pack(scene), "before": pack(a)}),
        )
        .unwrap();
    assert_eq!(roots(document.store()), [c, a]);
    assert_eq!(*document.store().get(doc::Node::PARENT, c).unwrap(), None);
    same(world(document.store(), c), world_c);

    // Reordering roots: A in front of C.
    document
        .run(
            "node.reparent",
            &json!({"nodes": [pack(a)], "scene": pack(scene), "from": pack(scene), "before": pack(c)}),
        )
        .unwrap();
    assert_eq!(roots(document.store()), [a, c]);

    // A node under another dragged one goes along with it, not out from under it.
    document
        .run(
            "node.reparent",
            &json!({"nodes": [pack(a), pack(b)], "parent": pack(c)}),
        )
        .unwrap();
    assert_eq!(children(document.store(), c), [a]);
    assert_eq!(children(document.store(), a), [b]);
    same(world(document.store(), b), world_b);

    // Each is one undo step.
    for _ in 0..4 {
        assert!(document.undo());
    }
    assert_eq!(roots(document.store()), [a]);
    assert_eq!(children(document.store(), a), [c, b]);
    assert!(document.undo());
    assert_eq!(roots(document.store()), [a, b, c]);
}
