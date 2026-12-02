//! Animation playback into the pose layer (ADR-0016).

use mishmesh_document::{Animation, Interpolation, Node};
use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, Values};
use mishmesh_runtime::anim::{self, NodePose};
use mishmesh_runtime::{Document, pack};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn data(kind: ElementKind, values: Vec<f32>) -> AttributeData {
    AttributeData {
        encoding: Encoding {
            kind,
            ..Encoding::default()
        },
        values: Values::F32(values),
    }
}

fn close(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5)
}

#[test]
fn samplers_interpolate_as_gltf_says() {
    let input = data(ElementKind::Scalar, vec![1.0, 2.0, 4.0]);
    let output = data(
        ElementKind::Vec3,
        vec![0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 10.0, 20.0, 0.0],
    );
    let at =
        |interpolation, time| anim::sample(&input, &output, interpolation, 3, false, time).unwrap();
    // Before the first key and after the last, the ends hold.
    assert_eq!(at(Interpolation::Linear, 0.0), [0.0, 0.0, 0.0]);
    assert_eq!(at(Interpolation::Linear, 9.0), [10.0, 20.0, 0.0]);
    assert!(close(&at(Interpolation::Linear, 1.5), &[5.0, 0.0, 0.0]));
    assert!(close(&at(Interpolation::Linear, 3.0), &[10.0, 10.0, 0.0]));
    assert_eq!(at(Interpolation::Step, 1.99), [0.0, 0.0, 0.0]);
    assert_eq!(at(Interpolation::Step, 2.0), [10.0, 0.0, 0.0]);

    // Rotations: halfway round the y axis is a quarter turn, at unit length.
    let input = data(ElementKind::Scalar, vec![0.0, 1.0]);
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let output = data(
        ElementKind::Vec4,
        vec![0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0],
    );
    let q = anim::sample(&input, &output, Interpolation::Linear, 4, true, 0.5).unwrap();
    assert!(close(&q, &[0.0, half, 0.0, half]), "{q:?}");
    // The short way: a key with the opposite sign is the same rotation.
    let output = data(
        ElementKind::Vec4,
        vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.0],
    );
    let q = anim::sample(&input, &output, Interpolation::Linear, 4, true, 0.5).unwrap();
    assert!(close(&q, &[0.0, 0.0, 0.0, 1.0]), "{q:?}");

    // Cubic spline: flat tangents ease in and out, and the keys are hit exactly.
    let input = data(ElementKind::Scalar, vec![0.0, 2.0]);
    let output = data(
        ElementKind::Scalar,
        vec![
            0.0, 0.0, 0.0, // in-tangent, value, out-tangent of key 0
            0.0, 10.0, 0.0, // of key 1
        ],
    );
    let at = |time| {
        anim::sample(&input, &output, Interpolation::CubicSpline, 1, false, time).unwrap()[0]
    };
    assert_eq!(at(0.0), 0.0);
    assert_eq!(at(2.0), 10.0);
    assert!((at(1.0) - 5.0).abs() < 1e-5, "symmetric halfway");
    assert!(at(0.5) < 2.5, "eases in: {}", at(0.5));
    // With an out-tangent of 10 per second, it rises faster at first.
    let output = data(ElementKind::Scalar, vec![0.0, 0.0, 10.0, 0.0, 10.0, 0.0]);
    let fast = anim::sample(&input, &output, Interpolation::CubicSpline, 1, false, 0.5).unwrap()[0];
    assert!(fast > at(0.5));
}

fn open(sample: &str) -> Document {
    let dir = std::path::PathBuf::from(format!(
        "{}/../gltf/tests/samples/{sample}",
        env!("CARGO_MANIFEST_DIR")
    ));
    let glb = dir.join(format!("{sample}.glb"));
    let path = if glb.exists() {
        glb
    } else {
        dir.join(format!("{sample}.gltf"))
    };
    let mut document = mishmesh_runtime::files::open(&path).unwrap();
    document.update();
    document
}

