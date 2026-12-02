//! Moving objects between documents (ADR-0026).

use mishmesh_document as doc;
use mishmesh_runtime::{Document, pack, transfer};
use mishmesh_store::Read;
use serde_json::json;

fn sample(name: &str) -> Document {
    let dir = format!(
        "{}/../gltf/tests/samples/{name}/",
        env!("CARGO_MANIFEST_DIR")
    );
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "glb" || e == "gltf"))
        .unwrap();
    let bytes = std::fs::read(&file).unwrap();
    Document::open(&bytes, &mut |uri| {
        std::fs::read(format!("{dir}{uri}")).map_err(|e| e.to_string())
    })
    .unwrap()
}

fn receive(document: &mut Document, table: &str, package: &[u8]) {
    document
        .run(
            "object.receive",
            &json!({ "table": table, "data": mishmesh_gltf::base64_encode(package) }),
        )
        .unwrap();
}

#[test]
fn a_textured_material_goes_with_its_texture_and_image() {
    let source = sample("BoxTextured");
    let material = source.store().rows::<doc::Material>().next().unwrap();
    let package = transfer::package(source.store(), "Material", pack(material)).unwrap();

    let mut target = Document::new();
    receive(&mut target, "Material", &package);
    let store = target.store();
    assert_eq!(store.count::<doc::Material>(), 1);
    assert_eq!(store.count::<doc::Texture>(), 1);
    assert_eq!(store.count::<doc::Image>(), 1);
    assert_eq!(
        store.count::<doc::Mesh>(),
        0,
        "only what the material needs"
    );
    let image = store.rows::<doc::Image>().next().unwrap();
    let original = source.store().rows::<doc::Image>().next().unwrap();
    assert_eq!(
        store.get(doc::Image::DATA, image).unwrap(),
        source.store().get(doc::Image::DATA, original).unwrap()
    );
    let copied = store.rows::<doc::Material>().next().unwrap();
    let slot = store
        .get(doc::Material::BASE_COLOR_TEXTURE, copied)
        .unwrap()
        .clone()
        .unwrap();
    assert_eq!(Some(slot.texture), store.rows::<doc::Texture>().next());
    assert_eq!(target.undo_label(), Some("Drop from Another Document"));
}

#[test]
fn a_mesh_goes_with_its_primitives_and_materials() {
    let source = sample("BoxTextured");
    let mesh = source.store().rows::<doc::Mesh>().next().unwrap();
    let package = transfer::package(source.store(), "Mesh", pack(mesh)).unwrap();
    let mut target = Document::new();
    receive(&mut target, "Mesh", &package);
    let store = target.store();
    assert_eq!(store.count::<doc::Mesh>(), 1);
    assert_eq!(
        store.count::<doc::Primitive>(),
        source.store().count::<doc::Primitive>()
    );
    assert_eq!(store.count::<doc::Material>(), 1);
    let primitive = store.rows::<doc::Primitive>().next().unwrap();
    assert_eq!(
        *store.get(doc::Primitive::MATERIAL, primitive).unwrap(),
        store.rows::<doc::Material>().next()
    );
}

#[test]
fn material_extensions_come_along() {
    let source = sample("ClearcoatWicker");
    let store = source.store();
    let coated = store
        .rows::<doc::MaterialClearcoat>()
        .next()
        .and_then(|c| *store.get(doc::MaterialClearcoat::MATERIAL, c).unwrap())
        .unwrap();
    let package = transfer::package(store, "Material", pack(coated)).unwrap();
    let mut target = Document::new();
    receive(&mut target, "Material", &package);
    assert_eq!(target.store().count::<doc::MaterialClearcoat>(), 1);
}

#[test]
fn scenes_and_nodes_dont_package() {
    let source = sample("BoxTextured");
    let node = source.store().rows::<doc::Node>().next().unwrap();
    assert!(transfer::package(source.store(), "Node", pack(node)).is_none());
}

#[test]
fn cameras_lights_and_images_travel_alone() {
    let source = sample("LightsPunctualLamp");
    let store = source.store();
    for table in ["Light", "Image", "Texture"] {
        let id = store.table_named(table).unwrap();
        let row = store.rows_of(id).next().unwrap();
        let package = transfer::package(
            store,
            table,
            u64::from(row.index) << 32 | u64::from(row.generation),
        )
        .unwrap();
        let mut target = Document::new();
        receive(&mut target, table, &package);
        let id = target.store().table_named(table).unwrap();
        assert_eq!(target.store().rows_of(id).count(), 1, "{table}");
    }
    let cameras = sample("Cameras");
    let camera = cameras.store().rows::<doc::Camera>().next().unwrap();
    let package = transfer::package(cameras.store(), "Camera", pack(camera)).unwrap();
    let mut target = Document::new();
    receive(&mut target, "Camera", &package);
    assert_eq!(target.store().count::<doc::Camera>(), 1);
}
