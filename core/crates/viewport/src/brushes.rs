//! Brush strokes in the viewport (sculpting and weight painting; see `mishmesh_runtime::brush`):
//! where the pointer meets the edited mesh, dabs spaced along the stroke, grabbing, and the ring
//! that shows the brush under the pointer.

use glam::{Mat4, Vec2, Vec3};
use mishmesh_mesh::polygon::PolygonMesh;
use mishmesh_runtime::Document;
use mishmesh_runtime::brush::{BrushMode, Dab, SculptTool};

use crate::gizmo::{OverlayVertex, Ray, View, circle, ribbon};
use crate::scene;

/// Where `ray` first meets the form's faces (fanned into triangles) at `world`: the point and the
/// face's normal, in the world.
pub(crate) fn hit_mesh(form: &PolygonMesh, world: Mat4, ray: &Ray) -> Option<(Vec3, Vec3)> {
    // In the mesh's space, so only the ray is transformed.
    let inverse = world.inverse();
    let origin = inverse.transform_point3(ray.origin);
    let direction = inverse.transform_vector3(ray.direction);
    let (t, normal) = form.raycast(origin, direction)?;
    let point = world.transform_point3(origin + direction * t);
    let normal = inverse
        .transpose()
        .transform_vector3(normal)
        .normalize_or_zero();
    // Facing the viewer.
    let normal = if normal.dot(ray.direction) > 0.0 {
        -normal
    } else {
        normal
    };
    Some((point, normal))
}

/// What a grab stroke carries: the points, their weights, whether they follow the mirrored
/// pointer, and where they started (in the mesh's space).
#[derive(Clone, Debug)]
pub(crate) struct Grab {
    pub start: Vec3,
    pub carried: Vec<(u32, f32, bool, Vec3)>,
}

/// A stroke in progress.
#[derive(Clone, Debug)]
pub(crate) struct Stroke {
    pub last: Vec2,
    pub grab: Option<Grab>,
}

/// The brush ring under the pointer: centre, normal and radius, in the world.
pub(crate) type Hover = (Vec3, Vec3, f32);

/// Where the pointer at `pixel` meets the edited mesh, with the brush's radius there.
pub(crate) fn hover(document: &Document, view: &View, pixel: Vec2) -> Option<Hover> {
    let state = document.edit_mode()?;
    let editable = document.editable()?;
    let world = scene::world_matrix(document.store(), state.node);
    let (point, normal) = hit_mesh(&editable.form, world, &view.ray(pixel))?;
    let brush = mishmesh_runtime::brush::state(document.store());
    Some((point, normal, view.pixel_size(point) * brush.radius))
}

/// One dab at `pixel`: sculpts or paints the edited mesh. Returns whether anything changed.
fn dab(document: &mut Document, view: &View, pixel: Vec2, invert: bool, smooth: bool) -> bool {
    let (Some(state), Some(editable)) = (document.edit_mode(), document.editable()) else {
        return false;
    };
    let world = scene::world_matrix(document.store(), state.node);
    let Some((point, normal)) = hit_mesh(&editable.form, world, &view.ray(pixel)) else {
        return false;
    };
    let brush = mishmesh_runtime::brush::state(document.store());
    let to_mesh = world.inverse();
    let radius_world = view.pixel_size(point) * brush.radius;
    let local_radius = to_mesh.transform_vector3(Vec3::X * radius_world).length();
    let local = Dab {
        centre: to_mesh.transform_point3(point),
        normal: world
            .transpose()
            .transform_vector3(normal)
            .normalize_or_zero(),
        radius: local_radius,
        strength: brush.strength,
        invert,
    };
    match brush.mode {
        BrushMode::Sculpt => {
            let tool = if smooth {
                SculptTool::Smooth
            } else {
                brush.tool
            };
            let moved =
                mishmesh_runtime::brush::sculpt(&editable.form, tool, &local, brush.symmetry);
            !moved.is_empty() && document.move_points(&moved)
        }
        BrushMode::Weights => {
            let weights = mishmesh_runtime::brush::paint_weights(
                &editable.form,
                brush.joint,
                &local,
                smooth,
                brush.symmetry,
            );
            !weights.is_empty() && document.paint_joint_weights(brush.joint, &weights)
        }
        BrushMode::None => false,
    }
}

/// Starts a stroke at `pixel` if it's on the edited mesh; the first dab lands at once.
pub(crate) fn start(
    document: &mut Document,
    view: &View,
    pixel: Vec2,
    invert: bool,
    smooth: bool,
) -> Option<Stroke> {
    let mode = mishmesh_runtime::brush::mode(document.store());
    if mode == BrushMode::None {
        return None;
    }
    let state = document.edit_mode()?;
    let editable = document.editable()?;
    let world = scene::world_matrix(document.store(), state.node);
    let (point, normal) = hit_mesh(&editable.form, world, &view.ray(pixel))?;
    let brush = mishmesh_runtime::brush::state(document.store());
    document.begin_interaction(match mode {
        BrushMode::Weights => "Paint Weights",
        _ => "Sculpt",
    });
    let grab =
        (mode == BrushMode::Sculpt && brush.tool == SculptTool::Grab && !smooth).then(|| {
            let to_mesh = world.inverse();
            let radius = view.pixel_size(point) * brush.radius;
            let local = Dab {
                centre: to_mesh.transform_point3(point),
                normal: world
                    .transpose()
                    .transform_vector3(normal)
                    .normalize_or_zero(),
                radius: to_mesh.transform_vector3(Vec3::X * radius).length(),
                strength: brush.strength,
                invert,
            };
            let carried =
                mishmesh_runtime::brush::grab_weights(&editable.form, &local, brush.symmetry)
                    .into_iter()
                    .map(|(p, w, mirrored)| (p, w, mirrored, Vec3::from(editable.form.position(p))))
                    .collect();
            Grab {
                start: point,
                carried,
            }
        });
    if grab.is_none() {
        dab(document, view, pixel, invert, smooth);
    }
    Some(Stroke { last: pixel, grab })
}

