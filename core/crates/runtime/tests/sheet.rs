//! The timeline's dope sheet (ADR-0025): rows and key edits.

use mishmesh_document as doc;
use mishmesh_runtime::{Document, pack, sheet::sheet};
use mishmesh_store::Read;
use serde_json::{Value, json};

/// Two nodes sharing one translation sampler (keys at 0, 1, 2 s); A also scales (0, 2 s).
fn document() -> Document {
    let floats: Vec<f32> = [
        vec![0.0, 1.0, 2.0],
        vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0],
        vec![0.0, 2.0],
        vec![1.0, 1.0, 1.0, 2.0, 2.0, 2.0],
    ]
    .concat();
    let bytes: Vec<u8> = floats.iter().flat_map(|f| f.to_le_bytes()).collect();
    let json = json!({
        "asset": { "version": "2.0" },
        "scenes": [{ "nodes": [0, 1] }],
        "nodes": [{ "name": "A" }, { "name": "B" }],
        "animations": [{
            "name": "Walk",
            "samplers": [
                { "input": 0, "output": 1 },
                { "input": 2, "output": 3, "interpolation": "STEP" }
            ],
            "channels": [
                { "sampler": 0, "target": { "node": 0, "path": "translation" } },
                { "sampler": 0, "target": { "node": 1, "path": "translation" } },
                { "sampler": 1, "target": { "node": 0, "path": "scale" } }
            ]
        }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "SCALAR", "min": [0], "max": [2] },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0], "max": [2] },
            { "bufferView": 3, "componentType": 5126, "count": 2, "type": "VEC3" }
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 12 },
            { "buffer": 0, "byteOffset": 12, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 48, "byteLength": 8 },
            { "buffer": 0, "byteOffset": 56, "byteLength": 24 }
        ],
        "buffers": [{ "byteLength": 80, "uri": "anim.bin" }]
    });
    let mut document =
        Document::open(json.to_string().as_bytes(), &mut |_| Ok(bytes.clone())).unwrap();
    let animation = document.store().rows::<doc::Animation>().next().unwrap();
    document
        .run(
            "playback.set_animation",
            &json!({ "animation": pack(animation).to_string() }),
        )
        .unwrap();
    document
}

fn rows(document: &Document, only_selected: bool) -> Vec<Value> {
    sheet(document.store(), only_selected)["rows"]
        .as_array()
        .unwrap()
        .clone()
}

fn channel(document: &Document, node: &str, label: &str) -> Value {
    let rows = rows(document, false);
    let at = rows
        .iter()
        .position(|r| r["kind"] == "target" && r["label"] == node)
        .unwrap();
    rows[at + 1..]
        .iter()
        .take_while(|r| r["kind"] == "channel")
        .find(|r| r["label"] == label)
        .unwrap()
        .clone()
}

fn key(channel: &Value, time: f32) -> Value {
    json!({ "channel": channel["channel"].as_u64().unwrap().to_string(), "time": time })
}