/// A node moving along x from 0 to 10 over a second, and turning a quarter about y.
fn moving_box() -> (Document, Handle<Node>, Handle<Animation>) {
    use mishmesh_document::{AnimationChannel, AnimationSampler, TargetPath};
    use mishmesh_store::OrderKey;
    use std::sync::Arc;

    let mut document = Document::new();
    document.run("node.add", &json!({ "name": "Box" })).unwrap();
    let node = *document.selection().last().unwrap();
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let animation = document.with_transaction("Animate", |tx| {
        let animation = tx.insert_row(Animation::default());
        let times = Arc::new(data(ElementKind::Scalar, vec![0.0, 1.0]));
        for (path, values, kind) in [
            (
                TargetPath::Translation,
                vec![0.0, 0.0, 0.0, 10.0, 0.0, 0.0],
                ElementKind::Vec3,
            ),
            (
                TargetPath::Rotation,
                vec![0.0, 0.0, 0.0, 1.0, 0.0, half, 0.0, half],
                ElementKind::Vec4,
            ),
        ] {
            let sampler = tx.insert_row(AnimationSampler {
                animation: Some(animation),
                order: OrderKey::first(),
                input: times.clone(),
                output: Arc::new(data(kind, values)),
                ..Default::default()
            });
            tx.insert_row(AnimationChannel {
                animation: Some(animation),
                order: OrderKey::first(),
                sampler: Some(sampler),
                target_node: Some(node),
                target_path: path,
                ..Default::default()
            });
        }
        animation
    });
    document.update();
    document.mark_saved();
    (document, node, animation)
}

#[test]
fn playback_poses_nodes_without_changing_the_document() {
    let (mut document, node, animation) = moving_box();
    let undo = document.undo_label().map(str::to_owned);
    assert!(document.can_run("playback.toggle"));
    assert_eq!(
        document.store().count::<NodePose>(),
        0,
        "rest pose until one is chosen"
    );

    document
        .run(
            "playback.set_animation",
            &json!({ "animation": pack(animation).to_string() }),
        )
        .unwrap();
    document
        .run("playback.set_time", &json!({ "time": 0.5 }))
        .unwrap();
    let changes = document.update();
    assert!(changes.pose && !changes.document);
    assert!(!document.is_modified());
    assert_eq!(
        document.undo_label().map(str::to_owned),
        undo,
        "scrubbing isn't undoable"
    );

    let (t, r, s) = anim::posed_trs(document.store(), node);
    assert!(close(&t, &[5.0, 0.0, 0.0]), "{t:?}");
    let eighth = (std::f32::consts::PI / 8.0).sin();
    assert!(
        close(&r, &[0.0, eighth, 0.0, (std::f32::consts::PI / 8.0).cos()]),
        "{r:?}"
    );
    assert_eq!(s, [1.0; 3], "scale isn't animated: the node's own");
    assert_eq!(
        *document.store().get(Node::TRANSLATION, node).unwrap(),
        [0.0; 3],
        "rest untouched"
    );

    document
        .run("playback.set_time", &json!({ "frame": 45 }))
        .unwrap();
    document.update();
    assert_eq!(
        anim::playback(document.store()).unwrap().time,
        1.5,
        "frame 45 at 30 fps"
    );
    assert!(
        close(
            &anim::posed_trs(document.store(), node).0,
            &[10.0, 0.0, 0.0]
        ),
        "holds after the end"
    );
    assert_eq!(anim::duration(document.store(), animation), 1.0);

    // Animation data changing updates the pose too: undoing it leaves nothing to play.
    document.undo();
    document.update();
    assert_eq!(document.store().count::<NodePose>(), 0);
    document.redo();
    document.update();
    // Undo and redo were document changes; what follows mustn't be.
    document.mark_saved();

    // Back to the rest pose.
    document
        .run("playback.set_animation", &json!({ "animation": null }))
        .unwrap();
    document.update();
    assert_eq!(document.store().count::<NodePose>(), 0);
    assert_eq!(anim::posed_trs(document.store(), node).0, [0.0; 3]);

    document.run("playback.toggle", &json!({})).unwrap();
    assert!(anim::playback(document.store()).unwrap().playing);
    assert!(!document.is_modified());
}

