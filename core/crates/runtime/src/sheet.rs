//! The timeline's dope sheet (ADR-0025): the active animation's channels as rows (a summary, each
//! target, each animated property) with their keys' times, and the commands that edit keys.
//!
//! glTF keys every component of a property at once and sets interpolation per sampler, so a
//! property row is one channel and the smallest thing a key belongs to. Channels can share a
//! sampler: editing keys of one gives it its own copy first, unless every channel sharing it is
//! edited alike, and `anim.assign_sampler` shares keys again.
//!
//! Commands, keys being `[{"channel": id, "time": seconds}]`:
//! - `anim.move_keys` `{"keys", "offset": seconds}`: moves them in time (not before 0); a moved key
//!   replaces one already at its new time.
//! - `anim.delete_keys` `{"keys"}`: a channel left without keys goes, with its sampler.
//! - `anim.paste_keys` `{"keys", "at": seconds}`: copies them into their channels, the earliest
//!   at `at`, replacing keys at those times.
//! - `anim.set_interpolation` `{"channels": [id], "interpolation": "step" | "linear" | "cubic"}`:
//!   cubic splines get tangents through the neighbouring keys (Catmull-Rom).
//! - `anim.assign_sampler` `{"channel", "sampler"}` shares another channel's keys; `anim.unshare`
//!   `{"channel"}` gives a channel its own copy.
//! - `anim.new` `{"name"?}` makes an animation and makes it the active one.
//! - `anim.add_track` `{"table", "row", "property"}` animates a property of a node, material,
//!   light or camera (a `KHR_animation_pointer` path below it, such as `translation` or
//!   `pbrMetallicRoughness/baseColorFactor`) in the active animation (a new one if none), with a
//!   key at the current frame holding its value. Node transforms and weights are plain channels;
//!   the rest are animation pointers. [`tracks`] lists what each selected object can animate.
//! - `anim.snap_keys` `{"keys"}`: moves each to the nearest frame.
//! - `anim.set_values` `{"keys": [{"channel", "time", "component", "value", "part"?}]}`: sets one
//!   value of each key, for the graph: its value (`"value"`, the default), a cubic spline's
//!   in- or out-tangent (`"in"`, `"out"`, per second), or one of a rotation's XYZ Euler angles in
//!   degrees (`"euler"`, the quaternion staying a unit one).

use std::collections::BTreeMap;
use std::sync::Arc;

use mishmesh_document::{
    Animation, AnimationChannel, AnimationSampler, ChannelPointer, Interpolation, Material, Node,
    NodeLight, Primitive, SkinJoint, TargetPath,
};
use mishmesh_gltf::pointer::{Owner, Property};
use mishmesh_mesh::primitive::{AttributeData, Values};
use mishmesh_store::{Dynamic, Handle, OrderKey, Read, Reflect, RowRef, Transaction};
use serde_json::{Value, json};

use crate::anim::{SAME_KEY, playback};
use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg, unpack};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(MoveKeys);
    registry.register(DeleteKeys);
    registry.register(PasteKeys);
    registry.register(SetInterpolation);
    registry.register(AssignSampler);
    registry.register(Unshare);
    registry.register(NewAnimation);
    registry.register(AddTrack);
    registry.register(SnapKeys);
    registry.register(SetValues);
}

fn packed<T>(handle: Handle<T>) -> u64 {
    let row = handle.row();
    u64::from(row.index) << 32 | u64::from(row.generation)
}

/// What a channel animates: the object (its table and row) and the property's name.
struct Target {
    table: &'static str,
    row: u64,
    node: Option<Handle<Node>>,
    material: Option<Handle<Material>>,
    light: Option<Handle<mishmesh_document::Light>>,
    camera: Option<Handle<mishmesh_document::Camera>>,
    mesh: Option<Handle<mishmesh_document::Mesh>>,
    property: String,
}

fn path_label(path: &TargetPath) -> String {
    match path {
        TargetPath::Translation => "Translation".into(),
        TargetPath::Rotation => "Rotation".into(),
        TargetPath::Scale => "Scale".into(),
        TargetPath::Weights => "Weights".into(),
        TargetPath::Other(other) => other.clone(),
    }
}

fn target(read: &impl Read, channel: Handle<AnimationChannel>) -> Option<Target> {
    let c = read.get_row(channel).ok()?;
    let mut target = Target {
        table: "Node",
        row: 0,
        node: c.target_node,
        material: None,
        light: None,
        camera: None,
        mesh: None,
        property: path_label(&c.target_path),
    };
    // KHR_animation_pointer: the object it points into, and the property's last name.
    if let Some(pointer) = mishmesh_document::channel_pointer(read, channel) {
        target.node = pointer.node;
        target.material = pointer.material;
        target.light = pointer.light;
        target.camera = pointer.camera;
        target.mesh = pointer.mesh;
        target.property = mishmesh_gltf::pointer::label(&pointer.path);
    }
    if let Some(node) = target.node {
        target.row = packed(node);
    } else if let Some(material) = target.material {
        (target.table, target.row) = ("Material", packed(material));
    } else if let Some(light) = target.light {
        (target.table, target.row) = ("Light", packed(light));
    } else if let Some(mesh) = target.mesh {
        (target.table, target.row) = ("Mesh", packed(mesh));
    } else {
        let camera = target.camera?;
        (target.table, target.row) = ("Camera", packed(camera));
    }
    Some(target)
}

/// Whether the target belongs to the selection: a selected node, one inside it, or a joint of a
/// selected node's skin (so selecting a character lists its skeleton, as selecting an armature
/// does in Blender); or a material, light or camera a selected node uses.
fn selected(read: &impl Read, target: &Target, selection: &[Handle<Node>]) -> bool {
    if let Some(node) = target.node {
        let mut at = Some(node);
        // Bounded, in case of a parent cycle in a broken file.
        for _ in 0..256 {
            let Some(n) = at else { break };
            if selection.contains(&n) {
                return true;
            }
            at = read.get(Node::PARENT, n).ok().copied().flatten();
        }
        return selection.iter().any(|&s| {
            read.get(Node::SKIN, s)
                .ok()
                .copied()
                .flatten()
                .is_some_and(|skin| {
                    read.rows_by(SkinJoint::SKIN, skin)
                        .any(|j| read.get(SkinJoint::NODE, j).is_ok_and(|n| *n == Some(node)))
                })
        });
    }
    selection.iter().any(|&node| {
        let Ok(n) = read.get_row(node) else {
            return false;
        };
        if let Some(material) = target.material {
            return n.mesh.is_some_and(|mesh| {
                read.rows_by(Primitive::MESH, mesh).any(|p| {
                    read.get(Primitive::MATERIAL, p)
                        .is_ok_and(|m| *m == Some(material))
                })
            });
        }
        if let Some(light) = target.light {
            return read.has_table::<NodeLight>()
                && read.rows_by(NodeLight::NODE, node).any(|l| {
                    read.get(NodeLight::LIGHT, l)
                        .is_ok_and(|x| *x == Some(light))
                });
        }
        if target.mesh.is_some() {
            return n.mesh == target.mesh;
        }
        target.camera.is_some() && n.camera == target.camera
    })
}

