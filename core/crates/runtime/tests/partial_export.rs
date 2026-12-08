//! Partial export (ADR-0048): the selection only, an image, or one accessor's data.

use std::path::{Path, PathBuf};

use glam::{Mat4, Quat, Vec3};
use mishmesh_document as doc;
use mishmesh_runtime::{SelectMode, files, pack};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn sample(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../gltf/tests/samples/{name}/{name}.glb"))
}

fn out(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("partial_export");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn named(read: &impl Read, name: &str) -> Handle<doc::Node> {
    read.rows::<doc::Node>()
        .find(|&n| read.get(doc::Node::NAME, n).unwrap().as_deref() == Some(name))
        .unwrap()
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

#[test]
fn the_selection_exports_alone_where_it_is() {
    let mut document = files::open(&sample("CesiumMilkTruck")).unwrap();
    // A wheel, two levels down the truck: its node and the node above it.
    let wheel_parent = named(document.store(), "Node");
    let wheel = named(document.store(), "Wheels");
    let placed = world(document.store(), wheel);
    document.select(&[wheel_parent], SelectMode::Replace);
    let path = out("wheel.glb");
    files::export_selection(&document, &path, &Default::default()).unwrap();

    let exported = files::open(&path).unwrap();
    let read = exported.store();
    assert_eq!(read.count::<doc::Node>(), 2);
    assert_eq!(read.count::<doc::Mesh>(), 1);
    // The truck's texture comes along; its other meshes don't.
    assert_eq!(read.count::<doc::Image>(), 1);
    let again = named(read, "Wheels");
    assert!(world(read, again).abs_diff_eq(placed, 1e-4));
    // So does the wheel's spin.
    assert_eq!(read.count::<doc::AnimationChannel>(), 1);

    // Nothing selected: refused.
    document.select(&[], SelectMode::Replace);
    assert!(files::export_selection(&document, &out("none.glb"), &Default::default()).is_err());
}

#[test]
fn the_selection_exports_as_gltf_too() {
    let mut document = files::open(&sample("CesiumMilkTruck")).unwrap();
    let wheel = named(document.store(), "Wheels");
    document.select(&[wheel], SelectMode::Replace);
    let path = out("wheel.gltf");
    files::export_selection(&document, &path, &Default::default()).unwrap();
    let exported = files::open(&path).unwrap();
    assert_eq!(exported.store().count::<doc::Node>(), 1);
}

#[test]
fn an_image_saves_as_it_is() {
    let document = files::open(&sample("BoxTextured")).unwrap();
    let read = document.store();
    let image = read.rows::<doc::Image>().next().unwrap();
    let (bytes, extension) = files::image_file(read, "Image", pack(image)).unwrap();
    assert_eq!(extension, "png");
    assert_eq!(&bytes, read.get(doc::Image::DATA, image).unwrap().as_ref());
    // Through the texture that shows it.
    let texture = read.rows::<doc::Texture>().next().unwrap();
    assert_eq!(
        files::image_file(read, "Texture", pack(texture)).unwrap().0,
        bytes
    );
}

#[test]
fn an_accessor_saves_as_csv_or_binary() {
    let document = files::open(&sample("Box")).unwrap();
    let read = document.store();
    let primitive = read.rows::<doc::Primitive>().next().unwrap();
    let at = json!({"table": "Primitive", "row": pack(primitive), "column": "attributes", "name": "POSITION"});
    let data = files::accessor_data(read, &at).unwrap();
    let count = data.count();

    let csv = String::from_utf8(files::accessor_file(&data, "csv").unwrap()).unwrap();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), count);
    let first: Vec<f32> = lines[0].split(',').map(|v| v.parse().unwrap()).collect();
    assert_eq!(first, [0, 1, 2].map(|i| data.values.get(i) as f32));

    let bin = files::accessor_file(&data, "bin").unwrap();
    assert_eq!(bin.len(), count * 12);
    assert_eq!(f32::from_le_bytes(bin[4..8].try_into().unwrap()), first[1]);

    // Indices keep their component type: Box's are 16-bit.
    let indices = files::accessor_data(
        read,
        &json!({"table": "Primitive", "row": pack(primitive), "column": "indices"}),
    )
    .unwrap();
    assert_eq!(
        files::accessor_file(&indices, "bin").unwrap().len(),
        indices.count() * 2
    );

    assert!(files::accessor_file(&data, "xml").is_err());
    assert!(
        files::accessor_data(
            read,
            &json!({"table": "Primitive", "row": pack(primitive), "column": "attributes", "name": "COLOR_7"})
        )
        .is_err()
    );
}

#[test]
fn a_matrix_accessor_saves_column_by_column() {
    let document = files::open(&sample("Fox")).unwrap();
    let read = document.store();
    let skin = read.rows::<doc::Skin>().next().unwrap();
    let data = files::accessor_data(
        read,
        &json!({"table": "Skin", "row": pack(skin), "column": "inverse_bind_matrices"}),
    )
    .unwrap();
    let csv = String::from_utf8(files::accessor_file(&data, "csv").unwrap()).unwrap();
    assert!(csv.lines().all(|line| line.split(',').count() == 16));
    assert_eq!(
        files::accessor_file(&data, "bin").unwrap().len(),
        data.count() * 64
    );
}
