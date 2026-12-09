//! Restructuring meshes (ADR-0044): Join, Join Primitives, Separate Primitives, Replace Material.

use std::path::Path;

use glam::{Mat4, Quat, Vec3};
use mishmesh_document as doc;
use mishmesh_mesh::primitive::PrimitiveMode;
use mishmesh_runtime::{Document, SelectMode, pack};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn package(sample: &str) -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../gltf/tests/samples/{sample}/{sample}.glb"));
    mishmesh_gltf::base64_encode(&std::fs::read(file).expect("the sample"))
}

/// A new document with each sample's model imported, returning their nodes (the imported roots).
fn with_models(samples: &[&str]) -> (Document, Vec<Handle<doc::Node>>) {
    let mut document = Document::new();
    let mut nodes = Vec::new();
    for sample in samples {
        document
            .run("import.model", &json!({"data": package(sample)}))
            .unwrap();
        nodes.extend(document.selection());
    }
    (document, nodes)
}

/// The node with a mesh at or under `node`.
fn meshed(document: &Document, node: Handle<doc::Node>) -> Handle<doc::Node> {
    let read = document.store();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if read.get(doc::Node::MESH, n).unwrap().is_some() {
            return n;
        }
        stack.extend(read.rows_by(doc::Node::PARENT, n));
    }
    panic!("no mesh");
}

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

fn primitives(read: &impl Read, mesh: Handle<doc::Mesh>) -> Vec<Handle<doc::Primitive>> {
    read.rows_by_ordered(doc::Primitive::MESH, mesh, doc::Primitive::ORDER)
}

fn positions(row: &doc::Primitive) -> Vec<Vec3> {
    let data = &row
        .attributes
        .iter()
        .find(|(n, _)| n == "POSITION")
        .unwrap()
        .1;
    (0..data.count())
        .map(|i| {
            Vec3::new(
                data.values.get(i * 3) as f32,
                data.values.get(i * 3 + 1) as f32,
                data.values.get(i * 3 + 2) as f32,
            )
        })
        .collect()
}

/// Every vertex of every mesh in the world, rounded, sorted: what the scene looks like.
fn world_points(document: &Document) -> Vec<[i64; 3]> {
    let read = document.store();
    let mut out = Vec::new();
    for node in read.rows::<doc::Node>() {
        let Some(mesh) = *read.get(doc::Node::MESH, node).unwrap() else {
            continue;
        };
        let matrix = world(read, node);
        for p in primitives(read, mesh) {
            for v in positions(&read.get_row(p).unwrap()) {
                let w = matrix.transform_point3(v) * 1000.0;
                out.push([w.x.round() as i64, w.y.round() as i64, w.z.round() as i64]);
            }
        }
    }
    out.sort_unstable();
    out
}

/// The same points up to rounding (each within a few thousandths).
fn assert_same_points(a: &[[i64; 3]], b: &[[i64; 3]]) {
    assert_eq!(a.len(), b.len());
    let mut used = vec![false; b.len()];
    for p in a {
        let found = b
            .iter()
            .enumerate()
            .position(|(i, q)| !used[i] && p.iter().zip(q).all(|(x, y)| (x - y).abs() <= 3));
        let i = found.unwrap_or_else(|| panic!("{p:?} moved"));
        used[i] = true;
    }
}

fn mesh_of(document: &Document, node: Handle<doc::Node>) -> Handle<doc::Mesh> {
    document
        .store()
        .get(doc::Node::MESH, node)
        .unwrap()
        .unwrap()
}

fn count<T: mishmesh_store::Table>(document: &Document) -> usize {
    document.store().count::<T>()
}

fn reopened(document: &Document) -> Document {
    Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap()
}

fn move_node(
    document: &mut Document,
    node: Handle<doc::Node>,
    translation: [f32; 3],
    scale: [f32; 3],
) {
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(node), "translation": translation, "scale": scale}),
        )
        .unwrap();
}

