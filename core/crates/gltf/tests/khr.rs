//! The Khronos extensions MishMesh supports (ADR-0017): opening files that require them, their
//! typed document data, and saving it back.

use crate::common;

use std::collections::HashMap;

use mishmesh_document as doc;
use mishmesh_gltf::{ImportError, export_gltf, import};
use mishmesh_mesh::primitive::{ComponentType, Values};
use mishmesh_store::{Read, Store};
use serde_json::{Value, json};

fn load(json: &Value, files: &HashMap<String, Vec<u8>>) -> Result<Store, ImportError> {
    let mut store = Store::new();
    let mut resolve = |uri: &str| files.get(uri).cloned().ok_or_else(|| format!("no {uri}"));
    import(json.to_string().as_bytes(), &mut resolve, &mut store)?;
    Ok(store)
}

/// Exports `store` and opens the export again, returning the exported JSON and the new store.
fn round_trip(store: &Store) -> (Value, Store) {
    let exported = export_gltf(store, "out.bin");
    let files: HashMap<_, _> = exported.files.into_iter().collect();
    let json: Value = serde_json::from_str(&exported.json).unwrap();
    let second = load(&json, &files).unwrap();
    (json, second)
}

fn materials() -> (Value, HashMap<String, Vec<u8>>) {
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": [
            "KHR_texture_transform", "KHR_materials_emissive_strength", "KHR_materials_unlit"
        ],
        "extensionsRequired": ["KHR_texture_transform"],
        "images": [{ "uri": "tex.png" }],
        "textures": [{ "source": 0 }],
        "materials": [
            {
                "name": "Glowing",
                "emissiveFactor": [1, 0.5, 0],
                "pbrMetallicRoughness": {
                    "baseColorTexture": {
                        "index": 0,
                        "extensions": { "KHR_texture_transform": {
                            "offset": [0.5, 0.25], "rotation": 0.5, "scale": [2, 2], "texCoord": 1
                        } }
                    }
                },
                "extensions": { "KHR_materials_emissive_strength": { "emissiveStrength": 4 } }
            },
            { "name": "Flat", "extensions": { "KHR_materials_unlit": {}, "VENDOR_x": { "a": 1 } } }
        ]
    });
    let files = HashMap::from([("tex.png".to_owned(), b"\x89PNG not really".to_vec())]);
    (json, files)
}

#[test]
fn material_extensions_become_typed_data_and_save_back() {
    let (json, files) = materials();
    let store = load(&json, &files).expect("required KHR_texture_transform is supported");
    let asset: doc::Asset = store
        .get_row(store.rows::<doc::Asset>().next().unwrap())
        .unwrap();
    assert!(
        asset.extensions_used.is_empty() && asset.extensions_required.is_empty(),
        "supported extensions are typed data, not listed names: {asset:?}"
    );

    let [glowing, flat]: [_; 2] = store
        .rows::<doc::Material>()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let glowing_row: doc::Material = store.get_row(glowing).unwrap();
    let transform = glowing_row.base_color_texture.unwrap().transform.unwrap();
    assert_eq!(transform.offset, [0.5, 0.25]);
    assert_eq!(transform.rotation, 0.5);
    assert_eq!(transform.scale, [2.0, 2.0]);
    assert_eq!(transform.tex_coord, Some(1));
    assert!(
        glowing_row.extensions.is_none(),
        "taken out of the pass-through JSON"
    );
    assert_eq!(doc::material_extensions(&store, glowing), (4.0, false));
    assert_eq!(doc::material_extensions(&store, flat), (1.0, true));
    let flat_row: doc::Material = store.get_row(flat).unwrap();
    let unknown = flat_row.extensions.unwrap();
    assert_eq!(
        unknown.keys().collect::<Vec<_>>(),
        ["VENDOR_x"],
        "unknown ones pass through"
    );

    let (exported, second) = round_trip(&store);
    common::same_document(&store, &second).unwrap();
    assert_eq!(
        exported["extensionsUsed"],
        json!([
            "KHR_materials_emissive_strength",
            "KHR_materials_unlit",
            "KHR_texture_transform"
        ])
    );
    assert!(
        exported.get("extensionsRequired").is_none(),
        "none of them needs requiring"
    );
    assert_eq!(
        exported["materials"][0]["extensions"],
        json!({ "KHR_materials_emissive_strength": { "emissiveStrength": 4.0 } })
    );
    assert_eq!(
        exported["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["extensions"]["KHR_texture_transform"],
        json!({ "offset": [0.5, 0.25], "rotation": 0.5, "scale": [2.0, 2.0], "texCoord": 1 })
    );
    assert_eq!(
        exported["materials"][1]["extensions"],
        json!({ "KHR_materials_unlit": {}, "VENDOR_x": { "a": 1 } })
    );
}

#[test]
fn deleting_a_material_deletes_its_extension_rows() {
    let (json, files) = materials();
    let mut store = load(&json, &files).unwrap();
    let flat = store.rows::<doc::Material>().nth(1).unwrap();
    let mut tx = store.begin("Delete");
    tx.delete(flat).unwrap();
    tx.commit();
    assert_eq!(store.count::<doc::MaterialUnlit>(), 0);
    let (exported, _) = round_trip(&store);
    assert_eq!(
        exported["extensionsUsed"],
        json!(["KHR_materials_emissive_strength", "KHR_texture_transform"]),
        "only what's still used is listed"
    );
}

#[test]
fn only_unsupported_required_extensions_are_refused() {
    let file = |required: &[&str]| json!({ "asset": { "version": "2.0" }, "extensionsUsed": required, "extensionsRequired": required });
    assert!(
        load(
            &file(&["KHR_mesh_quantization", "KHR_materials_unlit"]),
            &HashMap::new()
        )
        .is_ok()
    );
    assert!(matches!(
        load(&file(&["KHR_materials_unlit", "VENDOR_magic"]), &HashMap::new()),
        Err(ImportError::UnsupportedExtensions(names)) if names == ["VENDOR_magic"]
    ));
}

/// A triangle with quantized geometry: positions as plain shorts, texture coordinates as
/// normalized signed bytes (both need `KHR_mesh_quantization`).
fn quantized() -> (Value, HashMap<String, Vec<u8>>) {
    let positions: [i16; 9] = [0, 0, 0, 100, 0, 0, 0, 200, 0];
    let uvs: [i8; 8] = [0, 0, 127, 0, 0, -127, 0, 0];
    let mut bin: Vec<u8> = positions.iter().flat_map(|v| v.to_le_bytes()).collect();
    bin.extend([0, 0]);
    bin.extend(uvs.iter().map(|&v| v as u8));
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_mesh_quantization"],
        "extensionsRequired": ["KHR_mesh_quantization"],
        "buffers": [{ "uri": "data.bin", "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 18 },
            { "buffer": 0, "byteOffset": 20, "byteLength": 6, "byteStride": 2 }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5122, "count": 3, "type": "VEC3",
              "min": [0, 0, 0], "max": [100, 200, 0] },
            { "bufferView": 1, "componentType": 5120, "normalized": true, "count": 3, "type": "VEC2" }
        ],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 } }] }],
        "nodes": [{ "mesh": 0, "scale": [0.01, 0.01, 0.01] }],
        "scenes": [{ "nodes": [0] }]
    });
    (json, HashMap::from([("data.bin".to_owned(), bin)]))
}

