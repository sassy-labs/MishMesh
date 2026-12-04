//! Duplicating nodes (ADR-0041).

use std::collections::HashSet;
use std::path::Path;

use mishmesh_document as doc;
use mishmesh_runtime::{Document, SelectMode};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn open(sample: &str) -> Document {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../gltf/tests/samples/{sample}/{sample}.glb"));
    let bytes = std::fs::read(file).expect("the sample");
    Document::open(&bytes, &mut |_| Err(String::new())).unwrap()
}

fn roots(document: &Document) -> Vec<Handle<doc::Node>> {
    let read = document.store();
    let scene = read.rows::<doc::Scene>().next().unwrap();
    read.rows_by_ordered(doc::SceneRoot::SCENE, scene, doc::SceneRoot::ORDER)
        .into_iter()
        .map(|r| read.get(doc::SceneRoot::NODE, r).unwrap().unwrap())
        .collect()
}

fn name(document: &Document, node: Handle<doc::Node>) -> Option<String> {
    document.store().get(doc::Node::NAME, node).unwrap().clone()
}

fn reopened(document: &Document) -> Document {
    Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap()
}

#[test]
fn duplicate_copies_the_subtree_and_its_meshes_but_not_materials() {
    let mut document = open("BoxTextured");
    let original = roots(&document);
    assert_eq!(original.len(), 1);
    let nodes = document.store().count::<doc::Node>();
    let info = document
        .commands()
        .find(|c| c.id == "node.duplicate")
        .unwrap();
    assert_eq!(info.shortcuts, ["Shift+D", "Ctrl+D"]);
    assert_eq!(info.menu, Some("Node"));
    // Nothing selected, nothing to do.
    assert!(document.run("node.duplicate", &json!({})).is_err());

    document
        .run(
            "node.rename",
            &json!({"node": mishmesh_runtime::pack(original[0]), "name": "Box"}),
        )
        .unwrap();
    document.select(&original, SelectMode::Replace);
    document.run("node.duplicate", &json!({})).unwrap();
    let after = roots(&document);
    assert_eq!(after.len(), 2);
    assert_eq!(after[0], original[0]);
    let copy = after[1];
    assert_eq!(document.selection(), [copy]);
    let read = document.store();
    assert_eq!(read.count::<doc::Node>(), nodes * 2);
    assert_eq!(read.count::<doc::Mesh>(), 2);
    assert_eq!(read.count::<doc::Material>(), 1);
    assert_eq!(name(&document, copy).as_deref(), Some("Box.001"));
    // The copy's subtree uses the copied mesh.
    let meshes = |root: Handle<doc::Node>| -> HashSet<Handle<doc::Mesh>> {
        let mut out = HashSet::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            out.extend(*read.get(doc::Node::MESH, n).unwrap());
            stack.extend(read.rows_by(doc::Node::PARENT, n));
        }
        out
    };
    assert!(meshes(original[0]).is_disjoint(&meshes(copy)));
    assert_eq!(meshes(copy).len(), 1);

    // Again: the copy's copy is numbered on.
    document.run("node.duplicate", &json!({})).unwrap();
    assert_eq!(
        name(&document, document.selection()[0]).as_deref(),
        Some("Box.002")
    );

    let again = reopened(&document);
    assert_eq!(roots(&again).len(), 3);
    assert_eq!(again.store().count::<doc::Mesh>(), 3);

    document.undo();
    document.undo();
    document.undo();
    assert_eq!(roots(&document), original);
    assert_eq!(document.store().count::<doc::Node>(), nodes);
    assert_eq!(document.store().count::<doc::Mesh>(), 1);
}

#[test]
fn duplicate_linked_shares_the_meshes() {
    let mut document = open("BoxTextured");
    let original = roots(&document);
    document.select(&original, SelectMode::Replace);
    document.run("node.duplicate_linked", &json!({})).unwrap();
    assert_eq!(roots(&document).len(), 2);
    assert_eq!(document.store().count::<doc::Mesh>(), 1);
    let again = reopened(&document);
    assert_eq!(again.store().count::<doc::Mesh>(), 1);
    assert_eq!(roots(&again).len(), 2);
}

#[test]
fn a_skinned_animated_model_gets_its_own_skin_and_moves_with_the_original() {
    let mut document = open("Fox");
    let original = roots(&document);
    let (skins, channels, samplers) = {
        let read = document.store();
        (
            read.count::<doc::Skin>(),
            read.count::<doc::AnimationChannel>(),
            read.count::<doc::AnimationSampler>(),
        )
    };
    assert!(skins > 0 && channels > 0);
    document.select(&original, SelectMode::Replace);
    document.run("node.duplicate", &json!({})).unwrap();
    let read = document.store();
    assert_eq!(read.count::<doc::Skin>(), skins * 2);
    assert_eq!(read.count::<doc::AnimationChannel>(), channels * 2);
    assert_eq!(read.count::<doc::AnimationSampler>(), samplers);

    // Every skin's joints are in its own model: no skin mixes the two.
    let copies: HashSet<Handle<doc::Node>> = {
        let mut out = HashSet::new();
        let mut stack: Vec<_> = roots(&document)
            .into_iter()
            .filter(|r| !original.contains(r))
            .collect();
        while let Some(n) = stack.pop() {
            out.insert(n);
            stack.extend(read.rows_by(doc::Node::PARENT, n));
        }
        out
    };
    for skin in read.rows::<doc::Skin>() {
        let joints: Vec<bool> = read
            .rows_by(doc::SkinJoint::SKIN, skin)
            .map(|j| copies.contains(&read.get(doc::SkinJoint::NODE, j).unwrap().unwrap()))
            .collect();
        assert!(joints.iter().all(|&c| c) || joints.iter().all(|&c| !c));
    }
    for node in read.rows::<doc::Node>() {
        if let Some(skin) = *read.get(doc::Node::SKIN, node).unwrap() {
            let joint = read.rows_by(doc::SkinJoint::SKIN, skin).next().unwrap();
            let joint = read.get(doc::SkinJoint::NODE, joint).unwrap().unwrap();
            assert_eq!(copies.contains(&node), copies.contains(&joint));
        }
    }

    let again = reopened(&document);
    assert_eq!(again.store().count::<doc::Skin>(), skins * 2);
    assert_eq!(again.store().count::<doc::AnimationChannel>(), channels * 2);
}