#[test]
fn join_moves_geometry_into_the_active_nodes_space() {
    let (mut document, roots) = with_models(&["Box", "Duck"]);
    let (boxed, duck) = (meshed(&document, roots[0]), meshed(&document, roots[1]));
    move_node(&mut document, roots[1], [3.0, 0.0, 1.0], [0.5, 0.5, 0.5]);
    let before = world_points(&document);
    let nodes = count::<doc::Node>(&document);
    document.select(&[duck, boxed], SelectMode::Replace);
    document.run("node.join", &json!({})).unwrap();

    assert_same_points(&world_points(&document), &before);
    assert!(!document.store().contains(duck));
    assert_eq!(count::<doc::Node>(&document), nodes - 1);
    assert_eq!(
        primitives(document.store(), mesh_of(&document, boxed)).len(),
        2
    );
    assert_eq!(document.selection(), [boxed]);
    reopened(&document);

    document.undo();
    assert!(document.store().contains(duck));
    assert_eq!(
        primitives(document.store(), mesh_of(&document, boxed)).len(),
        1
    );
}

#[test]
fn a_mirrored_join_keeps_faces_facing_out() {
    let (mut document, roots) = with_models(&["Box", "Box"]);
    let (a, b) = (meshed(&document, roots[0]), meshed(&document, roots[1]));
    move_node(&mut document, roots[1], [2.0, 0.0, 0.0], [-1.0, 1.0, 1.0]);
    document.select(&[b, a], SelectMode::Replace);
    document.run("node.join", &json!({})).unwrap();
    let read = document.store();
    let joined = read
        .get_row(primitives(read, mesh_of(&document, a))[1])
        .unwrap();
    assert_eq!(joined.mode, PrimitiveMode::Triangles);
    let points = positions(&joined);
    let normals = &joined
        .attributes
        .iter()
        .find(|(n, _)| n == "NORMAL")
        .unwrap()
        .1;
    let normal = |i: u32| {
        let i = i as usize * 3;
        Vec3::new(
            normals.values.get(i) as f32,
            normals.values.get(i + 1) as f32,
            normals.values.get(i + 2) as f32,
        )
    };
    let indices = joined.indices.as_ref().unwrap();
    for t in 0..indices.values.len() / 3 {
        let [i, j, k] = [0, 1, 2].map(|c| indices.values.get(t * 3 + c) as u32);
        let face = (points[j as usize] - points[i as usize])
            .cross(points[k as usize] - points[i as usize]);
        assert!(face.dot(normal(i)) > 0.0, "triangle {t} faces in");
    }
}

#[test]
fn join_needs_matching_skins() {
    let (mut document, roots) = with_models(&["Box", "Fox"]);
    let boxed = meshed(&document, roots[0]);
    let fox = {
        let read = document.store();
        read.rows::<doc::Node>()
            .find(|&n| read.get(doc::Node::SKIN, n).unwrap().is_some())
            .unwrap()
    };
    document.select(&[fox, boxed], SelectMode::Replace);
    assert!(document.run("node.join", &json!({})).is_err());
}

