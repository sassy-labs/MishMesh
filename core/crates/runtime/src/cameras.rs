//! Making cameras (ADR-0046):
//!
//! - `camera.add` (Add → Camera) adds a camera at the placement point, looking the way the view
//!   looks.
//! - `camera.add_from_view` (Add → Camera From View) adds one that sees what the view sees.
//! - `camera.align_to_view` (Blender's Align Active Camera to View) moves the active camera to the
//!   view.
//!
//! The view comes from the frontend, through [`Context::view`].

use glam::{Mat4, Quat, Vec3};
use mishmesh_document::{Camera, Node, Projection, animated_parts};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, ViewPose};
use crate::commands::add_node;
use crate::modeling::world_matrix;
use crate::selection;
use crate::transforms::decomposed;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(AddCamera);
    registry.register(AddCameraFromView);
    registry.register(AlignCameraToView);
}

fn invalid(message: &str) -> CommandError {
    CommandError::InvalidArguments(message.into())
}

/// Adds a node named "Camera" with a camera of `projection` at `translation`, turned by
/// `rotation`, as a new root, and selects it.
fn add_camera(
    tx: &mut Transaction<'_>,
    context: &Context,
    translation: [f32; 3],
    rotation: [f32; 4],
    projection: Projection,
) -> Result<Handle<Node>, CommandError> {
    let node = add_node(tx, context, "Camera".to_owned(), None)?;
    tx.set(Node::TRANSLATION, node, translation)?;
    tx.set(Node::ROTATION, node, rotation)?;
    let camera = tx.insert_row(Camera {
        name: Some("Camera".to_owned()),
        projection,
        ..Camera::default()
    });
    tx.set(Node::CAMERA, node, Some(camera))?;
    selection::replace(tx, &[node]);
    Ok(node)
}

/// Add → Camera: a perspective camera with glTF's usual defaults at the placement point, turned
/// the way the view looks (along -Z without a view).
struct AddCamera;

impl Command for AddCamera {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "camera.add",
            label: "Camera",
            menu: Some("Add"),
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _: &Value,
    ) -> Result<(), CommandError> {
        let rotation = context
            .view
            .map_or([0.0, 0.0, 0.0, 1.0], |view| view.rotation);
        add_camera(
            tx,
            context,
            context.placement,
            rotation,
            Projection::default(),
        )?;
        Ok(())
    }
}

/// Add → Camera From View: a camera where the view's eye is, seeing what it sees.
struct AddCameraFromView;

impl Command for AddCameraFromView {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "camera.add_from_view",
            label: "Camera From View",
            menu: Some("Add"),
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _: &Value,
    ) -> Result<(), CommandError> {
        let view = context.view.ok_or_else(|| invalid("there's no view"))?;
        add_camera(
            tx,
            context,
            view.translation,
            view.rotation,
            view.projection,
        )?;
        Ok(())
    }
}

/// Moves the active node, which has a camera, to the view's eye and direction, keeping its lens.
/// Its parent's transform is taken into account, and its own scale kept.
struct AlignCameraToView;

impl Command for AlignCameraToView {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "camera.align_to_view",
            label: "Align Active Camera to View",
            // The frontend puts it in View → Viewpoint.
            menu: None,
            shortcuts: &["Ctrl+Alt+0"],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.active_has_values && context.edit.is_none()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _: &Value,
    ) -> Result<(), CommandError> {
        let view = context.view.ok_or_else(|| invalid("there's no view"))?;
        let node = context
            .active()
            .filter(|&node| tx.contains(node))
            .ok_or_else(|| invalid("nothing is selected"))?;
        if tx.get(Node::CAMERA, node)?.is_none() {
            return Err(invalid("the active node has no camera"));
        }
        let [translation, rotation, _] = animated_parts(tx, node);
        if translation || rotation {
            return Err(invalid(
                "the camera is animated: the animation would move it back",
            ));
        }
        let parent = *tx.get(Node::PARENT, node)?;
        let parent = parent.map_or(Mat4::IDENTITY, |parent| world_matrix(tx, parent));
        let scale = Vec3::from(*tx.get(Node::SCALE, node)?);
        let world = Mat4::from_scale_rotation_translation(
            scale,
            Quat::from_array(view.rotation).normalize(),
            Vec3::from(view.translation),
        );
        let (translation, rotation, scale) =
            decomposed(parent.inverse() * world).ok_or_else(|| {
                invalid("the camera's parent would shear it, which a glTF node can't hold")
            })?;
        tx.set(Node::TRANSLATION, node, translation.to_array())?;
        tx.set(Node::ROTATION, node, rotation.to_array())?;
        tx.set(Node::SCALE, node, scale.to_array())?;
        Ok(())
    }
}

/// The pose a camera node needs to see as a view does: its eye, its rotation (from the view's
/// forward and up directions), and its projection. For frontends' viewports.
pub fn view_pose(eye: Vec3, forward: Vec3, up: Vec3, projection: Projection) -> ViewPose {
    let back = -forward.normalize();
    let right = up.cross(back).normalize();
    let up = back.cross(right);
    let rotation = Quat::from_mat3(&glam::Mat3::from_cols(right, up, back)).normalize();
    ViewPose {
        translation: eye.to_array(),
        rotation: rotation.to_array(),
        projection,
    }
}
