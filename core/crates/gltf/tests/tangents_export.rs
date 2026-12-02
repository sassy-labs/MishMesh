//! MikkTSpace tangents on export (ADR-0034).

use mishmesh_document as doc;
use mishmesh_gltf::{ExportOptions, base64_encode, export_glb, export_glb_with, import};
use mishmesh_mesh::primitive::Values;
use mishmesh_store::{Read, Store};
use serde_json::{Value, json};

/// Two unit quads side by side facing +Z, sharing the edge at x = 1. The right one's UVs are
/// mirrored (u = 2 − x), so the shared vertices meet U running both ways: MikkTSpace gives their
/// corners opposite tangents there. With `normal_map`, the material has a normal texture.
fn document(normal_map: bool) -> Store {
    let positions: [[f32; 3]; 6] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [2., 0., 0.],
        [2., 1., 0.],
    ];
    let normals = [[0f32, 0., 1.]; 6];
    let uvs: [[f32; 2]; 6] = positions.map(|[x, y, _]| [if x > 1.0 { 2.0 - x } else { x }, y]);
    let indices: [u16; 12] = [0, 1, 2, 0, 2, 3, 1, 4, 5, 1, 5, 2];
    let mut bin = Vec::new();
    for p in positions.iter().chain(&normals) {
        p.iter().for_each(|v| bin.extend(v.to_le_bytes()));
    }
    for uv in &uvs {
        uv.iter().for_each(|v| bin.extend(v.to_le_bytes()));
    }
    indices.iter().for_each(|i| bin.extend(i.to_le_bytes()));
    let png = {
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([128, 128, 255, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    };
    let mut material = json!({});
    if normal_map {
        material["normalTexture"] = json!({ "index": 0 });
    }
    let json = json!({
        "asset": { "version": "2.0" },
        "buffers": [{
            "byteLength": bin.len(),
            "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&bin))
        }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 72 },
            { "buffer": 0, "byteOffset": 72, "byteLength": 72 },
            { "buffer": 0, "byteOffset": 144, "byteLength": 48 },
            { "buffer": 0, "byteOffset": 192, "byteLength": 24 }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 6, "type": "VEC3",
              "min": [0, 0, 0], "max": [2, 1, 0] },
            { "bufferView": 1, "componentType": 5126, "count": 6, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 6, "type": "VEC2" },
            { "bufferView": 3, "componentType": 5123, "count": 12, "type": "SCALAR" }
        ],
        "images": [{ "uri": format!("data:image/png;base64,{}", base64_encode(&png)) }],
        "textures": [{ "source": 0 }],
        "materials": [material],
        "meshes": [{ "primitives": [{
            "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 },
            "indices": 3,
            "material": 0
        }] }],
        "nodes": [{ "mesh": 0 }],
        "scenes": [{ "nodes": [0] }]
    });
    let mut store = Store::new();
    import(
        json.to_string().as_bytes(),
        &mut |uri| Err(format!("no {uri}")),
        &mut store,
    )
    .unwrap();
    store
}

fn tangents_on() -> ExportOptions {
    ExportOptions {
        tangents: true,
        ..Default::default()
    }
}

fn reopen(glb: &[u8]) -> Store {
    let mut store = Store::new();
    import(glb, &mut |uri| Err(format!("no {uri}")), &mut store).unwrap();
    store
}

fn primitive(store: &Store) -> doc::Primitive {
    store
        .get_row(store.rows::<doc::Primitive>().next().unwrap())
        .unwrap()
}

fn attribute(primitive: &doc::Primitive, name: &str) -> Option<Vec<f32>> {
    primitive
        .attributes
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, data)| match &data.values {
            Values::F32(v) => v.clone(),
            other => panic!("{name}: {other:?}"),
        })
}

fn glb_json(glb: &[u8]) -> Value {
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + length]).unwrap()
}

#[test]
fn normal_mapped_primitives_get_mikktspace_tangents_split_at_mirror_seams() {
    let store = document(true);
    let glb = export_glb_with(&store, &tangents_on());
    let reopened = reopen(&glb);
    let p = primitive(&reopened);
    let tangents = attribute(&p, "TANGENT").expect("tangents written");
    let positions = attribute(&p, "POSITION").unwrap();
    // The two shared vertices at x = 1 each split in two: 6 + 2.
    assert_eq!(positions.len() / 3, 8);
    assert_eq!(tangents.len() / 4, 8);
    for (vertex, t) in tangents.chunks(4).enumerate() {
        let x = positions[vertex * 3];
        let length = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
        assert!((length - 1.0).abs() < 1e-4, "{t:?}");
        assert!(t[3] == 1.0 || t[3] == -1.0, "{t:?}");
        // +X on the left quad, −X on the mirrored right one, with opposite handedness. V runs
        // along +Y, so glTF's bitangent (up the image) is −Y: w = −1 on the left.
        if x < 1.0 {
            assert!(t[0] > 0.99 && t[3] == -1.0, "{vertex}: {t:?}");
        } else if x > 1.0 {
            assert!(t[0] < -0.99 && t[3] == 1.0, "{vertex}: {t:?}");
        }
    }
    // Indices still name every vertex, and the attributes all have the new count.
    let indices = p.indices.as_ref().unwrap();
    assert_eq!(indices.values.len(), 12);
    assert_eq!(attribute(&p, "TEXCOORD_0").unwrap().len() / 2, 8);
}

#[test]
fn primitives_without_a_tangent_frame_are_left_alone() {
    let store = document(false);
    assert_eq!(export_glb_with(&store, &tangents_on()), export_glb(&store));
}

#[test]
fn tangents_are_off_by_default() {
    let store = document(true);
    let json = glb_json(&export_glb(&store));
    let attributes = &json["meshes"][0]["primitives"][0]["attributes"];
    assert!(attributes.get("TANGENT").is_none(), "{attributes}");
}
