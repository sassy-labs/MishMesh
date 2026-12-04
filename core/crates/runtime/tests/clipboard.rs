//! Copy, Cut and Paste of nodes (ADR-0042).

use std::path::Path;

use mishmesh_document as doc;
use mishmesh_runtime::clipboard::package_nodes;
use mishmesh_runtime::{Document, SelectMode, pack};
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

fn copy(document: &mut Document, nodes: &[Handle<doc::Node>]) -> Vec<u8> {
    document.select(nodes, SelectMode::Replace);
    package_nodes(document.store(), &document.selection()).expect("something to copy")
}

fn paste(document: &mut Document, package: &[u8]) {
    document
        .run(
            "node.paste",
            &json!({"data": mishmesh_gltf::base64_encode(package)}),
        )
        .unwrap();
}

fn count<T: mishmesh_store::Table>(document: &Document) -> usize {
    document.store().count::<T>()
}

fn reopened(document: &Document) -> Document {
    Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap()
}

#[test]
fn pasting_into_the_same_document_copies_meshes_and_reuses_materials() {
    let mut document = open("BoxTextured");
    let original = roots(&document);
    document
        .run(
            "node.rename",
            &json!({"node": pack(original[0]), "name": "Box"}),
        )
        .unwrap();
    let nodes = count::<doc::Node>(&document);
    let package = copy(&mut document, &original);
    paste(&mut document, &package);

    let after = roots(&document);
    assert_eq!(after.len(), 2);
    assert_eq!(after[0], original[0]);
    assert_eq!(document.selection(), [after[1]]);
    let name = document
        .store()
        .get(doc::Node::NAME, after[1])
        .unwrap()
        .clone();
    assert_eq!(name.as_deref(), Some("Box.001"));
    assert_eq!(count::<doc::Node>(&document), nodes * 2);
    assert_eq!(count::<doc::Mesh>(&document), 2);
    assert_eq!(count::<doc::Material>(&document), 1);
    assert_eq!(count::<doc::Texture>(&document), 1);
    assert_eq!(count::<doc::Image>(&document), 1);

    // Pasted again: numbered on, still one material.
    paste(&mut document, &package);
    let name = document
        .store()
        .get(doc::Node::NAME, document.selection()[0])
        .unwrap()
        .clone();
    assert_eq!(name.as_deref(), Some("Box.002"));
    assert_eq!(count::<doc::Material>(&document), 1);
    assert_eq!(roots(&reopened(&document)).len(), 3);

    document.undo();
    document.undo();
    assert_eq!(roots(&document), original);
    assert_eq!(count::<doc::Node>(&document), nodes);
    assert_eq!(count::<doc::Mesh>(&document), 1);
}

#[test]
fn pasting_into_another_document_brings_what_the_nodes_need() {
    let mut source = open("BoxTextured");
    let nodes = roots(&source);
    let package = copy(&mut source, &nodes);
    let mut document = Document::new();
    paste(&mut document, &package);
    paste(&mut document, &package);
    assert_eq!(roots(&document).len(), 2);
    assert_eq!(count::<doc::Mesh>(&document), 2);
    // The second paste found the first's material, texture and image equal.
    assert_eq!(count::<doc::Material>(&document), 1);
    assert_eq!(count::<doc::Image>(&document), 1);
    let again = reopened(&document);
    assert_eq!(roots(&again).len(), 2);
    assert_eq!(count::<doc::Image>(&again), 1);
}

#[test]
fn a_copied_child_keeps_its_place_in_the_world() {
    let mut document = open("BoxTextured");
    let root = roots(&document)[0];
    let (child, rotation) = {
        let read = document.store();
        let child = read.rows_by(doc::Node::PARENT, root).next().unwrap();
        (child, *read.get(doc::Node::ROTATION, root).unwrap())
    };
    assert_ne!(rotation, [0.0, 0.0, 0.0, 1.0]);
    let package = copy(&mut document, &[child]);
    paste(&mut document, &package);
    let pasted = document.selection()[0];
    let read = document.store();
    assert_eq!(*read.get(doc::Node::PARENT, pasted).unwrap(), None);
    let pasted_rotation = *read.get(doc::Node::ROTATION, pasted).unwrap();
    // The same rotation: q and -q are.
    let dot: f32 = pasted_rotation
        .iter()
        .zip(rotation)
        .map(|(a, b)| a * b)
        .sum();
    assert!(
        (dot.abs() - 1.0).abs() < 1e-5,
        "{pasted_rotation:?} vs {rotation:?}"
    );
}

#[test]
fn a_skinned_animated_model_pastes_with_its_skin_and_joins_its_animations() {
    let mut document = open("Fox");
    let original = roots(&document);
    let (skins, channels, samplers, animations) = (
        count::<doc::Skin>(&document),
        count::<doc::AnimationChannel>(&document),
        count::<doc::AnimationSampler>(&document),
        count::<doc::Animation>(&document),
    );
    assert!(channels > 0);
    let package = copy(&mut document, &original);
    paste(&mut document, &package);
    assert_eq!(count::<doc::Skin>(&document), skins * 2);
    assert_eq!(count::<doc::AnimationChannel>(&document), channels * 2);
    assert_eq!(count::<doc::AnimationSampler>(&document), samplers * 2);
    // Joined by name, not added.
    assert_eq!(count::<doc::Animation>(&document), animations);

    // Into a new document: the animations come along.
    let mut other = Document::new();
    paste(&mut other, &package);
    assert_eq!(count::<doc::Animation>(&other), animations);
    assert_eq!(count::<doc::AnimationChannel>(&other), channels);
    let again = reopened(&other);
    assert_eq!(count::<doc::Skin>(&again), skins);
}

#[test]
fn a_skin_reaching_outside_the_copy_stays_behind() {
    let mut document = open("Fox");
    let skinned = {
        let read = document.store();
        read.rows::<doc::Node>()
            .find(|&n| read.get(doc::Node::SKIN, n).unwrap().is_some())
            .unwrap()
    };
    let package = copy(&mut document, &[skinned]);
    let mut other = Document::new();
    paste(&mut other, &package);
    let pasted = other.selection()[0];
    assert_eq!(*other.store().get(doc::Node::SKIN, pasted).unwrap(), None);
    assert_eq!(count::<doc::Skin>(&other), 0);
    assert_eq!(count::<doc::Mesh>(&other), 1);
}

#[test]
fn cut_is_copy_then_delete() {
    let mut document = open("BoxTextured");
    let original = roots(&document);
    let package = copy(&mut document, &original);
    document.run("node.delete", &json!({})).unwrap();
    assert!(roots(&document).is_empty());
    paste(&mut document, &package);
    assert_eq!(roots(&document).len(), 1);
    assert_eq!(count::<doc::Material>(&document), 1);
}

#[test]
fn pasting_needs_a_gltf() {
    let mut document = Document::new();
    let result = document.run(
        "node.paste",
        &json!({"data": mishmesh_gltf::base64_encode(b"nope")}),
    );
    assert!(result.is_err());
    assert!(package_nodes(document.store(), &[]).is_none());
}
