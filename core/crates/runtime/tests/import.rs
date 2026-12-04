//! File → Import (ADR-0043).

use std::path::{Path, PathBuf};

use mishmesh_document as doc;
use mishmesh_runtime::import::package_file;
use mishmesh_runtime::{Document, files};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn sample(name: &str, extension: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../gltf/tests/samples/{name}/{name}.{extension}"))
}

fn open(name: &str) -> Document {
    files::open(&sample(name, "glb")).unwrap()
}

fn data(path: &Path) -> String {
    mishmesh_gltf::base64_encode(&package_file(path).unwrap())
}

fn count<T: mishmesh_store::Table>(document: &Document) -> usize {
    document.store().count::<T>()
}

fn roots(document: &Document) -> Vec<Handle<doc::Node>> {
    let read = document.store();
    let scene = read.rows::<doc::Scene>().next().unwrap();
    read.rows_by_ordered(doc::SceneRoot::SCENE, scene, doc::SceneRoot::ORDER)
        .into_iter()
        .map(|r| read.get(doc::SceneRoot::NODE, r).unwrap().unwrap())
        .collect()
}

fn reopened(document: &Document) -> Document {
    Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap()
}

#[test]
fn a_model_is_added_to_the_shown_scene() {
    let mut document = open("BoxTextured");
    let before = roots(&document);
    let materials = count::<doc::Material>(&document);
    document
        .run(
            "import.model",
            &json!({"data": data(&sample("Duck", "glb"))}),
        )
        .unwrap();
    let after = roots(&document);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after[..before.len()], before[..]);
    assert_eq!(document.selection(), [after[before.len()]]);
    assert_eq!(count::<doc::Material>(&document), materials + 1);
    assert_eq!(roots(&reopened(&document)).len(), after.len());

    document.undo();
    assert_eq!(roots(&document), before);
}

#[test]
fn a_gltf_brings_its_own_files() {
    let mut document = Document::new();
    document
        .run(
            "import.model",
            &json!({"data": data(&sample("Cube", "gltf"))}),
        )
        .unwrap();
    assert_eq!(roots(&document).len(), 1);
    let read = document.store();
    let image = read
        .rows::<doc::Image>()
        .next()
        .expect("the cube's texture");
    assert!(!read.get(doc::Image::DATA, image).unwrap().is_empty());
}

#[test]
fn materials_come_in_once_and_taken_names_are_numbered() {
    let mut document = open("BoxTextured");
    let library = data(&sample("MetalRoughSpheresNoTextures", "glb"));
    let materials = count::<doc::Material>(&document);
    let theirs = count::<doc::Material>(&open("MetalRoughSpheresNoTextures"));
    assert!(theirs > 1);
    document
        .run("import.materials", &json!({"data": library}))
        .unwrap();
    assert_eq!(count::<doc::Material>(&document), materials + theirs);
    // Equal ones are reused: the second import adds nothing.
    document
        .run("import.materials", &json!({"data": library}))
        .unwrap();
    assert_eq!(count::<doc::Material>(&document), materials + theirs);
    // Its own materials, imported into itself, are the ones it has.
    let own = data(&sample("BoxTextured", "glb"));
    document
        .run("import.materials", &json!({"data": own}))
        .unwrap();
    assert_eq!(count::<doc::Material>(&document), materials + theirs);
    reopened(&document);

    // A different material with a taken name is numbered.
    let mut other = Document::new();
    let name = {
        let source = open("BoxTextured");
        let read = source.store();
        let material = read.rows::<doc::Material>().next().unwrap();
        read.get(doc::Material::NAME, material)
            .unwrap()
            .clone()
            .unwrap()
    };
    other
        .run("object.new", &json!({"table": "Material", "name": name}))
        .unwrap();
    other
        .run("import.materials", &json!({"data": own}))
        .unwrap();
    let read = other.store();
    let mut names: Vec<String> = read
        .rows::<doc::Material>()
        .map(|m| read.get(doc::Material::NAME, m).unwrap().clone().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, [name.clone(), format!("{name}.001")]);
}

#[test]
fn a_file_without_materials_is_refused() {
    let mut document = Document::new();
    let empty = mishmesh_gltf::base64_encode(&Document::new().export_glb());
    assert!(
        document
            .run("import.materials", &json!({"data": empty}))
            .is_err()
    );
    assert!(
        document
            .run("import.model", &json!({"data": empty}))
            .is_err()
    );
}

#[test]
fn an_image_becomes_a_texture_webp_included() {
    let mut document = open("BoxTextured");
    let png = {
        let read = document.store();
        let image = read.rows::<doc::Image>().next().unwrap();
        read.get(doc::Image::DATA, image).unwrap().to_vec()
    };
    let image = document.store().rows::<doc::Image>().next().unwrap();
    document
        .run(
            "image.convert",
            &json!({"image": mishmesh_runtime::pack(image), "format": "webp"}),
        )
        .unwrap();
    let webp = document
        .store()
        .get(doc::Image::DATA, image)
        .unwrap()
        .to_vec();
    assert!(webp.starts_with(b"RIFF"));

    let mut other = Document::new();
    for (bytes, name) in [(png, "wood"), (webp, "wood")] {
        other
            .run(
                "object.new",
                &json!({"table": "Texture",
                        "image": {"data": mishmesh_gltf::base64_encode(&bytes), "name": name}}),
            )
            .unwrap();
    }
    let read = other.store();
    let textures: Vec<_> = read.rows::<doc::Texture>().collect();
    assert_eq!(textures.len(), 2);
    assert!(
        read.get(doc::Texture::SOURCE, textures[0])
            .unwrap()
            .is_some()
    );
    assert!(
        read.get(doc::Texture::SOURCE, textures[1])
            .unwrap()
            .is_none()
    );
    let webp_row = read.rows::<doc::TextureWebp>().next().unwrap();
    assert_eq!(
        *read.get(doc::TextureWebp::TEXTURE, webp_row).unwrap(),
        Some(textures[1])
    );
    assert_eq!(count::<doc::TextureWebp>(&reopened(&other)), 1);
}

#[test]
fn xmp_metadata_becomes_the_documents_own_if_it_has_none() {
    let packet = json!({
        "@context": {"dc": "http://purl.org/dc/elements/1.1/"},
        "dc:title": "A box",
    });
    let mut document = Document::new();
    document
        .run("import.xmp", &json!({"packet": packet}))
        .unwrap();
    let own = |document: &Document| {
        let read = document.store();
        read.rows::<doc::AssetXmp>()
            .filter_map(|r| *read.get(doc::AssetXmp::PACKET, r).unwrap())
            .collect::<Vec<_>>()
    };
    let first = own(&document);
    assert_eq!(first.len(), 1);
    // The second is only added.
    document
        .run("import.xmp", &json!({"packet": packet}))
        .unwrap();
    assert_eq!(count::<doc::XmpPacket>(&document), 2);
    assert_eq!(own(&document), first);

    let again = reopened(&document);
    assert_eq!(count::<doc::XmpPacket>(&again), 2);
    assert_eq!(own(&again).len(), 1);

    assert!(
        document
            .run("import.xmp", &json!({"packet": {"dc:title": "no context"}}))
            .is_err()
    );
}