/// Needs the samples (`python3 scripts/fetch-gltf-samples.py`).
#[test]
#[ignore = "needs the glTF samples"]
fn every_sample_animation_evaluates_at_any_time() {
    for sample in [
        "AnimatedCube",
        "AnimatedMorphCube",
        "InterpolationTest",
        "CesiumMan",
        "Fox",
        "BrainStem",
        "SimpleSkin",
    ] {
        let mut document = open(sample);
        let animations: Vec<Handle<Animation>> = document.store().rows::<Animation>().collect();
        assert!(!animations.is_empty(), "{sample}");
        for animation in animations {
            document
                .run(
                    "playback.set_animation",
                    &json!({ "animation": pack(animation).to_string() }),
                )
                .unwrap();
            let end = anim::duration(document.store(), animation);
            for step in 0..=8 {
                let time = end * step as f32 / 8.0;
                document
                    .run("playback.set_time", &json!({ "time": time }))
                    .unwrap();
                document.update();
                for pose in document.store().rows::<NodePose>().collect::<Vec<_>>() {
                    let pose = document.store().get_row(pose).unwrap();
                    if let Some(q) = pose.rotation {
                        let length = q.iter().map(|x| x * x).sum::<f32>().sqrt();
                        assert!((length - 1.0).abs() < 1e-3, "{sample} at {time}: {q:?}");
                    }
                    for v in pose.translation.into_iter().chain(pose.scale).flatten() {
                        assert!(v.is_finite(), "{sample} at {time}");
                    }
                }
            }
        }
    }
}

fn keys(document: &Document, node: Handle<Node>) -> Vec<f32> {
    anim::key_times(document.store(), &[node])
}

