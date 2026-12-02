//! Animation playback (ADR-0016): the active animation is evaluated at the current time into a
//! derived pose, which display code reads in place of the nodes' authored (rest) transforms.
//!
//! [`Playback`] (a session table) holds the active animation, the time and whether it's playing;
//! [`NodePose`] (a derived table) holds each animated node's posed translation, rotation, scale
//! and morph weights. [`Document::maintain`](crate::Document::maintain) rebuilds the pose when
//! either the playback state or animation data changes. Sampling follows the glTF spec: step,
//! linear (rotations by spherical interpolation) and cubic spline.
//!
//! Commands: `playback.toggle` (Space), `playback.set_time` (`{"time": seconds}` or
//! `{"frame": n}`), `playback.set_animation` (`{"animation": handle}` or null for the rest pose),
//! `anim.insert_key` (I outside edit mode) and `anim.delete_key` (Alt+I).
//!
//! Keying (ADR-0016): moving a property the active animation animates (`node.set_transform`, so
//! the gizmo and the properties panel) changes a temporary [`PoseOverride`], shown until it's
//! keyed or the frame changes; Insert Keyframe keys what's shown.

use std::sync::Arc;

use mishmesh_document::{
    Animation, AnimationChannel, AnimationSampler, Asset, Interpolation, Node, TargetPath,
};
use mishmesh_mesh::primitive::AttributeData;
use mishmesh_store::{Handle, Read, Table, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};

/// What's playing. At most one row; none means the rest pose.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct Playback {
    pub animation: Option<Handle<Animation>>,
    /// Seconds, as glTF counts.
    pub time: f32,
    pub playing: bool,
}

/// One animated node's pose at the current time: the values the active animation gives it. Values
/// it doesn't animate are `None`: the node's own apply.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Derived)]
pub struct NodePose {
    #[index]
    pub node: Option<Handle<Node>>,
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
    pub weights: Option<Arc<Vec<f32>>>,
}

/// One property an animation pointer (`KHR_animation_pointer`) animates, at the current time: the
/// column of the row it's in (`table`, `row` as `index << 32 | generation`) and the fields to
/// follow within its reflected value. Display code reads it through [`Posed`](crate::posed::Posed).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Derived)]
pub struct PropertyPose {
    pub table: String,
    pub row: u64,
    pub column: String,
    pub fields: Vec<String>,
    pub value: Vec<f32>,
}

/// A temporary change to an animated node's pose (the gizmo moved an animated property), shown
/// until it's keyed or the frame changes. Session state: not undoable, not saved.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct PoseOverride {
    #[index]
    pub node: Option<Handle<Node>>,
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
}

/// A node's local translation, rotation and scale as shown: a temporary override first, then a
/// running physics simulation's pose, then the animation pose, then the node's own (rest)
/// transform.
pub fn posed_trs(read: &impl Read, node: Handle<Node>) -> ([f32; 3], [f32; 4], [f32; 3]) {
    let rest = |column| read.get(column, node).ok().copied();
    let mut trs = (
        rest(Node::TRANSLATION).unwrap_or([0.0; 3]),
        read.get(Node::ROTATION, node)
            .ok()
            .copied()
            .unwrap_or([0.0, 0.0, 0.0, 1.0]),
        read.get(Node::SCALE, node)
            .ok()
            .copied()
            .unwrap_or([1.0; 3]),
    );
    if let Some(pose) = pose_of(read, node) {
        if let Some(t) = pose.translation {
            trs.0 = t;
        }
        if let Some(r) = pose.rotation {
            trs.1 = r;
        }
        if let Some(s) = pose.scale {
            trs.2 = s;
        }
    }
    // A running physics simulation moves it after the animation (ADR-0029).
    if let Some((translation, rotation)) = crate::physics::pose_of(read, node) {
        trs.0 = translation;
        trs.1 = rotation;
    }
    if read.has_table::<PoseOverride>()
        && let Some(row) = read.rows_by(PoseOverride::NODE, node).next()
        && let Ok(o) = read.get_row(row)
    {
        trs.0 = o.translation.unwrap_or(trs.0);
        trs.1 = o.rotation.unwrap_or(trs.1);
        trs.2 = o.scale.unwrap_or(trs.2);
    }
    trs
}

