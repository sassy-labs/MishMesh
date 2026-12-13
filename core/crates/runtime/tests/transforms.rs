//! Node transforms (ADR-0045, ADR-0064): TRS or matrix storage, and Node → Apply.

use std::path::Path;

use glam::{Mat4, Quat, Vec3};
use mishmesh_document as doc;
use mishmesh_runtime::{Document, SelectMode, pack};
use mishmesh_store::{Handle, Read};
use serde_json::{Value, json};

fn open(sample: &str) -> Document {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../gltf/tests/samples/{sample}/{sample}.glb"));
    mishmesh_runtime::files::open(&file).unwrap()
}

/// The JSON chunk of a glTF binary.
fn json_of(glb: &[u8]) -> Value {
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + length]).unwrap()
}

fn reopened(document: &Document) -> Document {
    Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap()
}

fn roots(document: &Document) -> Vec<Handle<doc::Node>> {
    let read = document.store();
    let scene = read.rows::<doc::Scene>().next().unwrap();
    read.rows_by_ordered(doc::SceneRoot::SCENE, scene, doc::SceneRoot::ORDER)
        .into_iter()
        .map(|r| read.get(doc::SceneRoot::NODE, r).unwrap().unwrap())
        .collect()
}

fn world(read: &impl Read, node: Handle<doc::Node>) -> Mat4 {
    let mut matrix = Mat4::IDENTITY;
    let mut at = Some(node);
    while let Some(n) = at {
        let row = read.get_row(n).unwrap();
        matrix = Mat4::from_scale_rotation_translation(
            Vec3::from(row.scale),
            Quat::from_array(row.rotation),
            Vec3::from(row.translation),
        ) * matrix;
        at = row.parent;
    }
    matrix
}

/// Every vertex of every mesh in the world.
fn world_points(document: &Document) -> Vec<Vec3> {
    let read = document.store();
    let mut out = Vec::new();
    for node in read.rows::<doc::Node>() {
        let Some(mesh) = *read.get(doc::Node::MESH, node).unwrap() else {
            continue;
        };
        let matrix = world(read, node);
        for p in read.rows_by_ordered(doc::Primitive::MESH, mesh, doc::Primitive::ORDER) {
            let row = read.get_row(p).unwrap();
            let data = &row
                .attributes
                .iter()
                .find(|(n, _)| n == "POSITION")
                .unwrap()
                .1;
            for i in 0..data.count() {
                let v = Vec3::new(
                    data.values.get(i * 3) as f32,
                    data.values.get(i * 3 + 1) as f32,
                    data.values.get(i * 3 + 2) as f32,
                );
                out.push(matrix.transform_point3(v));
            }
        }
    }
    out
}

/// The same points, each within `tolerance`, in any order.
fn assert_same_points(a: &[Vec3], b: &[Vec3]) {
    assert_eq!(a.len(), b.len());
    let size = b.iter().fold(1.0f32, |m, v| m.max(v.abs().max_element()));
    let mut used = vec![false; b.len()];
    for p in a {
        let i = (0..b.len())
            .find(|&i| !used[i] && p.abs_diff_eq(b[i], 1e-4 * size))
            .unwrap_or_else(|| panic!("{p} moved"));
        used[i] = true;
    }
}

fn storage(document: &Document, node: Handle<doc::Node>) -> doc::TransformStorage {
    *document
        .store()
        .get(doc::Node::TRANSFORM_STORAGE, node)
        .unwrap()
}

fn set_storage(document: &mut Document, node: Handle<doc::Node>, value: &str) {
    document
        .run(
            "table.set",
            &json!({"table": "Node", "row": pack(node), "column": "transform_storage", "value": value}),
        )
        .unwrap();
}

#[test]
fn a_matrix_stays_a_matrix() {
    // Box's root node is written with a matrix.
    let mut document = open("Box");
    let root = roots(&document)[0];
    assert!(storage(&document, root).is_matrix());
    let written = json_of(&document.export_glb());
    let node = &written["nodes"][0];
    assert!(node.get("matrix").is_some(), "{node}");
    assert!(node.get("rotation").is_none());
    let again = reopened(&document);
    assert!(storage(&again, roots(&again)[0]).is_matrix());

    // As TRS it's written as TRS, the same transform.
    set_storage(&mut document, root, "TRS");
    let written = json_of(&document.export_glb());
    let node = &written["nodes"][0];
    assert!(node.get("matrix").is_none());
    assert!(node.get("rotation").is_some());
    assert_same_points(&world_points(&reopened(&document)), &world_points(&again));
}

/// The JSON of the sample as it is on disk.
fn sample_json(sample: &str) -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../gltf/tests/samples/{sample}/{sample}.glb"));
    json_of(&std::fs::read(file).unwrap())
}

