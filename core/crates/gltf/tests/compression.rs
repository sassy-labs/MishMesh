//! Compressed files decoded on open and saved uncompressed (ADR-0017).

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

const POSITIONS: [[f32; 3]; 4] = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
const COLORS: [[f32; 4]; 4] = [
    [1., 0., 0., 1.],
    [0., 1., 0., 1.],
    [0., 0., 1., 1.],
    [1., 1., 1., 0.5],
];
/// Slanted unit vectors, which 8-bit octahedral encoding can't store at exactly unit length.
fn normals() -> Vec<[f32; 4]> {
    [[1., 2., 3.], [-3., 1., 2.], [2., -3., 1.], [0.3, 0.4, -5.]]
        .map(|[x, y, z]: [f32; 3]| {
            let length = (x * x + y * y + z * z).sqrt();
            [x / length, y / length, z / length, 0.0]
        })
        .to_vec()
}
const TRIANGLES: [u32; 6] = [0, 1, 2, 0, 2, 3];
const LINES: [u32; 8] = [0, 1, 1, 2, 2, 3, 3, 0];

/// A quad compressed with `extension` (EXT_ or KHR_meshopt_compression): positions without a
/// filter, normals octahedral, colours YCoCg, triangle indices, and a line loop's indices as a
/// sequence. The fallback buffer has no data, so the extension is required.
fn compressed(extension: &str) -> (Value, HashMap<String, Vec<u8>>) {
    let normals = meshopt::encode_filter_oct::<i8>(&normals(), 8);
    let colors = meshopt::encode_filter_color::<u8>(&COLORS, 8);
    let streams: [(Vec<u8>, usize, usize, &str, &str); 5] = [
        (
            meshopt::encode_vertex_buffer(&POSITIONS).unwrap(),
            12,
            4,
            "ATTRIBUTES",
            "NONE",
        ),
        (
            meshopt::encode_vertex_buffer(&normals).unwrap(),
            4,
            4,
            "ATTRIBUTES",
            "OCTAHEDRAL",
        ),
        (
            meshopt::encode_vertex_buffer(&colors).unwrap(),
            4,
            4,
            "ATTRIBUTES",
            "COLOR",
        ),
        (
            meshopt::encode_index_buffer(&TRIANGLES, 4).unwrap(),
            2,
            6,
            "TRIANGLES",
            "NONE",
        ),
        (
            meshopt::encode_index_sequence(&LINES, 4).unwrap(),
            4,
            8,
            "INDICES",
            "NONE",
        ),
    ];
    let (mut bin, mut views, mut fallback) = (Vec::new(), Vec::new(), 0);
    for (data, stride, count, mode, filter) in streams {
        bin.resize(bin.len().next_multiple_of(4), 0);
        let mut view = json!({
            "buffer": 0, "byteOffset": fallback, "byteLength": stride * count,
            "extensions": { extension: {
                "buffer": 1, "byteOffset": bin.len(), "byteLength": data.len(),
                "byteStride": stride, "count": count, "mode": mode, "filter": filter
            } }
        });
        if mode == "ATTRIBUTES" {
            view["byteStride"] = json!(stride);
        }
        views.push(view);
        fallback += (stride * count).next_multiple_of(4);
        bin.extend(data);
    }
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": [extension, "KHR_mesh_quantization"],
        "extensionsRequired": [extension, "KHR_mesh_quantization"],
        "buffers": [
            { "byteLength": fallback, "extensions": { extension: { "fallback": true } } },
            { "uri": "compressed.bin", "byteLength": bin.len() }
        ],
        "bufferViews": views,
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
              "min": [0, 0, 0], "max": [1, 1, 0] },
            { "bufferView": 1, "componentType": 5120, "normalized": true, "count": 4, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5121, "normalized": true, "count": 4, "type": "VEC4" },
            { "bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR" },
            { "bufferView": 4, "componentType": 5125, "count": 8, "type": "SCALAR" }
        ],
        "meshes": [{ "primitives": [
            { "attributes": { "POSITION": 0, "NORMAL": 1, "COLOR_0": 2 }, "indices": 3 },
            { "attributes": { "POSITION": 0 }, "indices": 4, "mode": 1 }
        ] }],
        "nodes": [{ "mesh": 0 }],
        "scenes": [{ "nodes": [0] }]
    });
    (json, HashMap::from([("compressed.bin".to_owned(), bin)]))
}

