//! Edit mode's handles on a light, a camera (ADR-0027) or a collider's implicit shape (ADR-0029):
//! dots on its drawing that drag its values in the viewport. A point light's range; a spot's
//! range, outer and inner cone angles; a perspective camera's near and far planes and field of
//! view; an orthographic one's planes and half width and height; a box's sides (both faces of an
//! axis move together), a sphere's radius, a capsule's or cylinder's radius and height. Dragging writes the value through `table.set` (so an animated value is
//! keyed), each drag one undo step.

use glam::{Mat4, Vec2, Vec3};
use mishmesh_document::{Camera, Light, LightKind, Node, Projection, Shape, ShapeKind};
use mishmesh_runtime::pack;
use mishmesh_store::{Handle, Read};
use serde_json::{Value, json};

use crate::gizmo::{OverlayVertex, View, circle, ribbon};

/// A value a handle drags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueHandle {
    Range,
    OuterAngle,
    InnerAngle,
    Near,
    Far,
    FieldOfView,
    HalfWidth,
    HalfHeight,
    /// A box's full extent along one of its axes.
    Size(usize),
    Radius,
    Height,
}

/// A handle's radius on screen, in pixels.
const RADIUS: f32 = 5.0;
/// How far a light without a range shows its range handle, in pixels.
const REACH: f32 = 70.0;

/// What's being edited: a light or a camera, where it is, and its row.
enum Subject {
    Light {
        row: Handle<Light>,
        light: Light,
        position: Vec3,
        direction: Vec3,
    },
    Camera {
        row: Handle<Camera>,
        projection: Projection,
        pose: Mat4,
    },
    Shape {
        row: Handle<Shape>,
        shape: Shape,
        /// The node's world transform, scale included (shapes scale with their node).
        world: Mat4,
    },
}

fn subject(read: &impl Read, node: Handle<Node>) -> Option<Subject> {
    let posed = mishmesh_runtime::posed::Posed::new(read);
    let world = crate::scene::world_matrix(&posed, node);
    if let Some(row) = mishmesh_document::light_of(&posed, node) {
        let light = posed.get_row(row).ok()?;
        return Some(Subject::Light {
            row,
            light,
            position: world.transform_point3(Vec3::ZERO),
            direction: world
                .transform_vector3(Vec3::NEG_Z)
                .normalize_or(Vec3::NEG_Z),
        });
    }
    if let Some(row) = mishmesh_runtime::edit::shape_of(&posed, node) {
        return Some(Subject::Shape {
            row,
            shape: posed.get_row(row).ok()?,
            world,
        });
    }
    let row = posed.get(Node::CAMERA, node).ok().copied().flatten()?;
    let projection = posed.get(Camera::PROJECTION, row).ok().copied()?;
    let (_, rotation, translation) = world.to_scale_rotation_translation();
    Some(Subject::Camera {
        row,
        projection,
        pose: Mat4::from_rotation_translation(rotation.normalize(), translation),
    })
}

/// A spot's side: across its axis, facing the viewer as much as it can.
fn side(direction: Vec3, to_eye: Vec3) -> Vec3 {
    let side = direction.cross(to_eye);
    if side.length_squared() > 1e-8 {
        side.normalize()
    } else {
        direction.any_orthonormal_vector()
    }
}