#[test]
fn a_matrix_is_written_back_to_the_bit_until_the_node_moves() {
    // OrientationTest's ArrowY2 is a matrix whose decomposition composes back a bit off.
    let mut document = open("OrientationTest");
    let original = sample_json("OrientationTest");
    let saved = json_of(&document.export_glb());
    let matrices = |json: &Value| -> Vec<(String, Vec<f32>)> {
        json["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|n| {
                let matrix = n.get("matrix")?.as_array()?;
                let values = matrix.iter().map(|v| v.as_f64().unwrap() as f32).collect();
                Some((n["name"].as_str().unwrap_or("").to_owned(), values))
            })
            .collect()
    };
    let before = matrices(&original);
    assert!(!before.is_empty());
    assert_eq!(matrices(&saved), before);
    assert_eq!(
        matrices(&json_of(&reopened(&document).export_glb())),
        before
    );

    // The inspector offers TRS or Matrix, and shows a kept matrix as Matrix.
    let arrow = document
        .store()
        .rows::<doc::Node>()
        .find(|&n| document.store().get_row(n).unwrap().name.as_deref() == Some("ArrowY2"))
        .unwrap();
    let sections = mishmesh_runtime::inspector::inspect(document.store(), "Node", pack(arrow));
    let field = sections
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["fields"].as_array().into_iter().flatten())
        .find(|f| f["column"] == "transform_storage")
        .unwrap()
        .clone();
    assert_eq!(field["value"], "Matrix");
    assert_eq!(field["options"], json!(["TRS", "Matrix"]));

    // A duplicate keeps the matrix too.
    let before_arrow = matrices(&saved)
        .into_iter()
        .find(|(name, _)| name == "ArrowY2")
        .unwrap()
        .1;
    document.select(&[arrow], SelectMode::Replace);
    document.run("node.duplicate", &json!({})).unwrap();
    let copy = document.selection()[0];
    assert_eq!(storage(&document, copy), storage(&document, arrow));

    // Moved, it's composed from its TRS; moved back, it's the file's again.
    let translation = document.store().get_row(arrow).unwrap().translation;
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(arrow), "translation": [1.0, 2.0, 3.0]}),
        )
        .unwrap();
    let moved = document.store().get_row(arrow).unwrap();
    let written = moved.written_matrix().unwrap();
    assert_eq!(
        written,
        doc::compose(moved.translation, moved.rotation, moved.scale)
    );
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(arrow), "translation": translation}),
        )
        .unwrap();
    let back = document
        .store()
        .get_row(arrow)
        .unwrap()
        .written_matrix()
        .unwrap();
    assert_eq!(back.to_vec(), before_arrow);
}

#[test]
fn an_animated_node_is_written_as_trs() {
    let mut document = open("BoxAnimated");
    let animated = {
        let read = document.store();
        read.rows::<doc::AnimationChannel>()
            .find_map(|c| *read.get(doc::AnimationChannel::TARGET_NODE, c).unwrap())
            .unwrap()
    };
    set_storage(&mut document, animated, "Matrix");
    let written = json_of(&document.export_glb());
    for node in written["nodes"].as_array().unwrap() {
        if node.get("matrix").is_some() {
            panic!("an animated node was written as a matrix: {node}");
        }
    }
}

#[test]
fn applying_keeps_the_world_as_it_was() {
    for parts in [
        "node.apply_all_transforms",
        "node.apply_location",
        "node.apply_rotation",
        "node.apply_scale",
        "node.apply_rotation_scale",
    ] {
        let mut document = open("Box");
        let root = roots(&document)[0];
        let child = document
            .store()
            .rows_by(doc::Node::PARENT, root)
            .next()
            .unwrap();
        document
            .run(
                "node.set_transform",
                &json!({"node": pack(child), "translation": [1.0, 2.0, 3.0], "scale": [2.0, 2.0, 2.0]}),
            )
            .unwrap();
        document
            .run(
                "node.set_transform",
                &json!({"node": pack(root), "translation": [0.5, 0.0, -1.0]}),
            )
            .unwrap();
        let before = world_points(&document);
        // The root (an empty) and its child (the mesh), parents first.
        document.select(&[child, root], SelectMode::Replace);
        document.run(parts, &json!({})).unwrap();
        assert_same_points(&world_points(&document), &before);
        let read = document.store();
        let row = read.get_row(child).unwrap();
        if parts == "node.apply_all_transforms" {
            assert_eq!(row.translation, [0.0; 3]);
            assert_eq!(row.rotation, [0.0, 0.0, 0.0, 1.0]);
            assert_eq!(row.scale, [1.0; 3]);
            let root_row = read.get_row(root).unwrap();
            assert_eq!(root_row.rotation, [0.0, 0.0, 0.0, 1.0]);
        }
        if parts == "node.apply_scale" {
            assert_eq!(row.scale, [1.0; 3]);
            assert_eq!(row.translation, [1.0, 2.0, 3.0]);
        }
        assert_same_points(&world_points(&reopened(&document)), &before);
        document.undo();
        assert_same_points(&world_points(&document), &before);
    }
}

#[test]
fn a_mirrored_mesh_keeps_its_faces_facing_out() {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let cube = document.selection()[0];
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(cube), "scale": [-1.0, 1.0, 1.0]}),
        )
        .unwrap();
    let before = world_points(&document);
    document.run("node.apply_scale", &json!({})).unwrap();
    assert_same_points(&world_points(&document), &before);
    let read = document.store();
    let mesh = read.get(doc::Node::MESH, cube).unwrap().unwrap();
    let doc::Polygons(form) = read
        .get(doc::Mesh::POLYGONS, mesh)
        .unwrap()
        .clone()
        .unwrap();
    assert!(
        form.form
            .faces()
            .all(|f| form.form.face_normal(f).dot(form.form.face_center(f)) > 0.0)
    );
}

