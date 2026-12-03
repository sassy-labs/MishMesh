//! Generating UV sets and removing vertex attributes (ADR-0040).

use std::path::Path;

use mishmesh_document as doc;
use mishmesh_mesh::polygon::uv;
use mishmesh_runtime::{Document, edit, pack};
use mishmesh_store::{Handle, Read};
use serde_json::{Value, json};

fn duck() -> Document {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gltf/tests/samples/Duck/Duck.glb");
    let bytes = std::fs::read(file).expect("the Duck sample");
    Document::open(&bytes, &mut |_| Err(String::new())).unwrap()
}

fn first_mesh(document: &Document) -> Handle<doc::Mesh> {
    document.store().rows::<doc::Mesh>().next().expect("a mesh")
}

fn error(document: &mut Document, command: &str, args: Value) -> String {
    document.run(command, &args).unwrap_err().to_string()
}

#[test]
fn smart_project_adds_a_new_set_inside_the_unit_square() {
    let mut document = duck();
    let mesh = first_mesh(&document);
    document
        .run(
            "uv.generate",
            &json!({"mesh": pack(mesh), "method": "smart"}),
        )
        .unwrap();
    let form = &edit::editable(document.store(), mesh).unwrap().form;
    assert_eq!(uv::sets(form), vec![0, 1]);
    let attribute = form.attribute("TEXCOORD_1").unwrap();
    for face in form.faces() {
        for corner in form.face_corners(face) {
            let [u, v] = uv::corner_uv(form, attribute, corner);
            assert!((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v));
        }
    }
    assert!(uv::islands(form, "TEXCOORD_1").len() > 1);

    // Cube Projection replaces a set; a gap in the numbering is refused.
    document
        .run(
            "uv.generate",
            &json!({"mesh": pack(mesh), "method": "cube", "set": 1, "size": 0.5}),
        )
        .unwrap();
    assert_eq!(
        uv::sets(&edit::editable(document.store(), mesh).unwrap().form),
        vec![0, 1]
    );
    assert!(
        error(
            &mut document,
            "uv.generate",
            json!({"mesh": pack(mesh), "set": 3})
        )
        .contains("TEXCOORD_2")
    );

    document.undo();
    document.undo();
    assert_eq!(
        uv::sets(
            &edit::editable(document.store(), mesh)
                .map_or_else(
                    || doc::promoted_form(document.store(), mesh)
                        .unwrap()
                        .unwrap()
                        .0,
                    |e| (*e).clone()
                )
                .form
        ),
        vec![0]
    );
}

#[test]
fn a_set_a_texture_reads_stays() {
    let mut document = duck();
    let mesh = first_mesh(&document);
    let message = error(
        &mut document,
        "mesh.remove_attribute",
        json!({"mesh": pack(mesh), "name": "TEXCOORD_0"}),
    );
    assert!(
        message.contains("Base Color texture reads TEXCOORD_0"),
        "{message}"
    );
    assert!(
        error(
            &mut document,
            "mesh.remove_attribute",
            json!({"mesh": pack(mesh), "name": "POSITION"})
        )
        .contains("positions")
    );
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

/// A quad (as two meshes, `shared` of them using the material) with two UV sets and a colour.
/// The material's base colour reads set 1 and its clearcoat reads set 1 through a transform.
fn quads(shared: bool) -> Document {
    let floats = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let mut bin = floats(&[0., 0., 0., 1., 0., 0., 1., 1., 0., 0., 1., 0.]);
    bin.extend(floats(&[0., 0., 1., 0., 1., 1., 0., 1.]));
    bin.extend(floats(&[0., 0., 0.5, 0., 0.5, 0.5, 0., 0.5]));
    bin.extend(floats(&[1.0; 16]));
    bin.extend([0u16, 1, 2, 0, 2, 3].iter().flat_map(|i| i.to_le_bytes()));
    let view = |offset: usize, length: usize| json!({"buffer": 0, "byteOffset": offset, "byteLength": length});
    let primitive = json!({
        "attributes": {"POSITION": 0, "TEXCOORD_0": 1, "TEXCOORD_1": 2, "COLOR_0": 3},
        "indices": 4, "material": 0
    });
    let mut meshes = vec![json!({"primitives": [primitive.clone()]})];
    let mut nodes = vec![json!({"mesh": 0})];
    if shared {
        meshes.push(json!({"primitives": [primitive]}));
        nodes.push(json!({"mesh": 1}));
    }
    let json = json!({
        "asset": {"version": "2.0"},
        "extensionsUsed": ["KHR_materials_clearcoat", "KHR_texture_transform"],
        "buffers": [{"byteLength": bin.len(),
                     "uri": format!("data:application/octet-stream;base64,{}", mishmesh_gltf::base64_encode(&bin))}],
        "bufferViews": [view(0, 48), view(48, 32), view(80, 32), view(112, 64), view(176, 12)],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0]},
            {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5126, "count": 4, "type": "VEC4"},
            {"bufferView": 4, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ],
        "images": [{"uri": format!("data:image/png;base64,{PNG}")}],
        "textures": [{"source": 0}],
        "materials": [{
            "name": "Shared",
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0, "texCoord": 1}},
            "extensions": {"KHR_materials_clearcoat": {"clearcoatFactor": 1,
                "clearcoatTexture": {"index": 0, "extensions": {"KHR_texture_transform": {"texCoord": 1}}}}}
        }],
        "meshes": meshes,
        "nodes": nodes,
        "scenes": [{"nodes": (0..nodes.len()).collect::<Vec<_>>()}]
    });
    Document::open(json.to_string().as_bytes(), &mut |uri| {
        Err(format!("no {uri}"))
    })
    .unwrap()
}