/// A node's translation, rotation, scale and morph weights as shown, evaluated now rather than read
/// from the pose table (which `maintain` rebuilds, so commands run back to back would see it
/// stale): its own values, the active animation's at the current time, then a temporary override.
fn shown_now(read: &impl Read, node: Handle<Node>) -> NodePose {
    let rest = |column| read.get(column, node).ok().copied();
    let mut shown = NodePose {
        node: Some(node),
        translation: rest(Node::TRANSLATION),
        rotation: read.get(Node::ROTATION, node).ok().copied(),
        scale: read.get(Node::SCALE, node).ok().copied(),
        weights: read.get(Node::WEIGHTS, node).ok().cloned().flatten(),
    };
    if let Some(Playback {
        animation: Some(animation),
        time,
        ..
    }) = playback(read)
        && read.contains(animation)
    {
        for channel in read.rows_by(AnimationChannel::ANIMATION, animation) {
            let Ok(c) = read.get_row(channel) else {
                continue;
            };
            let Some(s) = c
                .sampler
                .filter(|_| c.target_node == Some(node))
                .and_then(|s| read.get_row(s).ok())
            else {
                continue;
            };
            let keys = s.input.values.len().max(1);
            let (width, rotation) = match c.target_path {
                TargetPath::Translation | TargetPath::Scale => (3, false),
                TargetPath::Rotation => (4, true),
                TargetPath::Weights => {
                    let per_key = s.output.count() / keys;
                    let cubic = s.interpolation == Interpolation::CubicSpline;
                    (if cubic { per_key / 3 } else { per_key }, false)
                }
                TargetPath::Other(_) => continue,
            };
            let Some(v) = sample(&s.input, &s.output, s.interpolation, width, rotation, time)
            else {
                continue;
            };
            match c.target_path {
                TargetPath::Translation => shown.translation = Some([v[0], v[1], v[2]]),
                TargetPath::Rotation => shown.rotation = Some([v[0], v[1], v[2], v[3]]),
                TargetPath::Scale => shown.scale = Some([v[0], v[1], v[2]]),
                TargetPath::Weights => shown.weights = Some(Arc::new(v)),
                TargetPath::Other(_) => {}
            }
        }
    }
    if let Some(row) = read.rows_by(PoseOverride::NODE, node).next()
        && let Ok(o) = read.get_row(row)
    {
        shown.translation = o.translation.or(shown.translation);
        shown.rotation = o.rotation.or(shown.rotation);
        shown.scale = o.scale.or(shown.scale);
    }
    shown
}

/// Whether the active animation animates `path` of `node`.
pub fn animated(read: &impl Read, node: Handle<Node>, path: &TargetPath) -> bool {
    let Some(Playback {
        animation: Some(animation),
        ..
    }) = playback(read)
    else {
        return false;
    };
    read.contains(animation)
        && read
            .rows_by(AnimationChannel::ANIMATION, animation)
            .any(|channel| {
                read.get_row(channel).is_ok_and(|c| {
                    c.target_node == Some(node) && &c.target_path == path && c.sampler.is_some()
                })
            })
}

/// Sets part of a node's temporary pose (see [`PoseOverride`]).
pub(crate) fn override_pose(
    tx: &mut Transaction<'_>,
    node: Handle<Node>,
    edit: impl FnOnce(&mut PoseOverride),
) -> Result<(), CommandError> {
    let existing = tx.rows_by(PoseOverride::NODE, node).next();
    let row = existing.unwrap_or_else(|| {
        tx.insert_row(PoseOverride {
            node: Some(node),
            ..PoseOverride::default()
        })
    });
    let mut value = tx.get_row(row)?;
    edit(&mut value);
    tx.set(PoseOverride::TRANSLATION, row, value.translation)?;
    tx.set(PoseOverride::ROTATION, row, value.rotation)?;
    tx.set(PoseOverride::SCALE, row, value.scale)?;
    Ok(())
}

/// A node's morph target weights as shown: posed, or the node's own, if any.
pub fn posed_weights(read: &impl Read, node: Handle<Node>) -> Option<Arc<Vec<f32>>> {
    pose_of(read, node)
        .and_then(|pose| pose.weights)
        .or_else(|| read.get(Node::WEIGHTS, node).ok().cloned().flatten())
}

fn pose_of(read: &impl Read, node: Handle<Node>) -> Option<NodePose> {
    // A bare document store (tests, offscreen renders) has no pose.
    if !read.has_table::<NodePose>() {
        return None;
    }
    let row = read.rows_by(NodePose::NODE, node).next()?;
    read.get_row(row).ok()
}

