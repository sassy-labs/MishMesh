//! Duplicating nodes (ADR-0041).
//!
//! - `node.duplicate` (Shift+D, Ctrl+D): copies each selected node with its subtree, and the
//!   meshes, cameras and lights they use, so the copy can be edited on its own. Materials,
//!   textures and other shared data stay shared, as in Blender.
//! - `node.duplicate_linked` (Alt+D): copies the nodes but shares their meshes, cameras and
//!   lights (glTF instancing: several nodes naming one mesh).
//!
//! Either way, a skin whose joints are all in the copied subtree is copied onto the copied
//! joints (else the copy would follow the original skeleton), references between copied nodes
//! (children, physics joints, colliders) point at the copies, and animation channels that
//! target a copied node or object get a copy targeting the copy, sharing the original's
//! sampler, so the copy moves with the original. Each copy goes right after its original,
//! among the same parent's children or the same scenes' roots, takes a Blender-style name
//! (`Cube.001`), and the copies become the selection.

use std::collections::{HashMap, HashSet};

use mishmesh_document::{
    AnimationChannel, Camera, ChannelPointer, Light, Mesh, Node, SceneRoot, Skin, SkinJoint,
    light_of,
};
use mishmesh_store::{Dynamic, Handle, OrderKey, Read, RowRef, Table, TableId, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};
use crate::inspector::{copy_recording, packed};
use crate::selection;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Duplicate { linked: false });
    registry.register(Duplicate { linked: true });
}

fn store(error: mishmesh_store::StoreError) -> CommandError {
    error.into()
}

fn table_id(read: &impl Read, name: &str) -> TableId {
    read.schema()
        .find(|t| t.name == name)
        .map(|t| t.id)
        .expect("a document table")
}

/// `name` with the lowest free Blender-style number: `Cube` and `Cube.001` both give `Cube.002`
/// when `Cube.001` is taken.
pub(crate) fn numbered(name: &str, taken: &HashSet<String>) -> String {
    let base = match name.rsplit_once('.') {
        Some((base, digits)) if digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit()) => {
            base
        }
        _ => name,
    };
    (1..)
        .map(|n| format!("{base}.{n:03}"))
        .find(|candidate| !taken.contains(candidate))
        .expect("a free number")
}

/// Renames `copy` (column `name` of its table) from `original`'s name, if it has one.
fn rename<T: Table>(
    tx: &mut Transaction<'_>,
    column: mishmesh_store::Column<T, Option<String>>,
    original: Handle<T>,
    copy: Handle<T>,
    taken: &mut HashSet<String>,
) -> Result<(), CommandError> {
    if let Some(name) = tx.get(column, original)?.clone() {
        let new = numbered(&name, taken);
        taken.insert(new.clone());
        tx.set(column, copy, Some(new))?;
    }
    Ok(())
}

pub(crate) fn names<T: Table>(
    read: &impl Read,
    column: mishmesh_store::Column<T, Option<String>>,
) -> HashSet<String> {
    read.rows::<T>()
        .filter_map(|r| read.get(column, r).ok().cloned().flatten())
        .collect()
}

/// `node` and its descendants, parents before children.
pub(crate) fn subtree(read: &impl Read, node: Handle<Node>) -> Vec<Handle<Node>> {
    let mut out = vec![node];
    let mut i = 0;
    while i < out.len() {
        let children = read.rows_by_ordered(Node::PARENT, out[i], Node::ORDER);
        out.extend(children);
        i += 1;
    }
    out
}

/// The topmost of `selected`: a selected descendant comes along with its ancestor.
pub(crate) fn topmost(
    read: &impl Read,
    selected: &[Handle<Node>],
) -> Result<Vec<Handle<Node>>, mishmesh_store::StoreError> {
    let chosen: HashSet<Handle<Node>> = selected.iter().copied().collect();
    let mut tops: Vec<Handle<Node>> = Vec::new();
    for &node in selected {
        let mut parent = read.get(Node::PARENT, node)?.as_ref().copied();
        let mut covered = false;
        while let Some(p) = parent {
            if chosen.contains(&p) {
                covered = true;
                break;
            }
            parent = read.get(Node::PARENT, p)?.as_ref().copied();
        }
        if !covered && !tops.contains(&node) {
            tops.push(node);
        }
    }
    Ok(tops)
}

/// The key between `key` and the next of `siblings` (ordered keys), so a copy lands right after.
fn right_after(key: &OrderKey, siblings: &[OrderKey]) -> OrderKey {
    let next = siblings.iter().find(|k| *k > key);
    OrderKey::between(Some(key), next)
}

struct Duplicate {
    linked: bool,
}