#[test]
fn insert_keyframe_creates_an_animation_and_keys_whats_shown() {
    use mishmesh_document::{AnimationChannel, AnimationSampler};

    let mut document = Document::new();
    document.run("node.add", &json!({ "name": "Box" })).unwrap();
    let node = *document.selection().last().unwrap();
    let id = pack(node).to_string();
    assert!(document.can_run("anim.insert_key"));
    assert!(
        !document.can_run("anim.delete_key"),
        "nothing to delete without animations"
    );

    // No animation yet: keying makes one and plays it.
    document.run("anim.insert_key", &json!({})).unwrap();
    document.update();
    assert_eq!(document.undo_label(), Some("Insert Keyframe"));
    assert_eq!(document.store().count::<Animation>(), 1);
    assert_eq!(
        document.store().count::<AnimationChannel>(),
        2,
        "translation and rotation: a node at rest gets those, scale once it's changed"
    );
    assert_eq!(keys(&document, node), [0.0]);

    // At frame 30, moving the (now animated) node changes only its temporary pose.
    document
        .run("playback.set_time", &json!({ "frame": 30 }))
        .unwrap();
    document.update();
    let undo = document.undo_label().map(str::to_owned);
    document
        .run(
            "node.set_transform",
            &json!({ "node": id, "translation": [2.0, 0.0, 0.0] }),
        )
        .unwrap();
    let changes = document.update();
    assert!(changes.pose && !changes.document);
    assert_eq!(
        *document.store().get(Node::TRANSLATION, node).unwrap(),
        [0.0; 3],
        "rest untouched"
    );
    assert_eq!(anim::posed_trs(document.store(), node).0, [2.0, 0.0, 0.0]);
    assert_eq!(
        document.undo_label().map(str::to_owned),
        undo,
        "not an undo step"
    );

    // Keying it makes a second key; in between, the pose interpolates.
    document.run("anim.insert_key", &json!({})).unwrap();
    document.update();
    assert_eq!(keys(&document, node), [0.0, 1.0]);
    assert_eq!(
        document.store().count::<AnimationSampler>(),
        2,
        "same samplers, more keys"
    );
    document
        .run("playback.set_time", &json!({ "frame": 15 }))
        .unwrap();
    document.update();
    assert!(close(
        &anim::posed_trs(document.store(), node).0,
        &[1.0, 0.0, 0.0]
    ));

    // Keying the same frame again replaces the key.
    document
        .run("playback.set_time", &json!({ "frame": 30 }))
        .unwrap();
    document
        .run(
            "node.set_transform",
            &json!({ "node": id, "translation": [4.0, 0.0, 0.0] }),
        )
        .unwrap();
    document.run("anim.insert_key", &json!({})).unwrap();
    document.update();
    assert_eq!(keys(&document, node), [0.0, 1.0]);
    assert_eq!(anim::posed_trs(document.store(), node).0, [4.0, 0.0, 0.0]);

    // A temporary change goes when the frame changes.
    document
        .run(
            "node.set_transform",
            &json!({ "node": id, "translation": [9.0, 0.0, 0.0] }),
        )
        .unwrap();
    document
        .run("playback.set_time", &json!({ "frame": 30 }))
        .unwrap();
    document.update();
    assert_eq!(anim::posed_trs(document.store(), node).0, [4.0, 0.0, 0.0]);

    // Undo takes the replaced key back.
    document.undo();
    document.update();
    assert_eq!(anim::posed_trs(document.store(), node).0, [2.0, 0.0, 0.0]);

    // Deleting the key at frame 30, then the only one left, removes the channels.
    assert!(document.can_run("anim.delete_key"));
    document.run("anim.delete_key", &json!({})).unwrap();
    document.update();
    assert_eq!(keys(&document, node), [0.0]);
    document
        .run("playback.set_time", &json!({ "frame": 0 }))
        .unwrap();
    document.run("anim.delete_key", &json!({})).unwrap();
    document.update();
    assert_eq!(keys(&document, node), Vec::<f32>::new());
    assert_eq!(document.store().count::<AnimationChannel>(), 0);
    assert_eq!(document.store().count::<AnimationSampler>(), 0);
    // Not animated any more: moving it changes the rest pose again.
    document
        .run(
            "node.set_transform",
            &json!({ "node": id, "translation": [3.0, 0.0, 0.0] }),
        )
        .unwrap();
    assert_eq!(
        *document.store().get(Node::TRANSLATION, node).unwrap(),
        [3.0, 0.0, 0.0]
    );
}

