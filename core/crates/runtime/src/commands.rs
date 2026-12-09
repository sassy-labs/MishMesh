//! Built-in commands.

use mishmesh_document::{Light, LightKind, Node, NodeLight, Scene, SceneRoot, TargetPath};
use mishmesh_store::{Handle, OrderKey, Read, Transaction};
use serde_json::Value;

use crate::command::{
    Command, CommandError, CommandInfo, Context, MenuInfo, Registry, floats_arg, handle_arg,
};
use crate::math::quat_from_euler_degrees;
use crate::selection;

pub(crate) fn register(registry: &mut Registry) {
    // The Add menu, popped up with Shift+A as in Blender.
    registry.register_menu(MenuInfo {
        path: "Add",
        shortcuts: &["Shift+A"],
    });
    registry.register(AddNode);
    for kind in [LightKind::Point, LightKind::Directional, LightKind::Spot] {
        registry.register(AddLight(kind));
    }
    registry.register(DeleteNodes);
    registry.register(RenameNode);
    registry.register(SetTransform);
    registry.register(SetDefaultScene);
}

/// Makes a scene the document's default one, which the viewport and other viewers show:
/// `{"scene": handle}`.
struct SetDefaultScene;

impl Command for SetDefaultScene {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "scene.set_default",
            label: "Set as Default Scene",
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
        let scene: Handle<mishmesh_document::Scene> = crate::command::handle_arg(args, "scene")?;
        if !tx.contains(scene) {
            return Err(CommandError::InvalidArguments("no such scene".into()));
        }
        let existing = tx.rows::<mishmesh_document::Asset>().next();
        let asset = existing.unwrap_or_else(|| tx.insert_row(mishmesh_document::Asset::default()));
        tx.set(mishmesh_document::Asset::DEFAULT_SCENE, asset, Some(scene))?;
        Ok(())
    }
}

/// Adds an empty node as the last child of the active node, or as the last root of the default
/// scene (creating one if the document has none), and selects it. Args: `{"name": "…"}`.
struct AddNode;

impl Command for AddNode {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.add",
            label: "Add Empty",
            menu: Some("Add"),
            shortcuts: &["Ctrl+Shift+N"],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Node")
            .to_owned();
        let parent = context.active().filter(|&node| tx.contains(node));
        let node = add_node(tx, context, name, parent)?;
        selection::replace(tx, &[node]);
        Ok(())
    }
}

/// Adds a node named `name` as the last child of `parent`, or as the last root of the default
/// scene (creating one if the document has none).
pub(crate) fn add_node(
    tx: &mut Transaction<'_>,
    context: &Context,
    name: String,
    parent: Option<Handle<Node>>,
) -> Result<Handle<Node>, CommandError> {
    Ok(match parent {
        Some(parent) => {
            let last = tx
                .rows_by_ordered(Node::PARENT, parent, Node::ORDER)
                .last()
                .copied();
            let order = next_order(
                last.map(|last| tx.get(Node::ORDER, last).cloned())
                    .transpose()?,
            );
            tx.insert_row(Node {
                name: Some(name),
                parent: Some(parent),
                order,
                ..Node::default()
            })
        }
        None => {
            let scene = match context.scene.filter(|&scene| tx.contains(scene)) {
                Some(scene) => scene,
                None => default_scene(tx),
            };
            let node = tx.insert_row(Node {
                name: Some(name),
                ..Node::default()
            });
            let last = tx
                .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
                .last()
                .copied();
            let order = next_order(
                last.map(|root| tx.get(SceneRoot::ORDER, root).cloned())
                    .transpose()?,
            );
            tx.insert_row(SceneRoot {
                scene: Some(scene),
                node: Some(node),
                order,
            });
            node
        }
    })
}

/// Adds a punctual light (`KHR_lights_punctual`) of one kind at the placement point, as a new
/// root node; suns and spots point straight down. Selects it.
struct AddLight(LightKind);

