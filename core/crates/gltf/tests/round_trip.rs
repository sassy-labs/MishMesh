//! Import, export and round trips of a "kitchen sink" glTF that uses every core feature.

use crate::common;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use mishmesh_document as doc;
use mishmesh_gltf::{
    ImportError, Imported, export_glb, export_gltf, export_gltf_embedded, import, json,
};
use mishmesh_mesh::primitive::{ComponentType, PrimitiveMode, Values};
use mishmesh_store::{Read, Store};
use serde_json::json as js;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really a png";
const JPEG: &[u8] = &[0xFF, 0xD8, 1, 2, 3];

#[derive(Default)]
struct Bin {
    bytes: Vec<u8>,
    views: Vec<json::BufferView>,
}

impl Bin {
    fn view(&mut self, data: &[u8], byte_stride: Option<usize>) -> u32 {
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        self.views.push(json::BufferView {
            buffer: 0,
            byte_offset: self.bytes.len(),
            byte_length: data.len(),
            byte_stride,
            ..Default::default()
        });
        self.bytes.extend_from_slice(data);
        (self.views.len() - 1) as u32
    }
}

fn le<T: Copy, const N: usize>(values: &[T], to_bytes: fn(T) -> [u8; N]) -> Vec<u8> {
    values.iter().flat_map(|&v| to_bytes(v)).collect()
}

fn f32s(values: &[f32]) -> Vec<u8> {
    le(values, f32::to_le_bytes)
}

fn accessor(view: Option<u32>, component_type: u32, kind: &str, count: usize) -> json::Accessor {
    json::Accessor {
        buffer_view: view,
        component_type,
        count,
        kind: kind.to_owned(),
        ..Default::default()
    }
}

fn normalized(mut accessor: json::Accessor) -> json::Accessor {
    accessor.normalized = true;
    accessor
}