/// The handles of `node`'s light or camera and where they are.
pub(crate) fn handles(
    read: &impl Read,
    node: Handle<Node>,
    view: &View,
) -> Vec<(ValueHandle, Vec3)> {
    let Some(subject) = subject(read, node) else {
        return Vec::new();
    };
    match subject {
        Subject::Light {
            light,
            position,
            direction,
            ..
        } => {
            let to_eye = view.toward_viewer(position);
            let range = light
                .range
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(REACH * view.pixel_size(position));
            match light.kind {
                LightKind::Point => {
                    // Off to the right on screen.
                    let right = side(to_eye, Vec3::Y.cross(to_eye).normalize_or(Vec3::X));
                    vec![(ValueHandle::Range, position + right * range)]
                }
                LightKind::Spot => {
                    let side = side(direction, to_eye);
                    let rim = |angle: f32, side: Vec3| {
                        position + (direction * angle.cos() + side * angle.sin()) * range
                    };
                    vec![
                        (ValueHandle::Range, position + direction * range),
                        (ValueHandle::OuterAngle, rim(light.outer_cone_angle, side)),
                        (ValueHandle::InnerAngle, rim(light.inner_cone_angle, -side)),
                    ]
                }
                LightKind::Directional => Vec::new(),
            }
        }
        Subject::Shape { shape, world, .. } => shape_handles(&shape)
            .into_iter()
            .map(|(handle, local)| (handle, world.transform_point3(local)))
            .collect(),
        Subject::Camera {
            projection, pose, ..
        } => {
            let forward = pose.transform_vector3(Vec3::NEG_Z);
            let up = pose.transform_vector3(Vec3::Y);
            let right = pose.transform_vector3(Vec3::X);
            let origin = pose.transform_point3(Vec3::ZERO);
            let along = |depth: f32| origin + forward * depth;
            match projection {
                Projection::Perspective {
                    yfov, zfar, znear, ..
                } => {
                    let mut handles = vec![(ValueHandle::Near, along(znear))];
                    if let Some(far) = zfar {
                        handles.push((ValueHandle::Far, along(far)));
                    }
                    // On the top edge, where it's easy to see: the far plane's, or out a way.
                    let depth = zfar.unwrap_or(znear * 20.0).min(znear * 200.0);
                    handles.push((
                        ValueHandle::FieldOfView,
                        along(depth) + up * depth * (yfov * 0.5).tan(),
                    ));
                    handles
                }
                Projection::Orthographic {
                    xmag,
                    ymag,
                    zfar,
                    znear,
                } => vec![
                    (ValueHandle::Near, along(znear)),
                    (ValueHandle::Far, along(zfar)),
                    (ValueHandle::HalfWidth, along(znear) + right * xmag),
                    (ValueHandle::HalfHeight, along(znear) + up * ymag),
                ],
            }
        }
    }
}

/// A shape's handles in its node's space: on the box's +X, +Y and +Z faces, on the rim at +X,
/// and at the top of a capsule or cylinder.
fn shape_handles(shape: &Shape) -> Vec<(ValueHandle, Vec3)> {
    match shape.kind {
        ShapeKind::Box => (0..3)
            .map(|axis| {
                let mut at = Vec3::ZERO;
                at[axis] = shape.size[axis] * 0.5;
                (ValueHandle::Size(axis), at)
            })
            .collect(),
        ShapeKind::Sphere => vec![(ValueHandle::Radius, Vec3::X * shape.radius)],
        // On the edges of a sized side; an endless one has none.
        ShapeKind::Plane => [0, 2]
            .into_iter()
            .filter(|&axis| shape.size[axis] > 0.0)
            .map(|axis| {
                let mut at = Vec3::ZERO;
                at[axis] = shape.size[axis] * 0.5;
                (ValueHandle::Size(axis), at)
            })
            .collect(),
        ShapeKind::Capsule | ShapeKind::Cylinder => {
            let cap = if shape.kind == ShapeKind::Capsule {
                shape.radius_top
            } else {
                0.0
            };
            vec![
                (
                    ValueHandle::Radius,
                    Vec3::X * shape.radius_bottom.max(shape.radius_top),
                ),
                (ValueHandle::Height, Vec3::Y * (shape.height * 0.5 + cap)),
            ]
        }
    }
}

/// The handle under `pixel`, nearest first.
pub(crate) fn hit(
    read: &impl Read,
    node: Handle<Node>,
    view: &View,
    pixel: Vec2,
) -> Option<ValueHandle> {
    handles(read, node, view)
        .into_iter()
        .filter_map(|(handle, at)| {
            let distance = view.project(at)?.distance(pixel);
            (distance <= RADIUS + view.tolerance() * 0.5).then_some((distance, handle))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, handle)| handle)
}