#[test]
fn a_shared_mesh_is_copied_first() {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let cube = document.selection()[0];
    document.run("node.duplicate_linked", &json!({})).unwrap();
    let other = document.selection()[0];
    let shared = document
        .store()
        .get(doc::Node::MESH, cube)
        .unwrap()
        .unwrap();
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(cube), "scale": [2.0, 2.0, 2.0]}),
        )
        .unwrap();
    let before = world_points(&document);
    document.select(&[cube], SelectMode::Replace);
    document.run("node.apply_scale", &json!({})).unwrap();
    assert_same_points(&world_points(&document), &before);
    let read = document.store();
    assert_eq!(*read.get(doc::Node::MESH, other).unwrap(), Some(shared));
    assert_ne!(*read.get(doc::Node::MESH, cube).unwrap(), Some(shared));
}

#[test]
fn what_cant_take_a_transform_is_refused() {
    // Skinned.
    let mut document = open("Fox");
    let skinned = {
        let read = document.store();
        read.rows::<doc::Node>()
            .find(|&n| read.get(doc::Node::SKIN, n).unwrap().is_some())
            .unwrap()
    };
    document.select(&[skinned], SelectMode::Replace);
    assert!(
        document
            .run("node.apply_all_transforms", &json!({}))
            .is_err()
    );

    // Animated.
    let mut document = open("BoxAnimated");
    let animated = {
        let read = document.store();
        read.rows::<doc::AnimationChannel>()
            .find_map(|c| *read.get(doc::AnimationChannel::TARGET_NODE, c).unwrap())
            .unwrap()
    };
    document.select(&[animated], SelectMode::Replace);
    assert!(
        document
            .run("node.apply_all_transforms", &json!({}))
            .is_err()
    );

    // A child that would need shear: non-uniform scale above a rotated child.
    let mut document = open("Box");
    let root = roots(&document)[0];
    let child = document
        .store()
        .rows_by(doc::Node::PARENT, root)
        .next()
        .unwrap();
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(root), "scale": [1.0, 3.0, 1.0], "rotation": [0.0, 0.0, 0.0, 1.0]}),
        )
        .unwrap();
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(child), "rotation_euler": [0.0, 0.0, 30.0]}),
        )
        .unwrap();
    document.select(&[root], SelectMode::Replace);
    let error = document.run("node.apply_scale", &json!({})).unwrap_err();
    assert!(error.to_string().contains("shear"), "{error}");
}

#[test]
fn origin_to_geometry_moves_the_origin_to_the_middle_and_nothing_else() {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let cube = *document.selection().last().unwrap();
    // The mesh off to the side of its origin, the node turned and scaled, with a child.
    document.run("mesh.edit", &json!({})).unwrap();
    document.run("mesh.select_all", &json!({})).unwrap();
    document
        .run("transform.move", &json!({"offset": [3.0, 1.0, 0.0]}))
        .unwrap();
    document.run("mesh.edit", &json!({})).unwrap();
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(cube).to_string(), "translation": [1.0, 0.0, 0.0],
                    "rotation": Quat::from_rotation_y(0.7).to_array(), "scale": [2.0, 2.0, 2.0]}),
        )
        .unwrap();
    document.run("node.add", &json!({"name": "Child"})).unwrap();
    let child = *document.selection().last().unwrap();
    document
        .run(
            "node.reparent",
            &json!({"nodes": [pack(child).to_string()], "parent": pack(cube).to_string()}),
        )
        .unwrap();
    let child_world = world(document.store(), child);
    let points = world_points(&document);
    let before = world(document.store(), cube).w_axis.truncate();

    document.select(&[cube], SelectMode::Replace);
    document.run("node.origin_to_geometry", &json!({})).unwrap();
    assert_eq!(document.undo_label(), Some("Origin to Geometry"));
    // Nothing moved in the world; the origin sits where the mesh's middle is.
    assert_same_points(&world_points(&document), &points);
    assert!(world(document.store(), child).abs_diff_eq(child_world, 1e-4));
    let (min, max) = points.iter().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(lo, hi), &p| (lo.min(p), hi.max(p)),
    );
    let origin = world(document.store(), cube).w_axis.truncate();
    assert!(origin.distance((min + max) * 0.5) < 1e-4, "{origin}");
    assert!(
        before.distance(origin) > 1.0,
        "it was off to the side: {before}"
    );
    // Turned and scaled as before.
    let row = document.store().get_row(cube).unwrap();
    assert_eq!(row.scale, [2.0, 2.0, 2.0]);
    // Again: already there, nothing to do.
    let translation = row.translation;
    document.run("node.origin_to_geometry", &json!({})).unwrap();
    let again = document.store().get_row(cube).unwrap().translation;
    assert!(Vec3::from(again).distance(Vec3::from(translation)) < 1e-4);
}
