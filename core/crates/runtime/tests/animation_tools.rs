//! Cleaning keys and retargeting (ADR-0047).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use mishmesh_document as doc;
use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, Values};
use mishmesh_runtime::anim::{playback, sample};
use mishmesh_runtime::import::package_file;
use mishmesh_runtime::keyframes::key_count;
use mishmesh_runtime::retarget::joint_key;
use mishmesh_runtime::{Document, SelectMode, files};
use mishmesh_store::{Handle, OrderKey, Read};
use serde_json::json;

fn sample_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../gltf/tests/samples/{name}/{name}.glb"))
}

fn data(values: Vec<f32>, kind: ElementKind) -> Arc<AttributeData> {
    Arc::new(AttributeData {
        encoding: Encoding {
            kind,
            ..Encoding::default()
        },
        values: Values::F32(values),
    })
}

/// A node with a translation curve and a scale curve in a new active animation.
fn curves(
    document: &mut Document,
    times: Vec<f32>,
    translation: Vec<f32>,
    scale: Vec<f32>,
) -> (
    Handle<doc::Animation>,
    Handle<doc::AnimationChannel>,
    Handle<doc::AnimationChannel>,
) {
    document.run("node.add", &json!({})).unwrap();
    let node = document.selection()[0];
    document.run("anim.new", &json!({})).unwrap();
    let animation = playback(document.store()).unwrap().animation.unwrap();
    document.with_transaction("Curves", |tx| {
        let mut channels = Vec::new();
        for (path, values, order) in [
            (doc::TargetPath::Translation, translation, OrderKey::first()),
            (doc::TargetPath::Scale, scale, OrderKey::first().after()),
        ] {
            let sampler = tx.insert_row(doc::AnimationSampler {
                animation: Some(animation),
                order: order.clone(),
                input: data(times.clone(), ElementKind::Scalar),
                output: data(values, ElementKind::Vec3),
                interpolation: doc::Interpolation::Linear,
                ..Default::default()
            });
            channels.push(tx.insert_row(doc::AnimationChannel {
                animation: Some(animation),
                order,
                sampler: Some(sampler),
                target_node: Some(node),
                target_path: path,
                ..Default::default()
            }));
        }
        (animation, channels[0], channels[1])
    })
}

fn channel_keys(read: &impl Read, channel: Handle<doc::AnimationChannel>) -> Vec<f32> {
    let sampler = read
        .get(doc::AnimationChannel::SAMPLER, channel)
        .unwrap()
        .unwrap();
    let input = read.get(doc::AnimationSampler::INPUT, sampler).unwrap();
    (0..input.values.len())
        .map(|k| input.values.get(k) as f32)
        .collect()
}

#[test]
fn clean_keys_drops_keys_on_a_line_and_resting_channels() {
    let mut document = Document::new();
    // On a line from 0 to 4, then a bump at 5, then flat to 8.
    let times: Vec<f32> = (0..=8).map(|k| k as f32).collect();
    let xs = [0.0, 1.0, 2.0, 3.0, 4.0, 6.0, 6.0, 6.0, 6.0];
    let translation: Vec<f32> = xs.iter().flat_map(|&x| [x, 0.0, 0.0]).collect();
    let scale = vec![1.0; 27];
    let (animation, moving, resting) = curves(&mut document, times, translation, scale);
    document.run("anim.clean_keys", &json!({})).unwrap();
    let read = document.store();
    assert_eq!(channel_keys(read, moving), [0.0, 4.0, 5.0, 8.0]);
    // The scale holds the node's own all along: gone, with its sampler.
    assert!(!read.contains(resting));
    assert_eq!(
        read.rows_by(doc::AnimationSampler::ANIMATION, animation)
            .count(),
        1
    );
    document.undo();
    assert_eq!(key_count(document.store(), animation), 18);
}

