//! Baking ambient occlusion and thickness (ADR-0028).

use mishmesh_document as doc;
use mishmesh_runtime::{Document, pack};
use mishmesh_store::Read;
use serde_json::json;

fn boxed() -> Document {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../gltf/tests/samples/BoxTextured/BoxTextured.glb"
    );
    Document::open(&std::fs::read(path).unwrap(), &mut |_| Err(String::new())).unwrap()
}

/// The pixels of a material's texture in `slot`, as grey values of the covered texels.
fn greys(document: &Document, reference: &doc::TextureRef) -> Vec<u8> {
    let store = document.store();
    let image = store
        .get(doc::Texture::SOURCE, reference.texture)
        .unwrap()
        .unwrap();
    let data = store.get(doc::Image::DATA, image).unwrap();
    let pixels = image::load_from_memory(data).unwrap().to_rgba8();
    pixels
        .pixels()
        .filter(|p| p.0[3] == 255)
        .map(|p| p.0[0])
        .collect()
}

#[test]
fn a_box_bakes_open_occlusion_and_some_thickness() {
    let mut document = boxed();
    let mesh = document.store().rows::<doc::Mesh>().next().unwrap();
    let material = document.store().rows::<doc::Material>().next().unwrap();
    document
        .run(
            "bake.occlusion",
            &json!({"mesh": pack(mesh).to_string(), "size": 32, "samples": 16}),
        )
        .unwrap();
    assert_eq!(document.undo_label(), Some("Bake Ambient Occlusion"));
    let occlusion = document
        .store()
        .get(doc::Material::OCCLUSION_TEXTURE, material)
        .unwrap()
        .clone()
        .unwrap();
    let values = greys(&document, &occlusion);
    assert!(!values.is_empty());
    // A box's outside sees the open sky everywhere.
    assert!(values.iter().all(|&v| v > 240), "{:?}", &values[..8]);

    document
        .run("bake.occlusion", &json!({"mesh": pack(mesh).to_string(), "kind": "thickness", "size": 32, "samples": 16, "distance": 2.0}))
        .unwrap();
    let volume = document
        .store()
        .rows::<doc::MaterialVolume>()
        .next()
        .unwrap();
    assert_eq!(
        *document
            .store()
            .get(doc::MaterialVolume::THICKNESS_FACTOR, volume)
            .unwrap(),
        2.0
    );
    let thickness = document
        .store()
        .get(doc::MaterialVolume::THICKNESS_TEXTURE, volume)
        .unwrap()
        .clone()
        .unwrap();
    let values = greys(&document, &thickness);
    // The unit box: rays into it go about a unit before leaving, half the distance.
    let mean = values.iter().map(|&v| f32::from(v)).sum::<f32>() / values.len() as f32 / 255.0;
    assert!(mean > 0.25 && mean < 0.75, "{mean}");
}

#[test]
fn an_enclosed_face_is_dark() {
    // A floor with a box-shaped lid just above it: the floor's inside sees little sky.
    let positions: Vec<f32> = vec![
        // floor (facing up), UVs over the whole square
        -1.0, 0.0, -1.0, 1.0, 0.0, -1.0, 1.0, 0.0, 1.0, -1.0, 0.0, 1.0,
        // lid (facing down) 0.05 above
        -1.0, 0.05, -1.0, -1.0, 0.05, 1.0, 1.0, 0.05, 1.0, 1.0, 0.05, -1.0,
    ];
    let uvs: Vec<f32> = vec![
        0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ];
    let indices: Vec<u16> = vec![0, 2, 1, 0, 3, 2, 4, 6, 5, 4, 7, 6];
    let mut bytes: Vec<u8> = positions.iter().flat_map(|f| f.to_le_bytes()).collect();
    let uv_offset = bytes.len();
    bytes.extend(uvs.iter().flat_map(|f| f.to_le_bytes()));
    let index_offset = bytes.len();
    bytes.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
    let json = json!({
        "asset": {"version": "2.0"},
        "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TEXCOORD_0": 1}, "indices": 2, "material": 0}]}],
        "materials": [{"name": "Floor"}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3", "min": [-1, 0, -1], "max": [1, 0.05, 1]},
            {"bufferView": 1, "componentType": 5126, "count": 8, "type": "VEC2"},
            {"bufferView": 2, "componentType": 5123, "count": 12, "type": "SCALAR"}
        ],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": uv_offset},
            {"buffer": 0, "byteOffset": uv_offset, "byteLength": index_offset - uv_offset},
            {"buffer": 0, "byteOffset": index_offset, "byteLength": bytes.len() - index_offset}
        ],
        "buffers": [{"byteLength": bytes.len(), "uri": "floor.bin"}]
    });
    let mut document =
        Document::open(json.to_string().as_bytes(), &mut |_| Ok(bytes.clone())).unwrap();
    let mesh = document.store().rows::<doc::Mesh>().next().unwrap();
    document
        .run(
            "bake.occlusion",
            &json!({"mesh": pack(mesh).to_string(), "size": 16, "samples": 32, "distance": 1.0}),
        )
        .unwrap();
    let material = document.store().rows::<doc::Material>().next().unwrap();
    let occlusion = document
        .store()
        .get(doc::Material::OCCLUSION_TEXTURE, material)
        .unwrap()
        .clone()
        .unwrap();
    let values = greys(&document, &occlusion);
    let mean = values.iter().map(|&v| f32::from(v)).sum::<f32>() / values.len() as f32;
    assert!(mean < 100.0, "the covered floor is dark: {mean}");
}
