//! The inspector's view model and its commands (ADR-0020).

use mishmesh_document as doc;
use mishmesh_runtime::inspector::inspect;
use mishmesh_runtime::{Document, pack};
use mishmesh_store::Read;
use serde_json::{Value, json};

/// Two nodes sharing a mesh (one triangle) with a clearcoated material, the first also placing a
/// light.
fn document() -> Document {
    let positions: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .iter()
        .flat_map(|f| f.to_le_bytes())
        .collect();
    let json = json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_lights_punctual", "KHR_materials_clearcoat"],
        "extensions": { "KHR_lights_punctual": { "lights": [{ "type": "point", "intensity": 5 }] } },
        "scenes": [{ "nodes": [0, 1] }],
        "nodes": [
            { "name": "A", "mesh": 0, "extensions": { "KHR_lights_punctual": { "light": 0 } } },
            { "name": "B", "mesh": 0 }
        ],
        "meshes": [{ "name": "Tri", "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] }],
        "materials": [
            { "name": "Coat", "extensions": { "KHR_materials_clearcoat": { "clearcoatFactor": 0.5 } } },
            { "name": "Plain" }
        ],
        "textures": [{ "name": "Grain" }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                        "min": [0, 0, 0], "max": [1, 1, 0] }],
        "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
        "buffers": [{ "byteLength": 36, "uri": "tri.bin" }]
    });
    Document::open(json.to_string().as_bytes(), &mut |_| Ok(positions.clone())).unwrap()
}

fn section<'a>(sections: &'a Value, table: &str) -> &'a Value {
    sections
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["table"] == table)
        .unwrap_or_else(|| panic!("no {table} section in {sections:#}"))
}