#[test]
fn quantized_geometry_reads_as_floats_and_keeps_its_encoding() {
    let (json, files) = quantized();
    let store = load(&json, &files).unwrap();
    let primitive: doc::Primitive = store
        .get_row(store.rows::<doc::Primitive>().next().unwrap())
        .unwrap();
    let attribute = |name: &str| {
        primitive
            .attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d.clone())
            .unwrap()
    };
    let positions = attribute("POSITION");
    assert_eq!(positions.encoding.component, ComponentType::I16);
    assert!(matches!(&positions.values, Values::F32(v) if v[3] == 100.0 && v[7] == 200.0));
    let uvs = attribute("TEXCOORD_0");
    assert_eq!(uvs.encoding.component, ComponentType::I8);
    assert!(matches!(&uvs.values, Values::F32(v) if v[2] == 1.0 && v[5] == -1.0));

    let (exported, second) = round_trip(&store);
    common::same_document(&store, &second).unwrap();
    assert_eq!(exported["extensionsUsed"], json!(["KHR_mesh_quantization"]));
    assert_eq!(
        exported["extensionsRequired"],
        json!(["KHR_mesh_quantization"])
    );
    let accessor = |attribute: &str| {
        let index = exported["meshes"][0]["primitives"][0]["attributes"][attribute]
            .as_u64()
            .unwrap() as usize;
        exported["accessors"][index].clone()
    };
    assert_eq!(accessor("POSITION")["componentType"], 5122);
    assert_eq!(accessor("TEXCOORD_0")["componentType"], 5120);
    assert_eq!(accessor("TEXCOORD_0")["normalized"], true);
}