/// The `table.set` arguments a drag of `handle` to `pixel` comes to (or an array of them, for a
/// drag that sets two values), if the pointer is somewhere that means a value.
pub(crate) fn drag(
    read: &impl Read,
    node: Handle<Node>,
    view: &View,
    handle: ValueHandle,
    pixel: Vec2,
) -> Option<Value> {
    let ray = view.ray(pixel);
    match subject(read, node)? {
        Subject::Shape { row, shape, world } => {
            let set = |column: &str, value: Value| json!({"table": "Shape", "row": pack(row).to_string(), "column": column, "value": value});
            let origin = world.transform_point3(Vec3::ZERO);
            // How far along a local axis the pointer reaches, in the shape's own units.
            let reach = |local: Vec3| {
                let axis = world.transform_vector3(local);
                let scale = axis.length();
                if scale <= 0.0 {
                    return None;
                }
                let axis = axis / scale;
                let at = ray.closest_on_line(origin, axis)?;
                Some(((at - origin).dot(axis) / scale).max(1e-4))
            };
            match (shape.kind, handle) {
                (ShapeKind::Box | ShapeKind::Plane, ValueHandle::Size(axis)) => {
                    let mut local = Vec3::ZERO;
                    local[axis] = 1.0;
                    let mut size = shape.size;
                    size[axis] = reach(local)? * 2.0;
                    Some(set("size", json!(size)))
                }
                (ShapeKind::Sphere, ValueHandle::Radius) => {
                    Some(set("radius", json!(reach(Vec3::X)?)))
                }
                (ShapeKind::Capsule | ShapeKind::Cylinder, ValueHandle::Radius) => {
                    let radius = reach(Vec3::X)?;
                    Some(json!([
                        set("radius_top", json!(radius)),
                        set("radius_bottom", json!(radius)),
                    ]))
                }
                (ShapeKind::Capsule | ShapeKind::Cylinder, ValueHandle::Height) => {
                    let cap = if shape.kind == ShapeKind::Capsule {
                        shape.radius_top
                    } else {
                        0.0
                    };
                    Some(set(
                        "height",
                        json!(((reach(Vec3::Y)? - cap) * 2.0).max(0.0)),
                    ))
                }
                _ => None,
            }
        }
        Subject::Light {
            row,
            light,
            position,
            direction,
        } => {
            let to_eye = view.toward_viewer(position);
            let set = |column: &str, value: f32| json!({"table": "Light", "row": pack(row).to_string(), "column": column, "value": value});
            match (light.kind, handle) {
                (LightKind::Point, ValueHandle::Range) => {
                    let axis = side(to_eye, Vec3::Y.cross(to_eye).normalize_or(Vec3::X));
                    let at = ray.closest_on_line(position, axis)?;
                    Some(set("range", (at - position).length().max(1e-3)))
                }
                (LightKind::Spot, ValueHandle::Range) => {
                    let at = ray.closest_on_line(position, direction)?;
                    Some(set("range", (at - position).dot(direction).max(1e-3)))
                }
                (LightKind::Spot, ValueHandle::OuterAngle | ValueHandle::InnerAngle) => {
                    let outer = handle == ValueHandle::OuterAngle;
                    let side = if outer {
                        side(direction, to_eye)
                    } else {
                        -side(direction, to_eye)
                    };
                    let t = ray.plane(position, direction.cross(side))?;
                    let v = ray.at(t) - position;
                    let angle = v.dot(side).atan2(v.dot(direction));
                    // glTF: 0 ≤ inner < outer ≤ π/2.
                    Some(if outer {
                        set(
                            "outer_cone_angle",
                            angle.clamp(light.inner_cone_angle + 1e-3, std::f32::consts::FRAC_PI_2),
                        )
                    } else {
                        set(
                            "inner_cone_angle",
                            angle.clamp(0.0, light.outer_cone_angle - 1e-3),
                        )
                    })
                }
                _ => None,
            }
        }
        Subject::Camera {
            row,
            projection,
            pose,
        } => {
            let forward = pose.transform_vector3(Vec3::NEG_Z);
            let up = pose.transform_vector3(Vec3::Y);
            let right = pose.transform_vector3(Vec3::X);
            let origin = pose.transform_point3(Vec3::ZERO);
            let depth = || {
                ray.closest_on_line(origin, forward)
                    .map(|at| (at - origin).dot(forward))
            };
            let across = |normal: Vec3| ray.plane(origin, normal).map(|t| ray.at(t) - origin);
            let projection = match (projection, handle) {
                (
                    Projection::Perspective {
                        aspect_ratio,
                        yfov,
                        zfar,
                        ..
                    },
                    ValueHandle::Near,
                ) => {
                    let znear = depth()?.clamp(1e-4, zfar.map_or(f32::INFINITY, |f| f * 0.999));
                    Projection::Perspective {
                        aspect_ratio,
                        yfov,
                        zfar,
                        znear,
                    }
                }
                (
                    Projection::Perspective {
                        aspect_ratio,
                        yfov,
                        znear,
                        ..
                    },
                    ValueHandle::Far,
                ) => {
                    let zfar = Some(depth()?.max(znear * 1.001));
                    Projection::Perspective {
                        aspect_ratio,
                        yfov,
                        zfar,
                        znear,
                    }
                }
                (
                    Projection::Perspective {
                        aspect_ratio,
                        zfar,
                        znear,
                        ..
                    },
                    ValueHandle::FieldOfView,
                ) => {
                    let v = across(right)?;
                    let half = v
                        .dot(up)
                        .atan2(v.dot(forward))
                        .clamp(0.005, std::f32::consts::FRAC_PI_2 - 0.005);
                    Projection::Perspective {
                        aspect_ratio,
                        yfov: 2.0 * half,
                        zfar,
                        znear,
                    }
                }
                (
                    Projection::Orthographic {
                        xmag, ymag, zfar, ..
                    },
                    ValueHandle::Near,
                ) => {
                    let znear = depth()?.clamp(0.0, zfar * 0.999);
                    Projection::Orthographic {
                        xmag,
                        ymag,
                        zfar,
                        znear,
                    }
                }
                (
                    Projection::Orthographic {
                        xmag, ymag, znear, ..
                    },
                    ValueHandle::Far,
                ) => {
                    let zfar = depth()?.max(znear + 1e-3);
                    Projection::Orthographic {
                        xmag,
                        ymag,
                        zfar,
                        znear,
                    }
                }
                (
                    Projection::Orthographic {
                        ymag, zfar, znear, ..
                    },
                    ValueHandle::HalfWidth,
                ) => {
                    let xmag = across(up)?.dot(right).abs().max(1e-4);
                    Projection::Orthographic {
                        xmag,
                        ymag,
                        zfar,
                        znear,
                    }
                }
                (
                    Projection::Orthographic {
                        xmag, zfar, znear, ..
                    },
                    ValueHandle::HalfHeight,
                ) => {
                    let ymag = across(right)?.dot(up).abs().max(1e-4);
                    Projection::Orthographic {
                        xmag,
                        ymag,
                        zfar,
                        znear,
                    }
                }
                _ => return None,
            };
            let value = match projection {
                Projection::Perspective {
                    aspect_ratio,
                    yfov,
                    zfar,
                    znear,
                } => json!({
                    "type": "perspective", "aspect_ratio": aspect_ratio, "yfov": yfov, "zfar": zfar, "znear": znear,
                }),
                Projection::Orthographic {
                    xmag,
                    ymag,
                    zfar,
                    znear,
                } => json!({
                    "type": "orthographic", "xmag": xmag, "ymag": ymag, "zfar": zfar, "znear": znear,
                }),
            };
            Some(
                json!({"table": "Camera", "row": pack(row).to_string(), "column": "projection", "value": value}),
            )
        }
    }
}

