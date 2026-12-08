//! Retargeting (ADR-0047): `anim.retarget {"animation"?}` copies an animation (the active one by
//! default) from the skeleton it moves onto the active node's skeleton, as a new animation.
//!
//! - **The skeleton** is the active node's skin's joints, or, for a node without a skin, the
//!   node and everything below it.
//! - **Joints pair up by name**, ignoring case, a namespace before the last `:` or `|` (as in
//!   `mixamorig:Hips`), a copy's numbering (`.001`), and spaces, dots, dashes and underscores.
//! - **Rotations carry over in world space, relative to each skeleton's rest pose.** A joint
//!   turns in the world the way its partner turns from rest, so skeletons with different rest
//!   orientations per bone still move alike, as long as their rest poses match (both in T-pose,
//!   say).
//! - **Only the root moves.** The topmost paired joint with animated translation passes its
//!   movement on, scaled by how much bigger the target skeleton is (its bones' total length
//!   over the source's). Other joints keep their own lengths.
//!   Scale isn't carried over.
//! - **Keys:** every time the source keys, and every frame where it uses cubic splines. The
//!   result is linear, cleaned of redundant keys.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use mishmesh_document::{
    Animation, AnimationChannel, AnimationSampler, Interpolation, Node, SkinJoint, TargetPath,
};
use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, Values};
use mishmesh_store::{Handle, OrderKey, Read, Transaction};
use serde_json::Value;

use crate::anim::{SAME_KEY, frame_rate, playback, sample, show_animation};
use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Retarget);
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::InvalidArguments(message.into())
}

