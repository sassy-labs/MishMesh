//! Morph targets are written sparse when that's smaller (ADR-0038).

use mishmesh_document::Primitive;
use mishmesh_gltf::{base64_encode, export_glb, import};
use mishmesh_mesh::primitive::Values;
use mishmesh_store::{Read, Store};
use serde_json::{Value, json};

const COUNT: usize = 300;

fn floats(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// 300 points with three morph targets: one moves points 7 and 299 (and has a `-0.0`), one moves nothing, one moves
/// every point.
fn open() -> Store {
    let positions: Vec<f32> = (0..COUNT * 3).map(|i| i as f32).collect();
    let mut few = vec![0.0; COUNT * 3];
    few[7 * 3 + 1] = 1.5;
    few[299 * 3] = -2.0;
    // A negative zero is still zero: re-saving mustn't change the bounds.
    few[3 * 3 + 1] = -0.0;
    let none = vec![0.0; COUNT * 3];
    let all = vec![0.25; COUNT * 3];
    let mut bin = floats(positions);
    for target in [&few, &none, &all] {
        bin.extend(floats(target.iter().copied()));
    }
    let length = COUNT * 12;
    let view = |i: usize| json!({ "buffer": 0, "byteOffset": i * length, "byteLength": length });
    let accessor = |i: usize, min: [f32; 3], max: [f32; 3]| {
        json!({ "bufferView": i, "componentType": 5126, "count": COUNT, "type": "VEC3",
                "min": min, "max": max })
    };
    let top = (COUNT * 3 - 1) as f32;
    let json = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len(),
                      "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&bin)) }],
        "bufferViews": [view(0), view(1), view(2), view(3)],
        "accessors": [
            accessor(0, [0.0, 1.0, 2.0], [top - 2.0, top - 1.0, top]),
            accessor(1, [-2.0, 0.0, 0.0], [0.0, 1.5, 0.0]),
            accessor(2, [0.0; 3], [0.0; 3]),
            accessor(3, [0.25; 3], [0.25; 3])
        ],
        "meshes": [{ "primitives": [{
            "mode": 0,
            "attributes": { "POSITION": 0 },
            "targets": [{ "POSITION": 1 }, { "POSITION": 2 }, { "POSITION": 3 }]
        }], "weights": [0, 0, 0] }],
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

fn root(glb: &[u8]) -> Value {
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + length]).unwrap()
}

fn targets(store: &Store) -> Vec<Vec<f32>> {
    let primitive = store.rows::<Primitive>().next().unwrap();
    store
        .get(Primitive::TARGETS, primitive)
        .unwrap()
        .iter()
        .map(|t| match &t[0].1.values {
            Values::F32(v) => v.clone(),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn targets_are_sparse_empty_or_dense_whichever_is_smallest() {
    let store = open();
    let glb = export_glb(&store);
    let root = root(&glb);
    let targets_json = &root["meshes"][0]["primitives"][0]["targets"];
    let accessor =
        |t: usize| &root["accessors"][targets_json[t]["POSITION"].as_u64().unwrap() as usize];

    let few = accessor(0);
    assert!(few.get("bufferView").is_none(), "{few}");
    assert_eq!(few["sparse"]["count"], 2);
    // 300 elements need 16-bit indices.
    assert_eq!(few["sparse"]["indices"]["componentType"], 5123);
    assert_eq!(few["min"], json!([-2.0, 0.0, 0.0]));
    assert_eq!(few["max"], json!([0.0, 1.5, 0.0]));

    let none = accessor(1);
    assert!(
        none.get("bufferView").is_none() && none.get("sparse").is_none(),
        "{none}"
    );
    assert_eq!(none["count"], COUNT);

    let all = accessor(2);
    assert!(
        all["bufferView"].is_u64() && all.get("sparse").is_none(),
        "{all}"
    );

    // The values come back as they were, and saving again gives the same file.
    let mut again = Store::new();
    import(&glb, &mut |uri| Err(format!("no {uri}")), &mut again).unwrap();
    assert_eq!(targets(&again), targets(&store));
    assert_eq!(export_glb(&again), glb);
}
