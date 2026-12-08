//! Cleaning keys (ADR-0047): `anim.clean_keys {"channels"?: [id], "threshold"?: number}` removes
//! the keys a curve can do without, in the given channels or every channel of the active
//! animation.
//!
//! - **A key goes** when the curve without it stays within `threshold` (0.001 by default) of
//!   every key removed so far, as Blender's Clean Keyframes does. Linear curves compare against
//!   the line (or, for rotations, the shortest turn) between the keys either side. Step curves
//!   lose keys that repeat the value before. Cubic splines lose keys only on flat stretches: the
//!   same value with level tangents. Quantized curves lose only keys that repeat the keys
//!   either side exactly.
//! - **Each curve keeps its first and last key**, so the animation runs as long as before, and a
//!   linear curve keeps one key in every 129 in a row at most, which bounds the work.
//! - **A channel that holds its node's own translation, rotation or scale throughout goes**, as
//!   Blender's Clean Channels does, unless it's the only one reaching the animation's end.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mishmesh_document::{
    Animation, AnimationChannel, AnimationSampler, Interpolation, Node, TargetPath,
};
use mishmesh_mesh::primitive::{AttributeData, Values};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::{Value, json};

use crate::anim::{SAME_KEY, playback};
use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(CleanKeys);
}

/// Blender's default threshold for Clean Keyframes.
pub const DEFAULT_THRESHOLD: f32 = 0.001;

struct CleanKeys;

impl Command for CleanKeys {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.clean_keys",
            label: "Clean Keys",
            menu: Some("Animation"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.animations
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let threshold = args
            .get("threshold")
            .and_then(Value::as_f64)
            .map_or(DEFAULT_THRESHOLD, |t| t as f32);
        if !(threshold >= 0.0 && threshold.is_finite()) {
            return Err(CommandError::InvalidArguments(
                "the threshold must be a number, 0 or more".into(),
            ));
        }
        let channels: Vec<Handle<AnimationChannel>> = match args.get("channels") {
            Some(Value::Array(ids)) => ids
                .iter()
                .map(|id| handle_arg(&json!({ "channel": id }), "channel"))
                .collect::<Result<_, _>>()?,
            Some(_) => {
                return Err(CommandError::InvalidArguments(
                    "`channels` must be a list".into(),
                ));
            }
            None => {
                let animation = playback(tx)
                    .and_then(|p| p.animation)
                    .filter(|&a| tx.contains(a))
                    .ok_or_else(|| {
                        CommandError::InvalidArguments("no animation is active".into())
                    })?;
                tx.rows_by(AnimationChannel::ANIMATION, animation).collect()
            }
        };
        if let Some(gone) = channels.iter().find(|&&c| !tx.contains(c)) {
            return Err(CommandError::Stale(format!(
                "channel {gone:?} no longer exists"
            )));
        }
        clean(tx, &channels, threshold)?;
        Ok(())
    }
}

/// Cleans `channels` (see the module docs). Returns how many keys went.
pub(crate) fn clean(
    tx: &mut Transaction<'_>,
    channels: &[Handle<AnimationChannel>],
    threshold: f32,
) -> Result<usize, CommandError> {
    // Each sampler, and whether it drives a rotation through any of its channels: read in one
    // pass over each animation's channels.
    let mut samplers: BTreeMap<Handle<AnimationSampler>, bool> = BTreeMap::new();
    for &channel in channels {
        if let Some(sampler) = *tx.get(AnimationChannel::SAMPLER, channel)? {
            samplers.insert(sampler, false);
        }
    }
    let animations: BTreeSet<Handle<Animation>> = channels
        .iter()
        .filter_map(|&c| *tx.get(AnimationChannel::ANIMATION, c).ok()?)
        .collect();
    for &animation in &animations {
        for c in tx.rows_by(AnimationChannel::ANIMATION, animation) {
            let row = tx.get_row(c)?;
            if let Some(rotation) = row.sampler.and_then(|s| samplers.get_mut(&s)) {
                *rotation |= row.target_path == TargetPath::Rotation;
            }
        }
    }
    let mut removed = 0;
    for (sampler, rotation) in samplers {
        removed += clean_sampler(tx, sampler, threshold, rotation)?;
    }

    // Each animation's end, and how many channels reach it: a channel that sets the end stays
    // unless another reaches it too.
    let mut ends: BTreeMap<Handle<Animation>, (f32, usize)> = BTreeMap::new();
    for &animation in &animations {
        let lasts: Vec<f32> = tx
            .rows_by(AnimationChannel::ANIMATION, animation)
            .filter_map(|c| last_time(tx, c))
            .collect();
        let end = lasts.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let reaching = lasts.iter().filter(|&&t| t >= end - SAME_KEY).count();
        ends.insert(animation, (end, reaching));
    }
    for &channel in channels {
        let Some(animation) = *tx.get(AnimationChannel::ANIMATION, channel)? else {
            continue;
        };
        let (end, reaching) = ends[&animation];
        let sets_end = last_time(tx, channel).is_some_and(|t| t >= end - SAME_KEY);
        if sets_end && reaching < 2 {
            continue;
        }
        if holds_rest(tx, channel, threshold)? {
            remove_channel(tx, channel)?;
            if sets_end {
                ends.insert(animation, (end, reaching - 1));
            }
        }
    }
    Ok(removed)
}