fn times(sampler: &AnimationSampler) -> Vec<f32> {
    (0..sampler.input.values.len())
        .map(|i| sampler.input.values.get(i) as f32)
        .collect()
}

fn interpolation_name(interpolation: Interpolation) -> &'static str {
    match interpolation {
        Interpolation::Step => "step",
        Interpolation::Linear => "linear",
        Interpolation::CubicSpline => "cubic",
    }
}

/// Merges `more` into the sorted, de-duplicated `keys`.
fn gather(keys: &mut Vec<f32>, more: &[f32]) {
    keys.extend_from_slice(more);
    keys.sort_by(f32::total_cmp);
    keys.dedup_by(|a, b| (*a - *b).abs() < SAME_KEY);
}

/// A target's name, table and row, its gathered keys and its channels' rows.
type TargetRows = (String, &'static str, u64, Vec<f32>, Vec<Value>);

/// The dope sheet of the active animation, as JSON:
///
/// ```json
/// {"animation": id | null, "duration": seconds,
///  "rows": [{"kind": "summary" | "target" | "channel", "depth", "label", "keys": [seconds],
///            "table"?, "row"?,                       // a target's object
///            "channel"?, "sampler"?, "interpolation"?, "kind_of"?, // a channel
///            "shared"?: ["Target · Property"]}]}    // channels sharing its sampler
/// ```
///
/// `kind_of` says which channels can share keys (the same property, as many values per key).
/// With `only_selected`, only the channels of the selected nodes, the nodes inside them and their
/// skins' joints (and of the materials, lights and cameras they use) are listed; the summary
/// gathers what's listed.
pub fn sheet(read: &impl Read, only_selected: bool) -> Value {
    let Some(animation) = playback(read)
        .and_then(|p| p.animation)
        .filter(|&a| read.contains(a))
    else {
        return json!({ "animation": null, "duration": 0.0, "rows": [] });
    };
    let selection = crate::selection::selected(read);
    let channels = read.rows_by_ordered(
        AnimationChannel::ANIMATION,
        animation,
        AnimationChannel::ORDER,
    );
    // Who uses each sampler, for the shared warnings.
    let mut users: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    let mut listed = Vec::new();
    let mut targets: Vec<TargetRows> = Vec::new();
    for &channel in &channels {
        let Ok(c) = read.get_row(channel) else {
            continue;
        };
        let (Some(target), Some(sampler)) = (target(read, channel), c.sampler) else {
            continue;
        };
        let Ok(s) = read.get_row(sampler) else {
            continue;
        };
        let name = match target.table {
            "Node" => crate::inspector::name(read, "Node", unpack::<Node>(target.row).row())
                .unwrap_or_else(|| "Node".into()),
            table => crate::inspector::name(read, table, unpack::<Node>(target.row).row())
                .unwrap_or_else(|| table.into()),
        };
        users
            .entry(packed(sampler))
            .or_default()
            .push(format!("{name} · {}", target.property));
        if only_selected && !selected(read, &target, &selection) {
            continue;
        }
        let keys = times(&s);
        let per_key = s.output.values.len() / keys.len().max(1);
        let width = if s.interpolation == Interpolation::CubicSpline {
            per_key / 3
        } else {
            per_key
        };
        listed.push((channel, sampler, format!("{name} · {}", target.property)));
        // For the graph: each key's values (and a cubic spline's tangents), `width` per key.
        let all = read_keys(&s);
        let cubic = s.interpolation == Interpolation::CubicSpline;
        let part = |p: usize| -> Vec<f32> {
            all.values
                .iter()
                .flat_map(|v| {
                    let start = if cubic { p * width } else { 0 };
                    v.get(start..start + width).unwrap_or_default().to_vec()
                })
                .collect()
        };
        let rotation = c.target_path == TargetPath::Rotation || target.property == "Rotation";
        let mut row = json!({
            "kind": "channel",
            "depth": 2,
            "label": target.property,
            "keys": keys,
            "channel": packed(channel),
            "sampler": packed(sampler),
            "interpolation": interpolation_name(s.interpolation),
            "kind_of": format!("{}:{width}", target.property),
            "width": width,
            "rotation": rotation,
            "values": part(1),
        });
        if rotation && width == 4 {
            // Rotations graph as Euler angles, each its own curve (a quaternion's components
            // change together), with the curve between keys sampled as playback turns.
            let (values, curve) = euler_curves(&s, &keys);
            row["width"] = json!(3);
            row["values"] = json!(values);
            row["curve"] = json!(curve);
        } else if cubic {
            row["in_tangents"] = json!(part(0));
            row["out_tangents"] = json!(part(2));
        }
        match targets
            .iter_mut()
            .find(|t| t.1 == target.table && t.2 == target.row)
        {
            Some(t) => {
                gather(&mut t.3, &keys);
                t.4.push(row);
            }
            None => targets.push((name, target.table, target.row, keys.clone(), vec![row])),
        }
    }
    let mut summary = Vec::new();
    let mut rows = Vec::new();
    for (name, table, row, keys, mut channel_rows) in targets {
        gather(&mut summary, &keys);
        for channel_row in &mut channel_rows {
            let sampler = channel_row["sampler"].as_u64().unwrap_or(0);
            let own = listed
                .iter()
                .find(|l| packed(l.0) == channel_row["channel"].as_u64().unwrap_or(0))
                .map(|l| l.2.clone());
            let others: Vec<String> = users
                .get(&sampler)
                .map(|u| {
                    u.iter()
                        .filter(|n| Some(*n) != own.as_ref())
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if !others.is_empty() {
                channel_row["shared"] = json!(others);
            }
        }
        rows.push(json!({
            "kind": "target", "depth": 1, "label": name, "keys": keys, "table": table, "row": row,
        }));
        rows.extend(channel_rows);
    }
    let mut all =
        vec![json!({ "kind": "summary", "depth": 0, "label": "Summary", "keys": summary })];
    all.extend(rows);
    json!({
        "animation": packed(animation),
        "duration": crate::anim::duration(read, animation),
        "rows": all,
    })
}

/// A sampler's keys: times, and each key's values (cubic splines: in-tangent, value,
/// out-tangent).
/// Samples a rotation curve takes between two keys, for the graph.
pub const CURVE_STEPS: usize = 16;

/// A rotation sampler's keys as XYZ Euler degrees (3 per key), and between each pair of keys
/// `CURVE_STEPS - 1` samples of the curve (3 each), every angle kept within 180° of the one
/// before it so the curves run on rather than wrapping.
fn euler_curves(sampler: &AnimationSampler, keys: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let at = |time: f32| {
        let q = crate::anim::sample(
            &sampler.input,
            &sampler.output,
            sampler.interpolation,
            4,
            true,
            time,
        )
        .unwrap_or_else(|| vec![0.0, 0.0, 0.0, 1.0]);
        crate::math::euler_degrees_from_quat([q[0], q[1], q[2], q[3]])
    };
    let mut previous: Option<[f32; 3]> = None;
    let mut next = |euler: [f32; 3]| {
        let euler = match previous {
            Some(before) => compatible_euler(euler, before),
            None => euler,
        };
        previous = Some(euler);
        euler
    };
    let (mut values, mut curve) = (Vec::new(), Vec::new());
    for (k, &time) in keys.iter().enumerate() {
        values.extend(next(at(time)));
        if let Some(&end) = keys.get(k + 1) {
            for i in 1..CURVE_STEPS {
                curve.extend(next(
                    at(time + (end - time) * i as f32 / CURVE_STEPS as f32),
                ));
            }
        }
    }
    (values, curve)
}

/// Of the Euler angles turning the same as `euler`, the ones nearest `before`: each angle
/// moved by whole turns, and the other solution (X and Z half a turn on, Y mirrored about 90°)
/// tried too, so a turn about Y past 90° runs on in Y instead of flipping X and Z by 180°.
fn compatible_euler(euler: [f32; 3], before: [f32; 3]) -> [f32; 3] {
    let near = |e: [f32; 3]| -> [f32; 3] {
        std::array::from_fn(|i| e[i] + 360.0 * ((before[i] - e[i]) / 360.0).round())
    };
    let distance = |e: [f32; 3]| (0..3).map(|i| (e[i] - before[i]).abs()).sum::<f32>();
    let first = near(euler);
    let second = near([euler[0] + 180.0, 180.0 - euler[1], euler[2] + 180.0]);
    if distance(second) < distance(first) {
        second
    } else {
        first
    }
}

struct Keys {
    times: Vec<f32>,
    values: Vec<Vec<f32>>,
}

fn read_keys(sampler: &AnimationSampler) -> Keys {
    let times = times(sampler);
    let n = times.len().max(1);
    let stride = sampler.output.values.len() / n;
    let values = (0..times.len())
        .map(|k| {
            (k * stride..(k + 1) * stride)
                .map(|i| sampler.output.values.get(i) as f32)
                .collect()
        })
        .collect();
    Keys { times, values }
}

fn write_keys(
    tx: &mut Transaction<'_>,
    sampler: Handle<AnimationSampler>,
    keys: Keys,
) -> Result<(), CommandError> {
    let s = tx.get_row(sampler)?;
    tx.set(
        AnimationSampler::INPUT,
        sampler,
        Arc::new(AttributeData {
            encoding: s.input.encoding,
            values: Values::F32(keys.times),
        }),
    )?;
    tx.set(
        AnimationSampler::OUTPUT,
        sampler,
        Arc::new(AttributeData {
            encoding: s.output.encoding,
            values: Values::F32(keys.values.concat()),
        }),
    )?;
    Ok(())
}

/// The channels of a sampler.
fn users(read: &impl Read, sampler: Handle<AnimationSampler>) -> Vec<Handle<AnimationChannel>> {
    let Some(animation) = read
        .get(AnimationSampler::ANIMATION, sampler)
        .ok()
        .copied()
        .flatten()
    else {
        return Vec::new();
    };
    read.rows_by(AnimationChannel::ANIMATION, animation)
        .filter(|&c| {
            read.get(AnimationChannel::SAMPLER, c)
                .is_ok_and(|s| *s == Some(sampler))
        })
        .collect()
}

/// A copy of `sampler` for `channel` alone.
fn copy_for(
    tx: &mut Transaction<'_>,
    channel: Handle<AnimationChannel>,
    sampler: Handle<AnimationSampler>,
) -> Result<Handle<AnimationSampler>, CommandError> {
    let mut row = tx.get_row(sampler)?;
    let animation = row.animation;
    let last = tx
        .rows_by(
            AnimationSampler::ANIMATION,
            animation.expect("samplers belong to animations"),
        )
        .filter_map(|s| tx.get(AnimationSampler::ORDER, s).ok().cloned())
        .max();
    row.order = last.map_or_else(OrderKey::first, |k| k.after());
    let copy = tx.insert_row(row);
    tx.set(AnimationChannel::SAMPLER, channel, Some(copy))?;
    Ok(copy)
}

/// The samplers to edit for channels and their key times: a sampler in place when every channel
/// using it is edited with the same times, else a copy per edited channel. Each with the times and
/// the channels it now serves.
type ChannelTimes = (Handle<AnimationChannel>, Vec<f32>);

type Edit = (
    Handle<AnimationSampler>,
    Vec<f32>,
    Vec<Handle<AnimationChannel>>,
);

fn own_samplers(
    tx: &mut Transaction<'_>,
    edits: BTreeMap<Handle<AnimationChannel>, Vec<f32>>,
) -> Result<Vec<Edit>, CommandError> {
    let mut by_sampler: BTreeMap<Handle<AnimationSampler>, Vec<ChannelTimes>> = BTreeMap::new();
    for (channel, times) in edits {
        if !tx.contains(channel) {
            return Err(CommandError::Stale("that channel no longer exists".into()));
        }
        let Some(sampler) = *tx.get(AnimationChannel::SAMPLER, channel)? else {
            continue;
        };
        by_sampler
            .entry(sampler)
            .or_default()
            .push((channel, times));
    }
    let mut result = Vec::new();
    for (sampler, edited) in by_sampler {
        let users = users(tx, sampler);
        let same = edited.windows(2).all(|w| w[0].1 == w[1].1);
        let all = users.iter().all(|u| edited.iter().any(|(c, _)| c == u));
        if same && all {
            let times = edited[0].1.clone();
            result.push((sampler, times, edited.into_iter().map(|(c, _)| c).collect()));
        } else {
            for (channel, times) in edited {
                let copy = copy_for(tx, channel, sampler)?;
                result.push((copy, times, vec![channel]));
            }
        }
    }
    Ok(result)
}

/// `{"keys": [{"channel", "time"}]}` grouped by channel.
fn keys_arg(args: &Value) -> Result<BTreeMap<Handle<AnimationChannel>, Vec<f32>>, CommandError> {
    let keys = args
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| CommandError::InvalidArguments("`keys` must be a list".into()))?;
    let mut grouped: BTreeMap<Handle<AnimationChannel>, Vec<f32>> = BTreeMap::new();
    for key in keys {
        let channel: Handle<AnimationChannel> = handle_arg(key, "channel")?;
        let time = key
            .get("time")
            .and_then(Value::as_f64)
            .ok_or_else(|| CommandError::InvalidArguments("a key needs its `time`".into()))?;
        grouped.entry(channel).or_default().push(time as f32);
    }
    for times in grouped.values_mut() {
        times.sort_by(f32::total_cmp);
        times.dedup_by(|a, b| (*a - *b).abs() < SAME_KEY);
    }
    Ok(grouped)
}

fn picked(times: &[f32], t: f32) -> bool {
    times.iter().any(|&s| (s - t).abs() < SAME_KEY)
}

/// Removes a sampler and the channels using it.
fn remove(
    tx: &mut Transaction<'_>,
    sampler: Handle<AnimationSampler>,
    channels: &[Handle<AnimationChannel>],
) -> Result<(), CommandError> {
    for &channel in channels {
        tx.delete(channel)?;
    }
    if users(tx, sampler).is_empty() {
        tx.delete(sampler)?;
    }
    Ok(())
}

/// Sorts keys by time; of keys at the same time, the later one in the list wins.
fn settle(mut keys: Vec<(f32, Vec<f32>)>) -> Keys {
    keys.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f32, Vec<f32>)> = Vec::new();
    for key in keys {
        match out.last_mut() {
            Some(last) if (last.0 - key.0).abs() < SAME_KEY => *last = key,
            _ => out.push(key),
        }
    }
    Keys {
        times: out.iter().map(|k| k.0).collect(),
        values: out.into_iter().map(|k| k.1).collect(),
    }
}

struct MoveKeys;

impl Command for MoveKeys {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.move_keys",
            label: "Move Keys",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let edits = keys_arg(args)?;
        let mut offset = args
            .get("offset")
            .and_then(Value::as_f64)
            .ok_or_else(|| CommandError::InvalidArguments("`offset` must be seconds".into()))?
            as f32;
        // Not before the start.
        let earliest = edits
            .values()
            .flatten()
            .copied()
            .fold(f32::INFINITY, f32::min);
        if earliest.is_finite() {
            offset = offset.max(-earliest);
        }
        for (sampler, chosen, _) in own_samplers(tx, edits)? {
            let keys = read_keys(&tx.get_row(sampler)?);
            // Staying keys first, so a moved key replaces one already at its new time.
            let (moved, staying): (Vec<_>, Vec<_>) = keys
                .times
                .into_iter()
                .zip(keys.values)
                .partition(|(t, _)| picked(&chosen, *t));
            let mut all = staying;
            all.extend(moved.into_iter().map(|(t, v)| (t + offset, v)));
            // Stable sort keeps the moved key after a staying one at the same time.
            write_keys(tx, sampler, settle(all))?;
        }
        Ok(())
    }
}

