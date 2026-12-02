//! Dropping an object of the document onto the scene (ADR-0020): an asset dragged from the content
//! browser into a viewport. What's dropped either goes onto the node under the pointer (a
//! material or texture dresses its mesh) or becomes a new node where it was dropped (a mesh,
//! camera or light). One undo step.
//!
//! `object.drop`: `{"table": "Material", "row": id, "node": id?, "at": [x, y, z]?, "attach":
//! bool?}`, `node` being the node under the pointer and `at` the point dropped on (default: the
//! placement point). With `attach` (a drop onto a node in the outliner or the properties panel),
//! a mesh, camera or light becomes that node's own instead of a new node's.
//!
//! A root node (one without a parent) dropped onto a scene becomes one of its roots, after the
//! others: `{"table": "Node", "row": id, "scene": id?}`, the shown scene by default (a drop into a
//! viewport). glTF lets a node be a root of several scenes.

use mishmesh_document::{
    Camera, Light, Material, Mesh, Node, NodeLight, Primitive, Scene, SceneRoot, Texture,
    TextureRef,
};
use mishmesh_store::{Handle, OrderKey, Read, Transaction};
use serde_json::Value;

use crate::command::{
    Command, CommandError, CommandInfo, Context, Registry, floats_arg, handle_arg,
};

pub(crate) fn register(registry: &mut Registry) {
    registry.register(DropObject);
}

/// What dropping `table` does: dress the node under the pointer, or add a node for it.
pub fn drops_on_node(table: &str) -> bool {
    matches!(table, "Material" | "Texture")
}

/// Whether objects of `table` can be dropped onto a node to become its components (`attach`).
pub fn attaches_to_node(table: &str) -> bool {
    drops_on_node(table) || matches!(table, "Mesh" | "Camera" | "Light")
}

/// Whether objects of `table` can be dropped onto the scene at all.
pub fn droppable(table: &str) -> bool {
    drops_on_node(table) || matches!(table, "Mesh" | "Camera" | "Light" | "Node")
}

struct DropObject;