/// The kitchen-sink glTF and the external files it references.
fn kitchen_sink() -> (Vec<u8>, HashMap<String, Vec<u8>>) {
    let mut bin = Bin::default();
    let mut accessors = Vec::new();
    let mut add = |a: json::Accessor| {
        accessors.push(a);
        (accessors.len() - 1) as u32
    };

    let positions = [-1., -1., 0., 1., -1., 0., 1., 1., 0., -1., 1., 0.];
    let position = add(accessor(
        Some(bin.view(&f32s(&positions), None)),
        5126,
        "VEC3",
        4,
    ));
    let normal = add(accessor(
        Some(bin.view(&f32s(&[0., 0., 1.].repeat(4)), None)),
        5126,
        "VEC3",
        4,
    ));
    let mut uv = Vec::new();
    for (u, v) in [(0u16, 0u16), (65535, 0), (65535, 65535), (0, 32768)] {
        uv.extend(u.to_le_bytes());
        uv.extend(v.to_le_bytes());
        uv.extend([0xEE; 4]); // interleaved padding
    }
    let texcoord = add(normalized(accessor(
        Some(bin.view(&uv, Some(8))),
        5123,
        "VEC2",
        4,
    )));
    let color = add(normalized(accessor(
        Some(bin.view(
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
            ],
            None,
        )),
        5121,
        "VEC4",
        4,
    )));
    let joints = add(accessor(
        Some(bin.view(&[0, 1, 0, 0].repeat(4), None)),
        5121,
        "VEC4",
        4,
    ));
    let weights = add(accessor(
        Some(bin.view(&f32s(&[0.75, 0.25, 0., 0.].repeat(4)), None)),
        5126,
        "VEC4",
        4,
    ));
    let indices = add(accessor(
        Some(bin.view(&le(&[0u16, 1, 2, 0, 2, 3], u16::to_le_bytes), None)),
        5123,
        "SCALAR",
        6,
    ));
    let mut target = accessor(None, 5126, "VEC3", 4);
    target.sparse = Some(json::Sparse {
        count: 2,
        indices: json::SparseIndices {
            buffer_view: bin.view(&[1, 3], None),
            byte_offset: 0,
            component_type: 5121,
        },
        values: json::SparseValues {
            buffer_view: bin.view(&f32s(&[0., 0., 0.5, 0., 0., -0.5]), None),
            byte_offset: 0,
        },
    });
    let target = add(target);
    let identity = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let ibm = add(accessor(
        Some(bin.view(&f32s(&identity.repeat(2)), None)),
        5126,
        "MAT4",
        2,
    ));
    let times = add(accessor(
        Some(bin.view(&f32s(&[0., 1., 2.]), None)),
        5126,
        "SCALAR",
        3,
    ));
    let translations = add(accessor(
        Some(bin.view(&f32s(&[0., 0., 0., 0., 1., 0., 0., 2., 0.]), None)),
        5126,
        "VEC3",
        3,
    ));
    let rotations = add(normalized(accessor(
        Some(bin.view(
            &le(
                &[0i16, 0, 0, 32767, 0, 23170, 0, 23170, 0, 32767, 0, 0],
                i16::to_le_bytes,
            ),
            None,
        )),
        5122,
        "VEC4",
        3,
    )));
    let morph_weights = add(accessor(
        Some(bin.view(&f32s(&[0., 0.5, 1.]), None)),
        5126,
        "SCALAR",
        3,
    ));
    let png_view = bin.view(PNG, None);

    let matrix = [
        0., 0., -2., 0., 0., 2., 0., 0., 2., 0., 0., 0., 1., 2., 3., 1.,
    ];
    let texture_info = |index| {
        Some(json::TextureInfo {
            index,
            ..Default::default()
        })
    };
    let root = json::Root {
        extensions_used: vec!["VENDOR_thing".into()],
        asset: json::Asset {
            version: "2.0".into(),
            generator: Some("kitchen sink".into()),
            copyright: Some("CC0".into()),
            extras: Some(js!({"author": "test"})),
            ..Default::default()
        },
        scene: Some(0),
        scenes: vec![
            json::Scene {
                nodes: vec![0],
                name: Some("Main".into()),
                ..Default::default()
            },
            json::Scene {
                nodes: vec![5],
                name: Some("Other".into()),
                ..Default::default()
            },
        ],
        nodes: vec![
            json::Node {
                name: Some("root".into()),
                children: vec![1, 2, 3],
                extras: Some(js!({"tag": 1})),
                ..Default::default()
            },
            json::Node {
                name: Some("mesh".into()),
                matrix: Some(matrix),
                mesh: Some(0),
                skin: Some(0),
                weights: Some(vec![0.5]),
                ..Default::default()
            },
            json::Node {
                name: Some("camera".into()),
                camera: Some(0),
                translation: Some([0., 1., 5.]),
                ..Default::default()
            },
            json::Node {
                name: Some("joint_a".into()),
                children: vec![4],
                ..Default::default()
            },
            json::Node {
                name: Some("joint_b".into()),
                translation: Some([0., 1., 0.]),
                ..Default::default()
            },
            json::Node {
                name: Some("lonely".into()),
                camera: Some(1),
                ..Default::default()
            },
        ],
        meshes: vec![json::Mesh {
            name: Some("quad".into()),
            weights: Some(vec![0.0]),
            primitives: vec![
                json::Primitive {
                    attributes: BTreeMap::from([
                        ("POSITION".into(), position),
                        ("NORMAL".into(), normal),
                        ("TEXCOORD_0".into(), texcoord),
                        ("COLOR_0".into(), color),
                        ("JOINTS_0".into(), joints),
                        ("WEIGHTS_0".into(), weights),
                    ]),
                    indices: Some(indices),
                    material: Some(0),
                    targets: vec![BTreeMap::from([("POSITION".into(), target)])],
                    ..Default::default()
                },
                json::Primitive {
                    attributes: BTreeMap::from([("POSITION".into(), position)]),
                    mode: Some(1),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
        materials: vec![json::Material {
            name: Some("everything".into()),
            pbr_metallic_roughness: Some(json::PbrMetallicRoughness {
                base_color_factor: Some([0.5, 0.5, 0.5, 1.0]),
                base_color_texture: texture_info(0),
                metallic_factor: Some(0.0),
                metallic_roughness_texture: texture_info(1),
                ..Default::default()
            }),
            normal_texture: Some(json::TextureInfo {
                index: 1,
                tex_coord: 1,
                scale: Some(0.5),
                ..Default::default()
            }),
            occlusion_texture: Some(json::TextureInfo {
                index: 0,
                strength: Some(0.25),
                ..Default::default()
            }),
            emissive_texture: texture_info(0),
            emissive_factor: Some([1.0, 0.5, 0.0]),
            alpha_mode: Some("MASK".into()),
            alpha_cutoff: Some(0.3),
            double_sided: true,
            extensions: Some(serde_json::Map::from_iter([(
                "VENDOR_thing".into(),
                js!({"level": 3}),
            )])),
            ..Default::default()
        }],
        textures: vec![
            json::Texture {
                sampler: Some(0),
                source: Some(0),
                ..Default::default()
            },
            json::Texture {
                source: Some(1),
                ..Default::default()
            },
        ],
        samplers: vec![json::Sampler {
            mag_filter: Some(9729),
            min_filter: Some(9987),
            wrap_s: Some(33071),
            ..Default::default()
        }],
        images: vec![
            json::Image {
                buffer_view: Some(png_view),
                mime_type: Some("image/png".into()),
                name: Some("embedded".into()),
                ..Default::default()
            },
            json::Image {
                uri: Some("textures/tex.jpg".into()),
                ..Default::default()
            },
        ],
        cameras: vec![
            json::Camera {
                kind: "perspective".into(),
                perspective: Some(json::Perspective {
                    aspect_ratio: Some(1.5),
                    yfov: 0.7,
                    zfar: Some(100.0),
                    znear: 0.1,
                }),
                ..Default::default()
            },
            json::Camera {
                kind: "orthographic".into(),
                orthographic: Some(json::Orthographic {
                    xmag: 2.0,
                    ymag: 1.0,
                    zfar: 10.0,
                    znear: 0.0,
                }),
                ..Default::default()
            },
        ],
        skins: vec![json::Skin {
            inverse_bind_matrices: Some(ibm),
            skeleton: Some(3),
            joints: vec![3, 4],
            ..Default::default()
        }],
        animations: vec![json::Animation {
            name: Some("wiggle".into()),
            samplers: vec![
                json::AnimationSampler {
                    input: times,
                    output: translations,
                    ..Default::default()
                },
                json::AnimationSampler {
                    input: times,
                    output: rotations,
                    interpolation: Some("STEP".into()),
                    ..Default::default()
                },
                json::AnimationSampler {
                    input: times,
                    output: morph_weights,
                    ..Default::default()
                },
            ],
            channels: vec![
                json::Channel {
                    sampler: 0,
                    target: json::ChannelTarget {
                        node: Some(3),
                        path: "translation".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                json::Channel {
                    sampler: 1,
                    target: json::ChannelTarget {
                        node: Some(4),
                        path: "rotation".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                json::Channel {
                    sampler: 2,
                    target: json::ChannelTarget {
                        node: Some(1),
                        path: "weights".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                json::Channel {
                    sampler: 0,
                    target: json::ChannelTarget {
                        node: None,
                        path: "pointer".into(),
                        extensions: Some(serde_json::Map::from_iter([(
                            "VENDOR_thing".into(),
                            js!({"pointer": "/nodes/0/translation"}),
                        )])),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
        buffers: vec![json::Buffer {
            uri: Some("kitchen.bin".into()),
            byte_length: bin.bytes.len(),
            ..Default::default()
        }],
        buffer_views: bin.views,
        accessors,
        extras: Some(js!({"root": true})),
        ..Default::default()
    };
    let files = HashMap::from([
        ("kitchen.bin".to_owned(), bin.bytes),
        ("textures/tex.jpg".to_owned(), JPEG.to_vec()),
    ]);
    (serde_json::to_vec(&root).unwrap(), files)
}

fn load(bytes: &[u8], files: &HashMap<String, Vec<u8>>) -> Result<(Store, Imported), ImportError> {
    let mut store = Store::new();
    let mut resolve = |uri: &str| {
        files
            .get(uri)
            .cloned()
            .ok_or_else(|| format!("no file {uri}"))
    };
    let imported = import(bytes, &mut resolve, &mut store)?;
    Ok((store, imported))
}

fn no_files() -> HashMap<String, Vec<u8>> {
    HashMap::new()
}

#[test]
fn imports_every_feature() {
    let (bytes, files) = kitchen_sink();
    let (store, imported) = load(&bytes, &files).unwrap();

    let asset: doc::Asset = store.get_row(imported.asset).unwrap();
    assert_eq!(asset.generator.as_deref(), Some("kitchen sink"));
    assert_eq!(asset.default_scene, Some(imported.scenes[0]));
    assert_eq!(asset.extensions_used, ["VENDOR_thing"]);
    assert_eq!(asset.root_extras.as_deref(), Some(&js!({"root": true})));

    // Hierarchy, order and the decomposed matrix node.
    let [root, mesh_node, camera_node, joint_a, joint_b, lonely] = imported.nodes[..] else {
        panic!("six nodes");
    };
    assert_eq!(
        store.rows_by_ordered(doc::Node::PARENT, root, doc::Node::ORDER),
        [mesh_node, camera_node, joint_a]
    );
    assert_eq!(
        store.rows_by_ordered(doc::Node::PARENT, joint_a, doc::Node::ORDER),
        [joint_b]
    );
    let node: doc::Node = store.get_row(mesh_node).unwrap();
    assert_eq!((node.translation, node.scale), ([1., 2., 3.], [2., 2., 2.]));
    let half = std::f32::consts::FRAC_1_SQRT_2;
    assert!(
        node.rotation
            .iter()
            .zip([0., half, 0., half])
            .all(|(a, b)| (a - b).abs() < 1e-6)
    );
    assert_eq!(
        store.get(doc::Node::EXTRAS, root).unwrap().as_deref(),
        Some(&js!({"tag": 1}))
    );
    let roots: Vec<_> = store
        .rows_by_ordered(
            doc::SceneRoot::SCENE,
            imported.scenes[1],
            doc::SceneRoot::ORDER,
        )
        .into_iter()
        .map(|r| store.get(doc::SceneRoot::NODE, r).unwrap().unwrap())
        .collect();
    assert_eq!(roots, [lonely]);

    // Primitives: shared POSITION, decoded attributes, sparse morph target.
    let primitives = store.rows_by_ordered(
        doc::Primitive::MESH,
        imported.meshes[0],
        doc::Primitive::ORDER,
    );
    let first: doc::Primitive = store.get_row(primitives[0]).unwrap();
    let second: doc::Primitive = store.get_row(primitives[1]).unwrap();
    assert_eq!(second.mode, PrimitiveMode::Lines);
    let attribute = |p: &doc::Primitive, name: &str| {
        p.attributes
            .iter()
            .find(|(n, _)| n == name)
            .unwrap()
            .1
            .clone()
    };
    assert!(Arc::ptr_eq(
        &attribute(&first, "POSITION"),
        &attribute(&second, "POSITION")
    ));
    let uv = attribute(&first, "TEXCOORD_0");
    assert_eq!(uv.encoding.component, ComponentType::U16);
    assert!(uv.encoding.normalized);
    let Values::F32(uv) = &uv.values else {
        panic!()
    };
    assert_eq!(uv[..6], [0.0, 0.0, 1.0, 0.0, 1.0, 1.0]);
    assert!(
        matches!(&attribute(&first, "JOINTS_0").values, Values::U32(j) if j[..4] == [0, 1, 0, 0])
    );
    assert_eq!(
        first.indices.as_ref().unwrap().values,
        Values::U32(vec![0, 1, 2, 0, 2, 3])
    );
    let target = &first.targets[0][0].1;
    assert_eq!(
        target.values,
        Values::F32(vec![0., 0., 0., 0., 0., 0.5, 0., 0., 0., 0., 0., -0.5])
    );

    // Materials, textures, images.
    let material: doc::Material = store.get_row(imported.materials[0]).unwrap();
    assert_eq!(material.alpha_mode, doc::AlphaMode::Mask);
    assert_eq!(
        (
            material.alpha_cutoff,
            material.normal_scale,
            material.occlusion_strength
        ),
        (0.3, 0.5, 0.25)
    );
    assert_eq!(material.normal_texture.as_ref().unwrap().tex_coord, 1);
    assert_eq!(material.roughness_factor, 1.0, "spec default");
    assert!(
        material
            .extensions
            .as_ref()
            .unwrap()
            .contains_key("VENDOR_thing")
    );
    let images: Vec<doc::Image> = store
        .rows::<doc::Image>()
        .map(|i| store.get_row(i).unwrap())
        .collect();
    assert_eq!((&images[0].data[..], images[0].uri.as_deref()), (PNG, None));
    assert_eq!(
        (&images[1].data[..], images[1].uri.as_deref()),
        (JPEG, Some("textures/tex.jpg"))
    );

    // Skin, cameras, animation.
    let skin = store.rows::<doc::Skin>().next().unwrap();
    let joints: Vec<_> = store
        .rows_by_ordered(doc::SkinJoint::SKIN, skin, doc::SkinJoint::ORDER)
        .into_iter()
        .map(|j| store.get(doc::SkinJoint::NODE, j).unwrap().unwrap())
        .collect();
    assert_eq!(joints, [joint_a, joint_b]);
    assert_eq!(store.count::<doc::Camera>(), 2);
    let channels: Vec<doc::AnimationChannel> =
        store.rows().map(|c| store.get_row(c).unwrap()).collect();
    assert_eq!(
        channels[3].target_path,
        doc::TargetPath::Other("pointer".into())
    );
    assert_eq!(channels[3].target_node, None);
    let rotations = store.rows::<doc::AnimationSampler>().nth(1).unwrap();
    let rotations: doc::AnimationSampler = store.get_row(rotations).unwrap();
    assert_eq!(rotations.interpolation, doc::Interpolation::Step);
    assert_eq!(rotations.output.encoding.component, ComponentType::I16);
}

#[test]
fn gltf_round_trip_reproduces_the_document() {
    let (bytes, files) = kitchen_sink();
    let (first, _) = load(&bytes, &files).unwrap();

    let exported = export_gltf(&first, "scene.bin");
    let names: Vec<_> = exported
        .files
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        names,
        ["scene.bin", "textures/tex.jpg"],
        "external images stay external"
    );
    let files: HashMap<_, _> = exported.files.into_iter().collect();
    let (second, _) = load(exported.json.as_bytes(), &files).unwrap();
    common::same_document(&first, &second).unwrap();

    let json: serde_json::Value = serde_json::from_str(&exported.json).unwrap();
    assert!(
        json["nodes"][1].get("matrix").is_some() && json["nodes"][1].get("rotation").is_none(),
        "a node read as a matrix is written as one"
    );
    assert!(
        json["accessors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a.get("min").is_some())
    );
}

#[test]
fn glb_export_is_stable() {
    let (bytes, files) = kitchen_sink();
    let (first, _) = load(&bytes, &files).unwrap();
    let glb = export_glb(&first);
    let (second, _) = load(&glb, &no_files()).unwrap();
    assert_eq!(
        export_glb(&second),
        glb,
        "export → import → export is byte-identical"
    );

    let image = second.rows::<doc::Image>().nth(1).unwrap();
    let image: doc::Image = second.get_row(image).unwrap();
    assert_eq!(
        (&image.data[..], image.uri.as_deref()),
        (JPEG, None),
        ".glb embeds external images"
    );

    let accessors = |store: &Store| {
        let glb = export_glb(store);
        let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let json: serde_json::Value = serde_json::from_slice(&glb[20..20 + length]).unwrap();
        json["accessors"].as_array().unwrap().len()
    };
    // The source has 13 accessors; the shared POSITION and animation input stay shared.
    assert_eq!(accessors(&first), 13);
}

#[test]
fn embedded_gltf_needs_no_files() {
    let (bytes, files) = kitchen_sink();
    let (first, _) = load(&bytes, &files).unwrap();
    let text = export_gltf_embedded(&first);
    assert!(text.contains("data:application/octet-stream;base64,"));
    let (second, _) = load(text.as_bytes(), &no_files()).unwrap();
    assert_eq!(second.count::<doc::Primitive>(), 2);
}

#[test]
fn refuses_what_it_cannot_load() {
    let required = br#"{"asset":{"version":"2.0"},"extensionsRequired":["VENDOR_unknown"]}"#;
    assert!(
        matches!(load(required, &no_files()), Err(ImportError::UnsupportedExtensions(e)) if e == ["VENDOR_unknown"])
    );
    let version = br#"{"asset":{"version":"1.0"}}"#;
    assert!(matches!(
        load(version, &no_files()),
        Err(ImportError::UnsupportedVersion(_))
    ));

    let (bytes, files) = kitchen_sink();
    let (mut store, _) = load(&bytes, &files).unwrap();
    let mut resolve = |uri: &str| files.get(uri).cloned().ok_or_else(|| uri.to_owned());
    assert!(matches!(
        import(&bytes, &mut resolve, &mut store),
        Err(ImportError::DocumentNotEmpty)
    ));

    let mut no_resolve = |uri: &str| Err(format!("no {uri}"));
    let mut empty = Store::new();
    assert!(matches!(
        import(&bytes, &mut no_resolve, &mut empty),
        Err(ImportError::Resolve { .. })
    ));
}

#[test]
fn invalid_files_roll_back() {
    let two_parents =
        br#"{"asset":{"version":"2.0"},"nodes":[{"children":[2]},{"children":[2]},{}]}"#;
    let mut store = Store::new();
    let result = import(two_parents, &mut |_| Err(String::new()), &mut store);
    assert!(matches!(result, Err(ImportError::Invalid(reason)) if reason.contains("two parents")));
    let cycle = br#"{"asset":{"version":"2.0"},"nodes":[{"children":[1]},{"children":[0]}]}"#;
    assert!(import(cycle, &mut |_| Err(String::new()), &mut store).is_err());
    let bad_mesh = br#"{"asset":{"version":"2.0"},"nodes":[{"mesh":7}]}"#;
    assert!(import(bad_mesh, &mut |_| Err(String::new()), &mut store).is_err());
    assert_eq!(
        store.count::<doc::Asset>(),
        0,
        "failed imports leave nothing behind"
    );
    assert_eq!(store.count::<doc::Node>(), 0);
}

#[test]
fn undo_removes_the_import() {
    let (bytes, files) = kitchen_sink();
    let (mut store, _) = load(&bytes, &files).unwrap();
    assert_eq!(store.undo_label(), Some("Import glTF"));
    store.undo();
    assert_eq!(store.count::<doc::Node>(), 0);
    assert_eq!(store.count::<doc::Primitive>(), 0);
    store.redo();
    assert_eq!(store.count::<doc::Node>(), 6);
}

#[test]
fn documents_built_in_the_store_export_with_aligned_vertex_attributes() {
    use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding};
    use mishmesh_store::OrderKey;

    let mut store = Store::new();
    doc::register(&mut store);
    let mut tx = store.begin("Build");
    tx.insert_row(doc::Asset::default());
    let mesh = tx.insert_row(doc::Mesh::default());
    let position = AttributeData {
        encoding: Encoding {
            kind: ElementKind::Vec3,
            ..Default::default()
        },
        values: Values::F32(vec![0., 0., 0., 1., 0., 0., 0., 1., 0.]),
    };
    // 6-byte elements: vertex attributes must be padded to a 4-byte stride.
    let custom = AttributeData {
        encoding: Encoding {
            component: ComponentType::U16,
            normalized: true,
            kind: ElementKind::Vec3,
        },
        values: Values::F32(vec![0., 0.5, 1., 1., 0.5, 0., 0.25, 0.75, 1.]),
    };
    tx.insert_row(doc::Primitive {
        mesh: Some(mesh),
        order: OrderKey::first(),
        attributes: Arc::new(vec![
            ("POSITION".into(), Arc::new(position)),
            ("_CUSTOM".into(), Arc::new(custom)),
        ]),
        ..Default::default()
    });
    let node = tx.insert_row(doc::Node {
        mesh: Some(mesh),
        ..Default::default()
    });
    let scene = tx.insert_row(doc::Scene::default());
    tx.insert_row(doc::SceneRoot {
        scene: Some(scene),
        node: Some(node),
        order: OrderKey::first(),
    });
    tx.commit();

    let exported = export_gltf(&store, "built.bin");
    let json: serde_json::Value = serde_json::from_str(&exported.json).unwrap();
    assert_eq!(json["asset"]["generator"], mishmesh_gltf::GENERATOR);
    let custom_accessor = &json["accessors"]
        [json["meshes"][0]["primitives"][0]["attributes"]["_CUSTOM"]
            .as_u64()
            .unwrap() as usize];
    let view = &json["bufferViews"][custom_accessor["bufferView"].as_u64().unwrap() as usize];
    assert_eq!(view["byteStride"], 8);
    assert_eq!(view["target"], 34962);
    let position_accessor = &json["accessors"][0];
    assert_eq!(position_accessor["min"], js!([0.0, 0.0, 0.0]));
    assert_eq!(position_accessor["max"], js!([1.0, 1.0, 0.0]));

    let files: HashMap<_, _> = exported.files.into_iter().collect();
    let (second, _) = load(exported.json.as_bytes(), &files).unwrap();
    let primitive = second.rows::<doc::Primitive>().next().unwrap();
    let primitive: doc::Primitive = second.get_row(primitive).unwrap();
    let Values::F32(values) = &primitive.attributes[1].1.values else {
        panic!()
    };
    let expected = [0., 0.5, 1., 1., 0.5, 0., 0.25, 0.75, 1.];
    assert!(
        values
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-4),
        "{values:?}"
    );
}

#[test]
fn meshes_without_primitives_are_left_out() {
    // Deleting every face in edit mode leaves a mesh with no primitives, which glTF can't hold.
    let mut store = Store::new();
    doc::register(&mut store);
    let mut tx = store.begin("Build");
    tx.insert_row(doc::Asset::default());
    let mesh = tx.insert_row(doc::Mesh::default());
    tx.insert_row(doc::Node {
        name: Some("Emptied".into()),
        mesh: Some(mesh),
        ..Default::default()
    });
    tx.commit();
    let root: serde_json::Value = serde_json::from_str(&export_gltf_embedded(&store)).unwrap();
    assert!(
        root.get("meshes")
            .is_none_or(|m| m.as_array().unwrap().is_empty())
    );
    assert_eq!(root["nodes"][0]["name"], "Emptied");
    assert!(root["nodes"][0].get("mesh").is_none());
}