impl Command for AddLight {
    fn info(&self) -> CommandInfo {
        let (id, label) = match self.0 {
            LightKind::Point => ("light.add_point", "Add Point Light"),
            LightKind::Directional => ("light.add_sun", "Add Sun"),
            LightKind::Spot => ("light.add_spot", "Add Spot Light"),
        };
        CommandInfo {
            id,
            label,
            menu: Some("Add/Light"),
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        // Intensities in the extension's units: candela for point and spot lights, lux for suns;
        // bright enough to see at a couple of metres next to the studio light.
        let (name, intensity) = match self.0 {
            LightKind::Point => ("Point Light", 10.0),
            LightKind::Directional => ("Sun", 3.0),
            LightKind::Spot => ("Spot Light", 20.0),
        };
        let node = add_node(tx, context, name.to_owned(), None)?;
        tx.set(Node::TRANSLATION, node, context.placement)?;
        if self.0 != LightKind::Point {
            // -Z (where lights shine) turned to -Y: a quarter turn about X.
            let half = std::f32::consts::FRAC_PI_4;
            tx.set(Node::ROTATION, node, [-half.sin(), 0.0, 0.0, half.cos()])?;
        }
        let light = tx.insert_row(Light {
            name: Some(name.to_owned()),
            kind: self.0,
            intensity,
            ..Light::default()
        });
        tx.insert_row(NodeLight {
            node: Some(node),
            light: Some(light),
        });
        selection::replace(tx, &[node]);
        Ok(())
    }
}

/// The key after `last`, or the first key of an empty list.
fn next_order(last: Option<OrderKey>) -> OrderKey {
    last.map_or_else(OrderKey::first, |last| last.after())
}

/// The document's default scene, creating one if it has none.
fn default_scene(tx: &mut Transaction<'_>) -> Handle<Scene> {
    if let Some(scene) = tx.rows::<Scene>().next() {
        return scene;
    }
    let scene = tx.insert_row(Scene {
        name: Some("Scene".to_owned()),
        ..Scene::default()
    });
    let asset = tx.rows::<mishmesh_document::Asset>().next();
    if let Some(asset) = asset {
        tx.set(mishmesh_document::Asset::DEFAULT_SCENE, asset, Some(scene))
            .expect("asset is live");
    }
    scene
}

/// Deletes the selected nodes with their subtrees.
struct DeleteNodes;

impl Command for DeleteNodes {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.delete",
            label: "Delete",
            menu: Some("Node"),
            shortcuts: &["X", "Backspace", "Ctrl+Backspace", "Del"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        // In edit mode, the delete keys belong to the mesh's elements.
        !context.selection.is_empty() && context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        for &node in &context.selection {
            // A node may already be gone as part of an earlier selected node's subtree.
            if tx.contains(node) {
                tx.delete(node)?;
            }
        }
        Ok(())
    }
}

/// Args: `{"node": <handle>, "name": "…"}`.
struct RenameNode;

impl Command for RenameNode {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.rename",
            label: "Rename",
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
        let node: Handle<Node> = handle_arg(args, "node")?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| CommandError::InvalidArguments("`name` must be a string".into()))?;
        tx.set(
            Node::NAME,
            node,
            (!name.is_empty()).then(|| name.to_owned()),
        )?;
        Ok(())
    }
}

/// Args: `{"node": <handle>, "translation"?: [x,y,z], "rotation"?: [x,y,z,w],
/// "rotation_euler"?: [x°,y°,z°], "scale"?: [x,y,z]}`. Only the given parts change.
pub(crate) struct SetTransform;

impl Command for SetTransform {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "node.set_transform",
            label: "Transform",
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
        let node: Handle<Node> = handle_arg(args, "node")?;
        // A property the active animation animates changes the temporary pose instead of the rest
        // pose (ADR-0016), until it's keyed or the frame changes.
        let animated = |tx: &Transaction<'_>, path| crate::anim::animated(tx, node, &path);
        if let Some(translation) = floats_arg::<3>(args, "translation")? {
            if animated(tx, TargetPath::Translation) {
                crate::anim::override_pose(tx, node, |o| o.translation = Some(translation))?;
            } else {
                tx.set(Node::TRANSLATION, node, translation)?;
            }
        }
        let rotation = match (
            floats_arg::<4>(args, "rotation")?,
            floats_arg::<3>(args, "rotation_euler")?,
        ) {
            (Some(quat), _) => Some(quat),
            (None, Some(euler)) => Some(quat_from_euler_degrees(euler)),
            (None, None) => None,
        };
        if let Some(rotation) = rotation {
            if animated(tx, TargetPath::Rotation) {
                crate::anim::override_pose(tx, node, |o| o.rotation = Some(rotation))?;
            } else {
                tx.set(Node::ROTATION, node, rotation)?;
            }
        }
        if let Some(scale) = floats_arg::<3>(args, "scale")? {
            if animated(tx, TargetPath::Scale) {
                crate::anim::override_pose(tx, node, |o| o.scale = Some(scale))?;
            } else {
                tx.set(Node::SCALE, node, scale)?;
            }
        }
        Ok(())
    }
}