struct DeleteKeys;

impl Command for DeleteKeys {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.delete_keys",
            label: "Delete Keys",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let edits = keys_arg(args)?;
        for (sampler, chosen, channels) in own_samplers(tx, edits)? {
            let keys = read_keys(&tx.get_row(sampler)?);
            let kept: Vec<_> = keys
                .times
                .into_iter()
                .zip(keys.values)
                .filter(|(t, _)| !picked(&chosen, *t))
                .collect();
            if kept.is_empty() {
                remove(tx, sampler, &channels)?;
            } else {
                write_keys(tx, sampler, settle(kept))?;
            }
        }
        Ok(())
    }
}

struct PasteKeys;

impl Command for PasteKeys {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.paste_keys",
            label: "Paste Keys",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let edits = keys_arg(args)?;
        let at = args
            .get("at")
            .and_then(Value::as_f64)
            .ok_or_else(|| CommandError::InvalidArguments("`at` must be seconds".into()))?
            as f32;
        let earliest = edits
            .values()
            .flatten()
            .copied()
            .fold(f32::INFINITY, f32::min);
        if !earliest.is_finite() {
            return Ok(());
        }
        let offset = (at - earliest).max(-earliest);
        for (sampler, chosen, _) in own_samplers(tx, edits)? {
            let keys = read_keys(&tx.get_row(sampler)?);
            let copies: Vec<_> = keys
                .times
                .iter()
                .zip(&keys.values)
                .filter(|(t, _)| picked(&chosen, **t))
                .map(|(t, v)| (t + offset, v.clone()))
                .collect();
            let mut all: Vec<_> = keys.times.into_iter().zip(keys.values).collect();
            all.extend(copies);
            write_keys(tx, sampler, settle(all))?;
        }
        Ok(())
    }
}