#[test]
fn a_resting_channel_that_sets_the_length_stays() {
    let mut document = Document::new();
    let (_, moving, resting) = curves(
        &mut document,
        vec![0.0, 1.0, 2.0],
        vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0],
        vec![1.0; 9],
    );
    // The moving channel ends first.
    document.with_transaction("Shorter", |tx| {
        let sampler = *tx.get(doc::AnimationChannel::SAMPLER, moving).unwrap();
        let sampler = sampler.unwrap();
        tx.set(
            doc::AnimationSampler::INPUT,
            sampler,
            data(vec![0.0, 0.5, 1.0], ElementKind::Scalar),
        )
        .unwrap();
    });
    document
        .run(
            "anim.clean_keys",
            &json!({"channels": [mishmesh_runtime::pack(resting)]}),
        )
        .unwrap();
    let read = document.store();
    assert!(read.contains(resting));
    // Its middle key went; its ends stay.
    assert_eq!(channel_keys(read, resting), [0.0, 2.0]);
}

/// Every channel's value at every one of its old key times, before and after cleaning, differ by
/// at most the threshold.
#[test]
fn cleaning_a_file_keeps_its_motion() {
    for name in ["Fox", "BrainStem", "InterpolationTest", "CesiumMan"] {
        let mut document = files::open(&sample_file(name)).unwrap();
        let animations: Vec<_> = document.store().rows::<doc::Animation>().collect();
        for animation in animations {
            let (tracks, times) = tracks_and_times(document.store(), animation);
            let before = motion(document.store(), animation, &tracks, &times);
            let keys = key_count(document.store(), animation);
            document.with_transaction("Show", |tx| {
                let row = tx.rows::<mishmesh_runtime::anim::Playback>().next();
                let row = row.unwrap_or_else(|| tx.insert_row(Default::default()));
                tx.set(
                    mishmesh_runtime::anim::Playback::ANIMATION,
                    row,
                    Some(animation),
                )
                .unwrap();
            });
            document.run("anim.clean_keys", &json!({})).unwrap();
            let after = motion(document.store(), animation, &tracks, &times);
            for ((node, path, a), (_, _, b)) in before.iter().zip(&after) {
                for (x, y) in a.iter().zip(b) {
                    let close = x.iter().zip(y).all(|(x, y)| (x - y).abs() <= 2e-3)
                        || x.iter().zip(y).all(|(x, y)| (x + y).abs() <= 2e-3);
                    assert!(close, "{name}: {node:?} {path:?} moved: {x:?} → {y:?}");
                }
            }
            assert!(key_count(document.store(), animation) <= keys);
        }
    }
}

type Motion = Vec<(Handle<doc::Node>, doc::TargetPath, Vec<Vec<f32>>)>;

type Track = (Handle<doc::Node>, doc::TargetPath);

/// The node properties the animation moves, and every time it keys.
fn tracks_and_times(read: &impl Read, animation: Handle<doc::Animation>) -> (Vec<Track>, Vec<f32>) {
    let mut times: Vec<f32> = Vec::new();
    let mut tracks = Vec::new();
    for channel in read.rows_by(doc::AnimationChannel::ANIMATION, animation) {
        let c = read.get_row(channel).unwrap();
        let (Some(node), Some(sampler)) = (c.target_node, c.sampler) else {
            continue;
        };
        let s = read.get_row(sampler).unwrap();
        times.extend((0..s.input.values.len()).map(|k| s.input.values.get(k) as f32));
        tracks.push((node, c.target_path.clone()));
    }
    times.sort_by(f32::total_cmp);
    times.dedup();
    (tracks, times)
}

/// The values of `tracks` at `times`: a channel's, or the node's own where none drives it.
fn motion(
    read: &impl Read,
    animation: Handle<doc::Animation>,
    tracks: &[Track],
    times: &[f32],
) -> Motion {
    tracks
        .iter()
        .cloned()
        .map(|(node, path)| {
            let rest = read.get_row(node).unwrap();
            let channel = read
                .rows_by(doc::AnimationChannel::ANIMATION, animation)
                .find(|&c| {
                    let c = read.get_row(c).unwrap();
                    c.target_node == Some(node) && c.target_path == path
                });
            let values = times
                .iter()
                .map(|&t| {
                    let sampled = channel.and_then(|c| {
                        let s = read
                            .get(doc::AnimationChannel::SAMPLER, c)
                            .unwrap()
                            .unwrap();
                        let s = read.get_row(s).unwrap();
                        let (width, rotation) = match path {
                            doc::TargetPath::Rotation => (4, true),
                            doc::TargetPath::Weights => {
                                let keys = s.input.values.len().max(1);
                                let parts = if s.interpolation == doc::Interpolation::CubicSpline {
                                    3
                                } else {
                                    1
                                };
                                (s.output.values.len() / keys / parts, false)
                            }
                            _ => (3, false),
                        };
                        sample(&s.input, &s.output, s.interpolation, width, rotation, t)
                    });
                    sampled.unwrap_or_else(|| match path {
                        doc::TargetPath::Translation => rest.translation.to_vec(),
                        doc::TargetPath::Rotation => rest.rotation.to_vec(),
                        doc::TargetPath::Scale => rest.scale.to_vec(),
                        _ => Vec::new(),
                    })
                })
                .collect();
            (node, path, values)
        })
        .collect()
}

