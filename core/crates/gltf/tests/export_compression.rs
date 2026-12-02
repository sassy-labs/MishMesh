//! Compression on export (ADR-0018): meshopt, lossless or quantized, and Draco.

use std::collections::HashMap;

use mishmesh_document as doc;
use mishmesh_gltf::{
    Compression, ExportOptions, Quantization, export_glb, export_glb_with, import,
};
use mishmesh_store::{Read, Store};
use serde_json::{Value, json};

/// Grid points per side.
const SIDE: usize = 24;

fn grid_point(i: usize, j: usize) -> ([f32; 3], [f32; 3], [f32; 2], [u8; 4]) {
    let (u, v) = (i as f32 / (SIDE - 1) as f32, j as f32 / (SIDE - 1) as f32);
    let (x, y) = (u * 2.0 - 1.0, v * 2.0 - 1.0);
    let z = 0.3 * (3.0 * x).sin() * (2.0 * y).cos();
    // The surface's normal: (-dz/dx, -dz/dy, 1), normalized.
    let (dx, dy) = (
        0.9 * (3.0 * x).cos() * (2.0 * y).cos(),
        -0.6 * (3.0 * x).sin() * (2.0 * y).sin(),
    );
    let length = (dx * dx + dy * dy + 1.0).sqrt();
    let color = [(i * 10) as u8, (j * 10) as u8, ((i + j) * 5) as u8, 255];
    (
        [x, y, z],
        [-dx / length, -dy / length, 1.0 / length],
        [u, v],
        color,
    )
}

/// A wavy grid with normals, texture coordinates, 8-bit colours and triangle indices; a line
/// loop around it; and an animation moving its node.
fn grid() -> Store {
    let mut bin = Vec::new();
    let mut views = Vec::new();
    let mut push = |bytes: Vec<u8>, stride: Option<usize>, target: Option<u32>| {
        bin.resize(bin.len().next_multiple_of(4), 0);
        let mut view = json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len() });
        if let Some(stride) = stride {
            view["byteStride"] = stride.into();
        }
        if let Some(target) = target {
            view["target"] = target.into();
        }
        bin.extend(bytes);
        views.push(view);
        views.len() - 1
    };
    let points: Vec<_> = (0..SIDE)
        .flat_map(|j| (0..SIDE).map(move |i| grid_point(i, j)))
        .collect();
    let floats = |values: Vec<f32>| values.iter().flat_map(|v| v.to_le_bytes()).collect();
    let positions = push(
        floats(points.iter().flat_map(|p| p.0).collect()),
        None,
        Some(34962),
    );
    let normals = push(
        floats(points.iter().flat_map(|p| p.1).collect()),
        None,
        Some(34962),
    );
    let uvs = push(
        floats(points.iter().flat_map(|p| p.2).collect()),
        None,
        Some(34962),
    );
    let colors = push(points.iter().flat_map(|p| p.3).collect(), None, Some(34962));
    let mut triangles = Vec::new();
    for j in 0..SIDE - 1 {
        for i in 0..SIDE - 1 {
            let at = |i: usize, j: usize| (j * SIDE + i) as u16;
            triangles.extend([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
            triangles.extend([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    let triangle_count = triangles.len();
    let indices = push(
        triangles.iter().flat_map(|v| v.to_le_bytes()).collect(),
        None,
        Some(34963),
    );
    let border: Vec<u16> = (0..SIDE)
        .map(|i| i as u16)
        .chain((1..SIDE).map(|j| (j * SIDE + SIDE - 1) as u16))
        .collect();
    let lines = push(
        border.iter().flat_map(|v| v.to_le_bytes()).collect(),
        None,
        Some(34963),
    );
    let times = push(floats(vec![0.0, 0.5, 1.0, 1.5]), None, None);
    let moves = push(
        floats(vec![0., 0., 0., 1., 0., 0., 1., 1., 0., 0., 1., 0.]),
        None,
        None,
    );
    let count = points.len();
    let json = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "uri": "grid.bin", "byteLength": bin.len() }],
        "bufferViews": views,
        "accessors": [
            { "bufferView": positions, "componentType": 5126, "count": count, "type": "VEC3",
              "min": [-1, -1, -0.3], "max": [1, 1, 0.3] },
            { "bufferView": normals, "componentType": 5126, "count": count, "type": "VEC3" },
            { "bufferView": uvs, "componentType": 5126, "count": count, "type": "VEC2" },
            { "bufferView": colors, "componentType": 5121, "normalized": true, "count": count,
              "type": "VEC4" },
            { "bufferView": indices, "componentType": 5123, "count": triangle_count,
              "type": "SCALAR" },
            { "bufferView": lines, "componentType": 5123, "count": border.len(),
              "type": "SCALAR" },
            { "bufferView": times, "componentType": 5126, "count": 4, "type": "SCALAR",
              "min": [0], "max": [1.5] },
            { "bufferView": moves, "componentType": 5126, "count": 4, "type": "VEC3" }
        ],
        "meshes": [
            { "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2, "COLOR_0": 3 },
                "indices": 4
            }] },
            { "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 5, "mode": 3 }] }
        ],
        "nodes": [{ "mesh": 0 }, { "mesh": 1 }],
        "scenes": [{ "nodes": [0, 1] }],
        "animations": [{
            "samplers": [{ "input": 6, "output": 7 }],
            "channels": [{ "sampler": 0, "target": { "node": 0, "path": "translation" } }]
        }]
    });
    let files = HashMap::from([("grid.bin".to_owned(), bin)]);
    let mut store = Store::new();
    let mut resolve = |uri: &str| files.get(uri).cloned().ok_or_else(|| format!("no {uri}"));
    import(json.to_string().as_bytes(), &mut resolve, &mut store).unwrap();
    store
}

