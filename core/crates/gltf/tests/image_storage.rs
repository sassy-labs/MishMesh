//! Where images and the buffer are kept (ADR-0036).

use std::collections::HashMap;

use mishmesh_document::{Asset, BufferStorage, Image, ImageStorage};
use mishmesh_gltf::{base64_encode, export_glb, export_gltf, import};
use mishmesh_store::{Handle, Read, Store};
use serde_json::{Value, json};

fn png(shade: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([shade, 0, 0, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

/// Three images: one in the buffer, one in a file, one as a data URI. With `inline`, the buffer
/// itself is a data URI.
fn document(inline: bool) -> Store {
    let bin = png(10);
    let buffer_uri = if inline {
        format!(
            "data:application/octet-stream;base64,{}",
            base64_encode(&bin)
        )
    } else {
        "scene.bin".to_owned()
    };
    let json = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len(), "uri": buffer_uri }],
        "bufferViews": [{ "buffer": 0, "byteLength": bin.len() }],
        "images": [
            { "name": "Packed", "bufferView": 0, "mimeType": "image/png" },
            { "name": "Loose", "uri": "textures/loose%20one.png" },
            { "name": "Inline", "uri": format!("data:image/png;base64,{}", base64_encode(&png(30))) }
        ]
    });
    let files = HashMap::from([
        ("scene.bin".to_owned(), bin),
        ("textures/loose%20one.png".to_owned(), png(20)),
    ]);
    let mut store = Store::new();
    import(
        json.to_string().as_bytes(),
        &mut |uri| files.get(uri).cloned().ok_or_else(|| format!("no {uri}")),
        &mut store,
    )
    .unwrap();
    store
}

fn images(store: &Store) -> Vec<Handle<Image>> {
    store.rows::<Image>().collect()
}