#[test]
fn float_geometry_needs_no_quantization() {
    let (json, files) = quantized();
    let mut no_quantization = json.clone();
    no_quantization["extensionsUsed"] = json!([]);
    no_quantization["extensionsRequired"] = json!([]);
    no_quantization["accessors"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    no_quantization["accessors"][0]["componentType"] = json!(5126);
    no_quantization["accessors"][0]["count"] = json!(1);
    no_quantization["bufferViews"] = json!([{ "buffer": 0, "byteOffset": 0, "byteLength": 12 }]);
    no_quantization["meshes"][0]["primitives"][0]["attributes"] = json!({ "POSITION": 0 });
    let store = load(&no_quantization, &files).unwrap();
    let (exported, _) = round_trip(&store);
    assert!(
        exported.get("extensionsUsed").is_none(),
        "{}",
        exported["extensionsUsed"]
    );
    assert!(exported.get("extensionsRequired").is_none());
}

#[test]
fn punctual_lights_become_tables_and_save_back() {
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_lights_punctual"],
        "extensions": { "KHR_lights_punctual": { "lights": [
            { "type": "directional", "name": "Sun", "color": [1, 0.5, 0.25], "intensity": 3 },
            { "type": "spot", "intensity": 40, "range": 12,
              "spot": { "innerConeAngle": 0.25, "outerConeAngle": 0.5 }, "extras": { "a": 1 } }
        ] }, "VENDOR_root": { "kept": true } },
        "nodes": [
            { "name": "Sun", "extensions": { "KHR_lights_punctual": { "light": 0 } } },
            { "name": "Spot A", "extensions": { "KHR_lights_punctual": { "light": 1 } } },
            { "name": "Spot B", "extensions": { "KHR_lights_punctual": { "light": 1 }, "VENDOR_x": {} } },
            { "name": "Empty" }
        ],
        "scenes": [{ "nodes": [0, 1, 2, 3] }]
    });
    let mut store = load(&json, &HashMap::new()).unwrap();
    let nodes: Vec<_> = store.rows::<doc::Node>().collect();
    let [sun, spot] = [nodes[0], nodes[1]].map(|n| doc::light_of(&store, n).unwrap());
    assert_eq!(
        doc::light_of(&store, nodes[2]),
        Some(spot),
        "nodes share lights"
    );
    assert_eq!(doc::light_of(&store, nodes[3]), None);
    let sun_row: doc::Light = store.get_row(sun).unwrap();
    assert_eq!(
        (
            sun_row.kind,
            sun_row.name.as_deref(),
            sun_row.color,
            sun_row.intensity
        ),
        (
            doc::LightKind::Directional,
            Some("Sun"),
            [1.0, 0.5, 0.25],
            3.0
        )
    );
    let spot_row: doc::Light = store.get_row(spot).unwrap();
    assert_eq!(
        (
            spot_row.kind,
            spot_row.range,
            spot_row.inner_cone_angle,
            spot_row.outer_cone_angle
        ),
        (doc::LightKind::Spot, Some(12.0), 0.25, 0.5)
    );
    let node: doc::Node = store.get_row(nodes[2]).unwrap();
    assert_eq!(
        node.extensions.unwrap().keys().collect::<Vec<_>>(),
        ["VENDOR_x"],
        "the light is taken out of the node's extensions"
    );

    let (exported, second) = round_trip(&store);
    common::same_document(&store, &second).unwrap();
    assert_eq!(exported["extensionsUsed"], json!(["KHR_lights_punctual"]));
    assert_eq!(
        exported["extensions"]["VENDOR_root"],
        json!({ "kept": true })
    );
    assert_eq!(
        exported["extensions"]["KHR_lights_punctual"]["lights"],
        json!([
            { "type": "directional", "name": "Sun", "color": [1.0, 0.5, 0.25], "intensity": 3.0 },
            { "type": "spot", "intensity": 40.0, "range": 12.0,
              "spot": { "innerConeAngle": 0.25, "outerConeAngle": 0.5 }, "extras": { "a": 1 } }
        ])
    );
    assert_eq!(
        exported["nodes"][2]["extensions"]["KHR_lights_punctual"],
        json!({ "light": 1 })
    );
    assert!(exported["nodes"][3].get("extensions").is_none());

    // Deleting a node drops its link, not the light another node still uses.
    let mut tx = store.begin("Delete");
    tx.delete(nodes[1]).unwrap();
    tx.commit();
    assert_eq!(store.count::<doc::NodeLight>(), 2);
    assert_eq!(store.count::<doc::Light>(), 2);

    let mut bad = json.clone();
    bad["nodes"][0]["extensions"]["KHR_lights_punctual"]["light"] = json!(9);
    assert!(
        load(&bad, &HashMap::new()).is_err(),
        "a light index that doesn't exist"
    );
}

#[test]
fn gpu_instances_become_a_table_and_save_back() {
    // Two instances: translations as floats, rotations as normalized shorts (a quarter turn about
    // Y, then none), and a custom _ID as unsigned shorts.
    let translations: [f32; 6] = [1.0, 0.0, 0.0, -1.0, 2.0, 0.0];
    let rotations: [i16; 8] = [0, 23170, 0, 23170, 0, 0, 0, 32767];
    let ids: [u16; 2] = [7, 9];
    let mut bin: Vec<u8> = translations.iter().flat_map(|v| v.to_le_bytes()).collect();
    bin.extend(rotations.iter().flat_map(|v| v.to_le_bytes()));
    bin.extend(ids.iter().flat_map(|v| v.to_le_bytes()));
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["EXT_mesh_gpu_instancing"],
        "buffers": [{ "uri": "data.bin", "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteLength": 24 },
            { "buffer": 0, "byteOffset": 24, "byteLength": 16 },
            { "buffer": 0, "byteOffset": 40, "byteLength": 4 }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 2, "type": "VEC3" },
            { "bufferView": 1, "componentType": 5122, "normalized": true, "count": 2, "type": "VEC4" },
            { "bufferView": 2, "componentType": 5123, "count": 2, "type": "SCALAR" }
        ],
        "meshes": [{ "primitives": [{ "attributes": {} }] }],
        "nodes": [{ "mesh": 0, "extensions": { "EXT_mesh_gpu_instancing": { "attributes": {
            "TRANSLATION": 0, "ROTATION": 1, "_ID": 2
        } } } }],
        "scenes": [{ "nodes": [0] }]
    });
    let files = HashMap::from([("data.bin".to_owned(), bin)]);
    let store = load(&json, &files).unwrap();
    let node = store.rows::<doc::Node>().next().unwrap();
    let instances = doc::instances_of(&store, node).expect("instances on the node");
    assert_eq!(instances.count(), 2);
    let rotation = instances.attribute("ROTATION").unwrap();
    assert_eq!(rotation.encoding.component, ComponentType::I16);
    assert!((rotation.values.get(1) - 23170.0 / 32767.0).abs() < 1e-6);
    assert!(
        matches!(instances.attribute("_ID").unwrap().values, Values::U32(ref v) if v == &[7, 9])
    );
    let node_row: doc::Node = store.get_row(node).unwrap();
    assert!(
        node_row.extensions.is_none(),
        "taken out of the node's extensions"
    );

    let (exported, second) = round_trip(&store);
    common::same_document(&store, &second).unwrap();
    assert_eq!(
        exported["extensionsUsed"],
        json!(["EXT_mesh_gpu_instancing"])
    );
    let attributes = &exported["nodes"][0]["extensions"]["EXT_mesh_gpu_instancing"]["attributes"];
    let accessor =
        |name: &str| exported["accessors"][attributes[name].as_u64().unwrap() as usize].clone();
    assert_eq!(accessor("ROTATION")["componentType"], 5122);
    assert_eq!(accessor("ROTATION")["normalized"], true);
    assert_eq!(accessor("_ID")["componentType"], 5123);

    let mut mismatched = json.clone();
    mismatched["accessors"][2]["count"] = json!(1);
    assert!(
        matches!(load(&mismatched, &files), Err(ImportError::Invalid(reason)) if reason.contains("different counts"))
    );
}

