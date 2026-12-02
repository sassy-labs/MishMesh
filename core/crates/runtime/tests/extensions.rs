//! The extensions a document uses, and removing one (ADR-0035).

use mishmesh_document as doc;
use mishmesh_runtime::Document;
use mishmesh_store::Read;
use serde_json::{Value, json};

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

fn webp() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::WebP,
        )
        .unwrap();
    bytes
}

/// A light on a node, an unknown extension on the node and the root, a transformed
/// texture, and a texture with only a WebP image.
fn document() -> Document {
    let data = |mime: &str, bytes: &[u8]| {
        format!("data:{mime};base64,{}", mishmesh_gltf::base64_encode(bytes))
    };
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_lights_punctual", "VENDOR_thing", "KHR_texture_transform",
                           "EXT_texture_webp"],
        "extensionsRequired": ["EXT_texture_webp"],
        "extensions": {
            "KHR_lights_punctual": { "lights": [{ "type": "point" }] },
            "VENDOR_thing": { "setting": 1 }
        },
        "images": [
            { "uri": data("image/png", &png()) },
            { "uri": data("image/webp", &webp()) }
        ],
        "textures": [
            { "source": 0 },
            { "extensions": { "EXT_texture_webp": { "source": 1 } } }
        ],
        "materials": [{
            "pbrMetallicRoughness": { "baseColorTexture": {
                "index": 0,
                "extensions": { "KHR_texture_transform": { "scale": [2, 2] } }
            } },
            "emissiveTexture": { "index": 1 }
        }],
        "nodes": [{
            "name": "Lamp",
            "extensions": {
                "KHR_lights_punctual": { "light": 0 },
                "VENDOR_thing": { "on": true }
            }
        }],
        "scenes": [{ "nodes": [0] }],
        "scene": 0
    });
    Document::open(json.to_string().as_bytes(), &mut |uri| {
        Err(format!("no {uri}"))
    })
    .unwrap()
}

fn exported(document: &Document) -> Value {
    let glb = document.export_glb();
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + length]).unwrap()
}

fn names(document: &Document) -> Vec<(String, bool, bool)> {
    mishmesh_gltf::extensions_in_use(document.store())
        .into_iter()
        .map(|e| (e.name, e.required, e.supported))
        .collect()
}

fn remove(document: &mut Document, name: &str) {
    document
        .run("document.remove_extension", &json!({ "extension": name }))
        .unwrap();
}