/// Catmull-Rom tangents (per second) for each key of `values` (`width` floats each) at `times`.
fn tangents(times: &[f32], values: &[Vec<f32>], width: usize) -> Vec<Vec<f32>> {
    let n = times.len();
    (0..n)
        .map(|k| {
            if n < 2 {
                return vec![0.0; width];
            }
            let (a, b) = (k.saturating_sub(1), (k + 1).min(n - 1));
            let dt = times[b] - times[a];
            (0..width)
                .map(|i| {
                    if dt > 0.0 {
                        (values[b][i] - values[a][i]) / dt
                    } else {
                        0.0
                    }
                })
                .collect()
        })
        .collect()
}

struct SetInterpolation;

impl Command for SetInterpolation {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.set_interpolation",
            label: "Set Interpolation",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let interpolation = match args.get("interpolation").and_then(Value::as_str) {
            Some("step") => Interpolation::Step,
            Some("linear") => Interpolation::Linear,
            Some("cubic") => Interpolation::CubicSpline,
            _ => {
                return Err(CommandError::InvalidArguments(
                    "`interpolation` is step, linear or cubic".into(),
                ));
            }
        };
        let channels = args
            .get("channels")
            .and_then(Value::as_array)
            .ok_or_else(|| CommandError::InvalidArguments("`channels` must be a list".into()))?;
        let mut edits = BTreeMap::new();
        for channel in channels {
            let channel: Handle<AnimationChannel> = handle_arg(&json!({ "c": channel }), "c")?;
            // Every key: channels sharing a sampler and all changed share it still.
            edits.insert(channel, Vec::new());
        }
        for (sampler, _, _) in own_samplers(tx, edits)? {
            let s = tx.get_row(sampler)?;
            if s.interpolation == interpolation {
                continue;
            }
            let mut keys = read_keys(&s);
            if s.interpolation == Interpolation::CubicSpline {
                // The values, without their tangents.
                for value in &mut keys.values {
                    let width = value.len() / 3;
                    *value = value[width..2 * width].to_vec();
                }
            }
            if interpolation == Interpolation::CubicSpline {
                let width = keys.values.first().map_or(0, Vec::len);
                let slopes = tangents(&keys.times, &keys.values, width);
                for (value, slope) in keys.values.iter_mut().zip(slopes) {
                    *value = [slope.clone(), value.clone(), slope].concat();
                }
            }
            write_keys(tx, sampler, keys)?;
            tx.set(AnimationSampler::INTERPOLATION, sampler, interpolation)?;
        }
        Ok(())
    }
}