#[test]
fn keys_land_on_frames_and_cubic_samplers_keep_their_shape() {
    use mishmesh_document::{AnimationSampler, Interpolation};

    let (mut document, node, animation) = moving_box();
    document
        .run(
            "playback.set_animation",
            &json!({ "animation": pack(animation).to_string() }),
        )
        .unwrap();
    // A cubic spline translation: in-tangent, value, out-tangent per key.
    let sampler = document
        .store()
        .rows::<AnimationSampler>()
        .find(|&s| {
            document
                .store()
                .get(AnimationSampler::OUTPUT, s)
                .unwrap()
                .encoding
                .kind
                == ElementKind::Vec3
        })
        .unwrap();
    document.with_transaction("Make cubic", |tx| {
        tx.set(
            AnimationSampler::INTERPOLATION,
            sampler,
            Interpolation::CubicSpline,
        )
        .unwrap();
        tx.set(
            AnimationSampler::OUTPUT,
            sampler,
            std::sync::Arc::new(data(
                ElementKind::Vec3,
                vec![
                    0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 10.0, 0.0, 0.0,
                    0.0, 0.0, 0.0,
                ],
            )),
        )
        .unwrap();
    });
    document.select(&[node], mishmesh_runtime::SelectMode::Replace);
    // 0.51 s isn't on a frame: the key goes to frame 15 (0.5 s).
    document
        .run("playback.set_time", &json!({ "time": 0.51 }))
        .unwrap();
    // Keying what's shown there, as moved to it (an animated property left alone isn't keyed).
    document.update();
    let shown = anim::posed_trs(document.store(), node).0;
    document
        .run(
            "node.set_transform",
            &json!({ "node": pack(node).to_string(), "translation": shown }),
        )
        .unwrap();
    document.run("anim.insert_key", &json!({})).unwrap();
    document.update();
    assert_eq!(keys(&document, node), [0.0, 0.5, 1.0]);
    let output = document
        .store()
        .get(AnimationSampler::OUTPUT, sampler)
        .unwrap()
        .clone();
    assert_eq!(
        output.values.len(),
        3 * 3 * 3,
        "three keys of in-tangent, value, out-tangent"
    );
    // The new key holds the value shown and flat tangents.
    let value: Vec<f32> = (12..15).map(|i| output.values.get(i) as f32).collect();
    let tangents: Vec<f32> = (9..12)
        .chain(15..18)
        .map(|i| output.values.get(i) as f32)
        .collect();
    assert!(value[0] > 0.0 && value[0] < 10.0, "{value:?}");
    assert_eq!(tangents, [0.0; 6]);
}

#[test]
fn animation_pointers_pose_any_property() {
    use mishmesh_document as doc;
    use mishmesh_runtime::posed::Posed;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../gltf/tests/fixtures");
    let bytes = std::fs::read(dir.join("animation_pointer.gltf")).unwrap();
    let mut document = Document::open(&bytes, &mut |uri| {
        std::fs::read(dir.join(uri)).map_err(|e| e.to_string())
    })
    .unwrap();
    let animation = document.store().rows::<Animation>().next().unwrap();
    document
        .run(
            "playback.set_animation",
            &json!({ "animation": pack(animation).to_string() }),
        )
        .unwrap();
    document
        .run("playback.set_time", &json!({ "time": 0.5 }))
        .unwrap();
    assert!(document.update().pose);

    let store = document.store();
    let posed = Posed::new(store);
    let material = store.rows::<doc::Material>().nth(1).unwrap();
    let row: doc::Material = posed.get_row(material).unwrap();
    assert!(close(&row.base_color_factor, &[0.5, 0.5, 1.0, 1.0]));
    assert!(close(
        &row.base_color_texture.unwrap().transform.unwrap().offset,
        &[0.5, 0.25]
    ));
    assert_eq!(
        store.get_row(material).unwrap().base_color_factor,
        [1.0; 4],
        "the rest value is untouched"
    );
    let clearcoat = store.rows::<doc::MaterialClearcoat>().next().unwrap();
    assert_eq!(posed.get_row(clearcoat).unwrap().clearcoat_factor, 0.5);
    let light = store.rows::<doc::Light>().next().unwrap();
    assert_eq!(posed.get_row(light).unwrap().intensity, 0.5);
    let camera = store.rows::<doc::Camera>().next().unwrap();
    assert!(matches!(
        posed.get_row(camera).unwrap().projection,
        doc::Projection::Perspective { yfov, .. } if (yfov - 0.5).abs() < 1e-6
    ));
    let node = store.rows::<Node>().next().unwrap();
    assert!(close(&anim::posed_trs(store, node).0, &[1.0, 0.0, 0.0]));
    assert!(close(
        &anim::posed_weights(store, node).unwrap(),
        &[0.0, 0.5]
    ));
    assert!(doc::visible(&posed, node), "still the first (STEP) key");

    document
        .run("playback.set_time", &json!({ "time": 1.0 }))
        .unwrap();
    document.update();
    let posed = Posed::new(document.store());
    assert!(!doc::visible(&posed, node), "hidden from the second key");
    assert!(
        doc::visible(document.store(), node),
        "its own flag is unchanged"
    );

    // The rest pose: nothing posed.
    document
        .run("playback.set_animation", &json!({ "animation": null }))
        .unwrap();
    document.update();
    assert!(Posed::new(document.store()).is_empty());
}