impl Command for Duplicate {
    fn info(&self) -> CommandInfo {
        if self.linked {
            CommandInfo {
                id: "node.duplicate_linked",
                label: "Duplicate Linked",
                menu: Some("Node"),
                shortcuts: &["Alt+D"],
            }
        } else {
            CommandInfo {
                id: "node.duplicate",
                label: "Duplicate",
                menu: Some("Node"),
                shortcuts: &["Shift+D", "Ctrl+D"],
            }
        }
    }

    fn poll(&self, context: &Context) -> bool {
        // In edit mode, duplicating would be the mesh's elements' (not implemented yet).
        !context.selection.is_empty() && context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _: &Value,
    ) -> Result<(), CommandError> {
        let selected: Vec<Handle<Node>> = context
            .selection
            .iter()
            .copied()
            .filter(|&n| tx.contains(n))
            .collect();
        let tops = topmost(tx, &selected)?;
        if tops.is_empty() {
            return Err(CommandError::InvalidArguments("no node is selected".into()));
        }

        // Every copy made, and what each original (table, packed id) became.
        let mut made: Vec<(TableId, RowRef)> = Vec::new();
        let mut map: HashMap<(&'static str, u64), u64> = HashMap::new();
        let node_table = table_id(tx, "Node");
        let mut node_names = names(tx, Node::NAME);
        let mut originals: Vec<Handle<Node>> = Vec::new();
        let mut top_copies: Vec<Handle<Node>> = Vec::new();
        for &top in &tops {
            for node in subtree(tx, top) {
                let copy = Handle::<Node>::from_row(copy_recording(
                    tx,
                    node_table,
                    node.row(),
                    &mut made,
                )?);
                rename(tx, Node::NAME, node, copy, &mut node_names)?;
                map.insert(("Node", packed(node.row())), packed(copy.row()));
                originals.push(node);
                if node == top {
                    top_copies.push(copy);
                }
            }
        }
        let copied = |map: &HashMap<(&'static str, u64), u64>, table: &'static str, row: RowRef| {
            map.contains_key(&(table, packed(row)))
        };

        // What the nodes use: copied once each, unless linked.
        if !self.linked {
            let (mesh_table, camera_table, light_table) = (
                table_id(tx, "Mesh"),
                table_id(tx, "Camera"),
                table_id(tx, "Light"),
            );
            let mut mesh_names = names(tx, Mesh::NAME);
            let mut camera_names = names(tx, Camera::NAME);
            let mut light_names = if tx.has_table::<Light>() {
                names(tx, Light::NAME)
            } else {
                HashSet::new()
            };
            for &node in &originals {
                if let Some(mesh) = *tx.get(Node::MESH, node)?
                    && !copied(&map, "Mesh", mesh.row())
                {
                    let copy = Handle::<Mesh>::from_row(copy_recording(
                        tx,
                        mesh_table,
                        mesh.row(),
                        &mut made,
                    )?);
                    rename(tx, Mesh::NAME, mesh, copy, &mut mesh_names)?;
                    map.insert(("Mesh", packed(mesh.row())), packed(copy.row()));
                }
                if let Some(camera) = *tx.get(Node::CAMERA, node)?
                    && !copied(&map, "Camera", camera.row())
                {
                    let copy = Handle::<Camera>::from_row(copy_recording(
                        tx,
                        camera_table,
                        camera.row(),
                        &mut made,
                    )?);
                    rename(tx, Camera::NAME, camera, copy, &mut camera_names)?;
                    map.insert(("Camera", packed(camera.row())), packed(copy.row()));
                }
                if let Some(light) = light_of(tx, node)
                    && !copied(&map, "Light", light.row())
                {
                    let copy = Handle::<Light>::from_row(copy_recording(
                        tx,
                        light_table,
                        light.row(),
                        &mut made,
                    )?);
                    rename(tx, Light::NAME, light, copy, &mut light_names)?;
                    map.insert(("Light", packed(light.row())), packed(copy.row()));
                }
            }
        }

        // Skins whose joints all came along follow the copied joints.
        let skin_table = table_id(tx, "Skin");
        let mut skin_names = names(tx, Skin::NAME);
        for &node in &originals {
            let Some(skin) = *tx.get(Node::SKIN, node)? else {
                continue;
            };
            if copied(&map, "Skin", skin.row()) {
                continue;
            }
            let joints: Vec<Handle<Node>> = tx
                .rows_by(SkinJoint::SKIN, skin)
                .filter_map(|j| tx.get(SkinJoint::NODE, j).ok().copied().flatten())
                .collect();
            let skeleton = *tx.get(Skin::SKELETON, skin)?;
            let inside = |n: Handle<Node>| copied(&map, "Node", n.row());
            if !joints.is_empty()
                && joints.iter().all(|&j| inside(j))
                && skeleton.is_none_or(inside)
            {
                let copy = Handle::<Skin>::from_row(copy_recording(
                    tx,
                    skin_table,
                    skin.row(),
                    &mut made,
                )?);
                rename(tx, Skin::NAME, skin, copy, &mut skin_names)?;
                map.insert(("Skin", packed(skin.row())), packed(copy.row()));
            }
        }

        // Animation channels on anything copied get a copy, sharing the sampler.
        if tx.has_table::<AnimationChannel>() {
            let channel_table = table_id(tx, "AnimationChannel");
            let pointers = tx.has_table::<ChannelPointer>();
            let channels: Vec<Handle<AnimationChannel>> = tx.rows::<AnimationChannel>().collect();
            for channel in channels {
                let targets_copy = tx
                    .get(AnimationChannel::TARGET_NODE, channel)?
                    .is_some_and(|n| copied(&map, "Node", n.row()))
                    || (pointers
                        && tx.rows_by(ChannelPointer::CHANNEL, channel).any(|p| {
                            tx.get_row(p).is_ok_and(|row: ChannelPointer| {
                                row.node.is_some_and(|h| copied(&map, "Node", h.row()))
                                    || row.mesh.is_some_and(|h| copied(&map, "Mesh", h.row()))
                                    || row.camera.is_some_and(|h| copied(&map, "Camera", h.row()))
                                    || row.light.is_some_and(|h| copied(&map, "Light", h.row()))
                            })
                        }));
                if !targets_copy {
                    continue;
                }
                let copy = Handle::<AnimationChannel>::from_row(copy_recording(
                    tx,
                    channel_table,
                    channel.row(),
                    &mut made,
                )?);
                if let Some(animation) = *tx.get(AnimationChannel::ANIMATION, channel)? {
                    let last = tx
                        .rows_by_ordered(
                            AnimationChannel::ANIMATION,
                            animation,
                            AnimationChannel::ORDER,
                        )
                        .into_iter()
                        .rfind(|&c| c != copy);
                    if let Some(last) = last {
                        let order = tx.get(AnimationChannel::ORDER, last)?.after();
                        tx.set(AnimationChannel::ORDER, copy, order)?;
                    }
                }
            }
        }

        // Point every copy's references at the copies.
        for &(table, row) in &made {
            let columns = tx
                .schema()
                .find(|t| t.id == table)
                .map_or(0, |t| t.columns.len());
            for column in 0..columns as u16 {
                if let Dynamic::Handle { table: target, id } =
                    tx.reflect(table, row, column).map_err(store)?
                    && let Some(&new) = map.get(&(target, id))
                {
                    tx.set_dynamic(
                        table,
                        row,
                        column,
                        &Dynamic::Handle {
                            table: target,
                            id: new,
                        },
                    )
                    .map_err(store)?;
                }
            }
        }

        // Each top copy right after its original.
        for (&top, &copy) in tops.iter().zip(&top_copies) {
            let key = tx.get(Node::ORDER, top)?.clone();
            match *tx.get(Node::PARENT, top)? {
                Some(parent) => {
                    let siblings: Vec<OrderKey> = tx
                        .rows_by_ordered(Node::PARENT, parent, Node::ORDER)
                        .into_iter()
                        .filter(|&n| n != copy)
                        .map(|n| tx.get(Node::ORDER, n).cloned())
                        .collect::<Result<_, _>>()?;
                    tx.set(Node::ORDER, copy, right_after(&key, &siblings))?;
                }
                None => {
                    let roots: Vec<Handle<SceneRoot>> = tx.rows_by(SceneRoot::NODE, top).collect();
                    for root in roots {
                        let Some(scene) = *tx.get(SceneRoot::SCENE, root)? else {
                            continue;
                        };
                        let key = tx.get(SceneRoot::ORDER, root)?.clone();
                        let siblings: Vec<OrderKey> = tx
                            .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
                            .into_iter()
                            .map(|r| tx.get(SceneRoot::ORDER, r).cloned())
                            .collect::<Result<_, _>>()?;
                        tx.insert_row(SceneRoot {
                            scene: Some(scene),
                            node: Some(copy),
                            order: right_after(&key, &siblings),
                        });
                    }
                }
            }
        }

        selection::replace(tx, &top_copies);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_take_the_lowest_free_number() {
        let taken: HashSet<String> = ["Cube", "Cube.001", "Cube.003"].map(String::from).into();
        assert_eq!(numbered("Cube", &taken), "Cube.002");
        assert_eq!(numbered("Cube.001", &taken), "Cube.002");
        assert_eq!(numbered("Lamp.v2", &taken), "Lamp.v2.001");
        assert_eq!(numbered("Plane.1234", &taken), "Plane.1234.001");
    }
}