fn reload(glb: &[u8]) -> Store {
    let mut store = Store::new();
    import(glb, &mut |uri: &str| Err(format!("no {uri}")), &mut store).unwrap();
    store
}

/// The JSON chunk of a `.glb`.
fn glb_json(glb: &[u8]) -> Value {
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + length]).unwrap()
}

fn listed(json: &Value, list: &str, name: &str) -> bool {
    json[list]
        .as_array()
        .is_some_and(|names| names.iter().any(|n| n == name))
}

/// The primitives in row order.
fn primitives(store: &Store) -> Vec<doc::Primitive> {
    store
        .rows::<doc::Primitive>()
        .map(|h| store.get_row(h).unwrap())
        .collect()
}

/// An attribute's values, element by element.
fn values(primitive: &doc::Primitive, name: &str) -> Vec<Vec<f64>> {
    let data = &primitive
        .attributes
        .iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("no {name}"))
        .1;
    let components = data.encoding.kind.components();
    (0..data.count())
        .map(|e| {
            (0..components)
                .map(|c| data.values.get(e * components + c))
                .collect()
        })
        .collect()
}

fn indices(primitive: &doc::Primitive) -> Vec<usize> {
    let data = primitive.indices.as_ref().unwrap();
    (0..data.count())
        .map(|i| data.values.get(i) as usize)
        .collect()
}

fn distance(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b).powi(2))
        .sum::<f64>()
        .sqrt()
}

fn meshopt(quantization: Option<Quantization>) -> ExportOptions {
    ExportOptions {
        compression: Compression::Meshopt { quantization },
        ..Default::default()
    }
}

#[test]
fn lossless_meshopt_round_trips_exactly_and_is_smaller() {
    let store = grid();
    let plain = export_glb(&store);
    let glb = export_glb_with(&store, &meshopt(None));
    let json = glb_json(&glb);
    assert!(listed(
        &json,
        "extensionsRequired",
        "EXT_meshopt_compression"
    ));
    assert!(!listed(&json, "extensionsUsed", "KHR_mesh_quantization"));
    assert_eq!(
        json["buffers"][1]["extensions"]["EXT_meshopt_compression"]["fallback"],
        true
    );
    assert!(json["buffers"][1].get("uri").is_none());
    let modes: Vec<&str> = json["bufferViews"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["extensions"]["EXT_meshopt_compression"]["mode"].as_str())
        .collect();
    // Indices keep their order: the triangle codec would rotate triangles.
    assert!(modes.contains(&"ATTRIBUTES") && modes.contains(&"INDICES"));
    assert!(!modes.contains(&"TRIANGLES"), "{modes:?}");
    // Float data doesn't shrink much without quantization; meshopt's streams are made for a
    // general compressor (gzip, zstd) on top.
    assert!(
        glb.len() * 4 < plain.len() * 3,
        "{} bytes compressed, {} plain",
        glb.len(),
        plain.len()
    );
    // Opening it gives back the document exactly: saving it again writes the plain file.
    assert_eq!(export_glb(&reload(&glb)), plain);
}