/// A mesh with two primitives and three materials, in variants "Red", "Blue" and "Green".
fn variants_file() -> Value {
    json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_materials_variants"],
        "extensions": { "KHR_materials_variants": { "variants": [
            { "name": "Red" }, { "name": "Blue", "extras": { "sku": 12 } }, { "name": "Green" }
        ] } },
        "materials": [{ "name": "Default" }, { "name": "Painted" }, { "name": "Sole" }],
        "meshes": [{ "primitives": [
            { "attributes": {}, "material": 0, "extensions": { "KHR_materials_variants": { "mappings": [
                { "material": 1, "variants": [0, 2] },
                { "material": 2, "variants": [1], "name": "blue sole" }
            ] } } },
            { "attributes": {}, "material": 0 }
        ] }],
        "nodes": [{ "mesh": 0 }],
        "scenes": [{ "nodes": [0] }]
    })
}

#[test]
fn material_variants_become_tables_and_save_back() {
    let mut store = load(&variants_file(), &HashMap::new()).unwrap();
    let variants: Vec<_> = store.rows::<doc::MaterialVariant>().collect();
    let names: Vec<_> = variants
        .iter()
        .map(|&v| {
            store
                .get_row::<doc::MaterialVariant>(v)
                .unwrap()
                .name
                .unwrap()
        })
        .collect();
    assert_eq!(names, ["Red", "Blue", "Green"]);
    let mesh = store.rows::<doc::Mesh>().next().unwrap();
    let materials: Vec<_> = store.rows::<doc::Material>().collect();
    assert_eq!(
        doc::variant_material(&store, mesh, 0, variants[0]),
        Some(materials[1])
    );
    assert_eq!(
        doc::variant_material(&store, mesh, 0, variants[1]),
        Some(materials[2])
    );
    assert_eq!(
        doc::variant_material(&store, mesh, 0, variants[2]),
        Some(materials[1])
    );
    assert_eq!(
        doc::variant_material(&store, mesh, 1, variants[0]),
        None,
        "unmapped"
    );
    let primitive: doc::Primitive = store
        .get_row(store.rows::<doc::Primitive>().next().unwrap())
        .unwrap();
    assert!(
        primitive.extensions.is_none(),
        "taken out of the primitive's extensions"
    );

    let (exported, second) = round_trip(&store);
    common::same_document(&store, &second).unwrap();
    assert_eq!(
        exported["extensionsUsed"],
        json!(["KHR_materials_variants"])
    );
    assert_eq!(
        exported["extensions"]["KHR_materials_variants"],
        variants_file()["extensions"]["KHR_materials_variants"]
    );
    assert_eq!(
        exported["meshes"][0]["primitives"][0]["extensions"],
        variants_file()["meshes"][0]["primitives"][0]["extensions"],
        "mappings grouped by material and name as they came"
    );
    assert!(
        exported["meshes"][0]["primitives"][1]
            .get("extensions")
            .is_none()
    );

    // Deleting a variant takes its mappings with it; the file then lists two variants.
    let mut tx = store.begin("Delete");
    tx.delete(variants[0]).unwrap();
    tx.commit();
    let (exported, _) = round_trip(&store);
    assert_eq!(
        exported["meshes"][0]["primitives"][0]["extensions"]["KHR_materials_variants"]["mappings"],
        json!([
            { "material": 1, "variants": [1] },
            { "material": 2, "variants": [0], "name": "blue sole" }
        ]),
        "Green (now 1) keeps Painted, Blue (now 0) the sole"
    );

    let mut bad = variants_file();
    bad["meshes"][0]["primitives"][0]["extensions"]["KHR_materials_variants"]["mappings"][0]["variants"] =
        json!([5]);
    assert!(
        load(&bad, &HashMap::new()).is_err(),
        "a variant that doesn't exist"
    );
}