/// The playback state, if any.
pub fn playback(read: &impl Read) -> Option<Playback> {
    let row = read.rows::<Playback>().next()?;
    read.get_row(row).ok()
}

/// The document's frame rate (frames per second), for the timeline.
pub fn frame_rate(read: &impl Read) -> f32 {
    read.rows::<Asset>()
        .next()
        .and_then(|asset| read.get(Asset::FRAME_RATE, asset).ok().copied())
        .filter(|&fps| fps > 0.0)
        .unwrap_or(30.0)
}

/// How long an animation runs: its last key's time.
pub fn duration(read: &impl Read, animation: Handle<Animation>) -> f32 {
    read.rows_by(AnimationSampler::ANIMATION, animation)
        .filter_map(|s| read.get(AnimationSampler::INPUT, s).ok())
        .filter_map(|input| {
            let n = input.values.len();
            (n > 0).then(|| input.values.get(n - 1) as f32)
        })
        .fold(0.0, f32::max)
}

/// A sampler's value at `time`: `width` floats per key (cubic splines store an in-tangent, the
/// value and an out-tangent per key). `rotation` interpolates as a unit quaternion. `None` if the
/// sampler has no keys.
pub fn sample(
    input: &AttributeData,
    output: &AttributeData,
    interpolation: Interpolation,
    width: usize,
    rotation: bool,
    time: f32,
) -> Option<Vec<f32>> {
    let keys = input.values.len();
    if keys == 0 || width == 0 {
        return None;
    }
    let cubic = interpolation == Interpolation::CubicSpline;
    let stride = if cubic { 3 * width } else { width };
    if output.values.len() < keys * stride {
        return None;
    }
    let value = |key: usize, part: usize| -> Vec<f32> {
        // Cubic splines: part 0 in-tangent, 1 value, 2 out-tangent.
        let start = key * stride + if cubic { part * width } else { 0 };
        (start..start + width)
            .map(|i| output.values.get(i) as f32)
            .collect()
    };
    let t = |k: usize| input.values.get(k) as f32;
    let middle = if cubic { 1 } else { 0 };
    if time <= t(0) || keys == 1 {
        return Some(value(0, middle));
    }
    if time >= t(keys - 1) {
        return Some(value(keys - 1, middle));
    }
    // The last key at or before `time`.
    let k = (0..keys - 1).rev().find(|&k| t(k) <= time).unwrap_or(0);
    let (t0, t1) = (t(k), t(k + 1));
    let dt = t1 - t0;
    let s = if dt > 0.0 { (time - t0) / dt } else { 0.0 };
    let result = match interpolation {
        Interpolation::Step => value(k, 0),
        Interpolation::Linear if rotation => slerp(&value(k, 0), &value(k + 1, 0), s),
        Interpolation::Linear => {
            let (a, b) = (value(k, 0), value(k + 1, 0));
            a.iter().zip(&b).map(|(a, b)| a + (b - a) * s).collect()
        }
        Interpolation::CubicSpline => {
            let (v0, b0) = (value(k, 1), value(k, 2));
            let (v1, a1) = (value(k + 1, 1), value(k + 1, 0));
            let (s2, s3) = (s * s, s * s * s);
            let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
            let h10 = s3 - 2.0 * s2 + s;
            let h01 = -2.0 * s3 + 3.0 * s2;
            let h11 = s3 - s2;
            (0..width)
                .map(|i| h00 * v0[i] + h10 * dt * b0[i] + h01 * v1[i] + h11 * dt * a1[i])
                .collect()
        }
    };
    Some(if rotation { normalized(result) } else { result })
}

fn normalized(q: Vec<f32>) -> Vec<f32> {
    let length = q.iter().map(|x| x * x).sum::<f32>().sqrt();
    if length > 0.0 {
        q.iter().map(|x| x / length).collect()
    } else {
        vec![0.0, 0.0, 0.0, 1.0]
    }
}