#[test]
fn keying_a_move_leaves_other_tracks_alone() {
    use mishmesh_document::{AnimationChannel, AnimationSampler};

    let (mut document, node, animation) = moving_box();
    document
        .run(
            "playback.set_animation",
            &json!({ "animation": pack(animation).to_string() }),
        )
        .unwrap();
    document.select(&[node], mishmesh_runtime::SelectMode::Replace);
    let before: Vec<_> = document
        .store()
        .rows::<AnimationSampler>()
        .map(|s| {
            document
                .store()
                .get(AnimationSampler::INPUT, s)
                .unwrap()
                .values
                .len()
        })
        .collect();
    let channels = document.store().count::<AnimationChannel>();
    // Rotating it at frame 15 keys the rotation; the translation, left alone, keeps its keys, and
    // no scale track appears.
    document
        .run("playback.set_time", &json!({ "frame": 15 }))
        .unwrap();
    document.update();
    document
        .run(
            "node.set_transform",
            &json!({ "node": pack(node).to_string(), "rotation_euler": [0.0, 45.0, 0.0] }),
        )
        .unwrap();
    document.run("anim.insert_key", &json!({})).unwrap();
    assert_eq!(document.store().count::<AnimationChannel>(), channels);
    let after: Vec<_> = document
        .store()
        .rows::<AnimationSampler>()
        .map(|s| {
            document
                .store()
                .get(AnimationSampler::INPUT, s)
                .unwrap()
                .values
                .len()
        })
        .collect();
    assert_eq!(before, [2, 2]);
    assert_eq!(
        after,
        [2, 3],
        "the translation keeps its keys, the rotation gains one"
    );
    // Nothing changed: nothing keyed.
    document
        .run("playback.set_time", &json!({ "frame": 20 }))
        .unwrap();
    document.update();
    document.run("anim.insert_key", &json!({})).unwrap();
    assert_eq!(document.store().count::<AnimationChannel>(), channels);
}

/// Needs the samples (`python3 scripts/fetch-gltf-samples.py`).
#[test]
#[ignore = "needs the glTF samples"]
fn the_assets_list_animations_with_their_length() {
    let document = open("AnimatedCube");
    let assets = mishmesh_runtime::inspector::assets(document.store());
    let animations = assets
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["table"] == "Animation")
        .unwrap()["items"]
        .clone();
    assert_eq!(animations[0]["title"], "animation_AnimatedCube");
    assert_eq!(animations[0]["channels"], 1);
    assert!((animations[0]["duration"].as_f64().unwrap() - 2.0).abs() < 1e-3);
}

/// Needs the samples (`python3 scripts/fetch-gltf-samples.py`).
#[test]
#[ignore = "needs the glTF samples"]
fn a_cube_turning_about_y_graphs_as_y_alone() {
    let mut document = open("AnimatedCube");
    let animation = document.store().rows::<Animation>().next().unwrap();
    document
        .run(
            "playback.set_animation",
            &json!({ "animation": pack(animation).to_string() }),
        )
        .unwrap();
    let sheet = mishmesh_runtime::sheet::sheet(document.store(), false);
    let row = sheet["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "channel" && r["rotation"] == true)
        .unwrap()
        .clone();
    let numbers: Vec<f64> = row["values"]
        .as_array()
        .unwrap()
        .iter()
        .chain(row["curve"].as_array().unwrap())
        .map(|v| v.as_f64().unwrap())
        .collect();
    // X and Z stay put past Y's 90°, rather than flipping to 180° there.
    for angles in numbers.chunks(3) {
        assert!(
            angles[0].abs() < 0.1 && angles[2].abs() < 0.1,
            "{numbers:?}"
        );
    }
}