#[test]
fn pbr_material_extensions_become_tables_and_save_back() {
    let tex = |index: u32| json!({ "index": index });
    // Non-default values everywhere they can be, exactly representable as f32.
    let extensions = json!({
        "KHR_materials_ior": { "ior": 1.25 },
        "KHR_materials_specular": {
            "specularFactor": 0.5, "specularTexture": tex(0),
            "specularColorFactor": [1.0, 0.5, 0.25], "specularColorTexture": { "index": 0, "texCoord": 1 }
        },
        "KHR_materials_clearcoat": {
            "clearcoatFactor": 0.75, "clearcoatTexture": tex(0), "clearcoatRoughnessFactor": 0.25,
            "clearcoatRoughnessTexture": tex(0), "clearcoatNormalTexture": { "index": 0, "scale": 0.5 }
        },
        "KHR_materials_sheen": {
            "sheenColorFactor": [0.5, 0.25, 0.125], "sheenColorTexture": tex(0),
            "sheenRoughnessFactor": 0.5, "sheenRoughnessTexture": tex(0)
        },
        "KHR_materials_transmission": { "transmissionFactor": 1.0, "transmissionTexture": tex(0) },
        "KHR_materials_volume": {
            "thicknessFactor": 2.0, "thicknessTexture": tex(0),
            "attenuationDistance": 0.5, "attenuationColor": [0.5, 1.0, 0.75]
        },
        "KHR_materials_iridescence": {
            "iridescenceFactor": 1.0, "iridescenceTexture": tex(0), "iridescenceIor": 1.5,
            "iridescenceThicknessMinimum": 200.0, "iridescenceThicknessMaximum": 800.0,
            "iridescenceThicknessTexture": tex(0)
        },
        "KHR_materials_anisotropy": {
            "anisotropyStrength": 0.5, "anisotropyRotation": 1.5, "anisotropyTexture": tex(0)
        },
        "KHR_materials_dispersion": { "dispersion": 0.25 },
        "KHR_materials_diffuse_transmission": {
            "diffuseTransmissionFactor": 0.5, "diffuseTransmissionTexture": tex(0),
            "diffuseTransmissionColorFactor": [0.25, 0.5, 1.0], "diffuseTransmissionColorTexture": tex(0)
        },
        "VENDOR_other": { "kept": true }
    });
    let names: Vec<String> = extensions
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| k.starts_with("KHR"))
        .cloned()
        .collect();
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": names,
        "extensionsRequired": ["KHR_materials_transmission", "KHR_materials_volume"],
        "images": [{ "uri": "tex.png" }],
        "textures": [{ "source": 0 }],
        "materials": [
            { "name": "Everything", "extensions": extensions },
            { "name": "Defaults", "extensions": { "KHR_materials_clearcoat": {}, "KHR_materials_volume": {} } }
        ]
    });
    let files = HashMap::from([("tex.png".to_owned(), b"\x89PNG not really".to_vec())]);
    let store = load(&json, &files).expect("required material extensions are supported");
    let [everything, defaults]: [_; 2] = store
        .rows::<doc::Material>()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let row = |material| {
        store
            .rows_by(doc::MaterialClearcoat::MATERIAL, material)
            .next()
            .map(|r| store.get_row::<doc::MaterialClearcoat>(r).unwrap())
    };
    let clearcoat = row(everything).unwrap();
    assert_eq!(clearcoat.clearcoat_factor, 0.75);
    assert_eq!(clearcoat.clearcoat_normal_scale, 0.5);
    assert!(clearcoat.clearcoat_normal_texture.is_some());
    assert_eq!(
        row(defaults).unwrap(),
        doc::MaterialClearcoat {
            material: Some(defaults),
            ..Default::default()
        }
    );
    let volume: doc::MaterialVolume = store
        .get_row(
            store
                .rows_by(doc::MaterialVolume::MATERIAL, defaults)
                .next()
                .unwrap(),
        )
        .unwrap();
    assert_eq!(volume.attenuation_distance, None, "infinite by default");
    let material: doc::Material = store.get_row(everything).unwrap();
    assert_eq!(
        material.extensions.unwrap().keys().collect::<Vec<_>>(),
        ["VENDOR_other"],
        "only unknown extensions stay JSON"
    );

    let (exported, second) = round_trip(&store);
    common::same_document(&store, &second).unwrap();
    assert_eq!(
        exported["materials"][0]["extensions"], extensions,
        "written back as they came"
    );
    assert_eq!(
        exported["materials"][1]["extensions"],
        json!({ "KHR_materials_clearcoat": {}, "KHR_materials_volume": {} })
    );
    let mut used: Vec<_> = exported["extensionsUsed"].as_array().unwrap().clone();
    used.sort_by_key(|v| v.as_str().unwrap().to_owned());
    let mut expected: Vec<Value> = names.iter().map(|n| json!(n)).collect();
    expected.sort_by_key(|v| v.as_str().unwrap().to_owned());
    assert_eq!(used, expected);

    // Deleting the material deletes its extension rows.
    let mut store = store;
    let mut tx = store.begin("Delete");
    tx.delete(everything).unwrap();
    tx.commit();
    assert_eq!(store.count::<doc::MaterialSheen>(), 0);
    assert_eq!(store.count::<doc::MaterialClearcoat>(), 1);
}