/// Spherical interpolation between unit quaternions, the short way round.
fn slerp(a: &[f32], b: &[f32], s: f32) -> Vec<f32> {
    let mut dot: f32 = a.iter().zip(b).map(|(a, b)| a * b).sum();
    let b: Vec<f32> = if dot < 0.0 {
        dot = -dot;
        b.iter().map(|x| -x).collect()
    } else {
        b.to_vec()
    };
    if dot > 0.9995 {
        // Nearly the same: linear is exact enough and avoids dividing by ~0.
        return normalized(a.iter().zip(&b).map(|(a, b)| a + (b - a) * s).collect());
    }
    let angle = dot.clamp(-1.0, 1.0).acos();
    let (wa, wb) = (
        ((1.0 - s) * angle).sin() / angle.sin(),
        (s * angle).sin() / angle.sin(),
    );
    a.iter().zip(&b).map(|(a, b)| wa * a + wb * b).collect()
}

/// Replaces the pose with the active animation's at the current time (empty for the rest pose),
/// dropping temporary pose changes: the frame or the animation changed, or keys were set.
pub(crate) fn rebuild_pose(tx: &mut Transaction<'_>) {
    for row in tx.rows::<NodePose>().collect::<Vec<_>>() {
        let _ = tx.delete(row);
    }
    for row in tx.rows::<PoseOverride>().collect::<Vec<_>>() {
        let _ = tx.delete(row);
    }
    for row in tx.rows::<PropertyPose>().collect::<Vec<_>>() {
        let _ = tx.delete(row);
    }
    let Some(Playback {
        animation: Some(animation),
        time,
        ..
    }) = playback(tx)
    else {
        return;
    };
    if !tx.contains(animation) {
        return;
    }
    let mut poses: Vec<NodePose> = Vec::new();
    let mut properties: Vec<PropertyPose> = Vec::new();
    for channel in tx
        .rows_by(AnimationChannel::ANIMATION, animation)
        .collect::<Vec<_>>()
    {
        let Ok(mut c) = tx.get_row(channel) else {
            continue;
        };
        // KHR_animation_pointer: node transforms and weights join the node's pose; any other
        // property becomes a property pose.
        let mut weight = None;
        if let Some(pointer) = mishmesh_document::channel_pointer(tx, channel)
            && let Some(sampler) = c.sampler.and_then(|s| tx.get_row(s).ok())
        {
            use mishmesh_gltf::pointer::Property;
            let Some((owner, _)) = mishmesh_gltf::pointer::owner(&pointer) else {
                continue;
            };
            match mishmesh_gltf::pointer::property(owner, &pointer.path) {
                Some(Property::Node(path)) => {
                    c.target_node = pointer.node;
                    c.target_path = path;
                }
                Some(Property::Weight(index)) => {
                    c.target_node = pointer.node;
                    weight = Some(index);
                }
                Some(Property::Column {
                    table,
                    key,
                    column,
                    fields,
                }) => {
                    let keys = sampler.input.values.len().max(1);
                    let per_key = sampler.output.values.len() / keys;
                    let width = if sampler.interpolation == Interpolation::CubicSpline {
                        per_key / 3
                    } else {
                        per_key
                    };
                    if let Some((_, row)) =
                        mishmesh_gltf::pointer::target_row(tx, &pointer, table, key)
                        && let Some(value) = sample(
                            &sampler.input,
                            &sampler.output,
                            sampler.interpolation,
                            width,
                            false,
                            time,
                        )
                    {
                        properties.push(PropertyPose {
                            table: table.to_owned(),
                            row: u64::from(row.index) << 32 | u64::from(row.generation),
                            column: column.to_owned(),
                            fields: fields.iter().map(|f| (*f).to_owned()).collect(),
                            value,
                        });
                    }
                    continue;
                }
                None => continue,
            }
        }
        let (Some(node), Some(sampler)) = (c.target_node, c.sampler) else {
            continue;
        };
        let Ok(s) = tx.get_row(sampler) else { continue };
        if let Some(index) = weight {
            let Some(value) = sample(&s.input, &s.output, s.interpolation, 1, false, time) else {
                continue;
            };
            let pose = pose_for(&mut poses, node);
            let mut weights = pose
                .weights
                .as_deref()
                .cloned()
                .or_else(|| rest_weights(tx, node))
                .unwrap_or_default();
            if weights.len() <= index {
                weights.resize(index + 1, 0.0);
            }
            weights[index] = value[0];
            pose.weights = Some(Arc::new(weights));
            continue;
        }
        let keys = s.input.values.len().max(1);
        let (width, rotation) = match &c.target_path {
            TargetPath::Translation | TargetPath::Scale => (3, false),
            TargetPath::Rotation => (4, true),
            TargetPath::Weights => {
                let per_key = s.output.count() / keys;
                let targets = if s.interpolation == Interpolation::CubicSpline {
                    per_key / 3
                } else {
                    per_key
                };
                (targets, false)
            }
            TargetPath::Other(_) => continue,
        };
        let Some(value) = sample(&s.input, &s.output, s.interpolation, width, rotation, time)
        else {
            continue;
        };
        let pose = pose_for(&mut poses, node);
        match &c.target_path {
            TargetPath::Translation => pose.translation = Some([value[0], value[1], value[2]]),
            TargetPath::Scale => pose.scale = Some([value[0], value[1], value[2]]),
            TargetPath::Rotation => pose.rotation = Some([value[0], value[1], value[2], value[3]]),
            TargetPath::Weights => pose.weights = Some(Arc::new(value)),
            TargetPath::Other(_) => {}
        }
    }
    for pose in poses {
        tx.insert_row(pose);
    }
    for property in properties {
        tx.insert_row(property);
    }
}