struct AssignSampler;

impl Command for AssignSampler {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.assign_sampler",
            label: "Share Keys",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let channel: Handle<AnimationChannel> = handle_arg(args, "channel")?;
        let sampler: Handle<AnimationSampler> = handle_arg(args, "sampler")?;
        if !tx.contains(channel) || !tx.contains(sampler) {
            return Err(CommandError::Stale(
                "that channel or sampler no longer exists".into(),
            ));
        }
        if tx.get(AnimationChannel::ANIMATION, channel)?
            != tx.get(AnimationSampler::ANIMATION, sampler)?
        {
            return Err(CommandError::InvalidArguments(
                "a channel shares keys within its animation".into(),
            ));
        }
        let old = *tx.get(AnimationChannel::SAMPLER, channel)?;
        let per_key = |s: &AnimationSampler| {
            let n = s.input.values.len().max(1);
            let stride = s.output.values.len() / n;
            if s.interpolation == Interpolation::CubicSpline {
                stride / 3
            } else {
                stride
            }
        };
        if let Some(old) = old.and_then(|o| tx.get_row(o).ok())
            && per_key(&old) != per_key(&tx.get_row(sampler)?)
        {
            return Err(CommandError::InvalidArguments(
                "those keys hold a different number of values".into(),
            ));
        }
        tx.set(AnimationChannel::SAMPLER, channel, Some(sampler))?;
        if let Some(old) = old.filter(|&o| o != sampler)
            && users(tx, old).is_empty()
        {
            tx.delete(old)?;
        }
        Ok(())
    }
}

struct Unshare;

impl Command for Unshare {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.unshare",
            label: "Give Its Own Keys",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let channel: Handle<AnimationChannel> = handle_arg(args, "channel")?;
        if !tx.contains(channel) {
            return Err(CommandError::Stale("that channel no longer exists".into()));
        }
        let Some(sampler) = *tx.get(AnimationChannel::SAMPLER, channel)? else {
            return Ok(());
        };
        if users(tx, sampler).len() > 1 {
            copy_for(tx, channel, sampler)?;
        }
        Ok(())
    }
}

struct NewAnimation;

impl Command for NewAnimation {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.new",
            label: "New Animation",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let base = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Animation");
        let name = crate::inspector::fresh_name(tx, "Animation", base);
        let animation = tx.insert_row(Animation {
            name: Some(name),
            ..Animation::default()
        });
        crate::anim::show_animation(tx, Some(animation))
    }
}

fn owner_of(table: &str) -> Option<Owner> {
    Some(match table {
        "Node" => Owner::Node,
        "Material" => Owner::Material,
        "Light" => Owner::Light,
        "Camera" => Owner::Camera,
        "Mesh" => Owner::Mesh,
        _ => return None,
    })
}

/// A pointer to `path` below the object, for reading through `target_row`.
fn pointer_to(owner: Owner, row: RowRef, path: &str) -> ChannelPointer {
    mishmesh_gltf::pointer::pointing(owner, row, path)
}

/// A reflected value as the floats a key holds, and whether it steps (booleans and integers).
fn floats(value: &Dynamic) -> Option<(Vec<f32>, bool)> {
    let number = |d: &Dynamic| match d {
        Dynamic::Float(f) => Some(*f as f32),
        Dynamic::Int(i) => Some(*i as f32),
        _ => None,
    };
    match value {
        Dynamic::Bool(b) => Some((vec![if *b { 1.0 } else { 0.0 }], true)),
        Dynamic::Int(i) => Some((vec![*i as f32], true)),
        Dynamic::Float(f) => Some((vec![*f as f32], false)),
        Dynamic::List(items) if !items.is_empty() => {
            Some((items.iter().map(number).collect::<Option<Vec<_>>>()?, false))
        }
        _ => None,
    }
}

/// The value a property of an object shows now (posed), as a key would hold it, and whether it
/// steps; `None` if the object can't animate it (a texture transform of an empty slot, an
/// orthographic field of a perspective camera, an extension the material doesn't use). A node's
/// visibility, selectability and hoverability can be animated without their extension yet:
/// they start true.
fn current(read: &impl Read, owner: Owner, row: RowRef, path: &str) -> Option<(Vec<f32>, bool)> {
    let posed = crate::posed::Posed::new(read);
    match mishmesh_gltf::pointer::property(owner, path)? {
        Property::Node(target) => {
            let node: Handle<Node> = Handle::from_row(row);
            read.get_row(node).ok()?;
            let (t, r, s) = crate::anim::posed_trs(read, node);
            Some(match target {
                TargetPath::Translation => (t.to_vec(), false),
                TargetPath::Rotation => (r.to_vec(), false),
                TargetPath::Scale => (s.to_vec(), false),
                TargetPath::Weights => {
                    let mesh = read.get(Node::MESH, node).ok().copied().flatten()?;
                    let targets = read
                        .rows_by(Primitive::MESH, mesh)
                        .filter_map(|p| read.get(Primitive::TARGETS, p).ok().map(|t| t.len()))
                        .max()
                        .filter(|&n| n > 0)?;
                    let mut weights = crate::anim::posed_weights(read, node)
                        .map(|w| w.to_vec())
                        .unwrap_or_default();
                    weights.resize(targets, 0.0);
                    (weights, false)
                }
                TargetPath::Other(_) => return None,
            })
        }
        Property::Weight(_) => None,
        Property::Column {
            table,
            key,
            column,
            fields,
        } => {
            let pointer = pointer_to(owner, row, path);
            let Some((id, at)) = mishmesh_gltf::pointer::target_row(read, &pointer, table, key)
            else {
                return (owner == Owner::Node && key.is_some()).then(|| (vec![1.0], true));
            };
            let info = read.schema().find(|t| t.id == id)?;
            let index = info.columns.iter().position(|c| c.name() == column)? as u16;
            let mut value = posed.reflect(id, at, index).ok()?;
            // A mesh without default weights has zeros, one per morph target.
            if owner == Owner::Mesh && matches!(value, Dynamic::None) {
                let mesh: Handle<mishmesh_document::Mesh> = Handle::from_row(row);
                let targets = read
                    .rows_by(Primitive::MESH, mesh)
                    .filter_map(|p| read.get(Primitive::TARGETS, p).ok().map(|t| t.len()))
                    .max()
                    .filter(|&n| n > 0)?;
                value = Dynamic::List(vec![Dynamic::Float(0.0); targets]);
            }
            for field in fields {
                let Dynamic::Map(entries) = value else {
                    return None;
                };
                let inner = entries.into_iter().find(|(name, _)| name == field)?.1;
                value = match (field, inner) {
                    // A texture without a transform has the default one.
                    ("transform", Dynamic::None) => {
                        mishmesh_document::TextureTransform::default().reflect()
                    }
                    (_, inner) => inner,
                };
            }
            floats(&value)
        }
    }
}

