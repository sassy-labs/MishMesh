//! Copy, Cut and Paste of nodes (ADR-0042).
//!
//! [`package_nodes`] makes what Copy puts on the clipboard: a glTF binary whose default scene's
//! roots are the topmost selected nodes, each with its subtree and what the nodes need (meshes,
//! cameras, lights, their materials and textures, attached components, skins whose joints are
//! all copied, and the animation channels on them). Copied roots keep their place in the world.
//!
//! `node.paste` (`{"data": base64}`) copies the default scene of any glTF binary into the
//! document as one undo step: its roots become roots of the shown scene, after the others, and
//! the selection. Images, samplers, textures and materials equal to ones the document has are
//! those; animation channels join the document's animation of the same name; taken names get
//! Blender's numbering. Cut is Copy, then `node.delete`.

use std::collections::{HashMap, HashSet};

use mishmesh_document::{
    Animation, AnimationChannel, AnimationSampler, Asset, Camera, ChannelPointer, Light, Mesh,
    Node, Scene, SceneRoot, Skin,
};
use mishmesh_store::{Handle, OrderKey, Read, RowRef, Table, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};
use crate::document::Document;
use crate::duplicate::{names, numbered, subtree, topmost};
use crate::modeling::world_matrix;
use crate::selection;
use crate::transfer::Copier;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Paste);
}

/// Channels and samplers are copied with the channels on copied objects, not with their
/// animation.
const ANIMATION_PARTS: &[&str] = &["AnimationChannel", "AnimationSampler"];