#[test]
fn joint_names_pair_loosely() {
    assert_eq!(joint_key("mixamorig:Left_Arm"), joint_key("LeftArm"));
    assert_eq!(joint_key("Armature|Hips.001"), joint_key("hips"));
    assert_ne!(joint_key("Hips.1"), joint_key("Hips"));
}

/// Node world matrices with the active animation at `time`.
fn world_at(document: &mut Document, time: f32, node: Handle<doc::Node>) -> Mat4 {
    document.with_transaction("Time", |tx| {
        let row = tx
            .rows::<mishmesh_runtime::anim::Playback>()
            .next()
            .unwrap();
        tx.set(mishmesh_runtime::anim::Playback::TIME, row, time)
            .unwrap();
    });
    let read = document.store();
    let mut matrix = Mat4::IDENTITY;
    let mut at = Some(node);
    while let Some(n) = at {
        let (t, r, s) = mishmesh_runtime::anim::posed_trs(read, n);
        matrix = Mat4::from_scale_rotation_translation(
            Vec3::from(s),
            Quat::from_array(r),
            Vec3::from(t),
        ) * matrix;
        at = *read.get(doc::Node::PARENT, n).unwrap();
    }
    matrix
}

fn rotation(m: Mat4) -> Quat {
    m.to_scale_rotation_translation().1.normalize()
}