#[test]
fn the_sheet_lists_a_summary_targets_and_channels_with_their_keys() {
    let document = document();
    let rows = rows(&document, false);
    let labels: Vec<_> = rows.iter().map(|r| r["label"].as_str().unwrap()).collect();
    assert_eq!(
        labels,
        ["Summary", "A", "Translation", "Scale", "B", "Translation"]
    );
    assert_eq!(rows[0]["keys"], json!([0.0, 1.0, 2.0]));
    assert_eq!(rows[3]["keys"], json!([0.0, 2.0]));
    assert_eq!(rows[3]["interpolation"], "step");
    // The shared translation names who shares it.
    assert_eq!(rows[2]["shared"], json!(["B · Translation"]));
    assert!(rows[3].get("shared").is_none());
    // Only selected: nothing is selected yet.
    assert_eq!(
        sheet(document.store(), true)["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn moving_a_shared_channels_keys_gives_it_its_own_copy() {
    let mut document = document();
    let a = channel(&document, "A", "Translation");
    document
        .run(
            "anim.move_keys",
            &json!({ "keys": [key(&a, 1.0)], "offset": 0.5 }),
        )
        .unwrap();
    assert_eq!(
        channel(&document, "A", "Translation")["keys"],
        json!([0.0, 1.5, 2.0])
    );
    // B keeps its keys, and neither is shared any more.
    let b = channel(&document, "B", "Translation");
    assert_eq!(b["keys"], json!([0.0, 1.0, 2.0]));
    assert!(b.get("shared").is_none());
    assert_eq!(document.undo_label(), Some("Move Keys"));

    // Not before 0; a moved key replaces the one at its new time.
    let scale = channel(&document, "A", "Scale");
    document
        .run(
            "anim.move_keys",
            &json!({ "keys": [key(&scale, 2.0)], "offset": -5.0 }),
        )
        .unwrap();
    assert_eq!(channel(&document, "A", "Scale")["keys"], json!([0.0]));
}

#[test]
fn editing_every_channel_of_a_shared_sampler_alike_keeps_it_shared() {
    let mut document = document();
    let a = channel(&document, "A", "Translation");
    let b = channel(&document, "B", "Translation");
    document
        .run(
            "anim.delete_keys",
            &json!({ "keys": [key(&a, 1.0), key(&b, 1.0)] }),
        )
        .unwrap();
    let a = channel(&document, "A", "Translation");
    assert_eq!(a["keys"], json!([0.0, 2.0]));
    assert_eq!(a["shared"], json!(["B · Translation"]));
}

#[test]
fn deleting_every_key_removes_the_channel() {
    let mut document = document();
    let scale = channel(&document, "A", "Scale");
    document
        .run(
            "anim.delete_keys",
            &json!({ "keys": [key(&scale, 0.0), key(&scale, 2.0)] }),
        )
        .unwrap();
    let labels: Vec<_> = rows(&document, false)
        .iter()
        .map(|r| r["label"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(labels, ["Summary", "A", "Translation", "B", "Translation"]);
    assert_eq!(document.store().rows::<doc::AnimationSampler>().count(), 1);
}

#[test]
fn pasting_copies_keys_to_a_new_time() {
    let mut document = document();
    let scale = channel(&document, "A", "Scale");
    document
        .run(
            "anim.paste_keys",
            &json!({ "keys": [key(&scale, 0.0), key(&scale, 2.0)], "at": 3.0 }),
        )
        .unwrap();
    assert_eq!(
        channel(&document, "A", "Scale")["keys"],
        json!([0.0, 2.0, 3.0, 5.0])
    );
}

#[test]
fn interpolation_changes_per_channel_with_fitted_tangents() {
    let mut document = document();
    let scale = channel(&document, "A", "Scale");
    let id = scale["channel"].as_u64().unwrap().to_string();
    document
        .run(
            "anim.set_interpolation",
            &json!({ "channels": [id], "interpolation": "cubic" }),
        )
        .unwrap();
    let store = document.store();
    let sampler = store
        .rows::<doc::AnimationSampler>()
        .find(|&s| {
            *store.get(doc::AnimationSampler::INTERPOLATION, s).unwrap()
                == doc::Interpolation::CubicSpline
        })
        .unwrap();
    let output = store.get(doc::AnimationSampler::OUTPUT, sampler).unwrap();
    // Two keys of in-tangent, value, out-tangent: slope (2 - 1) / 2 s.
    assert_eq!(output.values.len(), 18);
    assert_eq!(output.values.get(0) as f32, 0.5);
    assert_eq!(output.values.get(3) as f32, 1.0);
    document
        .run(
            "anim.set_interpolation",
            &json!({ "channels": [id], "interpolation": "linear" }),
        )
        .unwrap();
    let store = document.store();
    let output = store.get(doc::AnimationSampler::OUTPUT, sampler).unwrap();
    assert_eq!(output.values.len(), 6);
    assert_eq!(output.values.get(3) as f32, 2.0);
}

#[test]
fn keys_are_shared_again_and_unshared() {
    let mut document = document();
    let a = channel(&document, "A", "Translation");
    let id = a["channel"].as_u64().unwrap().to_string();
    document
        .run("anim.unshare", &json!({ "channel": id }))
        .unwrap();
    assert!(
        channel(&document, "A", "Translation")
            .get("shared")
            .is_none()
    );
    let b = channel(&document, "B", "Translation");
    document
        .run(
            "anim.assign_sampler",
            &json!({ "channel": id,
            "sampler": b["sampler"].as_u64().unwrap().to_string() }),
        )
        .unwrap();
    assert_eq!(
        channel(&document, "A", "Translation")["shared"],
        json!(["B · Translation"])
    );
    // The copy it had is gone.
    assert_eq!(document.store().rows::<doc::AnimationSampler>().count(), 2);
}

#[test]
fn a_new_animation_becomes_the_active_one() {
    let mut document = document();
    document.run("anim.new", &json!({})).unwrap();
    let sheet = sheet(document.store(), false);
    assert_eq!(sheet["rows"].as_array().unwrap().len(), 1);
    assert_eq!(document.store().rows::<doc::Animation>().count(), 2);
}

#[test]
fn only_selected_lists_the_selected_nodes_and_what_is_inside_them() {
    let mut document = document();
    let a = document.store().rows::<doc::Node>().next().unwrap();
    document.select(&[a], mishmesh_runtime::SelectMode::Replace);
    let labels: Vec<_> = sheet(document.store(), true)["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["label"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(labels, ["Summary", "A", "Translation", "Scale"]);
}

/// A triangle node "Tri" with a material "Paint", and no animation.
fn dressed() -> Document {
    let positions: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .iter()
        .flat_map(|f| f.to_le_bytes())
        .collect();
    let json = json!({
        "asset": { "version": "2.0" },
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "Tri", "mesh": 0 }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] }],
        "materials": [{ "name": "Paint", "pbrMetallicRoughness": { "baseColorFactor": [1, 0, 0, 1] } }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                        "min": [0, 0, 0], "max": [1, 1, 0] }],
        "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
        "buffers": [{ "byteLength": 36, "uri": "tri.bin" }]
    });
    let mut document =
        Document::open(json.to_string().as_bytes(), &mut |_| Ok(positions.clone())).unwrap();
    let node = document.store().rows::<doc::Node>().next().unwrap();
    document.select(&[node], mishmesh_runtime::SelectMode::Replace);
    document
}