fn set_storage(store: &mut Store, image: Handle<Image>, storage: ImageStorage) {
    let mut tx = store.begin("Storage");
    tx.set(Image::STORAGE, image, storage).unwrap();
    tx.commit();
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn opening_remembers_where_each_image_was() {
    let store = document(false);
    let storage: Vec<_> = images(&store)
        .iter()
        .map(|&i| *store.get(Image::STORAGE, i).unwrap())
        .collect();
    assert_eq!(
        storage,
        [
            ImageStorage::Buffer,
            ImageStorage::File,
            ImageStorage::DataUri
        ]
    );
    let asset = store.rows::<Asset>().next().unwrap();
    assert_eq!(
        *store.get(Asset::BUFFER_STORAGE, asset).unwrap(),
        BufferStorage::File
    );
}

#[test]
fn gltf_keeps_each_image_where_it_was() {
    let store = document(false);
    let files = export_gltf(&store, "out.bin");
    let root = json(&files.json);
    let images = root["images"].as_array().unwrap();
    assert!(images[0]["bufferView"].is_u64() && images[0].get("uri").is_none());
    assert_eq!(images[1]["uri"], "textures/loose%20one.png");
    assert!(
        images[2]["uri"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    let names: Vec<&str> = files.files.iter().map(|(uri, _)| uri.as_str()).collect();
    assert_eq!(names, ["out.bin", "textures/loose%20one.png"]);
    assert_eq!(files.files[1].1, png(20));
}

#[test]
fn images_move_between_buffer_file_and_data_uri() {
    let mut store = document(false);
    let [packed, loose, inline] = images(&store)[..] else {
        panic!()
    };
    set_storage(&mut store, packed, ImageStorage::File);
    set_storage(&mut store, loose, ImageStorage::DataUri);
    set_storage(&mut store, inline, ImageStorage::Buffer);
    let files = export_gltf(&store, "out.bin");
    let root = json(&files.json);
    let images = root["images"].as_array().unwrap();
    // The packed image had no file: it's named after itself.
    assert_eq!(images[0]["uri"], "Packed.png");
    assert!(
        images[1]["uri"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert!(images[2]["bufferView"].is_u64());
    assert_eq!(images[2]["mimeType"], "image/png");
    let names: Vec<&str> = files.files.iter().map(|(uri, _)| uri.as_str()).collect();
    assert_eq!(names, ["out.bin", "Packed.png"]);
}

#[test]
fn file_names_never_clash_or_leave_the_folder() {
    let mut store = document(false);
    let [packed, loose, inline] = images(&store)[..] else {
        panic!()
    };
    let mut tx = store.begin("Names");
    for image in [packed, loose, inline] {
        tx.set(Image::STORAGE, image, ImageStorage::File).unwrap();
        tx.set(Image::NAME, image, Some("Same name".into()))
            .unwrap();
    }
    tx.set(Image::URI, loose, Some("..%2F..%2Fescape.png".into()))
        .unwrap();
    tx.set(Image::URI, inline, Some("/etc/passwd".into()))
        .unwrap();
    tx.commit();
    // The buffer's name is taken too (here it's empty, so not written).
    let files = export_gltf(&store, "Same_name.png");
    let names: Vec<&str> = files.files.iter().map(|(uri, _)| uri.as_str()).collect();
    assert_eq!(
        names,
        ["Same_name-2.png", "Same_name-3.png", "Same_name-4.png"]
    );
}

#[test]
fn an_inline_buffer_stays_inline_until_told_otherwise() {
    let mut store = document(true);
    let asset = store.rows::<Asset>().next().unwrap();
    assert_eq!(
        *store.get(Asset::BUFFER_STORAGE, asset).unwrap(),
        BufferStorage::DataUri
    );
    let files = export_gltf(&store, "out.bin");
    let root = json(&files.json);
    assert!(
        root["buffers"][0]["uri"]
            .as_str()
            .unwrap()
            .starts_with("data:application/octet-stream;base64,")
    );
    assert!(files.files.iter().all(|(uri, _)| uri != "out.bin"));

    let mut tx = store.begin("Buffer");
    tx.set(Asset::BUFFER_STORAGE, asset, BufferStorage::File)
        .unwrap();
    tx.commit();
    let files = export_gltf(&store, "out.bin");
    assert_eq!(json(&files.json)["buffers"][0]["uri"], "out.bin");
    assert_eq!(files.files[0].0, "out.bin");
}

#[test]
fn glb_keeps_every_image_in_its_binary_chunk() {
    let store = document(false);
    let glb = export_glb(&store);
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let root: Value = serde_json::from_slice(&glb[20..20 + length]).unwrap();
    let images = root["images"].as_array().unwrap();
    for image in images {
        assert!(
            image["bufferView"].is_u64() && image.get("uri").is_none(),
            "{image}"
        );
    }
    let mut again = Store::new();
    import(&glb, &mut |uri| Err(format!("no {uri}")), &mut again).unwrap();
    assert_eq!(export_glb(&again), glb);
}

#[test]
fn the_buffer_file_can_be_named() {
    let mut store = document(false);
    let asset = store.rows::<Asset>().next().unwrap();
    // Unnamed (as imported), it's named after the `.gltf`.
    assert_eq!(*store.get(Asset::BUFFER_URI, asset).unwrap(), None);
    let files = export_gltf(&store, "out.bin");
    assert_eq!(json(&files.json)["buffers"][0]["uri"], "out.bin");

    let name = |store: &mut Store, uri: &str| {
        let mut tx = store.begin("Name");
        tx.set(Asset::BUFFER_URI, asset, Some(uri.to_owned()))
            .unwrap();
        tx.commit();
    };
    name(&mut store, "data/geometry.bin");
    let files = export_gltf(&store, "out.bin");
    assert_eq!(json(&files.json)["buffers"][0]["uri"], "data/geometry.bin");
    assert_eq!(files.files[0].0, "data/geometry.bin");
    assert!(files.files.iter().all(|(uri, _)| uri != "out.bin"));
    // An image file never takes its name.
    name(&mut store, "textures/loose%20one.png");
    let files = export_gltf(&store, "out.bin");
    let root = json(&files.json);
    assert_eq!(root["buffers"][0]["uri"], "textures/loose%20one.png");
    assert_ne!(root["images"][1]["uri"], "textures/loose%20one.png");

    // Names that leave the folder, or aren't file names, fall back to the `.gltf`'s.
    for unsafe_name in [
        "../escape.bin",
        "/tmp/x.bin",
        "https://example.com/x.bin",
        "  ",
    ] {
        name(&mut store, unsafe_name);
        let files = export_gltf(&store, "out.bin");
        assert_eq!(
            json(&files.json)["buffers"][0]["uri"],
            "out.bin",
            "{unsafe_name}"
        );
    }
}