#[test]
fn retargeting_onto_a_copy_moves_it_alike() {
    let mut document = files::open(&sample_file("Fox")).unwrap();
    let originals: Vec<Handle<doc::Node>> = document.store().rows::<doc::Node>().collect();
    let data = mishmesh_gltf::base64_encode(&package_file(&sample_file("Fox")).unwrap());
    document
        .run("import.model", &json!({"data": data}))
        .unwrap();
    let copy_root = document.selection()[0];
    // The copy stands elsewhere, twice the size, and its hip bone's rest is turned: the motion
    // must still follow.
    let (copy_skinned, copy_hips, source_hips, source_skinned) = {
        let read = document.store();
        let fresh: Vec<_> = read
            .rows::<doc::Node>()
            .filter(|n| !originals.contains(n))
            .collect();
        let named = |nodes: &[Handle<doc::Node>], key: &str| {
            *nodes
                .iter()
                .find(|&&n| {
                    read.get(doc::Node::NAME, n)
                        .unwrap()
                        .as_deref()
                        .map(joint_key)
                        .as_deref()
                        == Some(key)
                })
                .unwrap()
        };
        let skinned = |nodes: &[Handle<doc::Node>]| {
            *nodes
                .iter()
                .find(|&&n| read.get(doc::Node::SKIN, n).unwrap().is_some())
                .unwrap()
        };
        (
            skinned(&fresh),
            named(&fresh, "bhip01"),
            named(&originals, "bhip01"),
            skinned(&originals),
        )
    };
    document.with_transaction("Set up", |tx| {
        // The copy's animation channels joined the file's animations: drop them.
        let channels: Vec<_> = tx
            .rows::<doc::AnimationChannel>()
            .filter(|&c| {
                tx.get(doc::AnimationChannel::TARGET_NODE, c)
                    .unwrap()
                    .is_some_and(|n| !originals.contains(&n))
            })
            .collect();
        for c in channels {
            tx.delete(c).unwrap();
        }
        tx.set(doc::Node::TRANSLATION, copy_root, [300.0, 0.0, 0.0])
            .unwrap();
        tx.set(doc::Node::SCALE, copy_root, [2.0, 2.0, 2.0])
            .unwrap();
        let r = *tx.get(doc::Node::ROTATION, copy_hips).unwrap();
        let turned = Quat::from_array(r) * Quat::from_rotation_y(0.7);
        tx.set(doc::Node::ROTATION, copy_hips, turned.to_array())
            .unwrap();
    });
    let walk = document
        .store()
        .rows::<doc::Animation>()
        .find(|&a| {
            document
                .store()
                .get(doc::Animation::NAME, a)
                .unwrap()
                .as_deref()
                == Some("Walk")
        })
        .unwrap();
    document.with_transaction("Show", |tx| {
        let row = tx.rows::<mishmesh_runtime::anim::Playback>().next();
        let row = row.unwrap_or_else(|| tx.insert_row(Default::default()));
        tx.set(mishmesh_runtime::anim::Playback::ANIMATION, row, Some(walk))
            .unwrap();
    });

    // Selecting the source skeleton itself is refused.
    document.select(&[source_skinned], SelectMode::Replace);
    assert!(document.run("anim.retarget", &json!({})).is_err());

    // Rest poses: no animation shown.
    let rest = |document: &mut Document, node| {
        document.with_transaction("Rest", |tx| {
            let row = tx
                .rows::<mishmesh_runtime::anim::Playback>()
                .next()
                .unwrap();
            tx.set(mishmesh_runtime::anim::Playback::ANIMATION, row, None)
                .unwrap();
        });
        world_at(document, 0.0, node)
    };
    let source_rest_hips = rest(&mut document, source_hips);
    let copy_rest_hips = rest(&mut document, copy_hips);
    document.with_transaction("Show", |tx| {
        let row = tx
            .rows::<mishmesh_runtime::anim::Playback>()
            .next()
            .unwrap();
        tx.set(mishmesh_runtime::anim::Playback::ANIMATION, row, Some(walk))
            .unwrap();
    });

    document.select(&[copy_skinned], SelectMode::Replace);
    document.run("anim.retarget", &json!({})).unwrap();
    let retargeted = playback(document.store()).unwrap().animation.unwrap();
    assert_ne!(retargeted, walk);
    assert_eq!(
        document
            .store()
            .get(doc::Animation::NAME, retargeted)
            .unwrap()
            .as_deref(),
        Some("Walk (Retargeted)")
    );

    for time in [0.1, 0.37, 0.6] {
        // The source pose, from Walk.
        document.with_transaction("Show", |tx| {
            let row = tx
                .rows::<mishmesh_runtime::anim::Playback>()
                .next()
                .unwrap();
            tx.set(mishmesh_runtime::anim::Playback::ANIMATION, row, Some(walk))
                .unwrap();
        });
        let source = world_at(&mut document, time, source_hips);
        document.with_transaction("Show", |tx| {
            let row = tx
                .rows::<mishmesh_runtime::anim::Playback>()
                .next()
                .unwrap();
            tx.set(
                mishmesh_runtime::anim::Playback::ANIMATION,
                row,
                Some(retargeted),
            )
            .unwrap();
        });
        let copy = world_at(&mut document, time, copy_hips);
        // The same turn from rest in the world.
        let a = rotation(source) * rotation(source_rest_hips).inverse();
        let b = rotation(copy) * rotation(copy_rest_hips).inverse();
        assert!(a.dot(b).abs() > 0.9999, "at {time}: {a} vs {b}");
        // Twice the movement from rest.
        let moved_source = source.w_axis.truncate() - source_rest_hips.w_axis.truncate();
        let moved_copy = copy.w_axis.truncate() - copy_rest_hips.w_axis.truncate();
        assert!(
            moved_copy.abs_diff_eq(moved_source * 2.0, 1e-2 * moved_source.length().max(1.0)),
            "at {time}: {moved_source} vs {moved_copy}"
        );
    }
}

#[test]
fn retargeting_needs_matching_names() {
    let mut document = files::open(&sample_file("Fox")).unwrap();
    document
        .run("node.add", &json!({"name": "Nothing Alike"}))
        .unwrap();
    assert!(document.run("anim.retarget", &json!({})).is_err());
}