/// The animation channels of `from` on a copied node, or (through `KHR_animation_pointer`) a
/// copied node, mesh, camera or light.
fn channels_on(
    from: &impl Read,
    copies: &HashMap<(&'static str, RowRef), RowRef>,
) -> Vec<Handle<AnimationChannel>> {
    if !from.has_table::<AnimationChannel>() {
        return Vec::new();
    }
    let copied = |table: &'static str, row: RowRef| copies.contains_key(&(table, row));
    let pointers = from.has_table::<ChannelPointer>();
    from.rows::<AnimationChannel>()
        .filter(|&channel| {
            from.get(AnimationChannel::TARGET_NODE, channel)
                .ok()
                .copied()
                .flatten()
                .is_some_and(|n| copied("Node", n.row()))
                || (pointers
                    && from.rows_by(ChannelPointer::CHANNEL, channel).any(|p| {
                        from.get_row(p).is_ok_and(|row: ChannelPointer| {
                            row.node.is_some_and(|h| copied("Node", h.row()))
                                || row.mesh.is_some_and(|h| copied("Mesh", h.row()))
                                || row.camera.is_some_and(|h| copied("Camera", h.row()))
                                || row.light.is_some_and(|h| copied("Light", h.row()))
                        })
                    }))
        })
        .collect()
}

/// A glTF binary holding the topmost of `selected` with their subtrees and what they need, the
/// copied roots placed where they are in the world; `None` if no node is selected.
pub fn package_nodes(from: &impl Read, selected: &[Handle<Node>]) -> Option<Vec<u8>> {
    let selected: Vec<Handle<Node>> = selected
        .iter()
        .copied()
        .filter(|&n| from.contains(n))
        .collect();
    let tops = topmost(from, &selected).ok()?;
    if tops.is_empty() {
        return None;
    }
    let mut document = Document::new();
    let packaged = document.with_transaction("Copy", |tx| -> Result<(), CommandError> {
        let nodes: Vec<Handle<Node>> = tops.iter().flat_map(|&t| subtree(from, t)).collect();
        let mut copier = Copier::new(from);
        copier.nodes = Some(nodes.iter().map(|n| n.row()).collect());
        copier.skip_attached = ANIMATION_PARTS;
        for &node in &nodes {
            copier.copy(tx, "Node", node.row())?;
        }
        let scene = tx
            .rows::<Scene>()
            .next()
            .ok_or_else(|| CommandError::InvalidArguments("no scene".into()))?;
        let mut order = OrderKey::first();
        for &top in &tops {
            let copy: Handle<Node> = Handle::from_row(copier.copies[&("Node", top.row())]);
            // Under a parent, the parents' transforms fold into the copy's own.
            if from.get(Node::PARENT, top)?.is_some() {
                let (scale, rotation, translation) =
                    world_matrix(from, top).to_scale_rotation_translation();
                tx.set(Node::TRANSLATION, copy, translation.to_array())?;
                tx.set(Node::ROTATION, copy, rotation.normalize().to_array())?;
                tx.set(Node::SCALE, copy, scale.to_array())?;
            }
            tx.insert_row(SceneRoot {
                scene: Some(scene),
                node: Some(copy),
                order: order.clone(),
            });
            order = order.after();
        }
        for channel in channels_on(from, &copier.copies) {
            copier.copy(tx, "AnimationChannel", channel.row())?;
        }
        Ok(())
    });
    packaged.ok()?;
    Some(document.export_glb())
}

/// The roots of `read`'s default scene (or its first, or its nodes without a parent if it has
/// no scene), in order.
fn roots(read: &impl Read) -> Vec<Handle<Node>> {
    let scene = read
        .rows::<Asset>()
        .next()
        .and_then(|a| read.get(Asset::DEFAULT_SCENE, a).ok().copied().flatten())
        .filter(|&s| read.contains(s))
        .or_else(|| read.rows::<Scene>().next());
    match scene {
        Some(scene) => read
            .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
            .into_iter()
            .filter_map(|r| read.get(SceneRoot::NODE, r).ok().copied().flatten())
            .collect(),
        None => read
            .rows::<Node>()
            .filter(|&n| read.get(Node::PARENT, n).is_ok_and(Option::is_none))
            .collect(),
    }
}

/// Gives the copies of `table`'s rows whose name the document had already the lowest free
/// number.
pub(crate) fn number_copies<T: Table>(
    tx: &mut Transaction<'_>,
    column: mishmesh_store::Column<T, Option<String>>,
    table: &'static str,
    copies: &[((&'static str, RowRef), RowRef)],
    mut taken: HashSet<String>,
) -> Result<(), CommandError> {
    for &((t, _), copy) in copies {
        if t != table {
            continue;
        }
        let copy: Handle<T> = Handle::from_row(copy);
        if let Some(name) = tx.get(column, copy)?.clone() {
            let name = if taken.contains(&name) {
                numbered(&name, &taken)
            } else {
                name
            };
            taken.insert(name.clone());
            tx.set(column, copy, Some(name))?;
        }
    }
    Ok(())
}

/// Puts the pasted rows of `table` (channels or samplers) that joined an animation the
/// document had after that animation's own, in their pasted order.
fn order_after_existing<T: Table>(
    tx: &mut Transaction<'_>,
    animation_column: mishmesh_store::Column<T, Option<Handle<Animation>>>,
    order_column: mishmesh_store::Column<T, OrderKey>,
    pasted: &HashSet<RowRef>,
    existing: &HashSet<Handle<Animation>>,
) -> Result<(), CommandError> {
    for &animation in existing {
        let ordered = tx.rows_by_ordered(animation_column, animation, order_column);
        let (own, new): (Vec<Handle<T>>, Vec<Handle<T>>) = ordered
            .into_iter()
            .partition(|r| !pasted.contains(&r.row()));
        let Some(&last) = own.last() else { continue };
        let mut order = tx.get(order_column, last)?.after();
        for row in new {
            tx.set(order_column, row, order.clone())?;
            order = order.after();
        }
    }
    Ok(())
}

/// Copies the default scene of a glTF binary into the document: `{"data": base64}`.
struct Paste;

impl Command for Paste {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.paste",
            label: "Paste",
            menu: None,
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let bytes = args
            .get("data")
            .and_then(Value::as_str)
            .and_then(mishmesh_gltf::base64_decode)
            .ok_or_else(|| CommandError::InvalidArguments("`data` must be base64".into()))?;
        let package = open_package(&bytes)?;
        add_scene(tx, context, package.store())
    }
}

/// Reads a glTF binary that holds its own data, as a pasted or imported one does.
pub(crate) fn open_package(bytes: &[u8]) -> Result<Document, CommandError> {
    Document::open(bytes, &mut |_| {
        Err("the glTF binary must hold its own data".into())
    })
    .map_err(|e| CommandError::InvalidArguments(format!("not a glTF binary: {e}")))
}

/// Copies the default scene of `from` into the shown scene, after its roots, and selects the
/// copied roots: what Paste and Import → Model do.
pub(crate) fn add_scene(
    tx: &mut Transaction<'_>,
    context: &Context,
    from: &impl Read,
) -> Result<(), CommandError> {
    let tops = roots(from);
    if tops.is_empty() {
        return Err(CommandError::InvalidArguments(
            "there are no nodes to add".into(),
        ));
    }
    let scene = context
        .scene
        .filter(|&s| tx.contains(s))
        .or_else(|| crate::scenes::shown_scene(tx))
        .ok_or_else(|| CommandError::InvalidArguments("there's no scene to add to".into()))?;

    let taken = (
        names(tx, Node::NAME),
        names(tx, Mesh::NAME),
        names(tx, Camera::NAME),
        names(tx, Light::NAME),
        names(tx, Skin::NAME),
    );
    let animations: HashSet<Handle<Animation>> = if tx.has_table::<Animation>() {
        tx.rows::<Animation>().collect()
    } else {
        HashSet::new()
    };

    let nodes: Vec<Handle<Node>> = tops.iter().flat_map(|&t| subtree(from, t)).collect();
    let mut copier = Copier::new(from);
    copier.nodes = Some(nodes.iter().map(|n| n.row()).collect());
    copier.skip_attached = ANIMATION_PARTS;
    copier.reuse = true;
    for &node in &nodes {
        copier.copy(tx, "Node", node.row())?;
    }
    for channel in channels_on(from, &copier.copies) {
        copier.copy(tx, "AnimationChannel", channel.row())?;
    }
    let top_copies: Vec<Handle<Node>> = tops
        .iter()
        .map(|t| Handle::from_row(copier.copies[&("Node", t.row())]))
        .collect();

    // After the scene's roots.
    let last = tx
        .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
        .last()
        .map(|&r| tx.get(SceneRoot::ORDER, r).cloned())
        .transpose()?;
    let mut order = last.map_or_else(OrderKey::first, |k| k.after());
    for &copy in &top_copies {
        tx.insert_row(SceneRoot {
            scene: Some(scene),
            node: Some(copy),
            order: order.clone(),
        });
        order = order.after();
    }

    // What was made, in the order it was copied from the package.
    let mut copies: Vec<((&'static str, RowRef), RowRef)> =
        copier.copies.iter().map(|(&k, &v)| (k, v)).collect();
    copies.sort_by_key(|&((table, row), _)| (table, row.index));
    let (nodes_taken, meshes, cameras, lights, skins) = taken;
    number_copies(tx, Node::NAME, "Node", &copies, nodes_taken)?;
    number_copies(tx, Mesh::NAME, "Mesh", &copies, meshes)?;
    number_copies(tx, Camera::NAME, "Camera", &copies, cameras)?;
    number_copies(tx, Light::NAME, "Light", &copies, lights)?;
    number_copies(tx, Skin::NAME, "Skin", &copies, skins)?;

    // Channels and samplers joining an animation the document had come after its own.
    let joined: HashSet<Handle<Animation>> = copies
        .iter()
        .filter(|((table, _), _)| *table == "Animation")
        .map(|&(_, row)| Handle::from_row(row))
        .filter(|a| animations.contains(a))
        .collect();
    if !joined.is_empty() {
        let pasted = |table: &str| -> HashSet<RowRef> {
            copies
                .iter()
                .filter(|((t, _), _)| *t == table)
                .map(|&(_, row)| row)
                .collect()
        };
        order_after_existing(
            tx,
            AnimationChannel::ANIMATION,
            AnimationChannel::ORDER,
            &pasted("AnimationChannel"),
            &joined,
        )?;
        order_after_existing(
            tx,
            AnimationSampler::ANIMATION,
            AnimationSampler::ORDER,
            &pasted("AnimationSampler"),
            &joined,
        )?;
    }

    selection::replace(tx, &top_copies);
    Ok(())
}
