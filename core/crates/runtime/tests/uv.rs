//! UV editing commands (ADR-0023): moving islands and packing with rebaking, on the Duck sample.

use std::path::Path;

use mishmesh_document as doc;
use mishmesh_mesh::polygon::uv;
use mishmesh_runtime::{Document, edit, pack};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn duck() -> Document {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gltf/tests/samples/Duck/Duck.glb");
    let bytes = std::fs::read(file).expect("the Duck sample");
    Document::open(&bytes, &mut |_| Err(String::new())).unwrap()
}

fn mesh(document: &Document) -> Handle<doc::Mesh> {
    document.store().rows::<doc::Mesh>().next().expect("a mesh")
}

/// The mesh's polygon form as it stands, or as promoting would make it.
fn polygons(document: &Document, mesh: Handle<doc::Mesh>) -> mishmesh_mesh::polygon::PolygonMesh {
    match edit::editable(document.store(), mesh) {
        Some(editable) => editable.form.clone(),
        None => {
            doc::promoted_form(document.store(), mesh)
                .unwrap()
                .unwrap()
                .0
                .form
        }
    }
}

#[test]
fn moving_an_island_moves_only_its_uvs_and_undoes() {
    let mut document = duck();
    let mesh = mesh(&document);
    let before = polygons(&document, mesh);
    let islands = uv::islands(&before, "TEXCOORD_0");
    assert!(islands.len() > 1, "the duck has seams");
    let attribute = before.attribute("TEXCOORD_0").unwrap();
    let (min, _) = uv::bounds(&before, attribute, &islands[0]);
    let (other_min, _) = uv::bounds(&before, attribute, &islands[1]);

    document
        .run(
            "uv.translate",
            &json!({"mesh": pack(mesh), "faces": islands[0], "offset": [0.25, 0.5]}),
        )
        .unwrap();
    let after = edit::editable(document.store(), mesh).unwrap();
    let attribute = after.form.attribute("TEXCOORD_0").unwrap();
    let (moved, _) = uv::bounds(&after.form, attribute, &islands[0]);
    assert!((moved[0] - min[0] - 0.25).abs() < 1e-5 && (moved[1] - min[1] - 0.5).abs() < 1e-5);
    assert_eq!(uv::bounds(&after.form, attribute, &islands[1]).0, other_min);

    document.undo();
    let undone = polygons(&document, mesh);
    let attribute = undone.attribute("TEXCOORD_0").unwrap();
    assert_eq!(uv::bounds(&undone, attribute, &islands[0]).0, min);
}

#[test]
fn packing_makes_a_new_set_and_rebakes_the_texture_onto_it() {
    let mut document = duck();
    let mesh = mesh(&document);
    let textures = mishmesh_runtime::uv::mesh_textures(document.store(), mesh);
    assert_eq!(textures.len(), 1, "{textures:?}");
    let material = textures[0].material;
    let old_texture = textures[0].texture;
    let islands = uv::islands(&polygons(&document, mesh), "TEXCOORD_0").len();

    document
        .run("uv.pack", &json!({"mesh": pack(mesh), "size": 256}))
        .unwrap();
    let read = document.store();
    let form = &edit::editable(read, mesh).unwrap().form;
    assert_eq!(uv::sets(form), vec![0, 1]);
    assert_eq!(uv::islands(form, "TEXCOORD_1").len(), islands);
    // Every packed UV lies in the unit square.
    let packed = form.attribute("TEXCOORD_1").unwrap();
    for face in form.faces() {
        for corner in form.face_corners(face) {
            let [u, v] = uv::corner_uv(form, packed, corner);
            assert!(
                (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v),
                "{u} {v}"
            );
        }
    }
    // The material reads a new texture through the new set, a 256² PNG.
    let reference = read
        .get(doc::Material::BASE_COLOR_TEXTURE, material)
        .unwrap()
        .clone()
        .unwrap();
    assert_eq!(reference.tex_coord, 1);
    assert_ne!(reference.texture, old_texture);
    let image = read
        .get(doc::Texture::SOURCE, reference.texture)
        .unwrap()
        .unwrap();
    let data = read.get(doc::Image::DATA, image).unwrap();
    let baked = image::load_from_memory(data).unwrap();
    assert_eq!((baked.width(), baked.height()), (256, 256));
    // The derived primitive carries both sets.
    let primitive = read
        .rows_by_ordered(doc::Primitive::MESH, mesh, doc::Primitive::ORDER)
        .into_iter()
        .next()
        .unwrap();
    let attributes = read.get(doc::Primitive::ATTRIBUTES, primitive).unwrap();
    assert!(attributes.iter().any(|(name, _)| name == "TEXCOORD_1"));

    // One undo step puts it all back.
    document.undo();
    let read = document.store();
    assert_eq!(uv::sets(&polygons(&document, mesh)), vec![0]);
    let reference = read
        .get(doc::Material::BASE_COLOR_TEXTURE, material)
        .unwrap()
        .clone()
        .unwrap();
    assert_eq!((reference.texture, reference.tex_coord), (old_texture, 0));
}

