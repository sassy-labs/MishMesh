//! Removing objects nothing uses (ADR-0037).
//!
//! Export writes every row, used or not, so a file round-trips as it came. [`remove_unused`]
//! deletes what no scene can reach, in dependency order so each step sees the last one's
//! deletions: nodes, then what nodes use (meshes, cameras, skins, lights, physics parts), then
//! materials, textures, samplers and images, XMP packets, and animations left with nothing to
//! animate. Buffers, buffer views and accessors aren't stored (their data lives in the rows that
//! use it), so export never writes unused ones.

use std::collections::{HashMap, HashSet};

use mishmesh_document::{self as doc, Node};
use mishmesh_store::{Dynamic, Handle, Read, StoreError, Table, TableClass, Transaction};

/// How many objects of one kind were removed, by glTF's name for the kind (`nodes`, `materials`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    pub kind: &'static str,
    pub count: usize,
}

/// Deletes every object nothing uses; see the module documentation and ADR-0037. Returns the
/// counts of what went, by kind, leaving out kinds with none. Nodes are left alone when the
/// document has no scene: it's then a library of nodes rather than a scene with leftovers.
pub fn remove_unused(tx: &mut Transaction<'_>) -> Result<Vec<Removed>, StoreError> {
    let mut removed = Vec::new();
    let mut note = |kind, count| {
        if count > 0 {
            removed.push(Removed { kind, count });
        }
    };

    if tx.count::<doc::Scene>() > 0 {
        let used = used_nodes(tx);
        let unused: Vec<_> = rows::<Node>(tx)
            .into_iter()
            .filter(|n| !used.contains(n))
            .collect();
        note("nodes", delete_all(tx, unused)?);
    }

    let nodes = rows::<Node>(tx);
    let node_refs = |column| -> HashSet<u64> {
        nodes
            .iter()
            .filter_map(|&n| tx_handle_bits(tx, column, n))
            .collect()
    };
    let meshes = node_refs(NodeRef::Mesh);
    let cameras = node_refs(NodeRef::Camera);
    let skins = node_refs(NodeRef::Skin);
    note("meshes", delete_unless::<doc::Mesh>(tx, &meshes)?);
    note("cameras", delete_unless::<doc::Camera>(tx, &cameras)?);
    note("skins", delete_unless::<doc::Skin>(tx, &skins)?);
    let lights = referenced(tx, doc::NodeLight::LIGHT);
    note("lights", delete_unless::<doc::Light>(tx, &lights)?);

    // Physics parts the remaining colliders, triggers and joints use.
    let mut shapes = referenced(tx, doc::Collider::SHAPE);
    shapes.extend(referenced(tx, doc::Trigger::SHAPE));
    let materials = referenced(tx, doc::Collider::MATERIAL);
    let mut filters = referenced(tx, doc::Collider::FILTER);
    filters.extend(referenced(tx, doc::Trigger::FILTER));
    let joints = referenced(tx, doc::NodeJoint::JOINT);
    note("shapes", delete_unless::<doc::Shape>(tx, &shapes)?);
    note(
        "physics materials",
        delete_unless::<doc::PhysicsMaterial>(tx, &materials)?,
    );
    note(
        "collision filters",
        delete_unless::<doc::CollisionFilter>(tx, &filters)?,
    );
    note("joints", delete_unless::<doc::PhysicsJoint>(tx, &joints)?);

    // Materials the remaining meshes use: their primitives, variants and polygon slots.
    let mut materials = referenced(tx, doc::Primitive::MATERIAL);
    materials.extend(referenced(tx, doc::VariantMapping::MATERIAL));
    for mesh in rows::<doc::Mesh>(tx) {
        if let Ok(Some(polygons)) = tx.get(doc::Mesh::POLYGONS, mesh) {
            materials.extend(
                polygons
                    .0
                    .slots
                    .iter()
                    .filter_map(|s| s.material.map(Handle::to_bits)),
            );
        }
    }
    note("materials", delete_unless::<doc::Material>(tx, &materials)?);

    // Textures: any reference left, now that unused materials and their extensions are gone.
    // A texture's own rows (its WebP source) and animation pointers don't count.
    let textures = handles_in(
        tx,
        doc::Texture::TABLE_NAME,
        &[
            doc::Texture::TABLE_NAME,
            doc::TextureWebp::TABLE_NAME,
            doc::ChannelPointer::TABLE_NAME,
        ],
    );
    note("textures", delete_unless::<doc::Texture>(tx, &textures)?);
    let samplers = referenced(tx, doc::Texture::SAMPLER);
    note("samplers", delete_unless::<doc::Sampler>(tx, &samplers)?);
    let mut images = referenced(tx, doc::Texture::SOURCE);
    images.extend(referenced(tx, doc::TextureWebp::SOURCE));
    note("images", delete_unless::<doc::Image>(tx, &images)?);

    // XMP packets no object links to any more (links went with their owners).
    let packets = handles_in(
        tx,
        doc::XmpPacket::TABLE_NAME,
        &[doc::XmpPacket::TABLE_NAME],
    );
    note(
        "XMP packets",
        delete_unless::<doc::XmpPacket>(tx, &packets)?,
    );

    note("animations", remove_idle_animation_parts(tx)?);
    Ok(removed)
}