fn floats(primitive: &doc::Primitive, name: &str) -> Vec<f32> {
    let data = &primitive
        .attributes
        .iter()
        .find(|(n, _)| n == name)
        .unwrap()
        .1;
    (0..data.values.len())
        .map(|i| data.values.get(i) as f32)
        .collect()
}

fn indices(primitive: &doc::Primitive) -> Vec<u32> {
    let data = primitive.indices.as_ref().unwrap();
    (0..data.values.len())
        .map(|i| data.values.get(i) as u32)
        .collect()
}

#[test]
fn meshopt_compressed_files_decode_on_open() {
    for extension in ["EXT_meshopt_compression", "KHR_meshopt_compression"] {
        let (json, files) = compressed(extension);
        let store = load(&json, &files).unwrap_or_else(|e| panic!("{extension}: {e}"));
        let [quad, lines]: [doc::Primitive; 2] = store
            .rows::<doc::Primitive>()
            .map(|h| store.get_row(h).unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert_eq!(floats(&quad, "POSITION"), POSITIONS.concat(), "{extension}");
        assert_eq!(indices(&quad), TRIANGLES);
        assert_eq!(indices(&lines), LINES);
        let normals = floats(&quad, "NORMAL");
        for (decoded, expected) in normals.chunks(3).zip(self::normals()) {
            let length = decoded.iter().map(|c| c * c).sum::<f32>().sqrt();
            assert!((length - 1.0).abs() < 1e-4, "unit length: {decoded:?}");
            for (d, e) in decoded.iter().zip(expected) {
                assert!(
                    (d - e).abs() < 0.03,
                    "octahedral filter: {decoded:?} vs {expected:?}"
                );
            }
        }
        let colors = floats(&quad, "COLOR_0");
        for (decoded, expected) in colors.iter().zip(COLORS.concat()) {
            assert!(
                (decoded - expected).abs() < 0.02,
                "colour filter: {colors:?}"
            );
        }
        let encoding = |name: &str| {
            quad.attributes
                .iter()
                .find(|(n, _)| n == name)
                .unwrap()
                .1
                .encoding
        };
        assert_eq!(
            encoding("NORMAL").component,
            ComponentType::I16,
            "8-bit octahedral vectors widen to stay unit length"
        );
        assert_eq!(encoding("COLOR_0").component, ComponentType::U8);
        assert!(matches!(
            quad.indices.as_ref().unwrap().values,
            Values::U32(_)
        ));
        let asset: doc::Asset = store
            .get_row(store.rows::<doc::Asset>().next().unwrap())
            .unwrap();
        assert!(
            !asset.extensions_used.iter().any(|e| e.contains("meshopt")),
            "{:?}",
            asset.extensions_used
        );
    }
}

#[test]
fn compressed_files_save_uncompressed() {
    let (json, files) = compressed("EXT_meshopt_compression");
    let store = load(&json, &files).unwrap();
    let exported = export_gltf(&store, "out.bin");
    let text = &exported.json;
    assert!(
        !text.contains("meshopt"),
        "no compression or fallbacks: {text}"
    );
    let files: HashMap<_, _> = exported.files.into_iter().collect();
    let json: Value = serde_json::from_str(text).unwrap();
    assert_eq!(json["extensionsRequired"], json!(["KHR_mesh_quantization"]));
    let second = load(&json, &files).unwrap();
    common::same_document(&store, &second).unwrap();
}

#[test]
fn broken_compressed_data_is_refused() {
    let (json, mut files) = compressed("EXT_meshopt_compression");
    let bin = files.get_mut("compressed.bin").unwrap();
    bin[0] = 0xff; // the vertex codec's header byte
    let result = load(&json, &files);
    assert!(
        matches!(&result, Err(ImportError::Invalid(reason)) if reason.contains("buffer view 0")),
        "{:?}",
        result.err()
    );

    let (mut json, files) = compressed("EXT_meshopt_compression");
    json["bufferViews"][3]["extensions"]["EXT_meshopt_compression"]["filter"] = json!("OCTAHEDRAL");
    assert!(load(&json, &files).is_err(), "index data takes no filter");
    let (mut json, files) = compressed("EXT_meshopt_compression");
    json["bufferViews"][0]["extensions"]["EXT_meshopt_compression"]["count"] = json!(5);
    assert!(
        load(&json, &files).is_err(),
        "decoded size must match the view"
    );
}

/// Draco attribute ids of the quad's stream.
struct DracoIds {
    position: usize,
    color: usize,
}

/// The quad Draco-compressed: positions and 8-bit normalized colours in the stream.
fn draco_quad() -> (Value, HashMap<String, Vec<u8>>) {
    use draco_oxide::{AttributeDomain, AttributeType, MeshBuilder, NdVector};
    let mut builder = MeshBuilder::new();
    builder.set_connectivity_attribute(
        TRIANGLES
            .chunks(3)
            .map(|t| [t[0] as usize, t[1] as usize, t[2] as usize])
            .collect(),
    );
    let ids = DracoIds {
        position: builder
            .add_attribute(
                POSITIONS.iter().map(|&p| NdVector::from(p)).collect(),
                AttributeType::Position,
                AttributeDomain::Position,
                vec![],
            )
            .as_usize(),
        color: builder
            .add_attribute(
                COLORS
                    .iter()
                    .map(|c| NdVector::from(c.map(|v| (v * 255.0).round() as u8)))
                    .collect(),
                AttributeType::Color,
                AttributeDomain::Corner,
                vec![],
            )
            .as_usize(),
    };
    let mut stream = Vec::new();
    draco_oxide::encode::encode_mesh(
        builder.build().unwrap(),
        &mut stream,
        <draco_oxide::encode::Config as draco_oxide::ConfigType>::default(),
    )
    .unwrap();
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_draco_mesh_compression"],
        "extensionsRequired": ["KHR_draco_mesh_compression"],
        "buffers": [{ "uri": "draco.bin", "byteLength": stream.len() }],
        "bufferViews": [{ "buffer": 0, "byteLength": stream.len() }],
        "accessors": [
            { "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] },
            { "componentType": 5121, "normalized": true, "count": 4, "type": "VEC4" },
            { "componentType": 5123, "count": 6, "type": "SCALAR" }
        ],
        "meshes": [{ "primitives": [{
            "attributes": { "POSITION": 0, "COLOR_0": 1 },
            "indices": 2,
            "extensions": { "KHR_draco_mesh_compression": {
                "bufferView": 0,
                "attributes": { "POSITION": ids.position, "COLOR_0": ids.color }
            } }
        }] }],
        "nodes": [{ "mesh": 0 }],
        "scenes": [{ "nodes": [0] }]
    });
    (json, HashMap::from([("draco.bin".to_owned(), stream)]))
}