#[test]
fn lists_what_export_writes() {
    let document = document();
    assert_eq!(
        names(&document),
        [
            ("EXT_texture_webp".to_owned(), true, true),
            ("KHR_lights_punctual".to_owned(), false, true),
            ("KHR_texture_transform".to_owned(), false, true),
            ("VENDOR_thing".to_owned(), false, false),
        ]
    );
    let json = exported(&document);
    let mut used: Vec<&str> = json["extensionsUsed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.as_str().unwrap())
        .collect();
    used.sort();
    assert_eq!(
        used,
        [
            "EXT_texture_webp",
            "KHR_lights_punctual",
            "KHR_texture_transform",
            "VENDOR_thing"
        ]
    );
}

#[test]
fn removing_an_unknown_extension_strips_its_json_everywhere_and_undoes() {
    let mut document = document();
    let before = document.export_glb();
    remove(&mut document, "VENDOR_thing");
    let json = exported(&document);
    assert!(!json.to_string().contains("VENDOR_thing"), "{json}");
    assert_eq!(json["extensionsRequired"], json!(["EXT_texture_webp"]));
    // The light, a supported extension on the same objects, stays.
    assert_eq!(
        json["nodes"][0]["extensions"]["KHR_lights_punctual"]["light"],
        0
    );
    assert!(document.undo());
    assert_eq!(document.export_glb(), before);
}

#[test]
fn removing_lights_deletes_them() {
    let mut document = document();
    remove(&mut document, "KHR_lights_punctual");
    assert_eq!(document.store().count::<doc::Light>(), 0);
    let json = exported(&document);
    assert!(!json.to_string().contains("KHR_lights_punctual"), "{json}");
    // The node itself stays, with its unknown extension.
    assert_eq!(json["nodes"][0]["name"], "Lamp");
    assert_eq!(json["nodes"][0]["extensions"]["VENDOR_thing"]["on"], true);
}

#[test]
fn removing_texture_transform_drops_the_transforms() {
    let mut document = document();
    remove(&mut document, "KHR_texture_transform");
    let store = document.store();
    let material = store
        .get_row(store.rows::<doc::Material>().next().unwrap())
        .unwrap();
    assert!(material.base_color_texture.unwrap().transform.is_none());
    assert!(
        !exported(&document)
            .to_string()
            .contains("KHR_texture_transform")
    );
}

#[test]
fn removing_webp_makes_webp_only_textures_png() {
    let mut document = document();
    remove(&mut document, "EXT_texture_webp");
    let json = exported(&document);
    assert!(!json.to_string().contains("EXT_texture_webp"), "{json}");
    assert_eq!(json["textures"][1]["source"], 1);
    assert_eq!(json["images"][1]["mimeType"], "image/png");
    assert!(json.get("extensionsRequired").is_none(), "{json}");
    let store = document.store();
    let image = store.rows::<doc::Image>().nth(1).unwrap();
    let data = store.get(doc::Image::DATA, image).unwrap();
    let pixel = image::load_from_memory(data)
        .unwrap()
        .to_rgba8()
        .get_pixel(0, 0)
        .0;
    assert_eq!(pixel, [0, 255, 0, 255]);
}

#[test]
fn the_asset_inspector_lists_them_and_own_extensions_are_refused() {
    let mut document = document();
    let asset = document.store().rows::<doc::Asset>().next().unwrap();
    let packed = u64::from(asset.row().index) << 32 | u64::from(asset.row().generation);
    let sections = mishmesh_runtime::inspector::inspect(document.store(), "Asset", packed);
    let section = sections
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == "extensions")
        .expect("an extensions section");
    let listed: Vec<&str> = section["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(listed.len(), 4);
    // The raw lists aren't fields any more: the section shows them.
    let own = &sections[0]["fields"];
    assert!(!own.to_string().contains("extensions_used"), "{own}");
    assert!(
        document
            .run(
                "document.remove_extension",
                &json!({ "extension": "MISHMESH_editable_mesh" })
            )
            .is_err()
    );
    assert!(
        document
            .run(
                "document.remove_extension",
                &json!({ "extension": "KHR_materials_sheen" })
            )
            .is_err()
    );
}

#[test]
fn removing_shapes_takes_the_colliders_they_shape_and_rigid_bodies_take_the_rest() {
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_implicit_shapes", "KHR_physics_rigid_bodies"],
        "extensions": {
            "KHR_implicit_shapes": { "shapes": [{ "type": "sphere", "sphere": { "radius": 0.5 } }] },
            "KHR_physics_rigid_bodies": { "physicsMaterials": [{ "restitution": 0.8 }] }
        },
        "scenes": [{ "nodes": [0, 1] }],
        "nodes": [
            { "name": "Ball", "extensions": { "KHR_physics_rigid_bodies": {
                "motion": { "mass": 2.0 },
                "collider": { "geometry": { "shape": 0 }, "physicsMaterial": 0 }
            } } },
            { "name": "Zone", "extensions": { "KHR_physics_rigid_bodies": {
                "trigger": { "geometry": { "shape": 0 } }
            } } }
        ]
    });
    let open = || Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();

    let mut document = open();
    remove(&mut document, "KHR_implicit_shapes");
    let store = document.store();
    assert_eq!(store.count::<doc::Shape>(), 0);
    assert_eq!(store.count::<doc::Collider>(), 0);
    assert_eq!(store.count::<doc::Trigger>(), 0);
    // The ball keeps its motion.
    assert_eq!(store.count::<doc::RigidBody>(), 1);
    let json = exported(&document);
    assert!(!json.to_string().contains("KHR_implicit_shapes"), "{json}");
    assert_eq!(
        json["nodes"][0]["extensions"]["KHR_physics_rigid_bodies"]["motion"]["mass"],
        2.0
    );

    let mut document = open();
    remove(&mut document, "KHR_physics_rigid_bodies");
    let store = document.store();
    assert_eq!(store.count::<doc::Shape>(), 1);
    assert_eq!(
        store.count::<doc::RigidBody>()
            + store.count::<doc::Collider>()
            + store.count::<doc::Trigger>()
            + store.count::<doc::PhysicsMaterial>(),
        0
    );
    let json = exported(&document);
    assert!(
        !json.to_string().contains("KHR_physics_rigid_bodies"),
        "{json}"
    );
    assert_eq!(json["extensionsUsed"], json!(["KHR_implicit_shapes"]));
}

#[test]
fn removing_splatting_leaves_plain_points() {
    let floats = |values: &[f32]| {
        values
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let mut bin = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    bin.extend(floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]));
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_gaussian_splatting"],
        "buffers": [{ "byteLength": bin.len(), "uri": format!(
            "data:application/octet-stream;base64,{}", mishmesh_gltf::base64_encode(&bin)) }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 24 },
            { "buffer": 0, "byteOffset": 24, "byteLength": 32 }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 2, "type": "VEC3",
              "min": [0, 0, 0], "max": [1, 0, 0] },
            { "bufferView": 1, "componentType": 5126, "count": 2, "type": "VEC4" }
        ],
        "meshes": [{ "primitives": [{
            "mode": 0,
            "attributes": { "POSITION": 0, "KHR_gaussian_splatting:ROTATION": 1 },
            "extensions": { "KHR_gaussian_splatting": { "kernel": "ellipse" } }
        }] }],
        "nodes": [{ "mesh": 0 }],
        "scenes": [{ "nodes": [0] }]
    });
    let mut document =
        Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
    remove(&mut document, "KHR_gaussian_splatting");
    let json = exported(&document);
    assert!(
        !json.to_string().contains("KHR_gaussian_splatting"),
        "{json}"
    );
    let attributes = json["meshes"][0]["primitives"][0]["attributes"]
        .as_object()
        .unwrap();
    assert_eq!(attributes.keys().collect::<Vec<_>>(), ["POSITION"]);
}