/// The pose being built for `node`, added if it has none yet.
fn pose_for(poses: &mut Vec<NodePose>, node: Handle<Node>) -> &mut NodePose {
    let index = poses
        .iter()
        .position(|p| p.node == Some(node))
        .unwrap_or_else(|| {
            poses.push(NodePose {
                node: Some(node),
                ..NodePose::default()
            });
            poses.len() - 1
        });
    &mut poses[index]
}

/// A node's own morph weights, or its mesh's default ones.
fn rest_weights(read: &impl Read, node: Handle<Node>) -> Option<Vec<f32>> {
    if let Some(weights) = read.get(Node::WEIGHTS, node).ok().cloned().flatten() {
        return Some((*weights).clone());
    }
    let mesh = read.get(Node::MESH, node).ok().copied().flatten()?;
    let weights = read
        .get(mishmesh_document::Mesh::WEIGHTS, mesh)
        .ok()
        .cloned()
        .flatten()?;
    Some((*weights).clone())
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(TogglePlayback);
    registry.register(SetTime);
    registry.register(SetAnimation);
    registry.register(InsertKey);
    registry.register(DeleteKey);
}

/// The current time on the timeline's frame grid, where keys go.
pub(crate) fn key_time(read: &impl Read) -> f32 {
    let fps = frame_rate(read);
    let time = playback(read).map_or(0.0, |p| p.time);
    (time * fps).round() / fps
}

/// Two key times this close are the same key.
pub(crate) const SAME_KEY: f32 = 1e-4;