/// A primitive's triangles as corners of position and colour, rounded, each triangle starting at
/// its smallest corner and the list sorted: the same for any vertex order Draco picks.
fn corners(primitive: &doc::Primitive) -> Vec<[[i32; 7]; 3]> {
    let (positions, colors) = (floats(primitive, "POSITION"), floats(primitive, "COLOR_0"));
    let corner = |v: usize| {
        let mut c = [0; 7];
        for i in 0..3 {
            c[i] = (positions[v * 3 + i] * 1000.0).round() as i32;
        }
        for i in 0..4 {
            c[3 + i] = (colors[v * 4 + i] * 255.0).round() as i32;
        }
        c
    };
    let mut triangles: Vec<[[i32; 7]; 3]> = indices(primitive)
        .chunks(3)
        .map(|t| {
            let mut corners = [
                corner(t[0] as usize),
                corner(t[1] as usize),
                corner(t[2] as usize),
            ];
            let first = (0..3).min_by_key(|&i| corners[i]).unwrap();
            corners.rotate_left(first);
            corners
        })
        .collect();
    triangles.sort();
    triangles
}

fn the_primitive(store: &Store) -> doc::Primitive {
    store
        .get_row(store.rows::<doc::Primitive>().next().unwrap())
        .unwrap()
}