#[test]
fn quantized_meshopt_stays_within_its_bits() {
    let store = grid();
    let q = Quantization::default();
    let glb = export_glb_with(&store, &meshopt(Some(q)));
    let json = glb_json(&glb);
    assert!(listed(&json, "extensionsRequired", "KHR_mesh_quantization"));
    let mut filters: Vec<&str> = json["bufferViews"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["extensions"]["EXT_meshopt_compression"]["filter"].as_str())
        .collect();
    filters.sort();
    assert_eq!(filters, ["EXPONENTIAL", "EXPONENTIAL", "OCTAHEDRAL"]);
    let modes: Vec<&str> = json["bufferViews"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["extensions"]["EXT_meshopt_compression"]["mode"].as_str())
        .collect();
    assert!(
        modes.contains(&"TRIANGLES") && modes.contains(&"INDICES"),
        "{modes:?}"
    );

    let (before, after) = (&primitives(&store)[0], &primitives(&reload(&glb))[0]);
    // meshopt keeps the vertices in order, though triangles may start at another corner.
    let rotated = |p: &doc::Primitive| -> Vec<[usize; 3]> {
        indices(p)
            .chunks(3)
            .map(|t| {
                let first = (0..3).min_by_key(|&i| t[i]).unwrap();
                [t[first], t[(first + 1) % 3], t[(first + 2) % 3]]
            })
            .collect()
    };
    assert_eq!(rotated(before), rotated(after));
    // One exponent per component: a step of the largest magnitude over 2^bits.
    let step = |bits: u8, largest: f64| largest / f64::from(1u32 << (bits - 1));
    for (a, b) in values(before, "POSITION")
        .iter()
        .zip(values(after, "POSITION"))
    {
        assert!(
            distance(a, &b) <= step(q.position, 1.0) * 2.0,
            "{a:?} vs {b:?}"
        );
    }
    for (a, b) in values(before, "TEXCOORD_0")
        .iter()
        .zip(values(after, "TEXCOORD_0"))
    {
        assert!(
            distance(a, &b) <= step(q.texcoord, 1.0) * 2.0,
            "{a:?} vs {b:?}"
        );
    }
    for (a, b) in values(before, "NORMAL").iter().zip(values(after, "NORMAL")) {
        let length = distance(&b, &[0.0; 3]);
        let cos = a.iter().zip(&b).map(|(a, b)| a * b).sum::<f64>() / length;
        assert!(cos > 0.9995, "{a:?} vs {b:?}");
    }
    assert_eq!(values(before, "COLOR_0"), values(after, "COLOR_0"));
    // The positions' bounds are those of the decoded values.
    let decoded = values(after, "POSITION");
    let min_x = decoded.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let position = json["meshes"][0]["primitives"][0]["attributes"]["POSITION"]
        .as_u64()
        .unwrap() as usize;
    assert_eq!(
        json["accessors"][position]["min"][0].as_f64().unwrap(),
        min_x
    );
}

#[test]
fn draco_compresses_triangles_and_keeps_the_rest_plain() {
    let store = grid();
    let q = Quantization::default();
    let glb = export_glb_with(
        &store,
        &ExportOptions {
            compression: Compression::Draco { quantization: q },
            ..Default::default()
        },
    );
    let json = glb_json(&glb);
    assert!(listed(
        &json,
        "extensionsRequired",
        "KHR_draco_mesh_compression"
    ));
    let grid = &json["meshes"][0]["primitives"][0];
    let draco = &grid["extensions"]["KHR_draco_mesh_compression"];
    assert!(draco["bufferView"].is_u64());
    for index in grid["attributes"].as_object().unwrap().values() {
        let accessor = &json["accessors"][index.as_u64().unwrap() as usize];
        assert!(accessor.get("bufferView").is_none(), "{accessor}");
    }
    // The line loop isn't triangles: it stays as it was.
    let lines = &json["meshes"][1]["primitives"][0];
    assert!(lines.get("extensions").is_none());
    let index = lines["indices"].as_u64().unwrap() as usize;
    assert!(json["accessors"][index]["bufferView"].is_u64());

    // Draco reorders vertices: compare corner by corner, each decoded triangle against the
    // nearest original one.
    let (before, after) = (&primitives(&store)[0], &primitives(&reload(&glb))[0]);
    assert_eq!(indices(after).len(), indices(before).len());
    let corner = |p: &doc::Primitive, v: usize| -> Vec<f64> {
        ["POSITION", "NORMAL", "TEXCOORD_0", "COLOR_0"]
            .iter()
            .flat_map(|name| values(p, name).swap_remove(v))
            .collect()
    };
    let originals: Vec<Vec<f64>> = (0..values(before, "POSITION").len())
        .map(|v| corner(before, v))
        .collect();
    for v in indices(after) {
        let decoded = corner(after, v);
        let nearest = originals
            .iter()
            .map(|o| distance(&o[0..3], &decoded[0..3]))
            .fold(f64::INFINITY, f64::min);
        assert!(
            nearest < 2.0 / f64::from(1u32 << q.position) * 2.0,
            "{decoded:?}"
        );
        let original = originals
            .iter()
            .min_by(|a, b| {
                distance(&a[0..3], &decoded[0..3]).total_cmp(&distance(&b[0..3], &decoded[0..3]))
            })
            .unwrap();
        assert!(
            distance(&original[3..6], &decoded[3..6]) < 0.01,
            "normal {decoded:?}"
        );
        assert!(
            distance(&original[6..8], &decoded[6..8]) < 0.001,
            "uv {decoded:?}"
        );
        assert_eq!(original[8..12], decoded[8..12], "colour");
    }
    // The positions' bounds hold the decoded positions.
    let min_x = values(after, "POSITION")
        .iter()
        .map(|p| p[0])
        .fold(f64::INFINITY, f64::min);
    let position = grid["attributes"]["POSITION"].as_u64().unwrap() as usize;
    assert_eq!(
        json["accessors"][position]["min"][0].as_f64().unwrap(),
        min_x
    );
    assert!(glb.len() < export_glb(&store).len());
}
