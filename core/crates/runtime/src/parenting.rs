//! Reparenting and reordering nodes (ADR-0053): what dragging nodes in the outliner does.

use glam::Mat4;
use mishmesh_document::{Node, Scene, SceneRoot};
use mishmesh_store::{Handle, OrderKey, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};
use crate::modeling::world_matrix;
use crate::transforms::decomposed;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Reparent);
}

fn invalid(message: &str) -> CommandError {
    CommandError::InvalidArguments(message.to_owned())
}

fn optional<T: mishmesh_store::Table>(
    args: &Value,
    name: &str,
) -> Result<Option<Handle<T>>, CommandError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => handle_arg(args, name).map(Some),
    }
}

/// Whether `node` is `ancestor` or under it.
fn within(read: &impl Read, node: Handle<Node>, ancestor: Handle<Node>) -> bool {
    let mut at = Some(node);
    let mut depth = 0;
    while let Some(n) = at.filter(|_| depth < 1024) {
        if n == ancestor {
            return true;
        }
        at = read.get(Node::PARENT, n).ok().copied().flatten();
        depth += 1;
    }
    false
}

/// Moves nodes under another node, or makes them roots, keeping where they are in the world.
///
/// Args: `{"nodes": [handle], "parent"?: handle, "scene"?: handle, "from"?: handle,
/// "before"?: handle}`.
/// - With `parent`, they become its children; they stop being roots of any scene, as glTF
///   scenes list only root nodes.
/// - Without it, they become roots: of `scene` if given (the end of its list), otherwise of
///   no scene. `from` is the scene they were dragged from: being dropped in another scene moves
///   them out of it, and the scenes they're also in keep them.
/// - `before` is the node they go in front of, among the new parent's children or the scene's
///   roots; without it they go last.
///
/// Nodes keep their order among themselves; one under another of them goes along with it.
struct Reparent;

impl Command for Reparent {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.reparent",
            label: "Reparent",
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
        let stale = || CommandError::Stale("that node no longer exists".into());
        let listed: Vec<Handle<Node>> = args
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("`nodes` must be a list of nodes"))?
            .iter()
            .map(|value| handle_arg(&serde_json::json!({ "node": value }), "node"))
            .collect::<Result<_, _>>()?;
        if listed.iter().any(|&n| !tx.contains(n)) {
            return Err(stale());
        }
        let parent: Option<Handle<Node>> = optional(args, "parent")?;
        let scene: Option<Handle<Scene>> = optional(args, "scene")?;
        let from: Option<Handle<Scene>> = optional(args, "from")?;
        let before: Option<Handle<Node>> = optional(args, "before")?;
        if parent.is_some_and(|p| !tx.contains(p))
            || scene.is_some_and(|s| !tx.contains(s))
            || before.is_some_and(|b| !tx.contains(b))
        {
            return Err(stale());
        }
        if parent.is_some() && scene.is_some() {
            return Err(invalid("a node with a parent isn't a root of a scene"));
        }
        // Those under another moved node go along with it; the rest keep the order given.
        let mut nodes: Vec<Handle<Node>> = Vec::new();
        for &node in &listed {
            let carried = listed.iter().any(|&other| {
                other != node
                    && tx
                        .get(Node::PARENT, node)
                        .ok()
                        .copied()
                        .flatten()
                        .is_some_and(|p| within(tx, p, other))
            });
            if !carried && !nodes.contains(&node) {
                nodes.push(node);
            }
        }
        if nodes.is_empty() {
            return Err(invalid("there are no nodes to move"));
        }
        if let Some(parent) = parent
            && nodes.iter().any(|&n| within(tx, parent, n))
        {
            return Err(invalid("a node can't go under itself or its own children"));
        }
        let before = before.filter(|b| !nodes.contains(b));

        let worlds: Vec<Mat4> = nodes.iter().map(|&n| world_matrix(tx, n)).collect();
        let parent_world = parent.map_or(Mat4::IDENTITY, |p| world_matrix(tx, p));

        // The keys the nodes go between: after the sibling in front of `before`, or the last.
        let (mut low, high) = match parent {
            Some(parent) => {
                let keys: Vec<(Handle<Node>, OrderKey)> = tx
                    .rows_by_ordered(Node::PARENT, parent, Node::ORDER)
                    .into_iter()
                    .filter(|n| !nodes.contains(n))
                    .map(|n| Ok((n, tx.get(Node::ORDER, n)?.clone())))
                    .collect::<Result<_, CommandError>>()?;
                between(&keys, before)
            }
            None => match scene {
                Some(scene) => {
                    let keys: Vec<(Handle<Node>, OrderKey)> = tx
                        .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
                        .into_iter()
                        .filter_map(|root| {
                            let node = (*tx.get(SceneRoot::NODE, root).ok()?)?;
                            (!nodes.contains(&node)).then(|| {
                                Some((node, tx.get(SceneRoot::ORDER, root).ok()?.clone()))
                            })?
                        })
                        .collect();
                    between(&keys, before)
                }
                None => (None, None),
            },
        };

        for (&node, &world) in nodes.iter().zip(&worlds) {
            let key = OrderKey::between(low.as_ref(), high.as_ref());
            low = Some(key.clone());
            let roots: Vec<Handle<SceneRoot>> = tx.rows_by(SceneRoot::NODE, node).collect();
            match (parent, scene) {
                (Some(parent), _) => {
                    for root in roots {
                        tx.delete(root)?;
                    }
                    tx.set(Node::PARENT, node, Some(parent))?;
                    tx.set(Node::ORDER, node, key)?;
                }
                (None, Some(scene)) => {
                    tx.set(Node::PARENT, node, None)?;
                    let mut placed = false;
                    for root in roots {
                        let in_scene = *tx.get(SceneRoot::SCENE, root)?;
                        if in_scene == Some(scene) {
                            tx.set(SceneRoot::ORDER, root, key.clone())?;
                            placed = true;
                        } else if from.is_some() && in_scene == from {
                            tx.delete(root)?;
                        }
                    }
                    if !placed {
                        tx.insert_row(SceneRoot {
                            scene: Some(scene),
                            node: Some(node),
                            order: key,
                        });
                    }
                }
                (None, None) => {
                    tx.set(Node::PARENT, node, None)?;
                    for root in roots {
                        if from.is_some() && *tx.get(SceneRoot::SCENE, root)? == from {
                            tx.delete(root)?;
                        }
                    }
                }
            }
            // Where it was in the world, now relative to its new parent. A sheared result (a
            // non-uniformly scaled parent with a rotated child) keeps its nearest TRS.
            let local = parent_world.inverse() * world;
            let (translation, rotation, scale) = decomposed(local).unwrap_or_else(|| {
                let (s, r, t) = local.to_scale_rotation_translation();
                (t, r.normalize(), s)
            });
            tx.set(Node::TRANSLATION, node, translation.to_array())?;
            tx.set(Node::ROTATION, node, rotation.to_array())?;
            tx.set(Node::SCALE, node, scale.to_array())?;
        }
        Ok(())
    }
}

/// The keys to put new items between: in front of `before` if it's among `keys` (after the
/// one before it), otherwise after the last.
fn between(
    keys: &[(Handle<Node>, OrderKey)],
    before: Option<Handle<Node>>,
) -> (Option<OrderKey>, Option<OrderKey>) {
    match before.and_then(|b| keys.iter().position(|(n, _)| *n == b)) {
        Some(at) => (
            at.checked_sub(1).map(|i| keys[i].1.clone()),
            Some(keys[at].1.clone()),
        ),
        None => (keys.last().map(|(_, k)| k.clone()), None),
    }
}