#[test]
fn draco_compressed_primitives_decode_on_open() {
    let (json, files) = draco_quad();
    let store = load(&json, &files).unwrap();
    let primitive = the_primitive(&store);
    let mut expected: doc::Primitive = primitive.clone();
    let positions = POSITIONS.concat();
    let colors: Vec<f32> = COLORS
        .concat()
        .iter()
        .map(|v| (v * 255.0).round() / 255.0)
        .collect();
    expected.attributes = std::sync::Arc::new(vec![
        (
            "COLOR_0".into(),
            floats_data(&colors, &primitive, "COLOR_0"),
        ),
        (
            "POSITION".into(),
            floats_data(&positions, &primitive, "POSITION"),
        ),
    ]);
    expected.indices = Some(std::sync::Arc::new(
        mishmesh_mesh::primitive::AttributeData {
            encoding: primitive.indices.as_ref().unwrap().encoding,
            values: Values::U32(TRIANGLES.to_vec()),
        },
    ));
    assert_eq!(corners(&primitive), corners(&expected));
    assert_eq!(
        primitive.indices.as_ref().unwrap().encoding.component,
        ComponentType::U16,
        "indices keep the accessor's encoding"
    );
    let color = &primitive
        .attributes
        .iter()
        .find(|(n, _)| n == "COLOR_0")
        .unwrap()
        .1;
    assert_eq!(color.encoding.component, ComponentType::U8);
    assert!(color.encoding.normalized);
    assert!(primitive.extensions.is_none(), "the extension is taken out");
}

/// Data for `name` with `values`, in the encoding `primitive` has for it.
fn floats_data(
    values: &[f32],
    primitive: &doc::Primitive,
    name: &str,
) -> mishmesh_mesh::primitive::SharedData {
    let encoding = primitive
        .attributes
        .iter()
        .find(|(n, _)| n == name)
        .unwrap()
        .1
        .encoding;
    std::sync::Arc::new(mishmesh_mesh::primitive::AttributeData {
        encoding,
        values: Values::F32(values.to_vec()),
    })
}

#[test]
fn draco_files_save_uncompressed() {
    let (json, files) = draco_quad();
    let store = load(&json, &files).unwrap();
    let exported = export_gltf(&store, "out.bin");
    assert!(!exported.json.contains("draco"), "{}", exported.json);
    let files: HashMap<_, _> = exported.files.into_iter().collect();
    let second = load(&serde_json::from_str(&exported.json).unwrap(), &files).unwrap();
    common::same_document(&store, &second).unwrap();
}

#[test]
fn broken_or_mismatched_draco_primitives_are_refused() {
    let (json, mut files) = draco_quad();
    files.get_mut("draco.bin").unwrap()[0] = b'X'; // the "DRACO" magic
    let result = load(&json, &files);
    assert!(
        matches!(&result, Err(ImportError::Invalid(reason)) if reason.contains("Draco")),
        "{:?}",
        result.err()
    );

    // An attribute outside the stream with fewer vertices than the stream decodes.
    let (mut json, mut files) = draco_quad();
    files.insert("uv.bin".into(), vec![0; 24]);
    json["buffers"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "uri": "uv.bin", "byteLength": 24 }));
    json["bufferViews"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "buffer": 1, "byteLength": 24 }));
    json["accessors"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2" }));
    json["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(3);
    let result = load(&json, &files);
    assert!(
        matches!(&result, Err(ImportError::Invalid(reason)) if reason.contains("decoded vertex count")),
        "{:?}",
        result.err()
    );

    let (mut json, files) = draco_quad();
    json["meshes"][0]["primitives"][0]["mode"] = json!(1);
    assert!(
        load(&json, &files).is_err(),
        "Draco primitives are triangles"
    );
}

/// A 16 × 16 KTX2 texture of four solid quadrants (red, green; blue, half-transparent white),
/// made with KTX-Software:
///
/// ```sh
/// toktx --t2 --encode uastc --zcmp 5 --assign_oetf linear quadrants-uastc.ktx2 quadrants.png
/// toktx --t2 --encode etc1s --assign_oetf linear quadrants-etc1s.ktx2 quadrants.png
/// ```
fn ktx2(codec: &str) -> Vec<u8> {
    let path = format!(
        "{}/tests/fixtures/quadrants-{codec}.ktx2",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).unwrap()
}

const QUADRANTS: [[u8; 4]; 4] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [255, 255, 255, 128],
];