#[test]
fn a_node_shows_itself_its_components_and_what_is_attached() {
    let document = document();
    let store = document.store();
    let a = store.rows::<doc::Node>().next().unwrap();
    let sections = inspect(store, "Node", pack(a));
    let node = section(&sections, "Node");
    assert_eq!(node["kind"], "self");
    assert_eq!(node["title"], "Node “A”");
    let columns: Vec<&str> = node["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["column"].as_str().unwrap())
        .collect();
    assert!(columns.contains(&"translation") && !columns.contains(&"parent"));
    // The shared mesh, with its user count and the column that uses it.
    let mesh = section(&sections, "Mesh");
    assert_eq!(
        (mesh["kind"].as_str(), mesh["users"].as_u64()),
        (Some("component"), Some(2))
    );
    assert_eq!(mesh["user"]["column"], "mesh");
    // The mesh's primitive, under it, with its material chosen there.
    let primitive = section(&sections, "Primitive");
    assert_eq!(
        (primitive["kind"].as_str(), primitive["title"].as_str()),
        (Some("attached"), Some("Primitive 0"))
    );
    assert_eq!(primitive["parent"]["table"], "Mesh");
    assert_eq!(primitive["parent"]["row"], mesh["row"]);
    let material = primitive["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["column"] == "material")
        .unwrap();
    assert_eq!(material["value"]["$table"], "Material");
    // The light, through the link table.
    let light = section(&sections, "Light");
    assert_eq!(light["link"]["table"], "NodeLight");
    let kind = light["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["column"] == "kind")
        .unwrap();
    assert_eq!(kind["options"], json!(["Directional", "Point", "Spot"]));
    // Hints say how values show: the light's colour as a colour.
    let color = light["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["column"] == "color")
        .unwrap();
    assert_eq!(color["hints"], json!({ "": "color" }));
    // Node flags it doesn't have can be added.
    let addable: Vec<&str> = node["addable"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["table"].as_str().unwrap())
        .collect();
    assert!(addable.contains(&"NodeVisibility"), "{addable:?}");
    assert!(
        !addable.contains(&"NodeLight"),
        "links aren't added this way"
    );
}

#[test]
fn a_material_is_edited_with_its_extensions() {
    let mut document = document();
    let material = document.store().rows::<doc::Material>().next().unwrap();
    let sections = inspect(document.store(), "Material", pack(material));
    let coat = section(&sections, "MaterialClearcoat");
    assert_eq!(coat["kind"], "attached");
    assert_eq!(section(&sections, "Material")["users"], 1, "one primitive");
    let addable = &section(&sections, "Material")["addable"];
    assert!(
        addable
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["table"] == "MaterialSheen"),
        "{addable}"
    );

    document
        .run(
            "object.add_component",
            &json!({ "table": "MaterialSheen", "owner": pack(material).to_string() }),
        )
        .unwrap();
    assert_eq!(document.store().count::<doc::MaterialSheen>(), 1);
    assert!(
        document
            .run(
                "object.add_component",
                &json!({ "table": "MaterialSheen", "owner": pack(material).to_string() }),
            )
            .is_err(),
        "only once"
    );
    let sheen = document
        .store()
        .rows::<doc::MaterialSheen>()
        .next()
        .unwrap();
    document
        .run(
            "object.remove_component",
            &json!({ "table": "MaterialSheen", "row": pack(sheen).to_string() }),
        )
        .unwrap();
    assert_eq!(document.store().count::<doc::MaterialSheen>(), 0);
    assert!(document.undo());
    assert_eq!(document.store().count::<doc::MaterialSheen>(), 1);
}

#[test]
fn make_single_user_copies_a_shared_component_with_what_is_attached() {
    let mut document = document();
    let nodes: Vec<_> = document.store().rows::<doc::Node>().collect();
    let mesh = document
        .store()
        .get(doc::Node::MESH, nodes[1])
        .unwrap()
        .unwrap();
    document
        .run(
            "object.make_single_user",
            &json!({
                "table": "Mesh", "row": pack(mesh).to_string(),
                "user": { "table": "Node", "row": pack(nodes[1]).to_string(), "column": "mesh" }
            }),
        )
        .unwrap();
    let store = document.store();
    let own = store.get(doc::Node::MESH, nodes[1]).unwrap().unwrap();
    assert_ne!(own, mesh);
    assert_eq!(store.get(doc::Node::MESH, nodes[0]).unwrap().unwrap(), mesh);
    assert_eq!(
        store.count::<doc::Primitive>(),
        2,
        "the primitive came along"
    );
    assert_eq!(store.rows_by(doc::Primitive::MESH, own).count(), 1);
    assert_eq!(
        store.get(doc::Mesh::NAME, own).unwrap().as_deref(),
        Some("Tri")
    );

    // A material's extensions come along with it.
    let primitive = store.rows_by(doc::Primitive::MESH, own).next().unwrap();
    let material = store
        .get(doc::Primitive::MATERIAL, primitive)
        .unwrap()
        .unwrap();
    document
        .run(
            "object.make_single_user",
            &json!({
                "table": "Material", "row": pack(material).to_string(),
                "user": { "table": "Primitive", "row": pack(primitive).to_string(), "column": "material" }
            }),
        )
        .unwrap();
    assert_eq!(document.store().count::<doc::MaterialClearcoat>(), 2);
    assert!(document.undo());
    assert_eq!(document.store().count::<doc::MaterialClearcoat>(), 1);
}

#[test]
fn the_outliner_lists_components_and_marks_the_default_scene() {
    let mut document = document();
    let rows = document.outliner();
    let components: Vec<(u32, &str)> = rows
        .iter()
        .filter(|r| r.kind == mishmesh_runtime::OutlinerKind::Component)
        .map(|r| (r.depth, r.label.as_str()))
        .collect();
    assert_eq!(
        components,
        [
            (2, "Mesh “Tri” ×2"),
            (3, "Primitive 0"),
            (4, "Material “Coat”"),
            (2, "Light"),
            (2, "Mesh “Tri” ×2"),
            (3, "Primitive 0"),
            (4, "Material “Coat”"),
        ],
        "each node's mesh (shared) with its primitive and material, and the first one's light"
    );
    assert!(rows.iter().enumerate().all(|(i, r)| r.position == i as u32));
    let mesh_row = rows
        .iter()
        .find(|r| r.kind == mishmesh_runtime::OutlinerKind::Component)
        .unwrap();
    assert_eq!(mesh_row.table, "Mesh");
    assert!(
        !inspect(document.store(), "Mesh", mesh_row.row)
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!rows[0].default_scene, "the file names no default scene");
    let scene = document.store().rows::<doc::Scene>().next().unwrap();
    document
        .run(
            "scene.set_default",
            &json!({ "scene": pack(scene).to_string() }),
        )
        .unwrap();
    assert!(document.update().outliner);
    assert!(document.outliner()[0].default_scene);
}

#[test]
fn fields_say_how_they_are_shown() {
    let document = document();
    let store = document.store();
    let material = store.rows::<doc::Material>().next().unwrap();
    let sections = inspect(store, "Material", pack(material));
    let fields = section(&sections, "Material")["fields"]
        .as_array()
        .unwrap()
        .clone();
    let field = |column: &str| {
        fields
            .iter()
            .find(|f| f["column"] == column)
            .unwrap_or_else(|| panic!("no {column}"))
            .clone()
    };
    assert_eq!(field("base_color_factor")["hints"], json!({ "": "color" }));
    assert_eq!(field("emissive_factor")["hints"], json!({ "": "color" }));
    assert_eq!(
        field("alpha_mode")["options"],
        json!(["Opaque", "Mask", "Blend"])
    );
    // Texture references: their UV sets are indices and their rotation an angle.
    assert_eq!(
        field("base_color_texture")["hints"],
        json!({ "tex_coord": "index", "transform.rotation": "angle", "transform.tex_coord": "index" })
    );
    assert!(field("metallic_factor").get("hints").is_none());
    // Raw JSON (extras, unknown extensions) isn't a field, wherever it sits.
    assert!(
        fields
            .iter()
            .all(|f| !f["column"].as_str().unwrap().ends_with("extras"))
    );
}

#[test]
fn references_are_chosen_from_their_tables() {
    use mishmesh_runtime::inspector::rows;
    let mut document = document();
    let store = document.store();
    let mesh = store.rows::<doc::Mesh>().next().unwrap();
    let primitive = store.rows::<doc::Primitive>().next().unwrap();
    let coat = store.rows::<doc::Material>().next().unwrap();
    let plain = store.rows::<doc::Material>().nth(1).unwrap();
    let sections = inspect(store, "Mesh", pack(mesh));
    let material = section(&sections, "Primitive")["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["column"] == "material")
        .unwrap()
        .clone();
    assert_eq!(
        (
            &material["editable"],
            &material["nullable"],
            &material["references"]
        ),
        (&json!(true), &json!(true), &json!("Material"))
    );
    let titles: Vec<Value> = rows(store, "Material")
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["title"].clone())
        .collect();
    assert_eq!(titles, [json!("Coat"), json!("Plain")]);

    let set = |document: &mut Document, value: Value| {
        document.run(
            "table.set",
            &json!({ "table": "Primitive", "row": pack(primitive), "column": "material", "value": value }),
        )
    };
    set(
        &mut document,
        json!({ "$table": "Material", "$id": pack(plain) }),
    )
    .unwrap();
    assert_eq!(
        *document
            .store()
            .get(doc::Primitive::MATERIAL, primitive)
            .unwrap(),
        Some(plain)
    );
    set(&mut document, Value::Null).unwrap();
    assert_eq!(
        *document
            .store()
            .get(doc::Primitive::MATERIAL, primitive)
            .unwrap(),
        None
    );
    // A handle to a row that doesn't exist is refused.
    let gone = pack(coat) ^ 1;
    assert!(set(&mut document, json!({ "$table": "Material", "$id": gone })).is_err());

    // A texture slot takes a texture.
    let texture = document.store().rows::<doc::Texture>().next().unwrap();
    let sections = inspect(document.store(), "Material", pack(coat));
    let slot = section(&sections, "Material")["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["column"] == "base_color_texture")
        .unwrap()
        .clone();
    assert_eq!(slot["texture_slot"], json!(true));
    document
        .run(
            "table.set",
            &json!({ "table": "Material", "row": pack(coat), "column": "base_color_texture",
                     "value": { "texture": { "$table": "Texture", "$id": pack(texture) } } }),
        )
        .unwrap();
    let slot = document
        .store()
        .get(doc::Material::BASE_COLOR_TEXTURE, coat)
        .unwrap();
    assert_eq!(slot.as_ref().map(|t| t.texture), Some(texture));
    // Adding a transform: an empty one is the identity.
    document
        .run(
            "table.set",
            &json!({ "table": "Material", "row": pack(coat), "column": "base_color_texture",
                     "value": { "texture": { "$table": "Texture", "$id": pack(texture) },
                                "tex_coord": 0, "transform": {} } }),
        )
        .unwrap();
    let slot = document
        .store()
        .get(doc::Material::BASE_COLOR_TEXTURE, coat)
        .unwrap();
    assert_eq!(
        slot.as_ref().and_then(|t| t.transform),
        Some(doc::TextureTransform::default())
    );
}

/// A 1×1 orange PNG.
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP438AAAAQBAYDFKhhdAAAAAElFTkSuQmCC";

#[test]
fn new_objects_are_made_and_assigned_in_one_step() {
    let mut document = document();
    let store = document.store();
    let primitive = store.rows::<doc::Primitive>().next().unwrap();
    let plain = store.rows::<doc::Material>().nth(1).unwrap();
    let materials = store.count::<doc::Material>();

    // A material for the primitive: made, named, assigned, and undone as one.
    document
        .run(
            "object.new",
            &json!({ "table": "Material",
                     "assign": { "table": "Primitive", "row": pack(primitive), "column": "material" } }),
        )
        .unwrap();
    let store = document.store();
    let made = store
        .get(doc::Primitive::MATERIAL, primitive)
        .unwrap()
        .unwrap();
    assert_eq!(
        store.get(doc::Material::NAME, made).unwrap().as_deref(),
        Some("Material")
    );
    assert_eq!(document.undo_label(), Some("New Object"));
    document
        .run("object.new", &json!({ "table": "Material" }))
        .unwrap();
    let names: Vec<Option<String>> = document
        .store()
        .rows::<doc::Material>()
        .map(|m| {
            document
                .store()
                .get(doc::Material::NAME, m)
                .unwrap()
                .clone()
        })
        .collect();
    assert_eq!(
        names.last().unwrap().as_deref(),
        Some("Material 2"),
        "names stay apart"
    );
    document.undo();
    document.undo();
    assert_eq!(document.store().count::<doc::Material>(), materials);
    assert_ne!(
        *document
            .store()
            .get(doc::Primitive::MATERIAL, primitive)
            .unwrap(),
        Some(made)
    );

    // A texture from an image, into an empty slot.
    let slot = json!({ "table": "Material", "row": pack(plain), "column": "base_color_texture",
                       "path": ["texture"] });
    document
        .run(
            "object.new",
            &json!({ "table": "Texture", "image": { "data": PNG, "name": "orange" }, "assign": slot }),
        )
        .unwrap();
    let store = document.store();
    let texture = store
        .get(doc::Material::BASE_COLOR_TEXTURE, plain)
        .unwrap()
        .as_ref()
        .map(|t| t.texture)
        .expect("the slot holds the texture");
    assert_eq!(
        store.get(doc::Texture::NAME, texture).unwrap().as_deref(),
        Some("orange")
    );
    let image = store.get(doc::Texture::SOURCE, texture).unwrap().unwrap();
    assert_eq!(
        store.get(doc::Image::MIME_TYPE, image).unwrap().as_deref(),
        Some("image/png")
    );
    // It saves embedded and comes back.
    let reopened = Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap();
    let images = reopened.store().rows::<doc::Image>().count();
    assert_eq!(images, 1);
    assert!(
        document
            .run(
                "object.new",
                &json!({ "table": "Texture", "image": { "data": "AAAA" } })
            )
            .is_err(),
        "only PNG and JPEG images"
    );
    assert!(
        document
            .run("object.new", &json!({ "table": "Mesh" }))
            .is_err()
    );
}

#[test]
fn nodes_are_given_new_cameras_and_lights() {
    let mut document = document();
    let b = document.store().rows::<doc::Node>().nth(1).unwrap();
    let sections = inspect(document.store(), "Node", pack(b));
    let addable = section(&sections, "Node")["addable"]
        .as_array()
        .unwrap()
        .clone();
    let offer = |table: &str| {
        addable
            .iter()
            .find(|a| a["table"] == table && a.get("new").is_some())
            .unwrap_or_else(|| panic!("no new {table} in {addable:?}"))
            .clone()
    };
    // Running what the inspector offers, as the frontend does.
    for table in ["Camera", "Light"] {
        let mut args = offer(table)["new"].clone();
        args["table"] = json!(table);
        document.run("object.new", &args).unwrap();
    }
    let store = document.store();
    assert!(store.get(doc::Node::CAMERA, b).unwrap().is_some());
    assert_eq!(store.rows_by(doc::NodeLight::NODE, b).count(), 1);
    let sections = inspect(store, "Node", pack(b));
    assert!(
        section(&sections, "Node")["addable"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a.get("new").is_none()),
        "nothing more to make once it has both"
    );
    let again = json!({ "table": "Light", "link": { "table": "NodeLight", "owner": pack(b) } });
    assert!(
        document.run("object.new", &again).is_err(),
        "one light per node"
    );
}

#[test]
fn a_cameras_projection_offers_its_type_and_optional_numbers() {
    let mut document = document();
    let node = document.store().rows::<doc::Node>().next().unwrap();
    document
        .run(
            "object.new",
            &json!({"table": "Camera", "assign": {"table": "Node", "row": pack(node), "column": "camera"}}),
        )
        .unwrap();
    let camera = document.store().rows::<doc::Camera>().next().unwrap();
    let projection = |document: &Document| -> Value {
        section(&inspect(document.store(), "Camera", pack(camera)), "Camera")["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["column"] == "projection")
            .unwrap()
            .clone()
    };
    let field = projection(&document);
    assert_eq!(
        field["choices"]["type"],
        json!(["perspective", "orthographic"])
    );
    assert_eq!(field["hints"]["aspect_ratio"], "optional");
    assert_eq!(field["hints"]["zfar"], "optional");
    assert_eq!(field["hints"]["yfov"], "angle");

    // Setting an aspect ratio, as its checkbox does: the value with that field filled in.
    let mut value = field["value"].clone();
    value["aspect_ratio"] = json!(1.5);
    let set = |value: &Value| json!({"table": "Camera", "row": pack(camera).to_string(), "column": "projection", "value": value});
    document.run("table.set", &set(&value)).unwrap();
    assert_eq!(projection(&document)["value"]["aspect_ratio"], 1.5);

    // Switching the type keeps what carries over and fills in the rest.
    value["type"] = json!("orthographic");
    value["znear"] = json!(0.5);
    document.run("table.set", &set(&value)).unwrap();
    assert_eq!(
        *document
            .store()
            .get(doc::Camera::PROJECTION, camera)
            .unwrap(),
        doc::Projection::Orthographic {
            xmag: 1.0,
            ymag: 1.0,
            zfar: 100.0,
            znear: 0.5
        }
    );
}

#[test]
fn components_are_removed_from_a_node() {
    let mut document = document();
    let a = document.store().rows::<doc::Node>().next().unwrap();
    let sections = inspect(document.store(), "Node", pack(a));
    // What the inspector's remove buttons run: a used component is let go of through the column
    // that uses it, a linked one by deleting its link. The objects stay in the file.
    let mesh = section(&sections, "Mesh");
    let user = &mesh["user"];
    document
        .run(
            "table.set",
            &json!({ "table": user["table"], "row": user["row"].as_u64().unwrap().to_string(),
                     "column": user["column"], "value": null }),
        )
        .unwrap();
    let light = section(&sections, "Light");
    let link = &light["link"];
    document
        .run(
            "object.remove_component",
            &json!({ "table": link["table"], "row": link["row"].as_u64().unwrap().to_string() }),
        )
        .unwrap();
    let store = document.store();
    assert!(store.get(doc::Node::MESH, a).unwrap().is_none());
    assert_eq!(store.rows_by(doc::NodeLight::NODE, a).count(), 0);
    assert_eq!(store.rows::<doc::Mesh>().count(), 1, "the mesh stays");
    assert_eq!(store.rows::<doc::Light>().count(), 1, "the light stays");
    let sections = inspect(store, "Node", pack(a));
    assert!(
        sections
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["table"] != "Mesh" && s["table"] != "Light")
    );
}

#[test]
fn objects_dropped_on_the_scene_dress_nodes_or_become_them() {
    let mut document = document();
    let store = document.store();
    let a = store.rows::<doc::Node>().next().unwrap();
    let find = |table: &str, name: &str| -> u64 {
        mishmesh_runtime::inspector::rows(document.store(), table)
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["title"] == name)
            .unwrap()["row"]
            .as_u64()
            .unwrap()
    };
    let (plain, grain, tri) = (
        find("Material", "Plain"),
        find("Texture", "Grain"),
        find("Mesh", "Tri"),
    );
    let primitive = document.store().rows::<doc::Primitive>().next().unwrap();
    let material_of = |document: &Document| {
        document
            .store()
            .get(doc::Primitive::MATERIAL, primitive)
            .unwrap()
            .map(pack)
    };
    let coat = material_of(&document).unwrap();

    // A material onto a node: its mesh's primitives use it, in one undo step.
    document
        .run(
            "object.drop",
            &json!({ "table": "Material", "row": plain.to_string(), "node": pack(a).to_string() }),
        )
        .unwrap();
    assert_eq!(material_of(&document), Some(plain));
    document.undo();
    assert_eq!(material_of(&document), Some(coat));

    // A texture onto a node: the base colour of the materials its mesh uses.
    document
        .run(
            "object.drop",
            &json!({ "table": "Texture", "row": grain.to_string(), "node": pack(a).to_string() }),
        )
        .unwrap();
    let coat_handle = document.store().rows::<doc::Material>().next().unwrap();
    let slot = document
        .store()
        .get(doc::Material::BASE_COLOR_TEXTURE, coat_handle)
        .unwrap()
        .clone()
        .expect("a base colour texture");
    assert_eq!(pack(slot.texture), grain);

    // A mesh where it's dropped: a new node holding it, there, selected.
    let nodes = document.store().rows::<doc::Node>().count();
    document
        .run(
            "object.drop",
            &json!({ "table": "Mesh", "row": tri.to_string(), "at": [1.0, 2.0, 3.0] }),
        )
        .unwrap();
    let store = document.store();
    assert_eq!(store.rows::<doc::Node>().count(), nodes + 1);
    let added = *document.selection().last().unwrap();
    assert_eq!(
        *store.get(doc::Node::TRANSLATION, added).unwrap(),
        [1.0, 2.0, 3.0]
    );
    assert_eq!(
        store.get(doc::Node::MESH, added).unwrap().map(pack),
        Some(tri)
    );
    assert_eq!(
        store.get(doc::Node::NAME, added).unwrap().as_deref(),
        Some("Tri")
    );

    // Attached to a node (dropped on it in the outliner): the node holds the mesh, no new node.
    let nodes = document.store().rows::<doc::Node>().count();
    document
        .run(
            "object.drop",
            &json!({ "table": "Mesh", "row": tri.to_string(), "node": pack(a).to_string(), "attach": true }),
        )
        .unwrap();
    assert_eq!(document.store().rows::<doc::Node>().count(), nodes);
    assert_eq!(
        document.store().get(doc::Node::MESH, a).unwrap().map(pack),
        Some(tri)
    );

    // A material dropped on nothing is refused.
    assert!(
        document
            .run(
                "object.drop",
                &json!({ "table": "Material", "row": plain.to_string() })
            )
            .is_err()
    );
}

#[test]
fn nodes_meshes_and_the_document_offer_everything_they_can_get() {
    let mut document = document();
    let store = document.store();
    let a = store.rows::<doc::Node>().next().unwrap();
    let mesh = store.rows::<doc::Mesh>().next().unwrap();
    let asset = store.rows::<doc::Asset>().next().unwrap();
    let tables = |sections: &Value, table: &str| -> Vec<String> {
        section(sections, table)["addable"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["table"].as_str().unwrap().to_owned())
            .collect()
    };
    // A node without a camera can get a new one, assigned to it.
    let node = inspect(store, "Node", pack(a));
    assert!(tables(&node, "Node").contains(&"Camera".to_owned()));
    let camera = section(&node, "Node")["addable"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["table"] == "Camera")
        .unwrap()
        .clone();
    let mut args = camera["new"].clone();
    args["table"] = json!("Camera");
    document.run("object.new", &args).unwrap();
    assert!(
        document
            .store()
            .get(doc::Node::CAMERA, a)
            .unwrap()
            .is_some()
    );
    assert!(
        !tables(&inspect(document.store(), "Node", pack(a)), "Node").contains(&"Camera".to_owned())
    );
    // A mesh maps its primitives to material variants in its Material Variants section.
    let mesh_sections = inspect(document.store(), "Mesh", pack(mesh));
    assert!(!tables(&mesh_sections, "Mesh").contains(&"VariantMapping".to_owned()));
    assert!(
        mesh_sections
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["kind"] == "variants")
    );
    // The document can get new material variants.
    assert!(
        tables(&inspect(document.store(), "Asset", pack(asset)), "Asset")
            .contains(&"MaterialVariant".to_owned())
    );
    document
        .run("object.new", &json!({"table": "MaterialVariant"}))
        .unwrap();
    assert_eq!(document.store().rows::<doc::MaterialVariant>().count(), 1);
}

#[test]
fn a_mesh_maps_its_primitives_to_materials_per_variant() {
    let mut document = document();
    let mesh = document.store().rows::<doc::Mesh>().next().unwrap();
    document
        .run(
            "object.new",
            &json!({"table": "MaterialVariant", "name": "Red"}),
        )
        .unwrap();
    document
        .run(
            "object.new",
            &json!({"table": "Material", "name": "Red Paint"}),
        )
        .unwrap();
    let variant = document
        .store()
        .rows::<doc::MaterialVariant>()
        .next()
        .unwrap();
    let red = document
        .store()
        .rows::<doc::Material>()
        .find(|&m| {
            document
                .store()
                .get(doc::Material::NAME, m)
                .unwrap()
                .as_deref()
                == Some("Red Paint")
        })
        .unwrap();
    let variants = |document: &Document| -> Value {
        inspect(document.store(), "Mesh", pack(mesh))
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["kind"] == "variants")
            .unwrap()
            .clone()
    };
    let before = variants(&document);
    assert_eq!(before["variants"][0]["name"], "Red");
    assert_eq!(before["variants"][0]["materials"][0], Value::Null);
    assert!(!before["primitives"].as_array().unwrap().is_empty());

    let map = |material: Value| {
        json!({"mesh": pack(mesh).to_string(), "primitive": 0,
               "variant": pack(variant).to_string(), "material": material})
    };
    document
        .run("variant.map", &map(json!(pack(red).to_string())))
        .unwrap();
    assert_eq!(
        variants(&document)["variants"][0]["materials"][0]["$id"],
        json!(pack(red))
    );
    assert_eq!(
        doc::variant_material(document.store(), mesh, 0, variant),
        Some(red)
    );
    // Mapping again replaces the mapping; null removes it.
    document
        .run("variant.map", &map(json!(pack(red).to_string())))
        .unwrap();
    assert_eq!(document.store().rows::<doc::VariantMapping>().count(), 1);
    document.run("variant.map", &map(Value::Null)).unwrap();
    assert_eq!(document.store().rows::<doc::VariantMapping>().count(), 0);
    assert!(
        document
            .run(
                "variant.map",
                &json!({"mesh": pack(mesh).to_string(), "primitive": 99,
        "variant": pack(variant).to_string(), "material": Value::Null})
            )
            .is_err()
    );

    // Removing the variant takes its mappings with it, and stops showing it.
    document
        .run("variant.map", &map(json!(pack(red).to_string())))
        .unwrap();
    document
        .run(
            "variant.show",
            &json!({"variant": pack(variant).to_string()}),
        )
        .unwrap();
    document
        .run(
            "variant.remove",
            &json!({"variant": pack(variant).to_string()}),
        )
        .unwrap();
    assert!(!document.store().contains(variant));
    assert_eq!(document.store().rows::<doc::VariantMapping>().count(), 0);
    assert_eq!(
        mishmesh_runtime::variants::shown_variant(document.store()),
        None
    );
    assert!(
        variants(&document)["variants"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    document.undo();
    assert!(document.store().contains(variant));
    assert_eq!(document.store().rows::<doc::VariantMapping>().count(), 1);
}

#[test]
fn the_assets_list_scenes_and_node_trees_and_new_scenes_can_be_made() {
    let mut document = document();
    let collection = |document: &Document, table: &str| -> Vec<Value> {
        mishmesh_runtime::inspector::assets(document.store())
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["table"] == table)
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let scenes = collection(&document, "Scene");
    assert_eq!(scenes.len(), 1);
    document
        .run("object.new", &json!({"table": "Scene"}))
        .unwrap();
    let scenes = collection(&document, "Scene");
    assert_eq!(scenes.len(), 2);
    assert_eq!(scenes[1]["title"], "Scene");
    assert_eq!(scenes[1]["default"], false);

    // Each node after its parent, with how many children it has.
    let nodes = collection(&document, "Node");
    assert_eq!(nodes.len(), document.store().rows::<doc::Node>().count());
    for (index, node) in nodes.iter().enumerate() {
        if let Some(parent) = node["parent"].as_u64() {
            let at = nodes
                .iter()
                .position(|n| n["row"] == json!(parent))
                .unwrap();
            assert!(at < index);
        }
        let children = nodes.iter().filter(|n| n["parent"] == node["row"]).count();
        assert_eq!(node["children"], json!(children));
    }
}

#[test]
fn root_nodes_dropped_on_a_scene_become_its_roots() {
    let mut document = document();
    let a = document.store().rows::<doc::Node>().next().unwrap();
    document
        .run("object.new", &json!({"table": "Scene"}))
        .unwrap();
    let scene = document.store().rows::<doc::Scene>().nth(1).unwrap();
    let roots = |document: &Document| -> Vec<_> {
        document
            .store()
            .rows_by(doc::SceneRoot::SCENE, scene)
            .map(|root| *document.store().get(doc::SceneRoot::NODE, root).unwrap())
            .collect()
    };
    let drop =
        json!({"table": "Node", "row": pack(a).to_string(), "scene": pack(scene).to_string()});
    document.run("object.drop", &drop).unwrap();
    assert_eq!(roots(&document), vec![Some(a)]);
    assert_eq!(document.undo_label(), Some("Drop"));
    // Once per scene; children aren't roots.
    assert!(document.run("object.drop", &drop).is_err());
    // The drop selected the node, so a new node is its child.
    document.run("node.add", &json!({})).unwrap();
    let child = document
        .store()
        .rows::<doc::Node>()
        .find(|&n| *document.store().get(doc::Node::PARENT, n).unwrap() == Some(a))
        .unwrap();
    assert!(
        document
            .run(
                "object.drop",
                &json!({"table": "Node", "row": pack(child).to_string(),
                                         "scene": pack(scene).to_string()})
            )
            .is_err()
    );
}

#[test]
fn images_and_the_asset_choose_where_a_gltf_keeps_them() {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let json = json!({
        "asset": { "version": "2.0" },
        "images": [{ "uri": format!("data:image/png;base64,{}", mishmesh_gltf::base64_encode(&png)) }]
    });
    let document =
        Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
    let store = document.store();
    let options = |table: &str, row: u64, column: &str| {
        let sections = inspect(store, table, row);
        section(&sections, table)["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["column"] == column)
            .map(|f| (f["value"].clone(), f["options"].clone()))
            .unwrap_or_else(|| panic!("no {column}"))
    };
    let image = store.rows::<doc::Image>().next().unwrap();
    assert_eq!(
        options("Image", pack(image), "storage"),
        (json!("DataUri"), json!(["Buffer", "File", "DataUri"]))
    );
    let asset = store.rows::<doc::Asset>().next().unwrap();
    assert_eq!(
        options("Asset", pack(asset), "buffer_storage"),
        (json!("File"), json!(["File", "DataUri"]))
    );
}

#[test]
fn the_buffer_file_is_named_in_the_inspector_and_saved_there() {
    let mut document = Document::new();
    document.run("mesh.add_cube", &json!({})).unwrap();
    let asset = document
        .store()
        .rows::<mishmesh_document::Asset>()
        .next()
        .unwrap();
    // Unset, the field is still text to type into; emptying it unsets it again.
    let field = |document: &Document| {
        let sections = inspect(document.store(), "Asset", pack(asset));
        section(&sections, "Asset")["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["column"] == "buffer_uri")
            .cloned()
            .unwrap()
    };
    let unset = field(&document);
    assert_eq!(
        (unset["label"].as_str(), unset["text"].as_bool()),
        (Some("Buffer URI"), Some(true))
    );
    let set = |document: &mut Document, value: serde_json::Value| {
        document
            .run(
                "table.set",
                &json!({ "table": "Asset", "row": pack(asset), "column": "buffer_uri", "value": value }),
            )
            .unwrap();
    };
    set(&mut document, json!("data/geometry.bin"));
    assert_eq!(field(&document)["value"], "data/geometry.bin");

    let folder = std::env::temp_dir().join(format!("mishmesh-buffer-uri-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let path = folder.join("scene.gltf");
    mishmesh_runtime::files::save(&mut document, &path).unwrap();
    assert!(folder.join("data/geometry.bin").is_file());
    assert!(!folder.join("scene.bin").exists());
    let reopened = mishmesh_runtime::files::open(&path).unwrap();
    assert_eq!(reopened.store().count::<mishmesh_document::Mesh>(), 1);

    set(&mut document, serde_json::Value::Null);
    assert!(field(&document)["value"].is_null());
    std::fs::remove_dir_all(&folder).unwrap();
}