fn object<'a>(tracks: &'a Value, table: &str) -> &'a Value {
    tracks
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["table"] == table)
        .unwrap()
}

fn properties(object: &Value) -> Vec<String> {
    object["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["property"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn the_selected_node_and_its_material_list_what_they_can_animate() {
    let document = dressed();
    let tracks = mishmesh_runtime::sheet::tracks(document.store(), None);
    let node = properties(object(&tracks, "Node"));
    assert!(node.contains(&"translation".to_owned()));
    assert!(node.contains(&"extensions/KHR_node_visibility/visible".to_owned()));
    // No morph targets, no weights.
    assert!(!node.contains(&"weights".to_owned()));
    let paint = object(&tracks, "Material");
    assert_eq!(paint["label"], "Paint");
    let material = properties(paint);
    assert!(material.contains(&"pbrMetallicRoughness/baseColorFactor".to_owned()));
    // No texture, no texture transform; no clearcoat on this material.
    assert!(!material.iter().any(|p| p.contains("KHR_texture_transform")));
    assert!(!material.iter().any(|p| p.contains("clearcoat")));
    let base = paint["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["property"] == "pbrMetallicRoughness/baseColorFactor")
        .unwrap();
    assert_eq!(base["label"], "Base Color Factor");
    assert_eq!(base["animated"], false);
}

#[test]
fn adding_tracks_animates_nodes_and_pointers_and_saves_them() {
    let mut document = dressed();
    let node = document.store().rows::<doc::Node>().next().unwrap();
    let material = document.store().rows::<doc::Material>().next().unwrap();
    // No animation yet: one is made.
    document
        .run(
            "anim.add_track",
            &json!({"table": "Node", "row": pack(node).to_string(), "property": "translation"}),
        )
        .unwrap();
    assert_eq!(document.store().rows::<doc::Animation>().count(), 1);
    document
        .run(
            "anim.add_track",
            &json!({"table": "Material", "row": pack(material).to_string(),
            "property": "pbrMetallicRoughness/baseColorFactor"}),
        )
        .unwrap();
    document
        .run(
            "anim.add_track",
            &json!({"table": "Node", "row": pack(node).to_string(),
            "property": "extensions/KHR_node_visibility/visible"}),
        )
        .unwrap();
    let labels: Vec<_> = sheet(document.store(), true)["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["label"].as_str().unwrap().to_owned(),
                r["interpolation"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        labels,
        [
            ("Summary".to_owned(), String::new()),
            ("Tri".to_owned(), String::new()),
            ("Translation".to_owned(), "linear".to_owned()),
            ("Visible".to_owned(), "step".to_owned()),
            ("Paint".to_owned(), String::new()),
            ("Base Color Factor".to_owned(), "linear".to_owned()),
        ]
    );
    assert_eq!(document.store().rows::<doc::NodeVisibility>().count(), 1);
    let tracks = mishmesh_runtime::sheet::tracks(document.store(), None);
    assert!(
        object(&tracks, "Material")["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["property"] == "pbrMetallicRoughness/baseColorFactor"
                && t["animated"] == true)
    );

    // Saved as an animation pointer and read back.
    let glb = document.export_glb();
    let reopened = Document::open(&glb, &mut |_| Err(String::new())).unwrap();
    let pointers: Vec<_> = reopened
        .store()
        .rows::<doc::ChannelPointer>()
        .map(|p| {
            reopened
                .store()
                .get(doc::ChannelPointer::PATH, p)
                .unwrap()
                .clone()
        })
        .collect();
    assert!(pointers.contains(&"pbrMetallicRoughness/baseColorFactor".to_owned()));
    assert!(pointers.contains(&"extensions/KHR_node_visibility/visible".to_owned()));
}

#[test]
fn snapping_moves_keys_to_the_nearest_frame() {
    let mut document = document();
    let scale = channel(&document, "A", "Scale");
    document
        .run(
            "anim.move_keys",
            &json!({ "keys": [key(&scale, 2.0)], "offset": 0.012 }),
        )
        .unwrap();
    let moved = channel(&document, "A", "Scale")["keys"][1]
        .as_f64()
        .unwrap() as f32;
    document
        .run("anim.snap_keys", &json!({ "keys": [key(&scale, moved)] }))
        .unwrap();
    assert_eq!(channel(&document, "A", "Scale")["keys"], json!([0.0, 2.0]));
}

#[test]
fn one_objects_tracks_are_listed_on_their_own() {
    let mut document = dressed();
    document.select(&[], mishmesh_runtime::SelectMode::Replace);
    let material = document.store().rows::<doc::Material>().next().unwrap();
    let tracks =
        mishmesh_runtime::sheet::tracks(document.store(), Some(("Material", material.row())));
    assert_eq!(tracks.as_array().unwrap().len(), 1);
    assert_eq!(tracks[0]["label"], "Paint");
    assert!(
        mishmesh_runtime::sheet::tracks(document.store(), None)
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn editing_an_animated_property_keys_it_and_fields_say_how_they_are_animated() {
    let mut document = dressed();
    let node = document.store().rows::<doc::Node>().next().unwrap();
    document
        .run(
            "anim.add_track",
            &json!({"table": "Node", "row": pack(node).to_string(),
            "property": "extensions/KHR_node_visibility/visible"}),
        )
        .unwrap();
    let visibility = document
        .store()
        .rows::<doc::NodeVisibility>()
        .next()
        .unwrap();
    let field = |document: &Document| -> Value {
        let sections = mishmesh_runtime::inspector::inspect(
            document.store(),
            "NodeVisibility",
            pack(visibility),
        );
        sections[0]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["column"] == "visible")
            .unwrap()
            .clone()
    };
    assert_eq!(field(&document)["animation"], "keyed");
    // At frame 10, hiding it keys it there rather than changing the rest value.
    document
        .run("playback.set_time", &json!({"frame": 10}))
        .unwrap();
    document.update();
    assert_eq!(field(&document)["animation"], "animated");
    document
        .run(
            "table.set",
            &json!({"table": "NodeVisibility", "row": pack(visibility).to_string(),
            "column": "visible", "value": false}),
        )
        .unwrap();
    document.update();
    assert_eq!(field(&document)["animation"], "keyed");
    assert!(
        *document
            .store()
            .get(doc::NodeVisibility::VISIBLE, visibility)
            .unwrap(),
        "rest untouched"
    );
    let sheet = sheet(document.store(), true);
    let visible = sheet["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["label"] == "Visible")
        .unwrap()
        .clone();
    assert_eq!(visible["keys"].as_array().unwrap().len(), 2);
    // The pose shows it hidden.
    assert_eq!(field(&document)["value"], false);

    // A node's transform: keyed at frame 0, animated at 10, changed once moved there.
    assert_eq!(
        mishmesh_runtime::sheet::node_animation(document.store(), node),
        [0, 0, 0]
    );
    document
        .run(
            "anim.add_track",
            &json!({"table": "Node", "row": pack(node).to_string(), "property": "translation"}),
        )
        .unwrap();
    document.update();
    assert_eq!(
        mishmesh_runtime::sheet::node_animation(document.store(), node),
        [2, 0, 0]
    );
    document
        .run("playback.set_time", &json!({"frame": 20}))
        .unwrap();
    document.update();
    assert_eq!(
        mishmesh_runtime::sheet::node_animation(document.store(), node),
        [1, 0, 0]
    );
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(node).to_string(), "translation": [1.0, 0.0, 0.0]}),
        )
        .unwrap();
    document.update();
    assert_eq!(
        mishmesh_runtime::sheet::node_animation(document.store(), node),
        [3, 0, 0]
    );
}

#[test]
fn a_meshs_default_weights_animate_through_a_pointer() {
    use mishmesh_runtime::posed::Posed;
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../gltf/tests/samples/AnimatedMorphCube/"
    );
    let bytes = std::fs::read(format!("{dir}AnimatedMorphCube.glb")).unwrap();
    let mut document = Document::open(&bytes, &mut |_| Err(String::new())).unwrap();
    let node = document
        .store()
        .rows::<doc::Node>()
        .find(|&n| document.store().get(doc::Node::MESH, n).unwrap().is_some())
        .unwrap();
    let mesh = document
        .store()
        .get(doc::Node::MESH, node)
        .unwrap()
        .unwrap();
    document.select(&[node], mishmesh_runtime::SelectMode::Replace);
    document.run("anim.new", &json!({})).unwrap();
    let tracks = mishmesh_runtime::sheet::tracks(document.store(), None);
    assert_eq!(properties(object(&tracks, "Mesh")), ["weights"]);
    document
        .run(
            "anim.add_track",
            &json!({"table": "Mesh", "row": pack(mesh).to_string(), "property": "weights"}),
        )
        .unwrap();
    // Keyed at 0.7 at frame 10: the pose shows it, the mesh's own weights stay.
    document
        .run("playback.set_time", &json!({"frame": 10}))
        .unwrap();
    document
        .run("table.set", &json!({"table": "Mesh", "row": pack(mesh).to_string(), "column": "weights", "value": [0.7, 0.0]}))
        .unwrap();
    document.update();
    let posed = Posed::new(document.store());
    let weights = posed
        .get(doc::Mesh::WEIGHTS, mesh)
        .unwrap()
        .clone()
        .unwrap();
    assert!((weights[0] - 0.7).abs() < 1e-5, "{weights:?}");
    // Saved as /meshes/n/weights and read back.
    let reopened = Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap();
    let pointer = reopened
        .store()
        .rows::<doc::ChannelPointer>()
        .next()
        .unwrap();
    assert!(
        reopened
            .store()
            .get(doc::ChannelPointer::MESH, pointer)
            .unwrap()
            .is_some()
    );
}

#[test]
fn fields_name_what_an_animation_can_key_of_them() {
    let document = dressed();
    let material = document.store().rows::<doc::Material>().next().unwrap();
    let sections =
        mishmesh_runtime::inspector::inspect(document.store(), "Material", pack(material));
    let field = |column: &str| {
        sections[0]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["column"] == column)
            .unwrap()
            .clone()
    };
    let color = field("base_color_factor");
    assert_eq!(
        color["pointers"][0]["property"],
        "pbrMetallicRoughness/baseColorFactor"
    );
    assert_eq!(color["pointers"][0]["table"], "Material");
    assert!(field("name").get("pointers").is_none());
    // An empty texture slot has no transform to key.
    assert!(field("base_color_texture").get("pointers").is_none());
}

