//! glTF 2.1 (the Khronos draft, ADR-0062): GLBv3 containers, buffers in named chunks, external
//! assets with files and aliases. 2.0 files keep loading as before (the other test files).

use std::collections::HashMap;

use mishmesh_document::{Asset, Mesh, Node, Primitive, Scene, visible};
use mishmesh_gltf::{
    ExportOptions, GlbVersion, ImportError, base64_encode, export_glb, export_glb_with, import,
};
use mishmesh_store::{Handle, Read, Store};
use serde_json::{Value, json};

use crate::common::same_document;

const JSON: u32 = 0x4E4F_534A;
const BIN: u32 = 0x004E_4942;

/// One triangle's positions: 36 bytes.
fn triangle_bin() -> Vec<u8> {
    [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

/// A glTF with one node, `name`, showing a triangle from `buffer`, in its default scene.
fn triangle(name: &str, buffer: Value) -> Value {
    json!({
        "asset": { "version": "2.1" },
        "buffers": [buffer],
        "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                        "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] }],
        "meshes": [{ "name": name, "primitives": [{ "attributes": { "POSITION": 0 } }] }],
        "nodes": [{ "name": name, "mesh": 0 }],
        "scenes": [{ "nodes": [0] }],
        "scene": 0
    })
}

/// A GLBv3 file of these chunks: type, encoding, data.
fn glb3(chunks: &[(u32, u32, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    for (index, (kind, encoding, data)) in chunks.iter().enumerate() {
        if index > 0 {
            out.resize(out.len().next_multiple_of(8), 0);
        }
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&encoding.to_le_bytes());
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(data);
    }
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_le_bytes());
    out
}

fn open(bytes: &[u8], files: &HashMap<&str, Vec<u8>>) -> Result<Store, ImportError> {
    let mut store = Store::new();
    let mut resolve = |uri: &str| {
        files
            .get(uri)
            .cloned()
            .ok_or_else(|| format!("no file {uri}"))
    };
    import(bytes, &mut resolve, &mut store)?;
    Ok(store)
}

fn no_files() -> HashMap<&'static str, Vec<u8>> {
    HashMap::new()
}

fn node_named(store: &Store, name: &str) -> Vec<Handle<Node>> {
    store
        .rows::<Node>()
        .filter(|&h| store.get_row(h).unwrap().name.as_deref() == Some(name))
        .collect()
}

/// The names of a node's children, in order.
fn children(store: &Store, parent: Handle<Node>) -> Vec<String> {
    let mut children: Vec<_> = store
        .rows::<Node>()
        .map(|h| store.get_row(h).unwrap())
        .filter(|n| n.parent == Some(parent))
        .collect();
    children.sort_by(|a, b| a.order.cmp(&b.order));
    children
        .into_iter()
        .map(|n| n.name.unwrap_or_default())
        .collect()
}

fn triangle_positions(store: &Store) -> usize {
    store
        .rows::<Primitive>()
        .map(|h| store.get_row(h).unwrap())
        .map(|p| {
            p.attributes
                .iter()
                .next()
                .map_or(0, |(_, data)| data.count())
        })
        .sum()
}

#[test]
fn glb_v3_with_implicit_binary_chunk_loads() {
    let json = triangle("Tri", json!({ "byteLength": 36 })).to_string();
    let bytes = glb3(&[(JSON, 0, json.as_bytes()), (BIN, 0, &triangle_bin())]);
    let store = open(&bytes, &no_files()).unwrap();
    assert_eq!(store.count::<Mesh>(), 1);
    assert_eq!(triangle_positions(&store), 3);
    let asset = store
        .get_row(store.rows::<Asset>().next().unwrap())
        .unwrap();
    assert_eq!(asset.version, "2.1");
}