/// The handles as dots facing the viewer, the one under the pointer (or dragged) brighter.
pub(crate) fn overlay(
    read: &impl Read,
    node: Handle<Node>,
    view: &View,
    hot: Option<ValueHandle>,
    out: &mut Vec<OverlayVertex>,
) {
    for (handle, at) in handles(read, node, view) {
        let pixel = view.pixel_size(at);
        if pixel <= 0.0 {
            continue;
        }
        let to_eye = view.toward_viewer(at);
        let (color, radius) = if hot == Some(handle) {
            ([1.0, 0.85, 0.3, 1.0], RADIUS * 1.3)
        } else {
            ([1.0, 0.6, 0.15, 1.0], RADIUS)
        };
        // A ring and a smaller one inside, reading as a dot at this size.
        for r in [radius, radius * 0.55, radius * 0.2] {
            ribbon(
                out,
                &circle(at, to_eye, r * pixel),
                to_eye,
                2.0 * pixel,
                color,
                |_| true,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::OrbitCamera;
    use mishmesh_document::NodeLight;
    use mishmesh_runtime::Document;
    use mishmesh_store::Read;

    /// A spot light at the origin shining down -Z (range 4, cone 0.2 to 0.6), and a perspective
    /// camera beside it, seen from the side (+X).
    fn scene() -> (Document, Handle<Node>, Handle<Node>, View) {
        let mut document = Document::new();
        document
            .run("node.add", &json!({ "name": "Spot" }))
            .unwrap();
        let spot = *document.selection().last().unwrap();
        document.select(&[], mishmesh_runtime::SelectMode::Replace);
        document
            .run("node.add", &json!({ "name": "Camera" }))
            .unwrap();
        let camera = *document.selection().last().unwrap();
        document.with_transaction("Dress", |tx| {
            let light = tx.insert_row(Light {
                kind: LightKind::Spot,
                range: Some(4.0),
                inner_cone_angle: 0.2,
                outer_cone_angle: 0.6,
                ..Light::default()
            });
            tx.insert_row(NodeLight {
                node: Some(spot),
                light: Some(light),
            });
            let lens = tx.insert_row(Camera {
                projection: Projection::Perspective {
                    aspect_ratio: Some(1.5),
                    yfov: 0.8,
                    zfar: Some(10.0),
                    znear: 0.5,
                },
                ..Camera::default()
            });
            tx.set(Node::CAMERA, camera, Some(lens)).unwrap();
            tx.set(Node::TRANSLATION, camera, [0.0, 3.0, 0.0]).unwrap();
        });
        let eye = OrbitCamera {
            yaw: std::f32::consts::FRAC_PI_2,
            pitch: 0.0,
            target: Vec3::new(0.0, 0.0, -2.0),
            distance: 12.0,
            ..OrbitCamera::default()
        };
        let view = View::new(&eye, Vec2::new(800.0, 600.0));
        (document, spot, camera, view)
    }

    fn run(document: &mut Document, args: Value) {
        document.run("table.set", &args).unwrap();
    }

    #[test]
    fn collider_shapes_handles_resize_them() {
        let (mut document, _, _, view) = scene();
        document
            .run("mesh.add_cube", &json!({"size": 2.0}))
            .unwrap();
        document.run("physics.fit_capsule", &json!({})).unwrap();
        let cube = *document.selection().last().unwrap();
        let holder = document.store().rows_by(Node::PARENT, cube).next().unwrap();
        let handles = handles(document.store(), holder, &view);
        assert_eq!(handles.len(), 2);
        let top = handles
            .iter()
            .find(|(h, _)| *h == ValueHandle::Height)
            .unwrap()
            .1;
        // Dragging the top up by one doubles as two more units of height.
        let pixel = view.project(top + Vec3::Y).unwrap();
        let args = drag(document.store(), holder, &view, ValueHandle::Height, pixel).unwrap();
        let shape = mishmesh_runtime::edit::shape_of(document.store(), holder).unwrap();
        let before = *document.store().get(Shape::HEIGHT, shape).unwrap();
        run(&mut document, args);
        let after = *document.store().get(Shape::HEIGHT, shape).unwrap();
        assert!((after - before - 2.0).abs() < 0.05, "{before} → {after}");
        // The radius handle sets both ends' radii.
        let rim = handles
            .iter()
            .find(|(h, _)| *h == ValueHandle::Radius)
            .unwrap()
            .1;
        let pixel = view.project(rim * 0.5).unwrap();
        let sets = drag(document.store(), holder, &view, ValueHandle::Radius, pixel).unwrap();
        for args in sets.as_array().unwrap().clone() {
            run(&mut document, args);
        }
        let read = document.store();
        assert_eq!(
            read.get(Shape::RADIUS_TOP, shape).unwrap(),
            read.get(Shape::RADIUS_BOTTOM, shape).unwrap()
        );
    }

    #[test]
    fn a_spots_handles_drag_its_range_and_angles() {
        let (mut document, spot, _, view) = scene();
        let handles = handles(document.store(), spot, &view);
        let at = |kind| handles.iter().find(|(h, _)| *h == kind).unwrap().1;
        assert!((at(ValueHandle::Range) - Vec3::new(0.0, 0.0, -4.0)).length() < 1e-4);
        assert!((at(ValueHandle::OuterAngle).length() - 4.0).abs() < 1e-4);
        // Clicking a handle hits it.
        let pixel = view.project(at(ValueHandle::Range)).unwrap();
        assert_eq!(
            hit(document.store(), spot, &view, pixel),
            Some(ValueHandle::Range)
        );

        // Dragging the range handle out to -6 along the axis.
        let pixel = view.project(Vec3::new(0.0, 0.0, -6.0)).unwrap();
        let args = drag(document.store(), spot, &view, ValueHandle::Range, pixel).unwrap();
        run(&mut document, args);
        let light = mishmesh_document::light_of(document.store(), spot).unwrap();
        let range = document.store().get(Light::RANGE, light).unwrap().unwrap();
        assert!((range - 6.0).abs() < 0.05, "{range}");

        // The outer angle follows the pointer, but stays past the inner one and within 90°.
        let side = handles
            .iter()
            .find(|(h, _)| *h == ValueHandle::OuterAngle)
            .unwrap()
            .1;
        let toward = Vec3::new(side.x, side.y, 0.0).normalize_or(Vec3::Y);
        let pixel = view
            .project(Vec3::new(0.0, 0.0, -3.0) + toward * 3.0)
            .unwrap();
        let args = drag(
            document.store(),
            spot,
            &view,
            ValueHandle::OuterAngle,
            pixel,
        )
        .unwrap();
        run(&mut document, args);
        let outer = *document
            .store()
            .get(Light::OUTER_CONE_ANGLE, light)
            .unwrap();
        assert!(
            (outer - std::f32::consts::FRAC_PI_4).abs() < 0.05,
            "{outer}"
        );
    }

    #[test]
    fn a_cameras_handles_drag_its_planes_and_field_of_view() {
        let (mut document, _, camera, view) = scene();
        let handles = handles(document.store(), camera, &view);
        let kinds: Vec<_> = handles.iter().map(|(h, _)| *h).collect();
        assert_eq!(
            kinds,
            [
                ValueHandle::Near,
                ValueHandle::Far,
                ValueHandle::FieldOfView
            ]
        );
        // The far plane dragged to 6 in front of the camera (which looks down -Z from y = 3).
        let pixel = view.project(Vec3::new(0.0, 3.0, -6.0)).unwrap();
        let args = drag(document.store(), camera, &view, ValueHandle::Far, pixel).unwrap();
        run(&mut document, args);
        let lens = document.store().get(Node::CAMERA, camera).unwrap().unwrap();
        let Projection::Perspective { zfar, yfov, .. } =
            *document.store().get(Camera::PROJECTION, lens).unwrap()
        else {
            panic!("perspective");
        };
        assert!((zfar.unwrap() - 6.0).abs() < 0.05, "{zfar:?}");
        // The field of view: the top edge through (y + d·tan(half), -d).
        let pixel = view
            .project(Vec3::new(0.0, 3.0 + 6.0 * 0.5f32.tan(), -6.0))
            .unwrap();
        let args = drag(
            document.store(),
            camera,
            &view,
            ValueHandle::FieldOfView,
            pixel,
        )
        .unwrap();
        run(&mut document, args);
        let Projection::Perspective { yfov: changed, .. } =
            *document.store().get(Camera::PROJECTION, lens).unwrap()
        else {
            panic!("perspective");
        };
        assert!(yfov != changed && (changed - 1.0).abs() < 0.02, "{changed}");
    }

    #[test]
    fn tab_on_a_light_edits_its_values() {
        let (mut document, spot, _, _) = scene();
        document.select(&[spot], mishmesh_runtime::SelectMode::Replace);
        assert!(document.can_run("mesh.edit"));
        document.run("mesh.edit", &json!({})).unwrap();
        assert_eq!(
            mishmesh_runtime::edit::value_edit(document.store()),
            Some(spot)
        );
        assert_eq!(document.checked("mesh.edit"), Some(true));
        document.run("mesh.edit", &json!({})).unwrap();
        assert_eq!(mishmesh_runtime::edit::value_edit(document.store()), None);
    }
}