/// Keys `values` for `path` of `node` at `time` in `animation`: into the channel's sampler if
/// there is one (replacing a key at that time), else a new linear sampler and channel.
pub(crate) fn set_key(
    tx: &mut Transaction<'_>,
    animation: Handle<Animation>,
    node: Handle<Node>,
    path: TargetPath,
    time: f32,
    values: &[f32],
) -> Result<(), CommandError> {
    use mishmesh_mesh::primitive::{ElementKind, Encoding, Values};
    use mishmesh_store::OrderKey;

    let channel = tx
        .rows_by_ordered(
            AnimationChannel::ANIMATION,
            animation,
            AnimationChannel::ORDER,
        )
        .into_iter()
        .find(|&c| {
            tx.get_row(c).is_ok_and(|c| {
                c.target_node == Some(node) && c.target_path == path && c.sampler.is_some()
            })
        });
    let width = values.len();
    let kind = match path {
        TargetPath::Translation | TargetPath::Scale => ElementKind::Vec3,
        TargetPath::Rotation => ElementKind::Vec4,
        _ => ElementKind::Scalar,
    };
    let Some(channel) = channel else {
        let samplers: Vec<OrderKey> = tx
            .rows_by(AnimationSampler::ANIMATION, animation)
            .filter_map(|s| tx.get(AnimationSampler::ORDER, s).ok().cloned())
            .collect();
        let channels: Vec<OrderKey> = tx
            .rows_by(AnimationChannel::ANIMATION, animation)
            .filter_map(|c| tx.get(AnimationChannel::ORDER, c).ok().cloned())
            .collect();
        let after = |key: Option<OrderKey>| key.map_or_else(OrderKey::first, |k| k.after());
        let sampler_order = after(samplers.into_iter().max());
        let channel_order = after(channels.into_iter().max());
        let sampler = tx.insert_row(AnimationSampler {
            animation: Some(animation),
            order: sampler_order,
            input: Arc::new(AttributeData {
                encoding: Encoding {
                    kind: ElementKind::Scalar,
                    ..Encoding::default()
                },
                values: Values::F32(vec![time]),
            }),
            output: Arc::new(AttributeData {
                encoding: Encoding {
                    kind,
                    ..Encoding::default()
                },
                values: Values::F32(values.to_vec()),
            }),
            ..AnimationSampler::default()
        });
        tx.insert_row(AnimationChannel {
            animation: Some(animation),
            order: channel_order,
            sampler: Some(sampler),
            target_node: Some(node),
            target_path: path,
            ..AnimationChannel::default()
        });
        return Ok(());
    };
    let sampler = tx
        .get(AnimationChannel::SAMPLER, channel)?
        .expect("found with a sampler");
    let s = tx.get_row(sampler)?;
    let cubic = s.interpolation == Interpolation::CubicSpline;
    let stride = if cubic { 3 * width } else { width };
    let mut times: Vec<f32> = (0..s.input.values.len())
        .map(|i| s.input.values.get(i) as f32)
        .collect();
    let mut output: Vec<f32> = (0..s.output.values.len())
        .map(|i| s.output.values.get(i) as f32)
        .collect();
    if output.len() != times.len() * stride {
        return Err(CommandError::InvalidArguments(format!(
            "the {path:?} sampler's keys don't match its values"
        )));
    }
    // A cubic key is an in-tangent, the value and an out-tangent: flat tangents for new keys.
    let key: Vec<f32> = if cubic {
        [vec![0.0; width], values.to_vec(), vec![0.0; width]].concat()
    } else {
        values.to_vec()
    };
    match times.iter().position(|&t| (t - time).abs() < SAME_KEY) {
        Some(k) if cubic => {
            output[k * stride + width..k * stride + 2 * width].copy_from_slice(values)
        }
        Some(k) => output[k * stride..(k + 1) * stride].copy_from_slice(values),
        None => {
            let k = times.partition_point(|&t| t < time);
            times.insert(k, time);
            output.splice(k * stride..k * stride, key);
        }
    }
    let input = AttributeData {
        encoding: s.input.encoding,
        values: Values::F32(times),
    };
    let output = AttributeData {
        encoding: s.output.encoding,
        values: Values::F32(output),
    };
    tx.set(AnimationSampler::INPUT, sampler, Arc::new(input))?;
    tx.set(AnimationSampler::OUTPUT, sampler, Arc::new(output))?;
    Ok(())
}

/// Keys what was changed of the selected nodes at the current frame, in the active animation,
/// creating one if there's none (I, outside edit mode): an animated translation, rotation or
/// scale moved since the frame changed (its temporary pose), and an unanimated one away from its
/// default (morph weights away from zero, for meshes with targets). Tracks left alone keep their
/// keys. A node the animation doesn't move yet, at rest, gets translation and rotation keys.
struct InsertKey;