#[test]
fn glb_v3_buffers_name_their_chunks() {
    // Binary chunks before and after the JSON, as GLBv3 allows, and one with an unknown
    // encoding that nothing reads.
    let json = triangle("Tri", json!({ "byteLength": 36, "chunk": 3 })).to_string();
    let bytes = glb3(&[
        (BIN, 0, &[9; 5]),
        (JSON, 0, json.as_bytes()),
        (BIN, 0x55, &[1, 2, 3]),
        (BIN, 0, &triangle_bin()),
    ]);
    let store = open(&bytes, &no_files()).unwrap();
    assert_eq!(triangle_positions(&store), 3);
}

#[test]
fn glb_v3_refuses_reading_unknown_encodings() {
    let json = triangle("Tri", json!({ "byteLength": 36, "chunk": 1 })).to_string();
    let bytes = glb3(&[(JSON, 0, json.as_bytes()), (BIN, 0x55, &triangle_bin())]);
    let error = open(&bytes, &no_files())
        .err()
        .expect("an error")
        .to_string();
    assert!(error.contains("unknown encoding"), "{error}");
    // Nor a file whose JSON needs decoding.
    let bytes = glb3(&[(JSON, 1, json.as_bytes())]);
    assert!(open(&bytes, &no_files()).is_err());
}

#[test]
fn a_buffer_naming_a_chunk_needs_a_glb() {
    let json = triangle("Tri", json!({ "byteLength": 36, "chunk": 1 })).to_string();
    let error = open(json.as_bytes(), &no_files())
        .err()
        .expect("an error")
        .to_string();
    assert!(error.contains("isn't a GLB"), "{error}");
}

#[test]
fn glb_v3_exports_and_reopens() {
    // A 2.0 asset: export writes 2.0 JSON, whatever the container.
    let mut json = triangle("Tri", json!({ "byteLength": 36 }));
    json["asset"]["version"] = json!("2.0");
    let json = json.to_string();
    let original = open(
        &glb3(&[(JSON, 0, json.as_bytes()), (BIN, 0, &triangle_bin())]),
        &no_files(),
    )
    .unwrap();
    let options = ExportOptions {
        glb: GlbVersion::V3,
        ..Default::default()
    };
    let v3 = export_glb_with(&original, &options);
    assert_eq!(&v3[..4], b"glTF");
    assert_eq!(u32::from_le_bytes(v3[4..8].try_into().unwrap()), 3);
    assert_eq!(
        u64::from_le_bytes(v3[8..16].try_into().unwrap()),
        v3.len() as u64
    );
    let reopened = open(&v3, &no_files()).unwrap();
    same_document(&original, &reopened).unwrap();
    // GLBv2 stays the default.
    let v2 = export_glb(&original);
    assert_eq!(u32::from_le_bytes(v2[4..8].try_into().unwrap()), 2);
}

#[test]
fn external_assets_attach_their_default_scene_to_each_node() {
    let parent = json!({
        "asset": { "version": "2.1" },
        "files": [{ "uri": "parts/wheel.gltf", "mimeType": "model/gltf+json" }],
        "externalAssets": [{ "file": 0 }],
        "nodes": [
            { "name": "Car", "children": [1, 2] },
            { "name": "Left", "externalAsset": 0, "children": [3] },
            { "name": "Right", "translation": [2.0, 0.0, 0.0], "externalAsset": 0 },
            { "name": "Hubcap" }
        ],
        "scenes": [{ "nodes": [0] }],
        "scene": 0
    });
    // The wheel's buffer is next to it, in `parts/`.
    let wheel = triangle("Wheel", json!({ "byteLength": 36, "uri": "wheel.bin" }));
    let files = HashMap::from([
        ("parts/wheel.gltf", wheel.to_string().into_bytes()),
        ("parts/wheel.bin", triangle_bin()),
    ]);
    let store = open(parent.to_string().as_bytes(), &files).unwrap();

    let left = node_named(&store, "Left")[0];
    let right = node_named(&store, "Right")[0];
    // After the node's own children.
    assert_eq!(children(&store, left), ["Hubcap", "Wheel"]);
    assert_eq!(children(&store, right), ["Wheel"]);
    // Each reference is a copy of its own.
    assert_eq!(node_named(&store, "Wheel").len(), 2);
    assert_eq!(store.count::<Mesh>(), 2);
    assert_eq!(triangle_positions(&store), 6);
    // The parent's scene is the only one: the wheel's isn't brought along.
    assert_eq!(store.count::<Scene>(), 1);
}