/// The channels a sampler drives.
fn sampler_users(
    read: &impl Read,
    sampler: Handle<AnimationSampler>,
) -> Vec<Handle<AnimationChannel>> {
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

/// How far apart two values are: their largest component difference, rotations whichever way
/// round is nearer (`q` and `-q` are the same turn).
fn distance(a: &[f32], b: &[f32], rotation: bool) -> f32 {
    let direct = a
        .iter()
        .zip(b)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    if rotation {
        let flipped = a
            .iter()
            .zip(b)
            .map(|(a, b)| (a + b).abs())
            .fold(0.0, f32::max);
        direct.min(flipped)
    } else {
        direct
    }
}

/// How far `value` is from the point `s` of the way from `a` to `b`, as linear sampling goes
/// (rotations the short way round).
fn off_line(a: &[f32], b: &[f32], s: f32, value: &[f32], rotation: bool) -> f32 {
    if rotation && a.len() == 4 {
        let q = |v: &[f32]| glam::Quat::from_xyzw(v[0], v[1], v[2], v[3]).normalize();
        distance(&q(a).slerp(q(b), s).to_array(), value, true)
    } else {
        a.iter()
            .zip(b)
            .zip(value)
            .map(|((a, b), v)| (a + (b - a) * s - v).abs())
            .fold(0.0, f32::max)
    }
}

/// The most keys a linear curve loses in a row.
const LONGEST_GAP: usize = 128;

/// Which of a sampler's keys stay, by index.
fn kept_keys(
    times: &[f32],
    keys: &[Vec<f32>],
    interpolation: Interpolation,
    width: usize,
    threshold: f32,
    rotation: bool,
) -> Vec<usize> {
    let n = times.len();
    if n <= 2 {
        return (0..n).collect();
    }
    // Cubic keys are in-tangent, value, out-tangent.
    let value = |k: usize| -> &[f32] {
        if interpolation == Interpolation::CubicSpline {
            &keys[k][width..2 * width]
        } else {
            &keys[k]
        }
    };
    let level = |v: &[f32]| v.iter().all(|x| x.abs() <= threshold);
    let mut kept = vec![0];
    for k in 1..n - 1 {
        let last = *kept.last().expect("the first key stays");
        let redundant = match interpolation {
            Interpolation::Step => distance(value(k), value(last), rotation) <= threshold,
            Interpolation::CubicSpline => {
                let flat = |i: usize| distance(value(i), value(k), rotation) <= threshold;
                flat(last)
                    && flat(k + 1)
                    && level(&keys[last][2 * width..])
                    && level(&keys[k][..width])
                    && level(&keys[k][2 * width..])
                    && level(&keys[k + 1][..width])
            }
            Interpolation::Linear => {
                let (t0, t1) = (times[last], times[k + 1]);
                // Checking every key removed since the last kept one is quadratic over long
                // flat stretches: one stays every so often.
                k - last <= LONGEST_GAP
                    && (last + 1..=k).all(|i| {
                        let s = if t1 > t0 {
                            (times[i] - t0) / (t1 - t0)
                        } else {
                            0.0
                        };
                        off_line(value(last), value(k + 1), s, value(i), rotation) <= threshold
                    })
            }
        };
        if !redundant {
            kept.push(k);
        }
    }
    kept.push(n - 1);
    kept
}

/// Removes a sampler's redundant keys. Returns how many went.
fn clean_sampler(
    tx: &mut Transaction<'_>,
    sampler: Handle<AnimationSampler>,
    threshold: f32,
    rotation: bool,
) -> Result<usize, CommandError> {
    let row = tx.get_row(sampler)?;
    let n = row.input.values.len();
    let parts = if row.interpolation == Interpolation::CubicSpline {
        3
    } else {
        1
    };
    if n <= 2 || row.output.values.len() % (n * parts) != 0 {
        return Ok(0);
    }
    let stride = row.output.values.len() / n;
    let width = stride / parts;
    let times: Vec<f32> = (0..n).map(|k| row.input.values.get(k) as f32).collect();
    let keys: Vec<Vec<f32>> = (0..n)
        .map(|k| {
            (k * stride..(k + 1) * stride)
                .map(|i| row.output.values.get(i) as f32)
                .collect()
        })
        .collect();
    let kept = if matches!(row.output.values, Values::F32(_)) {
        kept_keys(&times, &keys, row.interpolation, width, threshold, rotation)
    } else {
        // Quantized values aren't in the property's units: only exact repeats go.
        let mut kept = vec![0];
        kept.extend((1..n - 1).filter(|&k| keys[k] != keys[k - 1] || keys[k] != keys[k + 1]));
        kept.push(n - 1);
        kept
    };
    if kept.len() == n {
        return Ok(0);
    }
    // Keep the encodings: drop keys from the stored values as they are.
    let input = pick(&row.input.values, &kept, 1);
    let output = pick(&row.output.values, &kept, stride);
    tx.set(
        AnimationSampler::INPUT,
        sampler,
        Arc::new(AttributeData {
            encoding: row.input.encoding,
            values: input,
        }),
    )?;
    tx.set(
        AnimationSampler::OUTPUT,
        sampler,
        Arc::new(AttributeData {
            encoding: row.output.encoding,
            values: output,
        }),
    )?;
    Ok(n - kept.len())
}

/// The runs of `stride` values at `kept`.
fn pick(values: &Values, kept: &[usize], stride: usize) -> Values {
    let indices = kept.iter().flat_map(|&k| k * stride..(k + 1) * stride);
    match values {
        Values::F32(v) => Values::F32(indices.map(|i| v[i]).collect()),
        Values::U32(v) => Values::U32(indices.map(|i| v[i]).collect()),
        Values::I32(v) => Values::I32(indices.map(|i| v[i]).collect()),
    }
}

/// Whether `channel` holds its node's own translation, rotation or scale all along.
fn holds_rest(
    tx: &Transaction<'_>,
    channel: Handle<AnimationChannel>,
    threshold: f32,
) -> Result<bool, CommandError> {
    let row = tx.get_row(channel)?;
    let (Some(node), Some(sampler)) = (row.target_node, row.sampler) else {
        return Ok(false);
    };
    let node: Node = tx.get_row(node)?;
    let (rest, rotation): (Vec<f32>, bool) = match row.target_path {
        TargetPath::Translation => (node.translation.to_vec(), false),
        TargetPath::Rotation => (node.rotation.to_vec(), true),
        TargetPath::Scale => (node.scale.to_vec(), false),
        _ => return Ok(false),
    };
    let s = tx.get_row(sampler)?;
    let n = s.input.values.len();
    let width = rest.len();
    let parts = if s.interpolation == Interpolation::CubicSpline {
        3
    } else {
        1
    };
    if n == 0
        || s.output.values.len() != n * width * parts
        || !matches!(s.output.values, Values::F32(_))
    {
        return Ok(false);
    }
    let stride = width * parts;
    let offset = if parts == 3 { width } else { 0 };
    let holds = (0..n).all(|k| {
        let value: Vec<f32> = (0..width)
            .map(|i| s.output.values.get(k * stride + offset + i) as f32)
            .collect();
        let level = parts == 1
            || (0..width).all(|i| {
                (s.output.values.get(k * stride + i) as f32).abs() <= threshold
                    && (s.output.values.get(k * stride + 2 * width + i) as f32).abs() <= threshold
            });
        level && distance(&value, &rest, rotation) <= threshold
    });
    Ok(holds)
}

/// When a channel's last key is.
fn last_time(read: &impl Read, channel: Handle<AnimationChannel>) -> Option<f32> {
    let sampler = (*read.get(AnimationChannel::SAMPLER, channel).ok()?)?;
    let input = read.get(AnimationSampler::INPUT, sampler).ok()?;
    let n = input.values.len();
    (n > 0).then(|| input.values.get(n - 1) as f32)
}

/// Deletes a channel, and its sampler once nothing else uses it.
fn remove_channel(
    tx: &mut Transaction<'_>,
    channel: Handle<AnimationChannel>,
) -> Result<(), CommandError> {
    let sampler = *tx.get(AnimationChannel::SAMPLER, channel)?;
    tx.delete(channel)?;
    if let Some(sampler) = sampler
        && sampler_users(tx, sampler).is_empty()
    {
        tx.delete(sampler)?;
    }
    Ok(())
}

/// How many keys `animation` has across its samplers, for tests and reports.
pub fn key_count(read: &impl Read, animation: Handle<Animation>) -> usize {
    read.rows_by(AnimationSampler::ANIMATION, animation)
        .filter_map(|s| read.get(AnimationSampler::INPUT, s).ok())
        .map(|input| input.values.len())
        .sum()
}