impl Command for InsertKey {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.insert_key",
            label: "Insert Keyframe",
            menu: Some("Animation"),
            shortcuts: &["I"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        // In edit mode I is inset.
        !context.selection.is_empty() && context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        let time = key_time(tx);
        let animation = active_or_new(tx)?;
        for &node in &context.selection {
            if !tx.contains(node) {
                continue;
            }
            let shown = shown_now(tx, node);
            let translation = shown.translation.unwrap_or([0.0; 3]);
            let rotation = shown.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
            let scale = shown.scale.unwrap_or([1.0; 3]);
            let changed = tx
                .rows_by(PoseOverride::NODE, node)
                .next()
                .and_then(|row| tx.get_row(row).ok())
                .unwrap_or_default();
            // What was changed: moved while animated (a temporary pose), or not animated and away
            // from the default. Tracks left alone keep their keys, so keying a move doesn't touch
            // a rotation the animation already has.
            let wanted = [
                (
                    TargetPath::Translation,
                    translation.to_vec(),
                    changed.translation.is_some(),
                    translation != [0.0; 3],
                ),
                (
                    TargetPath::Rotation,
                    rotation.to_vec(),
                    changed.rotation.is_some(),
                    rotation != [0.0, 0.0, 0.0, 1.0],
                ),
                (
                    TargetPath::Scale,
                    scale.to_vec(),
                    changed.scale.is_some(),
                    scale != [1.0; 3],
                ),
            ];
            let tracked = |tx: &Transaction<'_>, path: &TargetPath| animated(tx, node, path);
            let mut keyed = false;
            for (path, values, overridden, moved) in &wanted {
                if *overridden || (!tracked(tx, path) && *moved) {
                    set_key(tx, animation, node, path.clone(), time, values)?;
                    keyed = true;
                }
            }
            let targets = tx
                .get(Node::MESH, node)?
                .and_then(|mesh| {
                    tx.rows_by(mishmesh_document::Primitive::MESH, mesh)
                        .filter_map(|p| tx.get(mishmesh_document::Primitive::TARGETS, p).ok())
                        .map(|t| t.len())
                        .max()
                })
                .unwrap_or(0);
            if targets > 0 && !tracked(tx, &TargetPath::Weights) {
                let mut weights = shown
                    .weights
                    .map(|w| w.to_vec())
                    .or_else(|| {
                        let mesh = tx.get(Node::MESH, node).ok().copied().flatten()?;
                        tx.get(mishmesh_document::Mesh::WEIGHTS, mesh)
                            .ok()
                            .cloned()
                            .flatten()
                            .map(|w| w.to_vec())
                    })
                    .unwrap_or_default();
                weights.resize(targets, 0.0);
                if weights.iter().any(|&w| w != 0.0) {
                    set_key(tx, animation, node, TargetPath::Weights, time, &weights)?;
                    keyed = true;
                }
            }
            // A node the animation doesn't move yet, at rest: its translation and rotation, so I
            // always starts something (scale only once it's changed).
            let has_tracks = [
                TargetPath::Translation,
                TargetPath::Rotation,
                TargetPath::Scale,
                TargetPath::Weights,
            ]
            .iter()
            .any(|path| tracked(tx, path));
            if !keyed && !has_tracks {
                set_key(
                    tx,
                    animation,
                    node,
                    TargetPath::Translation,
                    time,
                    &translation,
                )?;
                set_key(tx, animation, node, TargetPath::Rotation, time, &rotation)?;
            }
        }
        Ok(())
    }
}

/// Deletes the selected nodes' keys at the current frame in the active animation (Alt+I); a
/// sampler left without keys goes with its channels.
struct DeleteKey;

impl Command for DeleteKey {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.delete_key",
            label: "Delete Keyframe",
            menu: Some("Animation"),
            shortcuts: &["Alt+I"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        !context.selection.is_empty() && context.edit.is_none() && context.animations
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        use mishmesh_mesh::primitive::Values;

        let time = key_time(tx);
        let Some(animation) = playback(tx)
            .and_then(|p| p.animation)
            .filter(|&a| tx.contains(a))
        else {
            return Ok(());
        };
        let channels: Vec<_> = tx
            .rows_by(AnimationChannel::ANIMATION, animation)
            .filter(|&c| {
                tx.get(AnimationChannel::TARGET_NODE, c)
                    .is_ok_and(|n| n.is_some_and(|n| context.selection.contains(&n)))
            })
            .collect();
        for channel in channels {
            let Some(sampler) = *tx.get(AnimationChannel::SAMPLER, channel)? else {
                continue;
            };
            if !tx.contains(sampler) {
                continue;
            }
            let s = tx.get_row(sampler)?;
            let keys = s.input.values.len();
            let Some(k) =
                (0..keys).find(|&k| (s.input.values.get(k) as f32 - time).abs() < SAME_KEY)
            else {
                continue;
            };
            if keys == 1 {
                // Nothing left to animate: the sampler and every channel using it go.
                let users: Vec<_> = tx
                    .rows_by(AnimationChannel::ANIMATION, animation)
                    .filter(|&c| {
                        tx.get(AnimationChannel::SAMPLER, c)
                            .is_ok_and(|s| *s == Some(sampler))
                    })
                    .collect();
                for user in users {
                    tx.delete(user)?;
                }
                tx.delete(sampler)?;
                continue;
            }
            let stride = s.output.values.len() / keys;
            let times: Vec<f32> = (0..keys)
                .filter(|&i| i != k)
                .map(|i| s.input.values.get(i) as f32)
                .collect();
            let output: Vec<f32> = (0..s.output.values.len())
                .filter(|&i| i / stride != k)
                .map(|i| s.output.values.get(i) as f32)
                .collect();
            tx.set(
                AnimationSampler::INPUT,
                sampler,
                Arc::new(AttributeData {
                    encoding: s.input.encoding,
                    values: Values::F32(times),
                }),
            )?;
            tx.set(
                AnimationSampler::OUTPUT,
                sampler,
                Arc::new(AttributeData {
                    encoding: s.output.encoding,
                    values: Values::F32(output),
                }),
            )?;
        }
        Ok(())
    }
}