#[test]
fn external_glb_embedded_in_a_glb_v3() {
    // The wheel, a GLBv2 file, lives in the parent's binary chunk.
    let wheel_json = triangle("Wheel", json!({ "byteLength": 36 })).to_string();
    let mut wheel = Vec::new();
    {
        let json_length = wheel_json.len().next_multiple_of(4);
        let total = 12 + 8 + json_length + 8 + 36;
        for word in [0x4654_6C67u32, 2, total as u32, json_length as u32, JSON] {
            wheel.extend_from_slice(&word.to_le_bytes());
        }
        wheel.extend_from_slice(wheel_json.as_bytes());
        wheel.resize(20 + json_length, b' ');
        wheel.extend_from_slice(&36u32.to_le_bytes());
        wheel.extend_from_slice(&BIN.to_le_bytes());
        wheel.extend_from_slice(&triangle_bin());
    }
    let parent = json!({
        "asset": { "version": "2.1", "minVersion": "2.1" },
        "buffers": [{ "byteLength": wheel.len(), "chunk": 1 }],
        "bufferViews": [{ "buffer": 0, "byteLength": wheel.len() }],
        "files": [{ "bufferView": 0, "mimeType": "model/gltf-binary" }],
        "externalAssets": [{ "file": 0 }],
        "nodes": [{ "name": "Car", "externalAsset": 0 }],
        "scenes": [{ "nodes": [0] }],
        "scene": 0
    })
    .to_string();
    let bytes = glb3(&[(JSON, 0, parent.as_bytes()), (BIN, 0, &wheel)]);
    let store = open(&bytes, &no_files()).unwrap();
    let car = node_named(&store, "Car")[0];
    assert_eq!(children(&store, car), ["Wheel"]);
    assert_eq!(triangle_positions(&store), 3);
}

#[test]
fn aliases_redirect_uris_inside_the_external_asset() {
    let parent = json!({
        "asset": { "version": "2.1" },
        "buffers": [{ "byteLength": 36,
                      "uri": format!("data:application/gltf-buffer;base64,{}",
                                     base64_encode(&triangle_bin())) }],
        "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
        "files": [
            { "uri": "wheel.gltf", "mimeType": "model/gltf+json",
              "aliases": [{ "alias": "missing.bin", "file": 1 }] },
            { "bufferView": 0, "mimeType": "application/gltf-buffer" }
        ],
        "externalAssets": [{ "file": 0 }],
        "nodes": [{ "name": "Car", "externalAsset": 0 }],
        "scenes": [{ "nodes": [0] }],
        "scene": 0
    });
    let wheel = triangle("Wheel", json!({ "byteLength": 36, "uri": "missing.bin" }));
    let files = HashMap::from([("wheel.gltf", wheel.to_string().into_bytes())]);
    let store = open(parent.to_string().as_bytes(), &files).unwrap();
    assert_eq!(triangle_positions(&store), 3);
}

/// A glTF whose one node includes `uri`.
fn including(uri: &str) -> Vec<u8> {
    json!({
        "asset": { "version": "2.1" },
        "files": [{ "uri": uri, "mimeType": "model/gltf+json" }],
        "externalAssets": [{ "file": 0 }],
        "nodes": [{ "name": uri, "externalAsset": 0 }],
        "scenes": [{ "nodes": [0] }],
        "scene": 0
    })
    .to_string()
    .into_bytes()
}

#[test]
fn external_asset_cycles_are_refused() {
    // b → sub/c → ../b, a cycle through two files below the opened one.
    let files = HashMap::from([
        ("b.gltf", including("sub/c.gltf")),
        ("sub/c.gltf", including("../b.gltf")),
    ]);
    let error = open(&including("b.gltf"), &files)
        .err()
        .expect("an error")
        .to_string();
    assert!(error.contains("cycle"), "{error}");
    // A file including itself, which MishMesh can't name, still ends.
    let files = HashMap::from([("top.gltf", including("top.gltf"))]);
    let error = open(&including("top.gltf"), &files)
        .err()
        .expect("an error")
        .to_string();
    assert!(error.contains("cycle"), "{error}");
}