/// Carries the stroke on to `pixel`: dabs spaced a third of the brush's radius apart along the
/// way, or, grabbing, the carried points moved with the pointer.
pub(crate) fn drag(
    stroke: &mut Stroke,
    document: &mut Document,
    view: &View,
    pixel: Vec2,
    invert: bool,
    smooth: bool,
) -> bool {
    if let Some(grab) = &stroke.grab {
        let Some(state) = document.edit_mode() else {
            return false;
        };
        let world = scene::world_matrix(document.store(), state.node);
        let ray = view.ray(pixel);
        let Some(t) = ray.plane(grab.start, view.forward) else {
            return false;
        };
        let delta = world.inverse().transform_vector3(ray.at(t) - grab.start);
        let mirror = Vec3::new(-1.0, 1.0, 1.0);
        let moved: Vec<(u32, [f32; 3])> = grab
            .carried
            .iter()
            .map(|&(p, w, mirrored, start)| {
                let d = if mirrored { delta * mirror } else { delta };
                (p, (start + d * w).to_array())
            })
            .collect();
        stroke.last = pixel;
        return document.move_points(&moved);
    }
    let brush = mishmesh_runtime::brush::state(document.store());
    let spacing = (brush.radius * 0.3).max(2.0);
    let distance = pixel.distance(stroke.last);
    if distance < spacing {
        return false;
    }
    let steps = ((distance / spacing) as usize).min(6);
    let mut changed = false;
    for i in 1..=steps {
        let at = stroke.last + (pixel - stroke.last) * (i as f32 / steps as f32);
        changed |= dab(document, view, at, invert, smooth);
    }
    stroke.last = pixel;
    changed
}

/// The brush ring: a circle on the surface, and a smaller one for the centre.
pub(crate) fn overlay(hover: Hover, view: &View, out: &mut Vec<OverlayVertex>) {
    let (centre, normal, radius) = hover;
    let pixel = view.pixel_size(centre);
    if pixel <= 0.0 {
        return;
    }
    let lifted = centre + normal * pixel;
    let color = [1.0, 1.0, 1.0, 0.85];
    ribbon(
        out,
        &circle(lifted, normal, radius),
        normal,
        1.5 * pixel,
        color,
        |_| true,
    );
    ribbon(
        out,
        &circle(lifted, normal, 2.0 * pixel),
        normal,
        1.5 * pixel,
        color,
        |_| true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::OrbitCamera;
    use mishmesh_mesh::polygon::shapes::Shape;
    use serde_json::json;

    #[test]
    fn a_sculpt_stroke_raises_the_surface_as_one_undo_step() {
        let mut document = Document::new();
        document
            .run("mesh.add_plane", &json!({"size": 4.0, "cuts": 24}))
            .unwrap();
        document.run("mesh.sculpt", &json!({})).unwrap();
        assert_eq!(
            mishmesh_runtime::brush::mode(document.store()),
            BrushMode::Sculpt
        );
        // Looking down at the plane.
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: -1.2,
            distance: 8.0,
            ..OrbitCamera::default()
        };
        let view = View::new(&camera, Vec2::new(400.0, 400.0));
        let centre = view.project(Vec3::new(0.5, 0.0, 0.0)).unwrap();
        let mut stroke = start(&mut document, &view, centre, false, false).unwrap();
        drag(
            &mut stroke,
            &mut document,
            &view,
            centre + Vec2::new(60.0, 0.0),
            false,
            false,
        );
        document.end_interaction();
        let height = |document: &Document| {
            let form = &document.editable().unwrap().form;
            form.points()
                .map(|p| form.position(p)[1])
                .fold(0.0, f32::max)
        };
        assert!(height(&document) > 0.01, "{}", height(&document));
        assert!(document.undo());
        assert!(height(&document) < 1e-6, "one step undoes the stroke");
    }

    #[test]
    fn rays_meet_the_nearest_face() {
        let cube = Shape::Cube { size: 2.0, cuts: 1 }.build();
        let world = Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0));
        let ray = Ray {
            origin: Vec3::new(0.2, 0.3, 0.0),
            direction: Vec3::NEG_Z,
        };
        let (point, normal) = hit_mesh(&cube, world, &ray).unwrap();
        assert!((point.z + 4.0).abs() < 1e-5, "{point:?}");
        assert!((normal - Vec3::Z).length() < 1e-5, "{normal:?}");
        let miss = Ray {
            origin: Vec3::new(3.0, 0.0, 0.0),
            direction: Vec3::NEG_Z,
        };
        assert!(hit_mesh(&cube, world, &miss).is_none());
    }
}