fn attribute_names(document: &Document, mesh: Handle<doc::Mesh>) -> Vec<String> {
    let read = document.store();
    let primitive = read.rows_by(doc::Primitive::MESH, mesh).next().unwrap();
    read.get(doc::Primitive::ATTRIBUTES, primitive)
        .unwrap()
        .iter()
        .map(|(n, _)| n.clone())
        .collect()
}

#[test]
fn removing_a_set_moves_later_sets_and_the_textures_reading_them_down() {
    let mut document = quads(false);
    let mesh = first_mesh(&document);
    let original = {
        let read = document.store();
        let primitive = read.rows_by(doc::Primitive::MESH, mesh).next().unwrap();
        read.get(doc::Primitive::ATTRIBUTES, primitive)
            .unwrap()
            .clone()
    };
    document
        .run(
            "mesh.remove_attribute",
            &json!({"mesh": pack(mesh), "name": "TEXCOORD_0"}),
        )
        .unwrap();
    assert_eq!(
        attribute_names(&document, mesh),
        ["COLOR_0", "POSITION", "TEXCOORD_0"]
    );
    {
        let read = document.store();
        let primitive = read.rows_by(doc::Primitive::MESH, mesh).next().unwrap();
        let attributes = read.get(doc::Primitive::ATTRIBUTES, primitive).unwrap();
        // The old second set's values, unpromoted and in their order.
        let old = &original.iter().find(|(n, _)| n == "TEXCOORD_1").unwrap().1;
        let new = &attributes
            .iter()
            .find(|(n, _)| n == "TEXCOORD_0")
            .unwrap()
            .1;
        assert_eq!(old, new);
        let material = read.rows::<doc::Material>().next().unwrap();
        let mut sets = Vec::new();
        doc::material_textures(read, material, |slot, r| {
            sets.push((slot, doc::texture_set(r)))
        });
        assert_eq!(sets, [("Base Color", 0), ("Clearcoat", 0)]);
    }

    document
        .run(
            "mesh.remove_attribute",
            &json!({"mesh": pack(mesh), "name": "COLOR_0"}),
        )
        .unwrap();
    assert_eq!(attribute_names(&document, mesh), ["POSITION", "TEXCOORD_0"]);
    assert!(
        error(
            &mut document,
            "mesh.remove_attribute",
            json!({"mesh": pack(mesh), "name": "COLOR_0"})
        )
        .contains("no COLOR_0")
    );

    // Saved, it's a valid file that reads the sets it has.
    let glb = document.export_glb();
    let again = Document::open(&glb, &mut |uri| Err(format!("no {uri}"))).unwrap();
    assert_eq!(
        attribute_names(&again, first_mesh(&again)),
        ["POSITION", "TEXCOORD_0"]
    );

    document.undo();
    document.undo();
    assert_eq!(
        attribute_names(&document, mesh),
        ["COLOR_0", "POSITION", "TEXCOORD_0", "TEXCOORD_1"]
    );
}

#[test]
fn a_shared_material_reading_a_later_set_stops_the_removal() {
    let mut document = quads(true);
    let mesh = first_mesh(&document);
    let message = error(
        &mut document,
        "mesh.remove_attribute",
        json!({"mesh": pack(mesh), "name": "TEXCOORD_0"}),
    );
    assert!(message.contains("single-user"), "{message}");
}