/// The channel of the animation that animates `path` of the object, if any.
fn channel_for(
    read: &impl Read,
    animation: Handle<Animation>,
    owner: Owner,
    row: RowRef,
    path: &str,
) -> Option<Handle<AnimationChannel>> {
    read.rows_by(AnimationChannel::ANIMATION, animation)
        .find(|&channel| {
            if let Some(pointer) = mishmesh_document::channel_pointer(read, channel) {
                return mishmesh_gltf::pointer::owner(&pointer) == Some((owner, row))
                    && pointer.path == path;
            }
            owner == Owner::Node
                && read.get_row(channel).is_ok_and(|c| {
                    c.target_node.map(|n| n.row()) == Some(row)
                        && c.sampler.is_some()
                        && path_label(&c.target_path).to_lowercase() == path
                })
        })
}

/// What the selected nodes, and the materials, lights and cameras they use, can animate (or only
/// `object`, a table and row), as JSON
/// `[{"table", "row", "label", "tracks": [{"property", "label", "animated"}]}]`: `animated`
/// when the active animation has a track for it already.
pub fn tracks(read: &impl Read, object: Option<(&str, RowRef)>) -> Value {
    let animation = playback(read)
        .and_then(|p| p.animation)
        .filter(|&a| read.contains(a));
    let mut objects: Vec<(&'static str, RowRef)> = Vec::new();
    let mut add = |table: &'static str, row: RowRef| {
        if !objects.contains(&(table, row)) {
            objects.push((table, row));
        }
    };
    if let Some((table, row)) = object {
        let table = ["Node", "Material", "Light", "Camera", "Mesh"]
            .into_iter()
            .find(|&t| t == table);
        if let Some(table) = table {
            add(table, row);
        }
    }
    let selection = if object.is_some() {
        Vec::new()
    } else {
        crate::selection::selected(read)
    };
    for node in selection {
        let Ok(n) = read.get_row(node) else { continue };
        add("Node", node.row());
        if let Some(mesh) = n.mesh {
            add("Mesh", mesh.row());
            for primitive in read.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER) {
                if let Ok(Some(material)) = read.get(Primitive::MATERIAL, primitive) {
                    add("Material", material.row());
                }
            }
        }
        if read.has_table::<NodeLight>() {
            for link in read.rows_by(NodeLight::NODE, node) {
                if let Ok(Some(light)) = read.get(NodeLight::LIGHT, link) {
                    add("Light", light.row());
                }
            }
        }
        if let Some(camera) = n.camera {
            add("Camera", camera.row());
        }
    }
    let list: Vec<Value> = objects
        .into_iter()
        .filter_map(|(table, row)| {
            let owner = owner_of(table)?;
            let tracks: Vec<Value> = mishmesh_gltf::pointer::candidates(owner)
                .into_iter()
                .filter(|path| current(read, owner, row, path).is_some())
                .map(|path| {
                    json!({
                        "property": path,
                        "label": mishmesh_gltf::pointer::label(&path),
                        "animated": animation
                            .is_some_and(|a| channel_for(read, a, owner, row, &path).is_some()),
                    })
                })
                .collect();
            // A mesh only when it has weights to animate.
            if table == "Mesh" && tracks.is_empty() {
                return None;
            }
            Some(json!({
                "table": table,
                "row": u64::from(row.index) << 32 | u64::from(row.generation),
                "label": crate::inspector::name(read, table, row).unwrap_or_else(|| table.to_owned()),
                "tracks": tracks,
            }))
        })
        .collect();
    Value::Array(list)
}

struct AddTrack;

impl Command for AddTrack {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.add_track",
            label: "Add Track",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        use mishmesh_mesh::primitive::{ElementKind, Encoding};

        let table = args
            .get("table")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let owner = owner_of(table).ok_or_else(|| {
            CommandError::InvalidArguments(
                "tracks animate a Node, Material, Light or Camera".into(),
            )
        })?;
        let row = handle_arg::<Node>(args, "row")?.row();
        let path = args
            .get("property")
            .and_then(Value::as_str)
            .ok_or_else(|| CommandError::InvalidArguments("`property` must be a path".into()))?
            .to_owned();
        if tx
            .reflect(tx.table_named(table).expect("document table"), row, 0)
            .is_err()
        {
            return Err(CommandError::Stale("that object no longer exists".into()));
        }
        let (values, step) = current(tx, owner, row, &path).ok_or_else(|| {
            CommandError::InvalidArguments(format!("{table} can't animate {path}"))
        })?;
        let animation = crate::anim::active_or_new(tx)?;
        let time = crate::anim::key_time(tx);
        let property = mishmesh_gltf::pointer::property(owner, &path).expect("checked");
        if let Property::Node(target) = property {
            return crate::anim::set_key(
                tx,
                animation,
                Handle::from_row(row),
                target,
                time,
                &values,
            );
        }
        // A node flag's extension, for the pointer to reach.
        if let Property::Column {
            table,
            key: Some(_),
            ..
        } = property
            && owner == Owner::Node
            && mishmesh_gltf::pointer::target_row(
                tx,
                &pointer_to(owner, row, &path),
                table,
                Some("node"),
            )
            .is_none()
        {
            crate::inspector::insert_component(tx, table, row);
        }
        if let Some(channel) = channel_for(tx, animation, owner, row, &path)
            && let Some(sampler) = *tx.get(AnimationChannel::SAMPLER, channel)?
        {
            return key_value(tx, sampler, time, values);
        }
        // Morph weights are a scalar per target; other values a vector.
        let kind = match values.len() {
            2 if !path.ends_with("weights") => ElementKind::Vec2,
            3 if !path.ends_with("weights") => ElementKind::Vec3,
            4 if !path.ends_with("weights") => ElementKind::Vec4,
            _ => ElementKind::Scalar,
        };
        let after = |keys: Vec<OrderKey>| {
            keys.into_iter()
                .max()
                .map_or_else(OrderKey::first, |k| k.after())
        };
        let sampler_order = after(
            tx.rows_by(AnimationSampler::ANIMATION, animation)
                .filter_map(|s| tx.get(AnimationSampler::ORDER, s).ok().cloned())
                .collect(),
        );
        let channel_order = after(
            tx.rows_by(AnimationChannel::ANIMATION, animation)
                .filter_map(|c| tx.get(AnimationChannel::ORDER, c).ok().cloned())
                .collect(),
        );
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
                values: Values::F32(values),
            }),
            interpolation: if step {
                Interpolation::Step
            } else {
                Interpolation::Linear
            },
            ..AnimationSampler::default()
        });
        let channel = tx.insert_row(AnimationChannel {
            animation: Some(animation),
            order: channel_order,
            sampler: Some(sampler),
            target_node: None,
            target_path: TargetPath::Other("pointer".into()),
            ..AnimationChannel::default()
        });
        let mut pointer = pointer_to(owner, row, &path);
        pointer.channel = Some(channel);
        tx.insert_row(pointer);
        Ok(())
    }
}