#[test]
fn node_flags_metadata_and_webp_become_tables_and_save_back() {
    // A 1 × 1 lossless WebP, for a texture without a fallback image.
    let mut webp = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([10, 20, 30, 255]))
        .write_with_encoder(image::codecs::webp::WebPEncoder::new_lossless(&mut webp))
        .unwrap();
    let files = HashMap::from([("t.webp".to_owned(), webp)]);
    let json = json!({
        "asset": { "version": "2.0", "extensions": { "KHR_xmp_json_ld": { "packet": 0 } } },
        "extensionsUsed": [
            "KHR_node_visibility", "KHR_node_selectability", "KHR_node_hoverability",
            "KHR_xmp_json_ld", "EXT_texture_webp"
        ],
        "extensionsRequired": ["EXT_texture_webp"],
        "extensions": { "KHR_xmp_json_ld": { "packets": [
            { "@context": { "dc": "http://purl.org/dc/elements/1.1/" }, "dc:creator": { "@list": ["Ada"] } },
            { "@context": { "dc": "http://purl.org/dc/elements/1.1/" }, "dc:title": "Lamp" }
        ] } },
        "nodes": [
            { "name": "Hidden", "children": [1], "extensions": {
                "KHR_node_visibility": { "visible": false },
                "KHR_xmp_json_ld": { "packet": 1 }
            } },
            { "name": "Child", "extensions": {
                "KHR_node_selectability": { "selectable": false },
                "KHR_node_hoverability": {}
            } },
            { "name": "Plain" }
        ],
        "scenes": [{ "nodes": [0, 2], "extensions": { "KHR_xmp_json_ld": { "packet": 1 } } }],
        "materials": [{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }],
        "textures": [{ "extensions": { "EXT_texture_webp": { "source": 0 } } }],
        "images": [{ "uri": "t.webp", "mimeType": "image/webp" }]
    });
    let store = load(&json, &files).unwrap();
    let nodes: Vec<_> = store.rows::<doc::Node>().collect();
    assert!(!doc::visible(&store, nodes[0]));
    assert!(
        doc::visible(&store, nodes[1]),
        "its own flag; hiding descendants is the viewer's"
    );
    let selectability: Vec<doc::NodeSelectability> = store
        .rows::<doc::NodeSelectability>()
        .map(|r| store.get_row(r).unwrap())
        .collect();
    assert_eq!(
        selectability,
        [doc::NodeSelectability {
            node: Some(nodes[1]),
            selectable: false
        }]
    );
    let hover: doc::NodeHoverability = store
        .get_row(store.rows::<doc::NodeHoverability>().next().unwrap())
        .unwrap();
    assert!(hover.hoverable, "an empty extension means the default");
    assert_eq!(store.count::<doc::XmpPacket>(), 2);
    assert_eq!(store.count::<doc::AssetXmp>(), 1);
    assert_eq!(store.count::<doc::NodeXmp>(), 1);
    assert_eq!(store.count::<doc::SceneXmp>(), 1);
    let node: doc::Node = store.get_row(nodes[0]).unwrap();
    assert!(node.extensions.is_none(), "taken out of the node's JSON");
    let texture = store.rows::<doc::Texture>().next().unwrap();
    let row: doc::Texture = store.get_row(texture).unwrap();
    assert_eq!(row.source, None);
    let image = doc::texture_image(&store, &row, texture).unwrap();
    assert_eq!(
        store
            .get_row::<doc::Image>(image)
            .unwrap()
            .mime_type
            .as_deref(),
        Some("image/webp")
    );

    let (exported, second) = round_trip(&store);
    common::same_document(&store, &second).unwrap();
    assert_eq!(
        exported["nodes"][0]["extensions"],
        json!({ "KHR_node_visibility": { "visible": false }, "KHR_xmp_json_ld": { "packet": 1 } })
    );
    assert_eq!(
        exported["nodes"][1]["extensions"],
        json!({ "KHR_node_selectability": { "selectable": false }, "KHR_node_hoverability": { "hoverable": true } })
    );
    assert_eq!(
        exported["extensions"]["KHR_xmp_json_ld"],
        json["extensions"]["KHR_xmp_json_ld"]
    );
    assert_eq!(
        exported["asset"]["extensions"]["KHR_xmp_json_ld"],
        json!({ "packet": 0 })
    );
    assert_eq!(
        exported["scenes"][0]["extensions"]["KHR_xmp_json_ld"],
        json!({ "packet": 1 })
    );
    assert_eq!(
        exported["textures"][0],
        json!({ "extensions": { "EXT_texture_webp": { "source": 0 } } })
    );
    assert_eq!(exported["extensionsRequired"], json!(["EXT_texture_webp"]));
    let used: Vec<&str> = exported["extensionsUsed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.as_str().unwrap())
        .collect();
    for name in json["extensionsUsed"].as_array().unwrap() {
        assert!(used.contains(&name.as_str().unwrap()), "{name} in {used:?}");
    }

    // Deleting a packet drops the references to it.
    let mut store = store;
    let packet = store.rows::<doc::XmpPacket>().nth(1).unwrap();
    let mut tx = store.begin("Delete");
    tx.delete(packet).unwrap();
    tx.commit();
    assert_eq!(
        store.count::<doc::NodeXmp>() + store.count::<doc::SceneXmp>(),
        0
    );
}

/// `tests/fixtures/animation_pointer.gltf`: pointer channels to each kind of property MishMesh
/// resolves, and two it doesn't (a read-only property, an object that doesn't exist).
fn animation_pointer() -> Store {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let bytes = std::fs::read(dir.join("animation_pointer.gltf")).unwrap();
    let mut store = Store::new();
    import(
        &bytes,
        &mut |uri| std::fs::read(dir.join(uri)).map_err(|e| e.to_string()),
        &mut store,
    )
    .unwrap();
    store
}