/// A joint's name as it's paired: `mixamorig:Left_Arm` and `LeftArm` are the same.
pub fn joint_key(name: &str) -> String {
    let name = name.rsplit([':', '|']).next().unwrap_or(name);
    // Blender's numbering of a taken name, as a pasted or imported copy gets.
    let name = match name.rsplit_once('.') {
        Some((stem, number)) if number.len() == 3 && number.bytes().all(|b| b.is_ascii_digit()) => {
            stem
        }
        _ => name,
    };
    name.chars()
        .filter(|c| !matches!(c, ' ' | '.' | '-' | '_'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// An animated node's samplers for translation, rotation and scale.
type Tracks = [Option<AnimationSampler>; 3];

/// The skeleton an animation moves: each node it animates with its translation, rotation and
/// scale samplers.
fn source_tracks(read: &impl Read, animation: Handle<Animation>) -> BTreeMap<Handle<Node>, Tracks> {
    let mut tracks: BTreeMap<Handle<Node>, Tracks> = BTreeMap::new();
    for channel in read.rows_by(AnimationChannel::ANIMATION, animation) {
        let Ok(c) = read.get_row(channel) else {
            continue;
        };
        let part = match c.target_path {
            TargetPath::Translation => 0,
            TargetPath::Rotation => 1,
            TargetPath::Scale => 2,
            _ => continue,
        };
        let (Some(node), Some(sampler)) = (c.target_node, c.sampler) else {
            continue;
        };
        if let Ok(s) = read.get_row(sampler) {
            tracks.entry(node).or_default()[part] = Some(s);
        }
    }
    tracks
}

/// The target skeleton: the active node's skin's joints, or the node and its descendants.
fn target_joints(read: &impl Read, node: Handle<Node>) -> Vec<Handle<Node>> {
    if let Some(skin) = read.get(Node::SKIN, node).ok().copied().flatten() {
        return read
            .rows_by_ordered(SkinJoint::SKIN, skin, SkinJoint::ORDER)
            .into_iter()
            .filter_map(|j| *read.get(SkinJoint::NODE, j).ok()?)
            .collect();
    }
    let mut joints = vec![node];
    let mut i = 0;
    while i < joints.len() {
        joints.extend(read.rows_by(Node::PARENT, joints[i]));
        i += 1;
    }
    joints
}

fn parent(read: &impl Read, node: Handle<Node>) -> Option<Handle<Node>> {
    read.get(Node::PARENT, node).ok().copied().flatten()
}

fn depth(read: &impl Read, node: Handle<Node>) -> usize {
    let mut depth = 0;
    let mut at = parent(read, node);
    while let Some(p) = at.filter(|_| depth < 1024) {
        depth += 1;
        at = parent(read, p);
    }
    depth
}

/// A node's own translation, rotation and scale.
fn rest(read: &impl Read, node: Handle<Node>) -> (Vec3, Quat, Vec3) {
    read.get_row(node)
        .map_or((Vec3::ZERO, Quat::IDENTITY, Vec3::ONE), |n| {
            (
                Vec3::from(n.translation),
                Quat::from_array(n.rotation).normalize(),
                Vec3::from(n.scale),
            )
        })
}

/// `tracks`' values at `time`, over `rest`.
fn posed(tracks: &Tracks, rest: (Vec3, Quat, Vec3), time: f32) -> (Vec3, Quat, Vec3) {
    let value = |part: usize, width: usize| {
        let s = tracks[part].as_ref()?;
        sample(&s.input, &s.output, s.interpolation, width, part == 1, time)
    };
    (
        value(0, 3).map_or(rest.0, |v| Vec3::new(v[0], v[1], v[2])),
        value(1, 4).map_or(rest.1, |v| {
            Quat::from_xyzw(v[0], v[1], v[2], v[3]).normalize()
        }),
        value(2, 3).map_or(rest.2, |v| Vec3::new(v[0], v[1], v[2])),
    )
}

/// World matrices of nodes, from local transforms `local` gives, memoized.
struct Worlds<'a, R: Read, F: Fn(Handle<Node>) -> (Vec3, Quat, Vec3)> {
    read: &'a R,
    local: F,
    known: HashMap<Handle<Node>, Mat4>,
}

impl<'a, R: Read, F: Fn(Handle<Node>) -> (Vec3, Quat, Vec3)> Worlds<'a, R, F> {
    fn new(read: &'a R, local: F) -> Self {
        Self {
            read,
            local,
            known: HashMap::new(),
        }
    }

    fn of(&mut self, node: Handle<Node>) -> Mat4 {
        if let Some(&m) = self.known.get(&node) {
            return m;
        }
        let (t, r, s) = (self.local)(node);
        let own = Mat4::from_scale_rotation_translation(s, r, t);
        let m = match parent(self.read, node) {
            Some(p) => self.of(p) * own,
            None => own,
        };
        self.known.insert(node, m);
        m
    }

    fn rotation(&mut self, node: Handle<Node>) -> Quat {
        self.of(node).to_scale_rotation_translation().1.normalize()
    }
}

struct Retarget;

impl Command for Retarget {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "anim.retarget",
            label: "Retarget to Selected Skeleton",
            menu: Some("Animation"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.animations && context.active().is_some() && context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let animation: Handle<Animation> = match args.get("animation") {
            Some(_) => handle_arg(args, "animation")?,
            None => playback(tx)
                .and_then(|p| p.animation)
                .ok_or_else(|| invalid("no animation is active"))?,
        };
        if !tx.contains(animation) {
            return Err(CommandError::Stale(
                "that animation no longer exists".into(),
            ));
        }
        let active = context
            .active()
            .filter(|&n| tx.contains(n))
            .ok_or_else(|| invalid("select the skeleton to retarget to"))?;
        let tracks = source_tracks(tx, animation);
        let targets = target_joints(tx, active);

        // Pair target joints with animated source joints by name.
        let mut by_key: HashMap<String, Handle<Node>> = HashMap::new();
        for &node in tracks.keys() {
            if let Some(name) = tx.get(Node::NAME, node)?.as_deref() {
                by_key.entry(joint_key(name)).or_insert(node);
            }
        }
        let mut pairs: Vec<(Handle<Node>, Handle<Node>)> = targets
            .iter()
            .filter_map(|&target| {
                let name = tx.get(Node::NAME, target).ok()?.as_deref()?;
                by_key.get(&joint_key(name)).map(|&source| (target, source))
            })
            .collect();
        if pairs.is_empty() {
            return Err(invalid(
                "no joint of the selected skeleton has the name of a joint the animation moves",
            ));
        }
        if pairs.iter().all(|(target, source)| target == source) {
            return Err(invalid("the animation already moves the selected skeleton"));
        }
        pairs.retain(|(target, source)| target != source);
        // Parents first, so each joint's parent is posed before it.
        pairs.sort_by_key(|&(target, _)| depth(tx, target));

        // When to key: wherever the source keys, and every frame of a cubic spline.
        let mut times: Vec<f32> = Vec::new();
        let mut cubic = false;
        for t in tracks.values().flatten().flatten() {
            cubic |= t.interpolation == Interpolation::CubicSpline;
            times.extend((0..t.input.values.len()).map(|k| t.input.values.get(k) as f32));
        }
        let end = times.iter().copied().fold(0.0, f32::max);
        if cubic {
            let step = 1.0 / frame_rate(tx);
            let frames = (end / step).ceil() as usize;
            times.extend((0..=frames).map(|f| (f as f32 * step).min(end)));
        }
        times.sort_by(f32::total_cmp);
        times.dedup_by(|a, b| (*a - *b).abs() < SAME_KEY);
        if times.is_empty() {
            return Err(invalid("the animation has no keys"));
        }

        // The root: the topmost paired joint whose partner moves.
        let root = pairs
            .iter()
            .find(|(_, source)| tracks[source][0].is_some())
            .copied();
        let read = &*tx;
        let rest_of = |n| rest(read, n);
        let mut source_rest = Worlds::new(read, rest_of);
        let mut target_rest = Worlds::new(read, rest_of);
        // How much bigger the target is: its bones' total length over the source's, counting
        // bones between paired joints.
        let pair_of: HashMap<Handle<Node>, Handle<Node>> = pairs.iter().copied().collect();
        let (mut target_length, mut source_length) = (0.0, 0.0);
        for &(target, source) in &pairs {
            let Some(target_parent) = parent(read, target).filter(|p| pair_of.contains_key(p))
            else {
                continue;
            };
            let source_parent = pair_of[&target_parent];
            let length = |worlds: &mut Worlds<'_, _, _>, a, b| {
                (worlds.of(a).w_axis - worlds.of(b).w_axis)
                    .truncate()
                    .length()
            };
            target_length += length(&mut target_rest, target, target_parent);
            source_length += length(&mut source_rest, source, source_parent);
        }
        let ratio = if target_length > 1e-6 && source_length > 1e-6 {
            target_length / source_length
        } else {
            1.0
        };

        let mut rotations: BTreeMap<Handle<Node>, Vec<[f32; 4]>> = BTreeMap::new();
        let mut translations: Vec<[f32; 3]> = Vec::new();
        for &time in &times {
            let mut source_now = Worlds::new(read, |n| {
                let rest = rest(read, n);
                tracks.get(&n).map_or(rest, |t| posed(t, rest, time))
            });
            // Each paired joint's new local transform at `time`, parents first.
            let mut locals: HashMap<Handle<Node>, (Vec3, Quat, Vec3)> = HashMap::new();
            for &(target, source) in &pairs {
                let turn = source_now.rotation(source) * source_rest.rotation(source).inverse();
                let world = turn * target_rest.rotation(target);
                let parent_world = match parent(read, target) {
                    Some(p) => {
                        let mut now = Worlds::new(read, |n| {
                            locals.get(&n).copied().unwrap_or_else(|| rest(read, n))
                        });
                        now.of(p)
                    }
                    None => Mat4::IDENTITY,
                };
                let parent_rotation = parent_world.to_scale_rotation_translation().1.normalize();
                let local = (parent_rotation.inverse() * world).normalize();
                let (mut translation, _, scale) = rest(read, target);
                if root.is_some_and(|(t, _)| t == target) {
                    let moved = source_now.of(source).w_axis.truncate()
                        - source_rest.of(source).w_axis.truncate();
                    let at = target_rest.of(target).w_axis.truncate() + moved * ratio;
                    translation = parent_world.inverse().transform_point3(at);
                    translations.push(translation.to_array());
                }
                locals.insert(target, (translation, local, scale));
                let keys = rotations.entry(target).or_default();
                let mut q = local.to_array();
                // The same way round as the key before, so linear keys take the short way.
                if let Some(before) = keys.last()
                    && q.iter().zip(before).map(|(a, b)| a * b).sum::<f32>() < 0.0
                {
                    q = q.map(|x| -x);
                }
                keys.push(q);
            }
        }

        // The new animation, beside the source.
        let base = tx
            .get(Animation::NAME, animation)?
            .clone()
            .unwrap_or_else(|| "Animation".into());
        let name = crate::inspector::fresh_name(tx, "Animation", &format!("{base} (Retargeted)"));
        let new = tx.insert_row(Animation {
            name: Some(name),
            ..Animation::default()
        });
        let mut order = OrderKey::first();
        let mut channels = Vec::new();
        let mut add = |tx: &mut Transaction<'_>,
                       node: Handle<Node>,
                       path: TargetPath,
                       kind: ElementKind,
                       values: Vec<f32>| {
            let sampler = tx.insert_row(AnimationSampler {
                animation: Some(new),
                order: order.clone(),
                input: Arc::new(AttributeData {
                    encoding: Encoding {
                        kind: ElementKind::Scalar,
                        ..Encoding::default()
                    },
                    values: Values::F32(times.clone()),
                }),
                output: Arc::new(AttributeData {
                    encoding: Encoding {
                        kind,
                        ..Encoding::default()
                    },
                    values: Values::F32(values),
                }),
                interpolation: Interpolation::Linear,
                ..AnimationSampler::default()
            });
            channels.push(tx.insert_row(AnimationChannel {
                animation: Some(new),
                order: order.clone(),
                sampler: Some(sampler),
                target_node: Some(node),
                target_path: path,
                ..AnimationChannel::default()
            }));
            order = order.after();
        };
        if let Some((target, _)) = root {
            add(
                tx,
                target,
                TargetPath::Translation,
                ElementKind::Vec3,
                translations.concat(),
            );
        }
        for (target, keys) in rotations {
            add(
                tx,
                target,
                TargetPath::Rotation,
                ElementKind::Vec4,
                keys.concat(),
            );
        }
        crate::keyframes::clean(tx, &channels, 1e-5)?;
        show_animation(tx, Some(new))?;
        Ok(())
    }
}