struct SnapKeys;

impl Command for SnapKeys {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.snap_keys",
            label: "Snap Keys to Frames",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let edits = keys_arg(args)?;
        let fps = crate::anim::frame_rate(tx);
        for (sampler, chosen, _) in own_samplers(tx, edits)? {
            let keys = read_keys(&tx.get_row(sampler)?);
            let (snapped, staying): (Vec<_>, Vec<_>) = keys
                .times
                .into_iter()
                .zip(keys.values)
                .partition(|(t, _)| picked(&chosen, *t));
            let mut all = staying;
            all.extend(
                snapped
                    .into_iter()
                    .map(|(t, v)| ((t * fps).round() / fps, v)),
            );
            write_keys(tx, sampler, settle(all))?;
        }
        Ok(())
    }
}

/// Sets a key of `values` at `time` in a sampler, replacing one there (a cubic key keeps its
/// tangents; a new one gets flat ones).
fn key_value(
    tx: &mut Transaction<'_>,
    sampler: Handle<AnimationSampler>,
    time: f32,
    values: Vec<f32>,
) -> Result<(), CommandError> {
    let s = tx.get_row(sampler)?;
    let keys = read_keys(&s);
    let existing = keys.times.iter().position(|&t| (t - time).abs() < SAME_KEY);
    let key = if s.interpolation == Interpolation::CubicSpline {
        let width = values.len();
        match existing {
            Some(k) => {
                let mut key = keys.values[k].clone();
                key[width..2 * width].copy_from_slice(&values);
                key
            }
            None => {
                let zero = vec![0.0; width];
                [zero.clone(), values, zero].concat()
            }
        }
    } else {
        values
    };
    let mut all: Vec<_> = keys.times.into_iter().zip(keys.values).collect();
    all.push((time, key));
    write_keys(tx, sampler, settle(all))
}

/// The active animation's pointer channels that animate `column` of `row` of `table`, each with
/// the fields it reaches within the column (a texture transform's offset, a camera's yfov).
fn pointer_channels(
    read: &impl Read,
    table: mishmesh_store::TableId,
    row: RowRef,
    column: &str,
) -> Vec<(Handle<AnimationChannel>, Vec<&'static str>)> {
    let Some(animation) = playback(read)
        .and_then(|p| p.animation)
        .filter(|&a| read.contains(a))
    else {
        return Vec::new();
    };
    if !read.has_table::<ChannelPointer>() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for channel in read.rows_by(AnimationChannel::ANIMATION, animation) {
        let Some(pointer) = mishmesh_document::channel_pointer(read, channel) else {
            continue;
        };
        let Some((owner, _)) = mishmesh_gltf::pointer::owner(&pointer) else {
            continue;
        };
        let Some(Property::Column {
            table: t,
            key,
            column: c,
            fields,
        }) = mishmesh_gltf::pointer::property(owner, &pointer.path)
        else {
            continue;
        };
        if c == column
            && mishmesh_gltf::pointer::target_row(read, &pointer, t, key) == Some((table, row))
        {
            found.push((channel, fields));
        }
    }
    found
}

/// Whether a channel's sampler has a key at the current frame.
fn keyed_now(read: &impl Read, channel: Handle<AnimationChannel>) -> bool {
    let time = crate::anim::key_time(read);
    read.get(AnimationChannel::SAMPLER, channel)
        .ok()
        .copied()
        .flatten()
        .and_then(|s| read.get_row(s).ok())
        .is_some_and(|s| times(&s).iter().any(|&t| (t - time).abs() < SAME_KEY))
}

/// How the active animation animates `column` of `row` of `table` through animation pointers:
/// `"keyed"` with a key at the current frame, `"animated"` otherwise, `None` if it doesn't.
pub fn column_animation(
    read: &impl Read,
    table: mishmesh_store::TableId,
    row: RowRef,
    column: &str,
) -> Option<&'static str> {
    let channels = pointer_channels(read, table, row, column);
    if channels.is_empty() {
        return None;
    }
    Some(if channels.iter().any(|(c, _)| keyed_now(read, *c)) {
        "keyed"
    } else {
        "animated"
    })
}

/// Keys `value` (a whole column's) at the current frame in each channel of the active animation
/// that animates that column; false if none does.
pub(crate) fn key_column(
    tx: &mut Transaction<'_>,
    table: mishmesh_store::TableId,
    row: RowRef,
    column: &str,
    value: &Dynamic,
) -> Result<bool, CommandError> {
    let channels = pointer_channels(tx, table, row, column);
    if channels.is_empty() {
        return Ok(false);
    }
    let time = crate::anim::key_time(tx);
    for (channel, fields) in channels {
        let mut leaf = value.clone();
        for field in fields {
            let Dynamic::Map(entries) = leaf else {
                return Err(CommandError::InvalidArguments(format!("no {field} to key")));
            };
            let inner = entries
                .into_iter()
                .find(|(name, _)| name == field)
                .map(|(_, v)| v);
            leaf = match inner {
                // A texture without a transform keys the default one's field.
                Some(Dynamic::None) | None if field == "transform" => {
                    mishmesh_document::TextureTransform::default().reflect()
                }
                Some(inner) => inner,
                None => return Err(CommandError::InvalidArguments(format!("no {field} to key"))),
            };
        }
        let Some((values, _)) = floats(&leaf) else {
            return Err(CommandError::InvalidArguments(
                "that value can't be keyed".into(),
            ));
        };
        let Some(sampler) = *tx.get(AnimationChannel::SAMPLER, channel)? else {
            continue;
        };
        key_value(tx, sampler, time, values)?;
    }
    Ok(true)
}