#[test]
fn animation_pointers_resolve_to_their_owners_and_save_back_reindexed() {
    let mut store = animation_pointer();
    let pointers: Vec<doc::ChannelPointer> = store
        .rows::<doc::ChannelPointer>()
        .map(|r| store.get_row(r).unwrap())
        .collect();
    assert_eq!(pointers.len(), 8, "the two unresolvable ones aren't");
    let materials: Vec<_> = store.rows::<doc::Material>().collect();
    assert_eq!(pointers[0].material, Some(materials[1]));
    assert_eq!(pointers[0].path, "pbrMetallicRoughness/baseColorFactor");
    assert!(pointers[3].light.is_some() && pointers[4].camera.is_some());
    let channels: Vec<doc::AnimationChannel> = store
        .rows::<doc::AnimationChannel>()
        .map(|r| store.get_row(r).unwrap())
        .collect();
    assert!(
        channels[0].target_extensions.is_none(),
        "the pointer left the JSON"
    );
    assert_eq!(
        channels[8].target_extensions.as_ref().unwrap()["KHR_animation_pointer"]["pointer"],
        "/materials/1/doubleSided",
        "unresolved pointers stay as they came"
    );

    // Deleting the first material moves the animated one to index 0.
    let mut tx = store.begin("Delete");
    tx.delete(materials[0]).unwrap();
    tx.commit();
    // (Handles differ after the deletion, so the documents aren't compared row by row.)
    let (exported, second) = round_trip(&store);
    assert_eq!(second.count::<doc::ChannelPointer>(), 8);
    let pointer = |i: usize| {
        exported["animations"][0]["channels"][i]["target"]["extensions"]["KHR_animation_pointer"]
            ["pointer"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        pointer(0),
        "/materials/0/pbrMetallicRoughness/baseColorFactor"
    );
    assert_eq!(
        pointer(2),
        "/materials/0/pbrMetallicRoughness/baseColorTexture/extensions/KHR_texture_transform/offset"
    );
    assert_eq!(
        pointer(3),
        "/extensions/KHR_lights_punctual/lights/0/intensity"
    );
    assert_eq!(
        pointer(7),
        "/nodes/0/extensions/KHR_node_visibility/visible"
    );
    assert_eq!(pointer(8), "/materials/1/doubleSided", "kept as it came");
    assert!(
        exported["animations"][0]["channels"][0]["target"]
            .get("node")
            .is_none()
    );
    assert!(
        exported["extensionsUsed"]
            .as_array()
            .unwrap()
            .contains(&json!("KHR_animation_pointer"))
    );

    // Deleting an animated property's owner drops its channel from the saved file.
    let light = store.rows::<doc::Light>().next().unwrap();
    let mut tx = store.begin("Delete");
    tx.delete(light).unwrap();
    tx.commit();
    let (exported, _) = round_trip(&store);
    assert_eq!(
        exported["animations"][0]["channels"]
            .as_array()
            .unwrap()
            .len(),
        9
    );
}

#[test]
fn pointer_paths_name_the_columns_the_object_model_lets_animate() {
    use mishmesh_gltf::pointer::{Owner, Property, parse, property};
    assert_eq!(
        parse("/extensions/KHR_lights_punctual/lights/3/spot/innerConeAngle"),
        Some((Owner::Light, 3, "spot/innerConeAngle"))
    );
    assert_eq!(
        parse("/meshes/0/weights"),
        Some((Owner::Mesh, 0, "weights"))
    );
    assert_eq!(parse("/scenes/0/name"), None);
    let column = |owner, path: &str| match property(owner, path) {
        Some(Property::Column {
            table,
            column,
            fields,
            ..
        }) => Some((table, column, fields)),
        _ => None,
    };
    assert_eq!(
        column(
            Owner::Material,
            "extensions/KHR_materials_clearcoat/clearcoatNormalTexture/scale"
        ),
        Some(("MaterialClearcoat", "clearcoat_normal_scale", vec![]))
    );
    assert_eq!(
        column(
            Owner::Material,
            "extensions/KHR_materials_sheen/sheenColorTexture/extensions/KHR_texture_transform/rotation"
        ),
        Some((
            "MaterialSheen",
            "sheen_color_texture",
            vec!["transform", "rotation"]
        ))
    );
    assert_eq!(
        column(Owner::Camera, "orthographic/xmag"),
        Some(("Camera", "projection", vec!["xmag"]))
    );
    assert_eq!(property(Owner::Material, "doubleSided"), None, "read-only");
    assert_eq!(
        property(Owner::Node, "weights/2"),
        Some(Property::Weight(2))
    );
}

/// Two Gaussian splats (`KHR_gaussian_splatting`), with snorm8 rotations and unorm8 opacities,
/// and spherical harmonics up to degree 1.
fn splats_file() -> (Value, HashMap<String, Vec<u8>>) {
    let mut bytes: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut view = |data: Vec<u8>, bytes: &mut Vec<u8>| {
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        views.push(json!({ "buffer": 0, "byteOffset": bytes.len(), "byteLength": data.len() }));
        bytes.extend(data);
        views.len() - 1
    };
    let floats = |values: &[f32]| {
        values
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let position = view(floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]), &mut bytes);
    let rotation = view(vec![0, 0, 0, 127, 0, 0, 0, 127], &mut bytes);
    let scale = view(floats(&[0.2, 0.1, 0.1, 0.3, 0.3, 0.3]), &mut bytes);
    let opacity = view(vec![255, 128], &mut bytes);
    let sh0 = view(floats(&[1.0, -1.0, -1.0, -1.0, -1.0, 1.0]), &mut bytes);
    let sh1: Vec<usize> = (0..3)
        .map(|_| view(floats(&[0.0; 6]), &mut bytes))
        .collect();
    let accessor = |view: usize, component: u32, kind: &str, normalized: bool| {
        let mut a =
            json!({ "bufferView": view, "componentType": component, "count": 2, "type": kind });
        if normalized {
            a["normalized"] = json!(true);
        }
        a
    };
    let mut accessors = vec![
        accessor(position, 5126, "VEC3", false),
        accessor(rotation, 5120, "VEC4", true),
        accessor(scale, 5126, "VEC3", false),
        accessor(opacity, 5121, "SCALAR", true),
        accessor(sh0, 5126, "VEC3", false),
    ];
    accessors[0]["min"] = json!([0.0, 0.0, 0.0]);
    accessors[0]["max"] = json!([1.0, 0.0, 0.0]);
    for &v in &sh1 {
        accessors.push(accessor(v, 5126, "VEC3", false));
    }
    let length = bytes.len();
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_gaussian_splatting"],
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "mesh": 0 }],
        "meshes": [{ "primitives": [{
            "mode": 0,
            "attributes": {
                "POSITION": 0,
                "KHR_gaussian_splatting:ROTATION": 1,
                "KHR_gaussian_splatting:SCALE": 2,
                "KHR_gaussian_splatting:OPACITY": 3,
                "KHR_gaussian_splatting:SH_DEGREE_0_COEF_0": 4,
                "KHR_gaussian_splatting:SH_DEGREE_1_COEF_0": 5,
                "KHR_gaussian_splatting:SH_DEGREE_1_COEF_1": 6,
                "KHR_gaussian_splatting:SH_DEGREE_1_COEF_2": 7
            },
            "extensions": { "KHR_gaussian_splatting": {
                "kernel": "ellipse", "colorSpace": "lin_rec709_display",
                "extensions": { "VENDOR_splat_extra": { "kept": true } }
            } }
        }] }],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{ "byteLength": length, "uri": "splats.bin" }]
    });
    (json, HashMap::from([("splats.bin".to_owned(), bytes)]))
}