#[test]
fn duplicating_packing_and_baking_lay_out_a_new_set() {
    let mut document = duck();
    let mesh = mesh(&document);
    let material = mishmesh_runtime::uv::mesh_textures(document.store(), mesh)[0].material;
    let original = document
        .store()
        .get(doc::Material::BASE_COLOR_TEXTURE, material)
        .unwrap()
        .clone()
        .unwrap();
    document
        .run("uv.duplicate", &json!({"mesh": pack(mesh), "set": 0}))
        .unwrap();
    assert_eq!(uv::sets(&polygons(&document, mesh)), vec![0, 1]);
    document
        .run("uv.pack_islands", &json!({"mesh": pack(mesh), "set": 1}))
        .unwrap();
    let form = polygons(&document, mesh);
    let packed = form.attribute("TEXCOORD_1").unwrap();
    for face in form.faces() {
        for corner in form.face_corners(face) {
            let [u, v] = uv::corner_uv(&form, packed, corner);
            assert!((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v));
        }
    }
    // The plan lists the duck's one texture info, reading set 0, with nothing shared.
    let plan = mishmesh_runtime::bake::bake_plan(document.store(), mesh, 1);
    assert_eq!(plan["sets"], json!([0, 1]));
    assert_eq!(plan["infos"].as_array().unwrap().len(), 1);
    assert_eq!(plan["infos"][0]["set"], 0);
    assert!(plan["conflicts"].as_array().unwrap().is_empty());
    let preview =
        mishmesh_runtime::bake::bake_preview(document.store(), mesh, 0, 1, material, 0, 64)
            .unwrap();
    assert_eq!(preview.len(), 64 * 64 * 4);
    document
        .run(
            "uv.bake",
            &json!({"mesh": pack(mesh), "from": 0, "to": 1, "size": 128,
                    "infos": [{"material": pack(material).to_string(), "slot": 0, "bake": true}]}),
        )
        .unwrap();
    let baked = document
        .store()
        .get(doc::Material::BASE_COLOR_TEXTURE, material)
        .unwrap()
        .clone()
        .unwrap();
    assert_eq!(baked.tex_coord, 1);
    assert_ne!(baked.texture, original.texture);
    let image = document
        .store()
        .get(doc::Texture::SOURCE, baked.texture)
        .unwrap()
        .unwrap();
    let pixels =
        image::load_from_memory(document.store().get(doc::Image::DATA, image).unwrap()).unwrap();
    assert_eq!((pixels.width(), pixels.height()), (128, 128));
    assert!(
        document
            .run(
                "uv.bake",
                &json!({"mesh": pack(mesh), "from": 0, "to": 5, "infos": []})
            )
            .is_err(),
        "no such set"
    );
}

/// Two meshes of one triangle each, with one UV set, sharing a material whose base colour
/// texture has no image.
fn shared() -> Document {
    let floats: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 1.]
        .iter()
        .flat_map(|f| f.to_le_bytes())
        .collect();
    let gltf = json!({
        "asset": { "version": "2.0" },
        "scenes": [{ "nodes": [0, 1] }],
        "nodes": [{ "name": "A", "mesh": 0 }, { "name": "B", "mesh": 1 }],
        "meshes": [
            { "name": "A", "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 0 }] },
            { "name": "B", "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 0 }] }
        ],
        "materials": [{ "name": "Shared", "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }],
        "textures": [{ "name": "Plain" }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2" }
        ],
        "bufferViews": [
            { "buffer": 0, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 36, "byteLength": 24 }
        ],
        "buffers": [{ "byteLength": 60, "uri": "data.bin" }]
    });
    Document::open(gltf.to_string().as_bytes(), &mut |_| Ok(floats.clone())).unwrap()
}

#[test]
fn a_material_shared_with_meshes_without_the_set_is_copied_first() {
    let mut document = shared();
    let store = document.store();
    let meshes: Vec<_> = store.rows::<doc::Mesh>().collect();
    let (a, b) = (meshes[0], meshes[1]);
    let material = store.rows::<doc::Material>().next().unwrap();
    document
        .run("uv.duplicate", &json!({"mesh": pack(a), "set": 0}))
        .unwrap();
    let plan = mishmesh_runtime::bake::bake_plan(document.store(), a, 1);
    assert_eq!(plan["conflicts"][0]["meshes"], json!(["B"]), "{plan:#}");
    // Only pointing the texture info at the new set: nothing to bake.
    document
        .run(
            "uv.bake",
            &json!({"mesh": pack(a), "from": 0, "to": 1,
                    "infos": [{"material": pack(material).to_string(), "slot": 0, "bake": false}]}),
        )
        .unwrap();
    let read = document.store();
    let own = edit::editable(read, a).unwrap().slots[0].material.unwrap();
    assert_ne!(own, material, "A has its own copy");
    let tex_coord = |m| {
        read.get(doc::Material::BASE_COLOR_TEXTURE, m)
            .unwrap()
            .clone()
            .unwrap()
            .tex_coord
    };
    assert_eq!(tex_coord(own), 1);
    assert_eq!(tex_coord(material), 0, "B's material still reads set 0");
    assert_eq!(
        read.rows_by_ordered(doc::Primitive::MESH, b, doc::Primitive::ORDER)
            .into_iter()
            .filter_map(|p| read
                .get(doc::Primitive::MATERIAL, p)
                .ok()
                .copied()
                .flatten())
            .collect::<Vec<_>>(),
        vec![material]
    );
}