#[test]
fn polygon_forms_join_and_separate_by_slot() {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let cube = document.selection()[0];
    document.run("mesh.add_uv_sphere", &json!({})).unwrap();
    let sphere = document.selection()[0];
    move_node(&mut document, sphere, [4.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let before = world_points(&document);
    document.select(&[sphere, cube], SelectMode::Replace);
    document.run("node.join", &json!({})).unwrap();
    let mesh = mesh_of(&document, cube);
    {
        let read = document.store();
        let doc::Polygons(form) = read
            .get(doc::Mesh::POLYGONS, mesh)
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(form.slots.len(), 2);
        // Both slots mean the same (no material): derived as one triangle primitive per slot.
        assert_eq!(primitives(read, mesh).len(), 2);
    }
    assert_same_points(&world_points(&document), &before);

    // Separated again by slot, each part keeps a polygon form.
    document.select(&[cube], SelectMode::Replace);
    document.run("node.separate", &json!({})).unwrap();
    let parts = document.selection();
    assert_eq!(parts.len(), 2);
    for &part in &parts {
        let read = document.store();
        let mesh = mesh_of(&document, part);
        let doc::Polygons(form) = read
            .get(doc::Mesh::POLYGONS, mesh)
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(form.slots.len(), 1);
        assert_eq!(primitives(read, mesh).len(), 1);
    }
    assert_same_points(&world_points(&document), &before);
    let read = document.store();
    let name = read
        .get(doc::Node::NAME, parts[1])
        .unwrap()
        .clone()
        .unwrap();
    assert!(name.ends_with(".001"), "{name}");
}

#[test]
fn equal_slots_and_primitives_join() {
    // Polygon form: the joined cube and sphere have equal slots.
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let cube = document.selection()[0];
    document.run("mesh.add_uv_sphere", &json!({})).unwrap();
    let sphere = document.selection()[0];
    document.select(&[sphere, cube], SelectMode::Replace);
    document.run("node.join", &json!({})).unwrap();
    document.run("mesh.join_primitives", &json!({})).unwrap();
    let mesh = mesh_of(&document, cube);
    assert_eq!(primitives(document.store(), mesh).len(), 1);

    // Primitive form: two boxes joined have two equal primitives.
    let (mut document, roots) = with_models(&["Box", "Box"]);
    let (a, b) = (meshed(&document, roots[0]), meshed(&document, roots[1]));
    move_node(&mut document, roots[1], [2.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    document.select(&[b, a], SelectMode::Replace);
    document.run("node.join", &json!({})).unwrap();
    let before = world_points(&document);
    let mesh = mesh_of(&document, a);
    let vertices: usize = primitives(document.store(), mesh)
        .iter()
        .map(|&p| positions(&document.store().get_row(p).unwrap()).len())
        .sum();
    document.run("mesh.join_primitives", &json!({})).unwrap();
    let read = document.store();
    let only = primitives(read, mesh);
    assert_eq!(only.len(), 1);
    let row = read.get_row(only[0]).unwrap();
    assert_eq!(positions(&row).len(), vertices);
    let indices = row.indices.as_ref().unwrap();
    let max = (0..indices.values.len())
        .map(|i| indices.values.get(i) as usize)
        .max()
        .unwrap();
    assert_eq!(max, vertices - 1);
    assert_same_points(&world_points(&document), &before);
    reopened(&document);

    // Nothing left to join.
    assert!(document.run("mesh.join_primitives", &json!({})).is_err());
}

#[test]
fn separating_primitives_gives_each_a_node() {
    let (mut document, roots) = with_models(&["Box", "Duck"]);
    let (boxed, duck) = (meshed(&document, roots[0]), meshed(&document, roots[1]));
    document.select(&[duck, boxed], SelectMode::Replace);
    document.run("node.join", &json!({})).unwrap();
    let before = world_points(&document);
    document.select(&[boxed], SelectMode::Replace);
    document.run("node.separate", &json!({})).unwrap();
    let parts = document.selection();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0], boxed);
    let read = document.store();
    for &part in &parts {
        assert_eq!(primitives(read, mesh_of(&document, part)).len(), 1);
    }
    assert_eq!(
        read.get(doc::Node::PARENT, parts[1]).unwrap(),
        read.get(doc::Node::PARENT, boxed).unwrap()
    );
    assert_same_points(&world_points(&document), &before);
    reopened(&document);
}

#[test]
fn separating_a_shared_mesh_leaves_its_other_users_whole() {
    let (mut document, roots) = with_models(&["Box", "Duck"]);
    let (boxed, duck) = (meshed(&document, roots[0]), meshed(&document, roots[1]));
    document.select(&[duck, boxed], SelectMode::Replace);
    document.run("node.join", &json!({})).unwrap();
    document.run("node.duplicate_linked", &json!({})).unwrap();
    let linked = document.selection()[0];
    let shared = mesh_of(&document, linked);
    assert_eq!(mesh_of(&document, boxed), shared);
    document.select(&[boxed], SelectMode::Replace);
    document.run("node.separate", &json!({})).unwrap();
    let read = document.store();
    assert_eq!(primitives(read, shared).len(), 2);
    assert_ne!(mesh_of(&document, boxed), shared);
    assert_eq!(primitives(read, mesh_of(&document, boxed)).len(), 1);
}

#[test]
fn replacing_a_material_replaces_it_everywhere() {
    let (mut document, roots) = with_models(&["BoxTextured", "Duck"]);
    let (boxed, duck) = (meshed(&document, roots[0]), meshed(&document, roots[1]));
    let material = |document: &Document, node| {
        let read = document.store();
        let p = primitives(read, mesh_of(document, node))[0];
        read.get(doc::Primitive::MATERIAL, p).unwrap().unwrap()
    };
    let (from, to) = (material(&document, duck), material(&document, boxed));
    document
        .run(
            "material.replace",
            &json!({"from": pack(from), "to": pack(to)}),
        )
        .unwrap();
    assert_eq!(material(&document, duck), to);
    assert!(
        document
            .run(
                "material.replace",
                &json!({"from": pack(to), "to": pack(to)})
            )
            .is_err()
    );
    let again = reopened(&document);
    let read = again.store();
    let used: std::collections::HashSet<_> = read
        .rows::<doc::Primitive>()
        .filter_map(|p| *read.get(doc::Primitive::MATERIAL, p).unwrap())
        .collect();
    assert_eq!(used.len(), 1);
}

#[test]
fn separating_the_selection_in_edit_mode_gives_it_a_node() {
    use mishmesh_mesh::polygon::{SelectDomain, SelectOp};
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let cube = document.selection()[0];
    move_node(&mut document, cube, [2.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let before = world_points(&document);
    document.run("mesh.edit", &json!({})).unwrap();
    document.run("mesh.select_faces", &json!({})).unwrap();
    let form = |document: &Document, node| {
        let doc::Polygons(form) = document
            .store()
            .get(doc::Mesh::POLYGONS, mesh_of(document, node))
            .unwrap()
            .clone()
            .unwrap();
        form
    };
    // The top face.
    let top = {
        let f = &form(&document, cube).form;
        f.faces()
            .find(|&face| f.face_points(face).all(|p| f.position(p)[1] > 0.0))
            .unwrap()
    };
    document.select_elements(&[top], SelectOp::Replace);
    let nodes = document.store().rows::<doc::Node>().count();
    document.run("mesh.separate", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Separate Selection"));

    // A new node with the face, where the cube is; the cube keeps the rest, still edited.
    assert_eq!(document.store().rows::<doc::Node>().count(), nodes + 1);
    let part = document
        .store()
        .rows::<doc::Node>()
        .find(|&n| n != cube && document.store().get(doc::Node::MESH, n).unwrap().is_some())
        .unwrap();
    assert_ne!(
        document.store().get(doc::Node::NAME, part).unwrap(),
        document.store().get(doc::Node::NAME, cube).unwrap()
    );
    assert_eq!(
        document.store().get(doc::Node::TRANSLATION, part).unwrap(),
        &[2.0, 0.0, 0.0]
    );
    let separated = form(&document, part);
    assert_eq!(separated.form.faces().count(), 1);
    assert_eq!(separated.form.points().count(), 4);
    assert_eq!(separated.slots.len(), 1);
    assert!(!separated.form.has_selected(SelectDomain::Point));
    assert_eq!(form(&document, cube).form.faces().count(), 5);
    assert_eq!(document.edit_mode().unwrap().node, cube);
    // Nothing moved in the world.
    assert_same_points(&world_points(&document), &before);

    // Undone in one step.
    document.undo();
    assert_eq!(document.store().rows::<doc::Node>().count(), nodes);
    assert_eq!(form(&document, cube).form.faces().count(), 6);

    // The whole mesh, or nothing, can't be separated.
    document.run("mesh.select_all", &json!({})).unwrap();
    assert!(document.run("mesh.separate", &json!({})).is_err());
    document.run("mesh.select_none", &json!({})).unwrap();
    assert!(document.run("mesh.separate", &json!({})).is_err());
}