/// The times of the keys of `nodes` in the active animation, sorted, for the timeline.
pub fn key_times(read: &impl Read, nodes: &[Handle<Node>]) -> Vec<f32> {
    let Some(animation) = playback(read)
        .and_then(|p| p.animation)
        .filter(|&a| read.contains(a))
    else {
        return Vec::new();
    };
    let mut times: Vec<f32> = read
        .rows_by(AnimationChannel::ANIMATION, animation)
        .filter_map(|c| read.get_row(c).ok())
        .filter(|c| c.target_node.is_some_and(|n| nodes.contains(&n)))
        .filter_map(|c| read.get_row(c.sampler?).ok())
        .flat_map(|s| {
            (0..s.input.values.len())
                .map(|i| s.input.values.get(i) as f32)
                .collect::<Vec<_>>()
        })
        .collect();
    times.sort_by(f32::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < SAME_KEY);
    times
}

/// The active animation, or a new one made active if there's none.
pub(crate) fn active_or_new(tx: &mut Transaction<'_>) -> Result<Handle<Animation>, CommandError> {
    if let Some(animation) = playback(tx)
        .and_then(|p| p.animation)
        .filter(|&a| tx.contains(a))
    {
        return Ok(animation);
    }
    let animation = tx.insert_row(Animation {
        name: Some("Animation".into()),
        ..Animation::default()
    });
    let row = playback_row(tx);
    tx.set(Playback::ANIMATION, row, Some(animation))?;
    Ok(animation)
}

/// Makes `animation` the active one (`None`: the rest pose, which doesn't play).
pub(crate) fn show_animation(
    tx: &mut Transaction<'_>,
    animation: Option<Handle<Animation>>,
) -> Result<(), CommandError> {
    let row = playback_row(tx);
    tx.set(Playback::ANIMATION, row, animation)?;
    if animation.is_none() {
        tx.set(Playback::PLAYING, row, false)?;
    }
    Ok(())
}

/// The playback row, created if missing.
fn playback_row(tx: &mut Transaction<'_>) -> Handle<Playback> {
    let existing = tx.rows::<Playback>().next();
    existing.unwrap_or_else(|| tx.insert_row(Playback::default()))
}

/// Plays or pauses the active animation (Space). Frontends advance the time while it plays.
struct TogglePlayback;

impl Command for TogglePlayback {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "playback.toggle",
            label: "Play/Pause",
            menu: Some("Animation"),
            shortcuts: &["Space"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.animations
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        let row = playback_row(tx);
        let playing = *tx.get(Playback::PLAYING, row)?;
        tx.set(Playback::PLAYING, row, !playing)?;
        Ok(())
    }
}

/// Moves to a time: `{"time": seconds}`, or `{"frame": n}` at the document's frame rate.
struct SetTime;

impl Command for SetTime {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "playback.set_time",
            label: "Set Time",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let time = match (args.get("time"), args.get("frame")) {
            (Some(t), _) => t.as_f64(),
            (None, Some(f)) => f.as_f64().map(|f| f / f64::from(frame_rate(tx))),
            (None, None) => None,
        }
        .filter(|t| t.is_finite())
        .ok_or_else(|| CommandError::InvalidArguments("give `time` (seconds) or `frame`".into()))?;
        let row = playback_row(tx);
        tx.set(Playback::TIME, row, time as f32)?;
        Ok(())
    }
}

/// Makes an animation the active one: `{"animation": <handle>}`, or null for the rest pose.
struct SetAnimation;

impl Command for SetAnimation {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "playback.set_animation",
            label: "Set Animation",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let animation = match args.get("animation") {
            None | Some(Value::Null) => None,
            Some(_) => {
                let animation: Handle<Animation> = handle_arg(args, "animation")?;
                if !tx.contains(animation) {
                    return Err(CommandError::Stale(
                        "that animation no longer exists".into(),
                    ));
                }
                Some(animation)
            }
        };
        show_animation(tx, animation)
    }
}