#[test]
fn gaussian_splats_become_a_table_and_save_back() {
    let (json, files) = splats_file();
    let store = load(&json, &files).unwrap();
    let primitive = store.rows::<doc::Primitive>().next().unwrap();
    let splats = doc::splats_of(&store, primitive).unwrap();
    assert_eq!(
        (splats.kernel.as_str(), splats.color_space.as_str()),
        ("ellipse", "lin_rec709_display")
    );
    let row: doc::Primitive = store.get_row(primitive).unwrap();
    assert!(row.extensions.is_none());
    let rotation = &row
        .attributes
        .iter()
        .find(|(n, _)| n == "KHR_gaussian_splatting:ROTATION")
        .unwrap()
        .1;
    assert_eq!(rotation.encoding.component, ComponentType::I8);
    assert!((rotation.values.get(3) - 1.0).abs() < 1e-6, "normalized");

    let (exported, second) = round_trip(&store);
    common::same_document(&store, &second).unwrap();
    let primitive = &exported["meshes"][0]["primitives"][0];
    assert_eq!(
        primitive["extensions"]["KHR_gaussian_splatting"],
        json!({
            "kernel": "ellipse", "colorSpace": "lin_rec709_display",
            "extensions": { "VENDOR_splat_extra": { "kept": true } }
        })
    );
    assert_eq!(primitive["mode"], 0);
    let rotation = primitive["attributes"]["KHR_gaussian_splatting:ROTATION"]
        .as_u64()
        .unwrap() as usize;
    assert_eq!(exported["accessors"][rotation]["componentType"], 5120);
}

#[test]
fn interactivity_graphs_open_and_save_unchanged() {
    let graph = json!({
        "types": [{ "signature": "float3" }],
        "declarations": [{ "op": "pointer/set" }, { "op": "event/onStart" }],
        "graphs": [{
            "nodes": [
                { "declaration": 1, "flows": { "out": { "node": 1, "socket": "in" } } },
                { "declaration": 0, "configuration": {
                    "pointer": { "value": ["/nodes/0/translation"] }, "type": { "value": [0] }
                }, "values": { "value": { "value": [1, 2, 3], "type": 0 } } }
            ]
        }],
        "graph": 0
    });
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_interactivity", "KHR_animation_pointer"],
        "extensionsRequired": ["KHR_interactivity"],
        "extensions": { "KHR_interactivity": graph },
        "nodes": [{ "name": "Moved" }],
        "scenes": [{ "nodes": [0] }]
    });
    let store = load(&json, &HashMap::new()).expect("a required, preserved extension");
    let (exported, _) = round_trip(&store);
    assert_eq!(exported["extensions"]["KHR_interactivity"], graph);
    assert_eq!(exported["extensionsRequired"], json!(["KHR_interactivity"]));
    assert!(
        exported["extensionsUsed"]
            .as_array()
            .unwrap()
            .contains(&json!("KHR_interactivity"))
    );
}