#[test]
fn channel_rows_carry_their_values_and_the_graph_sets_them() {
    let mut document = document();
    let scale = channel(&document, "A", "Scale");
    assert_eq!(scale["width"], 3);
    assert_eq!(scale["values"], json!([1.0, 1.0, 1.0, 2.0, 2.0, 2.0]));
    document
        .run("anim.set_values", &json!({"keys": [
            {"channel": scale["channel"].as_u64().unwrap().to_string(), "time": 2.0, "component": 1, "value": 5.0}
        ]}))
        .unwrap();
    assert_eq!(
        channel(&document, "A", "Scale")["values"],
        json!([1.0, 1.0, 1.0, 2.0, 5.0, 2.0])
    );
    // A shared sampler's channel gets its own copy first.
    let a = channel(&document, "A", "Translation");
    document
        .run("anim.set_values", &json!({"keys": [
            {"channel": a["channel"].as_u64().unwrap().to_string(), "time": 1.0, "component": 0, "value": 7.0}
        ]}))
        .unwrap();
    assert_eq!(channel(&document, "A", "Translation")["values"][3], 7.0);
    assert_eq!(channel(&document, "B", "Translation")["values"][3], 1.0);
}

#[test]
fn rotations_graph_as_euler_angles_and_one_angle_changes_alone() {
    let mut document = document();
    let b = document
        .store()
        .rows::<doc::Node>()
        .find(|n| document.store().get_row(*n).unwrap().name.as_deref() == Some("B"))
        .unwrap();
    document
        .run(
            "anim.add_track",
            &json!({"table": "Node", "row": pack(b).to_string(), "property": "rotation"}),
        )
        .unwrap();
    let id = channel(&document, "B", "Rotation")["channel"]
        .as_u64()
        .unwrap()
        .to_string();
    for at in [1.0, 2.0] {
        document
            .run(
                "anim.paste_keys",
                &json!({"keys": [{"channel": id, "time": 0.0}], "at": at}),
            )
            .unwrap();
    }
    let set = |document: &mut Document, time: f64, component: u32, value: f64| {
        document
            .run("anim.set_values", &json!({"keys": [
                {"channel": id, "time": time, "component": component, "value": value, "part": "euler"}
            ]}))
            .unwrap();
    };
    set(&mut document, 1.0, 0, 30.0);
    set(&mut document, 1.0, 2, 170.0);
    set(&mut document, 2.0, 2, -170.0);
    let row = channel(&document, "B", "Rotation");
    assert_eq!(row["width"], 3);
    let values: Vec<f64> = row["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let expected = [0.0, 0.0, 0.0, 30.0, 0.0, 170.0, 0.0, 0.0, 190.0];
    for (value, expected) in values.iter().zip(expected) {
        // -170° shows as 190°, running on from 170° rather than wrapping.
        assert!((value - expected).abs() < 1e-3, "{values:?}");
    }
    // Fifteen samples of three angles between each pair of keys, the last near the next key.
    let curve = row["curve"].as_array().unwrap();
    assert_eq!(curve.len(), 2 * 15 * 3);
    assert!((curve[curve.len() - 1].as_f64().unwrap() - 189.4).abs() < 1.0);
}

#[test]
fn a_turn_about_y_past_90_degrees_runs_on_in_y() {
    let mut document = document();
    let b = document
        .store()
        .rows::<doc::Node>()
        .find(|n| document.store().get_row(*n).unwrap().name.as_deref() == Some("B"))
        .unwrap();
    document
        .run(
            "anim.add_track",
            &json!({"table": "Node", "row": pack(b).to_string(), "property": "rotation"}),
        )
        .unwrap();
    let id = channel(&document, "B", "Rotation")["channel"]
        .as_u64()
        .unwrap()
        .to_string();
    document
        .run(
            "anim.paste_keys",
            &json!({"keys": [{"channel": id, "time": 0.0}], "at": 1.0}),
        )
        .unwrap();
    for (component, value) in [(1, 150.0), (1, 160.0)] {
        document
            .run("anim.set_values", &json!({"keys": [
                {"channel": id, "time": 1.0, "component": component, "value": value, "part": "euler"}
            ]}))
            .unwrap();
    }
    let row = channel(&document, "B", "Rotation");
    let numbers = |key: &str| -> Vec<f64> {
        row[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect()
    };
    // Not (180°, 20°, 180°), the same turn written the other way round, which the second
    // edit would have started from.
    let values = numbers("values");
    for (value, expected) in values.iter().zip([0.0, 0.0, 0.0, 0.0, 160.0, 0.0]) {
        assert!((value - expected).abs() < 1e-2, "{values:?}");
    }
    let curve = numbers("curve");
    for sample in curve.chunks(3) {
        assert!(
            sample[0].abs() < 1e-2 && sample[2].abs() < 1e-2,
            "{curve:?}"
        );
    }
}

#[test]
fn bezier_tangents_are_set_per_side() {
    let mut document = document();
    let scale = channel(&document, "A", "Scale");
    let id = scale["channel"].as_u64().unwrap().to_string();
    document
        .run(
            "anim.set_interpolation",
            &json!({"channels": [id], "interpolation": "cubic"}),
        )
        .unwrap();
    document
        .run(
            "anim.set_values",
            &json!({"keys": [
                {"channel": id, "time": 0.0, "component": 1, "value": 3.0, "part": "out"},
                {"channel": id, "time": 2.0, "component": 2, "value": -4.0, "part": "in"},
                {"channel": id, "time": 2.0, "component": 0, "value": 6.0}
            ]}),
        )
        .unwrap();
    let row = channel(&document, "A", "Scale");
    assert_eq!(row["out_tangents"][1], 3.0);
    assert_eq!(row["in_tangents"][5], -4.0);
    assert_eq!(row["values"], json!([1.0, 1.0, 1.0, 6.0, 2.0, 2.0]));
}