/// A material textured with `ktx2` through `KHR_texture_basisu`, with a PNG fallback.
fn basisu_file(ktx2: Vec<u8>) -> (Value, HashMap<String, Vec<u8>>) {
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_texture_basisu"],
        "images": [
            { "uri": "textures/quadrants.ktx2", "mimeType": "image/ktx2" },
            { "uri": "fallback.png" }
        ],
        "textures": [{ "source": 1, "extensions": { "KHR_texture_basisu": { "source": 0 } } }],
        "materials": [{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }]
    });
    let files = HashMap::from([
        ("textures/quadrants.ktx2".to_owned(), ktx2),
        ("fallback.png".to_owned(), b"\x89PNG fallback".to_vec()),
    ]);
    (json, files)
}

#[test]
fn ktx2_textures_transcode_on_open() {
    for (codec, tolerance) in [("uastc", 4), ("etc1s", 16)] {
        let (json, files) = basisu_file(ktx2(codec));
        let store = load(&json, &files).unwrap();
        let texture: doc::Texture = store
            .get_row(store.rows::<doc::Texture>().next().unwrap())
            .unwrap();
        assert!(texture.extensions.is_none(), "the extension is taken out");
        let image: doc::Image = store.get_row(texture.source.unwrap()).unwrap();
        assert_eq!(image.mime_type.as_deref(), Some("image/png"), "{codec}");
        assert_eq!(image.uri.as_deref(), Some("textures/quadrants.png"));
        let pixels = image::load_from_memory(&image.data).unwrap().to_rgba8();
        assert_eq!(pixels.dimensions(), (16, 16));
        for (quadrant, expected) in QUADRANTS.iter().enumerate() {
            let (x, y) = ((quadrant % 2) as u32 * 8 + 4, (quadrant / 2) as u32 * 8 + 4);
            let pixel = pixels.get_pixel(x, y).0;
            assert!(
                pixel
                    .iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(*b) <= tolerance),
                "{codec} quadrant {quadrant}: {pixel:?}, expected {expected:?}"
            );
        }
    }
}

#[test]
fn ktx2_textures_save_as_png() {
    let (json, files) = basisu_file(ktx2("uastc"));
    let store = load(&json, &files).unwrap();
    let exported = export_gltf(&store, "out.bin");
    assert!(!exported.json.contains("basisu") && !exported.json.contains("ktx2"));
    let names: Vec<&str> = exported
        .files
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert!(names.contains(&"textures/quadrants.png"), "{names:?}");
    let files: HashMap<_, _> = exported.files.into_iter().collect();
    let second = load(&serde_json::from_str(&exported.json).unwrap(), &files).unwrap();
    common::same_document(&store, &second).unwrap();
}

#[test]
fn ktx2_without_a_fallback_and_broken_ktx2() {
    // Required, with no fallback source.
    let (mut json, files) = basisu_file(ktx2("etc1s"));
    json["extensionsRequired"] = json!(["KHR_texture_basisu"]);
    json["textures"][0]
        .as_object_mut()
        .unwrap()
        .remove("source");
    let store = load(&json, &files).unwrap();
    let texture: doc::Texture = store
        .get_row(store.rows::<doc::Texture>().next().unwrap())
        .unwrap();
    assert!(texture.source.is_some());

    let mut broken = ktx2("uastc");
    broken.truncate(100);
    let (json, files) = basisu_file(broken);
    let result = load(&json, &files);
    assert!(
        matches!(&result, Err(ImportError::Invalid(reason)) if reason.contains("image 0: KTX2")),
        "{:?}",
        result.err()
    );
}