#[derive(Clone, Copy)]
enum NodeRef {
    Mesh,
    Camera,
    Skin,
}

fn tx_handle_bits(read: &impl Read, column: NodeRef, node: Handle<Node>) -> Option<u64> {
    match column {
        NodeRef::Mesh => read
            .get(Node::MESH, node)
            .ok()
            .copied()
            .flatten()
            .map(Handle::to_bits),
        NodeRef::Camera => read
            .get(Node::CAMERA, node)
            .ok()
            .copied()
            .flatten()
            .map(Handle::to_bits),
        NodeRef::Skin => read
            .get(Node::SKIN, node)
            .ok()
            .copied()
            .flatten()
            .map(Handle::to_bits),
    }
}

fn rows<T: Table>(read: &impl Read) -> Vec<Handle<T>> {
    if read.has_table::<T>() {
        read.rows::<T>().collect()
    } else {
        Vec::new()
    }
}

/// The rows of `U` that a column of `T` names, as handle bits.
fn referenced<T: Table, U: Table>(
    read: &impl Read,
    column: mishmesh_store::Column<T, Option<Handle<U>>>,
) -> HashSet<u64> {
    rows::<T>(read)
        .into_iter()
        .filter_map(|row| read.get(column, row).ok().copied().flatten())
        .map(Handle::to_bits)
        .collect()
}

/// Every handle to `target` in any column (nested values included) of any table but `except`.
fn handles_in(read: &impl Read, target: &str, except: &[&str]) -> HashSet<u64> {
    let mut found = HashSet::new();
    let tables: Vec<_> = read
        .schema()
        .filter(|t| t.class == TableClass::Authored && !except.contains(&t.name))
        .map(|t| (t.id, t.columns.len() as u16))
        .collect();
    for (table, columns) in tables {
        for row in read.rows_of(table) {
            for column in 0..columns {
                if let Ok(value) = read.reflect(table, row, column) {
                    collect_handles(&value, target, &mut found);
                }
            }
        }
    }
    found
}

fn collect_handles(value: &Dynamic, target: &str, found: &mut HashSet<u64>) {
    match value {
        Dynamic::Handle { table, id } if *table == target => {
            found.insert(*id);
        }
        Dynamic::Map(fields) => fields
            .iter()
            .for_each(|(_, v)| collect_handles(v, target, found)),
        Dynamic::List(items) => items.iter().for_each(|v| collect_handles(v, target, found)),
        _ => {}
    }
}

/// Deletes the rows of `T` whose handle bits aren't in `used`; returns how many went.
fn delete_unless<T: Table>(
    tx: &mut Transaction<'_>,
    used: &HashSet<u64>,
) -> Result<usize, StoreError> {
    let unused: Vec<Handle<T>> = rows::<T>(tx)
        .into_iter()
        .filter(|r| !used.contains(&r.to_bits()))
        .collect();
    delete_all(tx, unused)
}

/// Deletes `rows`, skipping any an earlier deletion's cascade took; returns how many there were.
fn delete_all<T: Table>(
    tx: &mut Transaction<'_>,
    rows: Vec<Handle<T>>,
) -> Result<usize, StoreError> {
    let count = rows.len();
    for row in rows {
        if tx.contains(row) {
            tx.delete(row)?;
        }
    }
    Ok(count)
}