impl Command for DropObject {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "object.drop",
            label: "Drop",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let table = args
            .get("table")
            .and_then(Value::as_str)
            .ok_or_else(|| CommandError::InvalidArguments("`table` is missing".into()))?;
        let node: Option<Handle<Node>> = match args.get("node") {
            None | Some(Value::Null) => None,
            Some(_) => Some(handle_arg(args, "node")?).filter(|&n| tx.contains(n)),
        };
        let at = floats_arg::<3>(args, "at")?.unwrap_or(context.placement);
        let stale = || CommandError::Stale("that object no longer exists".into());
        match table {
            "Material" => {
                let material: Handle<Material> = handle_arg(args, "row")?;
                if !tx.contains(material) {
                    return Err(stale());
                }
                for primitive in primitives_under(tx, node)? {
                    tx.set(Primitive::MATERIAL, primitive, Some(material))?;
                }
            }
            "Texture" => {
                let texture: Handle<Texture> = handle_arg(args, "row")?;
                if !tx.contains(texture) {
                    return Err(stale());
                }
                let primitives = primitives_under(tx, node)?;
                let mut materials: Vec<Handle<Material>> = Vec::new();
                for &primitive in &primitives {
                    if let Some(material) = tx.get(Primitive::MATERIAL, primitive)?
                        && !materials.contains(material)
                    {
                        materials.push(*material);
                    }
                }
                // Without a material, the mesh gets a new one showing the texture.
                if materials.is_empty() {
                    let material = tx.insert_row(Material {
                        name: Some(crate::inspector::fresh_name(tx, "Material", "Material")),
                        ..Material::default()
                    });
                    for &primitive in &primitives {
                        tx.set(Primitive::MATERIAL, primitive, Some(material))?;
                    }
                    materials.push(material);
                }
                for material in materials {
                    let slot = tx.get(Material::BASE_COLOR_TEXTURE, material)?.clone();
                    tx.set(
                        Material::BASE_COLOR_TEXTURE,
                        material,
                        Some(match slot {
                            // Keeps the slot's UV set and transform.
                            Some(slot) => TextureRef { texture, ..slot },
                            None => TextureRef {
                                texture,
                                tex_coord: 0,
                                transform: None,
                                extras: Default::default(),
                                extensions: Default::default(),
                            },
                        }),
                    )?;
                }
            }
            "Mesh" | "Camera" | "Light"
                if let Some(node) =
                    node.filter(|_| args.get("attach").and_then(Value::as_bool) == Some(true)) =>
            {
                attach(tx, table, args, node)?;
            }
            "Mesh" | "Camera" | "Light" => {
                // Named after what it holds (the row's handle type doesn't matter for its name).
                let row = handle_arg::<Mesh>(args, "row")?.row();
                let name =
                    crate::inspector::name(tx, table, row).unwrap_or_else(|| table.to_owned());
                let added = crate::commands::add_node(tx, context, name, None)?;
                tx.set(Node::TRANSLATION, added, at)?;
                match table {
                    "Mesh" => {
                        let mesh: Handle<Mesh> = handle_arg(args, "row")?;
                        if !tx.contains(mesh) {
                            return Err(stale());
                        }
                        tx.set(Node::MESH, added, Some(mesh))?;
                    }
                    "Camera" => {
                        let camera: Handle<Camera> = handle_arg(args, "row")?;
                        if !tx.contains(camera) {
                            return Err(stale());
                        }
                        tx.set(Node::CAMERA, added, Some(camera))?;
                    }
                    _ => {
                        let light: Handle<Light> = handle_arg(args, "row")?;
                        if !tx.contains(light) {
                            return Err(stale());
                        }
                        tx.insert_row(NodeLight {
                            node: Some(added),
                            light: Some(light),
                        });
                    }
                }
                crate::selection::replace(tx, &[added]);
            }
            "Node" => {
                let dropped: Handle<Node> = handle_arg(args, "row")?;
                if !tx.contains(dropped) {
                    return Err(stale());
                }
                if tx.get(Node::PARENT, dropped)?.is_some() {
                    return Err(CommandError::InvalidArguments(
                        "only a root node can be dropped onto a scene".into(),
                    ));
                }
                let scene: Handle<Scene> = match args.get("scene") {
                    None | Some(Value::Null) => {
                        crate::scenes::shown_scene(tx).ok_or_else(|| {
                            CommandError::InvalidArguments("there's no scene to drop it in".into())
                        })?
                    }
                    Some(_) => handle_arg(args, "scene")?,
                };
                if !tx.contains(scene) {
                    return Err(stale());
                }
                let roots = tx.rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER);
                let mut last = None;
                for &root in &roots {
                    if tx.get(SceneRoot::NODE, root)? == &Some(dropped) {
                        return Err(CommandError::InvalidArguments(
                            "the node is in that scene already".into(),
                        ));
                    }
                    last = Some(tx.get(SceneRoot::ORDER, root)?.clone());
                }
                tx.insert_row(SceneRoot {
                    scene: Some(scene),
                    node: Some(dropped),
                    order: last.map_or_else(OrderKey::first, |last| last.after()),
                });
                crate::selection::replace(tx, &[dropped]);
            }
            other => {
                return Err(CommandError::InvalidArguments(format!(
                    "a {other} can't be dropped onto the scene"
                )));
            }
        }
        Ok(())
    }
}

/// Makes the mesh, camera or light `node`'s, in place of the one it has.
fn attach(
    tx: &mut Transaction<'_>,
    table: &str,
    args: &Value,
    node: Handle<Node>,
) -> Result<(), CommandError> {
    let stale = || CommandError::Stale("that object no longer exists".into());
    match table {
        "Mesh" => {
            let mesh: Handle<Mesh> = handle_arg(args, "row")?;
            if !tx.contains(mesh) {
                return Err(stale());
            }
            tx.set(Node::MESH, node, Some(mesh))?;
        }
        "Camera" => {
            let camera: Handle<Camera> = handle_arg(args, "row")?;
            if !tx.contains(camera) {
                return Err(stale());
            }
            tx.set(Node::CAMERA, node, Some(camera))?;
        }
        _ => {
            let light: Handle<Light> = handle_arg(args, "row")?;
            if !tx.contains(light) {
                return Err(stale());
            }
            let linked: Vec<_> = tx.rows_by(NodeLight::NODE, node).collect();
            match linked.first() {
                Some(&row) => tx.set(NodeLight::LIGHT, row, Some(light))?,
                None => {
                    tx.insert_row(NodeLight {
                        node: Some(node),
                        light: Some(light),
                    });
                }
            }
        }
    }
    Ok(())
}

/// The primitives of the mesh of the node dropped on.
fn primitives_under(
    read: &impl Read,
    node: Option<Handle<Node>>,
) -> Result<Vec<Handle<Primitive>>, CommandError> {
    let mesh = node
        .and_then(|node| read.get(Node::MESH, node).ok().copied().flatten())
        .ok_or_else(|| {
            CommandError::InvalidArguments("drop it onto an object with a mesh".into())
        })?;
    Ok(read.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER))
}
