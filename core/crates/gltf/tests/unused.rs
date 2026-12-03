//! Removing objects nothing uses (ADR-0037).

use mishmesh_document::{self as doc, Node};
use mishmesh_gltf::{Removed, base64_encode, export_glb, import, remove_unused};
use mishmesh_store::{Read, Store};
use serde_json::{Value, json};

fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// One scene with node 0 (mesh 0, skin 0, animated) and its child 1 (camera 0, light 0). Skin 0's
/// joint, node 2, sits under node 3, outside the scene, beside node 4. Nodes 5 (mesh 1) and 6
/// (light 1) are in no scene. Mesh 2, camera 1, material 3, texture 2 (sharing image 0 and
/// sampler 0) and image 2 are used by nothing; animation 1 animates only node 5.
fn json() -> Value {
    let mut bin = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    bin.extend(floats(&[0.0, 1.0, 2.0, 3.0]));
    let data = |bytes: &[u8]| {
        format!(
            "data:application/octet-stream;base64,{}",
            base64_encode(bytes)
        )
    };
    let png = |shade: u8| {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(1, 1, image::Rgba([shade, 0, 0, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        format!("data:image/png;base64,{}", base64_encode(&bytes))
    };
    let primitive =
        |material: u32| json!({ "attributes": { "POSITION": 0 }, "material": material });
    json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_lights_punctual"],
        "extensions": { "KHR_lights_punctual": { "lights": [{ "type": "point" }, { "type": "spot" }] } },
        "buffers": [{ "byteLength": bin.len(), "uri": data(&bin) }],
        "bufferViews": [
            { "buffer": 0, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 36, "byteLength": 4 },
            { "buffer": 0, "byteOffset": 40, "byteLength": 12 }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
              "min": [0, 0, 0], "max": [1, 1, 0] },
            { "bufferView": 1, "componentType": 5126, "count": 1, "type": "SCALAR",
              "min": [0], "max": [0] },
            { "bufferView": 2, "componentType": 5126, "count": 1, "type": "VEC3" }
        ],
        "images": [{ "uri": png(1) }, { "uri": png(2) }, { "uri": png(3) }],
        "samplers": [{}, {}],
        "textures": [
            { "source": 0, "sampler": 0 },
            { "source": 1, "sampler": 1 },
            { "source": 0, "sampler": 0 }
        ],
        "materials": [
            { "name": "used", "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } },
            { "name": "on an unused mesh", "pbrMetallicRoughness": { "baseColorTexture": { "index": 1 } } },
            { "name": "on an unreferenced mesh" },
            { "name": "unreferenced" }
        ],
        "meshes": [
            { "primitives": [primitive(0)] },
            { "primitives": [primitive(1)] },
            { "primitives": [primitive(2)] }
        ],
        "cameras": [
            { "type": "perspective", "perspective": { "yfov": 1, "znear": 0.1 } },
            { "type": "perspective", "perspective": { "yfov": 1, "znear": 0.1 } }
        ],
        "skins": [{ "joints": [2] }],
        "nodes": [
            { "name": "root", "mesh": 0, "skin": 0, "children": [1] },
            { "name": "child", "camera": 0,
              "extensions": { "KHR_lights_punctual": { "light": 0 } } },
            { "name": "joint" },
            { "name": "joint parent", "children": [2, 4] },
            { "name": "joint sibling" },
            { "name": "orphan mesh", "mesh": 1 },
            { "name": "orphan light", "extensions": { "KHR_lights_punctual": { "light": 1 } } }
        ],
        "scenes": [{ "nodes": [0] }],
        "scene": 0,
        "animations": [
            { "samplers": [{ "input": 1, "output": 2 }],
              "channels": [{ "sampler": 0, "target": { "node": 0, "path": "translation" } }] },
            { "samplers": [{ "input": 1, "output": 2 }],
              "channels": [{ "sampler": 0, "target": { "node": 5, "path": "translation" } }] }
        ]
    })
}

fn open(json: &Value) -> Store {
    let mut store = Store::new();
    import(
        json.to_string().as_bytes(),
        &mut |uri| Err(format!("no {uri}")),
        &mut store,
    )
    .unwrap();
    store
}

fn clean(store: &mut Store) -> Vec<(&'static str, usize)> {
    let mut tx = store.begin("Remove Unused");
    let removed = remove_unused(&mut tx).unwrap();
    tx.commit();
    removed
        .into_iter()
        .map(|Removed { kind, count }| (kind, count))
        .collect()
}

fn node_names(store: &Store) -> Vec<String> {
    let mut names: Vec<String> = store
        .rows::<Node>()
        .filter_map(|n| store.get(Node::NAME, n).unwrap().clone())
        .collect();
    names.sort();
    names
}

#[test]
fn removes_what_no_scene_reaches() {
    let mut store = open(&json());
    let before = export_glb(&store);
    assert_eq!(
        clean(&mut store),
        [
            ("nodes", 3),
            ("meshes", 2),
            ("cameras", 1),
            ("lights", 1),
            ("materials", 3),
            ("textures", 2),
            ("samplers", 1),
            ("images", 2),
            ("animations", 1),
        ]
    );
    // The joint's parent stays to place it; its other child goes.
    assert_eq!(
        node_names(&store),
        ["child", "joint", "joint parent", "root"]
    );
    let materials: Vec<_> = store
        .rows::<doc::Material>()
        .map(|m| store.get(doc::Material::NAME, m).unwrap().clone().unwrap())
        .collect();
    assert_eq!(materials, ["used"]);
    assert_eq!(store.count::<doc::Skin>(), 1);
    assert_eq!(store.count::<doc::Animation>(), 1);
    assert_eq!(store.count::<doc::AnimationSampler>(), 1);

    // Nothing more to remove (and no undo step for that); one undo gives the document back.
    assert!(clean(&mut store).is_empty());
    store.undo();
    assert_eq!(export_glb(&store), before);
}

#[test]
fn without_a_scene_nodes_stay() {
    let mut json = json();
    let root = json.as_object_mut().unwrap();
    root.remove("scenes");
    root.remove("scene");
    let mut store = open(&json);
    let removed = clean(&mut store);
    assert!(
        removed.iter().all(|&(kind, _)| kind != "nodes"),
        "{removed:?}"
    );
    assert_eq!(node_names(&store).len(), 7);
    // What the nodes don't use still goes.
    assert!(removed.contains(&("meshes", 1)), "{removed:?}");
    assert!(removed.contains(&("cameras", 1)), "{removed:?}");
}

#[test]
fn a_texture_used_only_by_a_material_extension_stays() {
    let mut json = json();
    json["extensionsUsed"]
        .as_array_mut()
        .unwrap()
        .push("KHR_materials_clearcoat".into());
    json["materials"][0]["extensions"] =
        json!({ "KHR_materials_clearcoat": { "clearcoatTexture": { "index": 2 } } });
    let mut store = open(&json);
    let removed = clean(&mut store);
    assert!(removed.contains(&("textures", 1)), "{removed:?}");
    assert_eq!(store.count::<doc::Texture>(), 2);
}