/// The nodes a scene shows, and the nodes those depend on.
///
/// - Every node in a scene's tree.
/// - The joints and skeleton of a skin a used node has, and the collider and trigger meshes and
///   connected nodes of a used node's physics, each with its ancestors (whose transforms place
///   it) but not its other descendants.
fn used_nodes(read: &impl Read) -> HashSet<Handle<Node>> {
    // A node maps to whether its whole subtree is used.
    let mut used: HashMap<Handle<Node>, bool> = HashMap::new();
    let mut queue: Vec<(Handle<Node>, bool)> = rows::<doc::SceneRoot>(read)
        .into_iter()
        .filter(|&r| {
            read.get(doc::SceneRoot::SCENE, r)
                .is_ok_and(|s| s.is_some())
        })
        .filter_map(|r| read.get(doc::SceneRoot::NODE, r).ok().copied().flatten())
        .map(|n| (n, true))
        .collect();
    let joints_by_skin = |skin| -> Vec<Handle<Node>> {
        read.rows_by(doc::SkinJoint::SKIN, skin)
            .filter_map(|j| read.get(doc::SkinJoint::NODE, j).ok().copied().flatten())
            .collect()
    };
    while let Some((node, subtree)) = queue.pop() {
        if !read.contains(node) {
            continue;
        }
        match used.get(&node) {
            Some(&had) if had || !subtree => continue,
            _ => {}
        }
        let first = !used.contains_key(&node);
        used.insert(node, subtree);
        if subtree {
            queue.extend(read.rows_by(Node::PARENT, node).map(|c| (c, true)));
        }
        if !first {
            continue;
        }
        if let Ok(Some(parent)) = read.get(Node::PARENT, node) {
            queue.push((*parent, false));
        }
        let mut depends = Vec::new();
        if let Ok(Some(skin)) = read.get(Node::SKIN, node).copied() {
            depends.extend(joints_by_skin(skin));
            depends.extend(read.get(doc::Skin::SKELETON, skin).ok().copied().flatten());
        }
        if read.has_table::<doc::Collider>() {
            for collider in read.rows_by(doc::Collider::NODE, node) {
                depends.extend(
                    read.get(doc::Collider::MESH, collider)
                        .ok()
                        .copied()
                        .flatten(),
                );
            }
            for trigger in read.rows_by(doc::Trigger::NODE, node) {
                depends.extend(
                    read.get(doc::Trigger::MESH, trigger)
                        .ok()
                        .copied()
                        .flatten(),
                );
            }
            for joint in read.rows_by(doc::NodeJoint::NODE, node) {
                depends.extend(
                    read.get(doc::NodeJoint::CONNECTED, joint)
                        .ok()
                        .copied()
                        .flatten(),
                );
            }
        }
        queue.extend(depends.into_iter().map(|n| (n, false)));
    }
    used.into_keys().collect()
}

/// Channels that animate nothing (a pointer whose object is gone), samplers no channel uses, and
/// animations without channels (glTF requires one). Returns how many animations went.
fn remove_idle_animation_parts(tx: &mut Transaction<'_>) -> Result<usize, StoreError> {
    if tx.has_table::<doc::ChannelPointer>() {
        let idle: Vec<_> = rows::<doc::ChannelPointer>(tx)
            .into_iter()
            .filter(|&p| {
                // Deleting the owner leaves its handle behind, naming nothing.
                tx.get_row(p).is_ok_and(|p| {
                    !p.node.is_some_and(|h| tx.contains(h))
                        && !p.material.is_some_and(|h| tx.contains(h))
                        && !p.light.is_some_and(|h| tx.contains(h))
                        && !p.camera.is_some_and(|h| tx.contains(h))
                        && !p.mesh.is_some_and(|h| tx.contains(h))
                })
            })
            .filter_map(|p| {
                tx.get(doc::ChannelPointer::CHANNEL, p)
                    .ok()
                    .copied()
                    .flatten()
            })
            .collect();
        delete_all(tx, idle)?;
    }
    let samplers = referenced(tx, doc::AnimationChannel::SAMPLER);
    delete_unless::<doc::AnimationSampler>(tx, &samplers)?;
    let animations = referenced(tx, doc::AnimationChannel::ANIMATION);
    delete_unless::<doc::Animation>(tx, &animations)
}