/// How the active animation animates a node's translation, rotation and scale: 0 not at all, 1
/// animated, 2 keyed at the current frame, 3 changed since (a temporary pose waiting for a key).
pub fn node_animation(read: &impl Read, node: Handle<Node>) -> [u8; 3] {
    let Some(animation) = playback(read)
        .and_then(|p| p.animation)
        .filter(|&a| read.contains(a))
    else {
        return [0; 3];
    };
    let changed = read
        .rows_by(crate::anim::PoseOverride::NODE, node)
        .next()
        .and_then(|row| read.get_row(row).ok())
        .unwrap_or_default();
    let flags = [
        changed.translation.is_some(),
        changed.rotation.is_some(),
        changed.scale.is_some(),
    ];
    let mut states = [0; 3];
    for (i, path) in ["translation", "rotation", "scale"].into_iter().enumerate() {
        if let Some(channel) = channel_for(read, animation, Owner::Node, node.row(), path) {
            states[i] = if flags[i] {
                3
            } else if keyed_now(read, channel) {
                2
            } else {
                1
            };
        }
    }
    states
}

/// What of `column` of `row` of `table` an animation can key, through animation pointers: each
/// as JSON `{"table", "row", "property", "label"}` naming the object that owns it (a material for
/// its clearcoat extension's row) and the pointer path below it. A texture slot can have several
/// (its transform's offset, rotation and scale).
pub fn column_pointers(
    read: &impl Read,
    table: mishmesh_store::TableId,
    row: RowRef,
    column: &str,
) -> Vec<Value> {
    let Some(info) = read.schema().find(|t| t.id == table) else {
        return Vec::new();
    };
    // The owner: the row itself, or the object an extension's row belongs to.
    let owner = owner_of(info.name).map(|o| (o, row)).or_else(|| {
        ["node", "material"].into_iter().find_map(|key| {
            let index = info.columns.iter().position(|c| c.name() == key)? as u16;
            match read.reflect(table, row, index).ok()? {
                Dynamic::Handle { table: t, id } => Some((
                    owner_of(t)?,
                    RowRef {
                        index: (id >> 32) as u32,
                        generation: id as u32,
                    },
                )),
                _ => None,
            }
        })
    });
    let Some((owner, owner_row)) = owner else {
        return Vec::new();
    };
    mishmesh_gltf::pointer::candidates(owner)
        .into_iter()
        .filter(|path| {
            matches!(
                mishmesh_gltf::pointer::property(owner, path),
                Some(Property::Column { table: t, key, column: c, .. })
                    if t == info.name
                        && c == column
                        && mishmesh_gltf::pointer::target_row(read, &pointer_to(owner, owner_row, path), t, key)
                            == Some((table, row))
            ) && current(read, owner, owner_row, path).is_some()
        })
        .map(|path| {
            json!({
                "table": mishmesh_gltf::pointer::owner_table(owner),
                "row": u64::from(owner_row.index) << 32 | u64::from(owner_row.generation),
                "label": mishmesh_gltf::pointer::label(&path),
                "property": path,
            })
        })
        .collect()
}

struct SetValues;

/// One edit of `anim.set_values`: a key's time, the component, its new value and what it sets.
type ValueEdit = (f32, usize, f32, Part);

/// What of a key `anim.set_values` sets.
#[derive(Clone, Copy)]
enum Part {
    Value,
    In,
    Out,
    Euler,
}

impl Command for SetValues {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.set_values",
            label: "Set Key Values",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let list = args
            .get("keys")
            .and_then(Value::as_array)
            .ok_or_else(|| CommandError::InvalidArguments("`keys` must be a list".into()))?;
        let mut edits: BTreeMap<Handle<AnimationChannel>, Vec<ValueEdit>> = BTreeMap::new();
        for key in list {
            let channel: Handle<AnimationChannel> = handle_arg(key, "channel")?;
            let number = |name: &str| {
                key.get(name).and_then(Value::as_f64).ok_or_else(|| {
                    CommandError::InvalidArguments(format!("a key needs its `{name}`"))
                })
            };
            let part = match key.get("part").and_then(Value::as_str) {
                None | Some("value") => Part::Value,
                Some("in") => Part::In,
                Some("out") => Part::Out,
                Some("euler") => Part::Euler,
                Some(other) => {
                    return Err(CommandError::InvalidArguments(format!(
                        "unknown key part `{other}`"
                    )));
                }
            };
            edits.entry(channel).or_default().push((
                number("time")? as f32,
                number("component")? as usize,
                number("value")? as f32,
                part,
            ));
        }
        let times: BTreeMap<_, _> = edits
            .iter()
            .map(|(c, e)| {
                let mut t: Vec<f32> = e.iter().map(|x| x.0).collect();
                t.sort_by(f32::total_cmp);
                t.dedup_by(|a, b| (*a - *b).abs() < SAME_KEY);
                (*c, t)
            })
            .collect();
        for (sampler, _, channels) in own_samplers(tx, times)? {
            let s = tx.get_row(sampler)?;
            let cubic = s.interpolation == Interpolation::CubicSpline;
            let mut keys = read_keys(&s);
            // Rotation keys as the graph shows them, so an edited angle keeps the others.
            let mut eulers: Vec<[f32; 3]> = euler_curves(&s, &keys.times)
                .0
                .chunks_exact(3)
                .map(|e| [e[0], e[1], e[2]])
                .collect();
            for channel in channels {
                for &(time, component, value, part) in edits.get(&channel).into_iter().flatten() {
                    let Some(k) = keys.times.iter().position(|&t| (t - time).abs() < SAME_KEY)
                    else {
                        continue;
                    };
                    let width = if cubic {
                        keys.values[k].len() / 3
                    } else {
                        keys.values[k].len()
                    };
                    let start = if cubic { width } else { 0 };
                    match part {
                        Part::Euler if width == 4 && component < 3 => {
                            // One angle of the rotation; the quaternion stays a unit one, on
                            // the side of the old so it turns the same way to its neighbours.
                            let q = &mut keys.values[k][start..start + 4];
                            let Some(euler) = eulers.get_mut(k) else {
                                continue;
                            };
                            euler[component] = value;
                            let mut new = crate::math::quat_from_euler_degrees(*euler);
                            if new.iter().zip(q.iter()).map(|(a, b)| a * b).sum::<f32>() < 0.0 {
                                new = new.map(|x| -x);
                            }
                            q.copy_from_slice(&new);
                        }
                        Part::Value if component < width => {
                            keys.values[k][start + component] = value
                        }
                        Part::In if cubic && component < width => keys.values[k][component] = value,
                        Part::Out if cubic && component < width => {
                            keys.values[k][2 * width + component] = value;
                        }
                        _ => {}
                    }
                }
            }
            write_keys(tx, sampler, keys)?;
        }
        Ok(())
    }
}