#[test]
fn external_asset_without_a_default_scene_adds_nothing() {
    let mut empty = triangle("Wheel", json!({ "byteLength": 36, "uri": "wheel.bin" }));
    empty.as_object_mut().unwrap().remove("scene");
    let files = HashMap::from([("wheel.gltf", empty.to_string().into_bytes())]);
    let store = open(&including("wheel.gltf"), &files).unwrap();
    assert_eq!(store.count::<Node>(), 1);
    assert_eq!(store.count::<Mesh>(), 0);
}

#[test]
fn external_assets_must_be_gltf() {
    let parent = json!({
        "asset": { "version": "2.1" },
        "files": [{ "uri": "picture.png", "mimeType": "image/png" }],
        "externalAssets": [{ "file": 0 }],
        "nodes": [{ "externalAsset": 0 }]
    });
    let error = open(parent.to_string().as_bytes(), &no_files())
        .err()
        .expect("an error")
        .to_string();
    assert!(error.contains("not a glTF file"), "{error}");
}

#[test]
fn min_version_2_1_loads_and_saves_as_2_0() {
    let mut file = triangle("Tri", json!({ "byteLength": 36, "uri": "tri.bin" }));
    file["asset"]["minVersion"] = json!("2.1");
    let files = HashMap::from([("tri.bin", triangle_bin())]);
    let store = open(file.to_string().as_bytes(), &files).unwrap();
    let glb = export_glb(&store);
    let json_length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let written: Value = serde_json::from_slice(&glb[20..20 + json_length]).unwrap();
    assert_eq!(written["asset"]["version"], "2.0");
    assert!(written["asset"].get("minVersion").is_none());
    assert!(written.get("files").is_none() && written.get("externalAssets").is_none());

    file["asset"]["minVersion"] = json!("2.2");
    assert!(matches!(
        open(file.to_string().as_bytes(), &files),
        Err(ImportError::UnsupportedVersion(_))
    ));
}

#[test]
fn node_visible_hides_the_node_and_saves_as_khr_node_visibility() {
    let mut file = triangle("Tri", json!({ "byteLength": 36, "uri": "tri.bin" }));
    file["nodes"][0]["visible"] = json!(false);
    let files = HashMap::from([("tri.bin", triangle_bin())]);
    let store = open(file.to_string().as_bytes(), &files).unwrap();
    let tri = node_named(&store, "Tri")[0];
    assert!(!visible(&store, tri));

    // Written as the 2.0 extension, which reopens hidden.
    let glb = export_glb(&store);
    let json_length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let written: Value = serde_json::from_slice(&glb[20..20 + json_length]).unwrap();
    assert!(written["nodes"][0].get("visible").is_none());
    assert_eq!(
        written["nodes"][0]["extensions"]["KHR_node_visibility"]["visible"],
        false
    );
    let reopened = open(&glb, &no_files()).unwrap();
    assert!(!visible(&reopened, node_named(&reopened, "Tri")[0]));
}

#[test]
fn a_hidden_node_hides_the_external_asset_it_includes() {
    let mut parent: Value = serde_json::from_slice(&including("wheel.gltf")).unwrap();
    parent["nodes"][0]["visible"] = json!(false);
    let wheel = triangle("Wheel", json!({ "byteLength": 36, "uri": "wheel.bin" }));
    let files = HashMap::from([
        ("wheel.gltf", wheel.to_string().into_bytes()),
        ("wheel.bin", triangle_bin()),
    ]);
    let store = open(parent.to_string().as_bytes(), &files).unwrap();
    let holder = node_named(&store, "wheel.gltf")[0];
    assert!(!visible(&store, holder));
    // The wheel itself has no flag of its own: hiding is inherited down the hierarchy.
    assert_eq!(children(&store, holder), ["Wheel"]);
    assert!(visible(&store, node_named(&store, "Wheel")[0]));
}
