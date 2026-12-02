//! The scene's cameras: their drawings in the viewport (a pyramid out to a frame the camera's
//! shape, with a triangle marking its top, as Blender draws them), picking them, and the view
//! through one, which a viewport can look through or show as a preview.

use glam::{Mat4, Vec2, Vec3};
use mishmesh_document::{Camera, Node, Projection};
use mishmesh_store::{Handle, Read};

use crate::camera::OrbitCamera;
use crate::gizmo::{OverlayVertex, View, ribbon};

/// A camera placed by a node of the shown scene.
#[derive(Clone, Debug)]
pub(crate) struct SceneCamera {
    pub node: Handle<Node>,
    pub projection: Projection,
    /// The node's world transform, scale removed.
    pub pose: Mat4,
}

impl SceneCamera {
    pub fn position(&self) -> Vec3 {
        self.pose.w_axis.truncate()
    }

    /// The camera's width over its height: its own, or else the viewport's.
    pub fn aspect(&self, viewport: f32) -> f32 {
        match self.projection {
            Projection::Perspective { aspect_ratio, .. } => aspect_ratio
                .filter(|a| a.is_finite() && *a > 0.0)
                .unwrap_or(viewport),
            Projection::Orthographic { xmag, ymag, .. } if xmag > 0.0 && ymag > 0.0 => xmag / ymag,
            Projection::Orthographic { .. } => viewport,
        }
    }
}

/// The cameras of the shown scene, at their animation pose.
pub(crate) fn scene_cameras(read: &impl Read) -> Vec<SceneCamera> {
    if !read.has_table::<Camera>() {
        return Vec::new();
    }
    let posed = mishmesh_runtime::posed::Posed::new(read);
    let read = &posed;
    crate::scene::shown_nodes(read)
        .into_iter()
        .filter_map(|(node, world)| scene_camera(read, node, world))
        .collect()
}

/// `node`'s camera, wherever the node is (shown or not), at its animation pose.
pub(crate) fn camera_of(read: &impl Read, node: Handle<Node>) -> Option<SceneCamera> {
    if !read.has_table::<Camera>() || !read.contains(node) {
        return None;
    }
    let posed = mishmesh_runtime::posed::Posed::new(read);
    let world = crate::scene::world_matrix(&posed, node);
    scene_camera(&posed, node, world)
}

fn scene_camera(read: &impl Read, node: Handle<Node>, world: Mat4) -> Option<SceneCamera> {
    let camera = read.get(Node::CAMERA, node).ok().copied().flatten()?;
    let projection = read.get(Camera::PROJECTION, camera).ok().copied()?;
    let (_, rotation, translation) = world.to_scale_rotation_translation();
    Some(SceneCamera {
        node,
        projection,
        pose: Mat4::from_rotation_translation(rotation.normalize(), translation),
    })
}

/// The view through `camera` in a viewport `size` pixels large, and where the camera's frame
/// falls in it (min and max pixels): the whole frame fits, centred, with the rest of the
/// viewport showing beyond its sides or above and below it.
pub(crate) fn lens(camera: &SceneCamera, size: Vec2, distance: f32) -> (OrbitCamera, Vec2, Vec2) {
    let viewport = size.x / size.y.max(1.0);
    let aspect = camera.aspect(viewport);
    // How much taller the view is than the frame: 1 when the frame is the viewport's height.
    let taller = (aspect / viewport).max(1.0);
    let eye = camera.position();
    let forward = camera
        .pose
        .transform_vector3(Vec3::NEG_Z)
        .normalize_or(Vec3::NEG_Z);
    let up = camera.pose.transform_vector3(Vec3::Y).normalize_or(Vec3::Y);
    let back = -forward;
    let pitch = back.y.clamp(-1.0, 1.0).asin();
    let yaw = back.x.atan2(back.z);
    let mut view = OrbitCamera {
        yaw,
        pitch,
        ..OrbitCamera::default()
    };
    // The roll that turns the level up onto the camera's.
    let level = view.up();
    let roll = -(level.cross(up).dot(forward)).atan2(level.dot(up));
    view.roll = if roll.abs() < 1e-5 { 0.0 } else { roll };
    match camera.projection {
        Projection::Perspective {
            yfov, znear, zfar, ..
        } => {
            view.fov_y = (2.0 * ((yfov * 0.5).tan() * taller).atan()).clamp(1e-3, 3.1);
            view.distance = distance;
            view.clip = Some((znear.max(1e-5), zfar.unwrap_or(f32::INFINITY)));
        }
        Projection::Orthographic {
            ymag, znear, zfar, ..
        } => {
            view.orthographic = true;
            view.distance = ymag.abs().max(1e-4) * taller / (view.fov_y * 0.5).tan();
            view.clip = Some((znear, zfar));
        }
    }
    view.target = eye + forward * view.distance;
    let frame = Vec2::new(size.y / taller * aspect, size.y / taller);
    let min = (size - frame) * 0.5;
    (view, min, min + frame)
}

/// How far a camera's drawing reaches in front of it, and its frame's half height, in pixels.
const DEPTH: f32 = 46.0;
const HALF_HEIGHT: f32 = 16.0;

/// The drawing's corners: the apex, the frame's four corners and the top triangle's three, in
/// the world, sized to stay the same on screen.
fn drawing(camera: &SceneCamera, view: &View) -> Option<([Vec3; 4], [Vec3; 3])> {
    let pixel = view.pixel_size(camera.position());
    if pixel <= 0.0 {
        return None;
    }
    let half_height = HALF_HEIGHT * pixel;
    let half_width = half_height * camera.aspect(1.5);
    let depth = DEPTH * pixel;
    let at = |x: f32, y: f32| camera.pose.transform_point3(Vec3::new(x, y, -depth));
    let frame = [
        at(-half_width, -half_height),
        at(half_width, -half_height),
        at(half_width, half_height),
        at(-half_width, half_height),
    ];
    let top = [
        at(-half_width * 0.6, half_height * 1.15),
        at(half_width * 0.6, half_height * 1.15),
        at(0.0, half_height * 1.15 + half_width * 0.5),
    ];
    Some((frame, top))
}

/// The cameras' drawings, the selected ones in the selection colours (the active one last in
/// `selection`) with their view volume (near and far planes) in the world, each line `1.5`
/// pixels wide.
pub(crate) fn overlay(
    cameras: &[SceneCamera],
    view: &View,
    selection: &[Handle<Node>],
    out: &mut Vec<OverlayVertex>,
) {
    for camera in cameras {
        let Some((frame, top)) = drawing(camera, view) else {
            continue;
        };
        let color = match selection.iter().position(|&n| n == camera.node) {
            Some(i) if i + 1 == selection.len() => [1.0, 0.75, 0.2, 1.0],
            Some(_) => [1.0, 0.45, 0.05, 1.0],
            None => [0.85, 0.85, 0.85, 0.9],
        };
        let apex = camera.position();
        let to_eye = view.toward_viewer(apex);
        let width = 1.5 * view.pixel_size(apex);
        let mut line = |points: &[Vec3]| ribbon(out, points, to_eye, width, color, |_| true);
        line(&[frame[0], frame[1], frame[2], frame[3], frame[0]]);
        for corner in frame {
            line(&[apex, corner]);
        }
        line(&[top[0], top[1], top[2], top[0]]);
        // Selected, the camera's actual view: its near and far planes in the world.
        if selection.contains(&camera.node)
            && let Some(near) = frustum_plane(camera, Plane::Near)
        {
            let faint = [color[0], color[1], color[2], color[3] * 0.55];
            let mut faint_line =
                |points: &[Vec3]| ribbon(out, points, to_eye, width, faint, |_| true);
            let far = frustum_plane(camera, Plane::Far);
            faint_line(&[near[0], near[1], near[2], near[3], near[0]]);
            if let Some(far) = far {
                faint_line(&[far[0], far[1], far[2], far[3], far[0]]);
                for i in 0..4 {
                    faint_line(&[near[i], far[i]]);
                }
            } else {
                // An infinite far plane: the edges run on.
                for corner in near {
                    faint_line(&[corner, apex + (corner - apex) * 200.0]);
                }
            }
        }
    }
}

/// A plane of a camera's view volume.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plane {
    Near,
    Far,
}

/// The corners of a camera's near or far plane in the world (`None`: an infinite far plane),
/// for a camera without its own aspect ratio as if 1.5.
pub(crate) fn frustum_plane(camera: &SceneCamera, plane: Plane) -> Option<[Vec3; 4]> {
    let (half_width, half_height, depth) = match camera.projection {
        Projection::Perspective {
            yfov, zfar, znear, ..
        } => {
            let depth = match plane {
                Plane::Near => znear,
                Plane::Far => zfar?,
            };
            let half_height = depth * (yfov * 0.5).tan();
            (half_height * camera.aspect(1.5), half_height, depth)
        }
        Projection::Orthographic {
            xmag,
            ymag,
            zfar,
            znear,
        } => (xmag, ymag, if plane == Plane::Near { znear } else { zfar }),
    };
    let at = |x: f32, y: f32| camera.pose.transform_point3(Vec3::new(x, y, -depth));
    Some([
        at(-half_width, -half_height),
        at(half_width, -half_height),
        at(half_width, half_height),
        at(-half_width, half_height),
    ])
}

/// The camera whose drawing's lines pass under `pixel`, nearest first.
pub(crate) fn pick(cameras: &[SceneCamera], view: &View, pixel: Vec2) -> Option<Handle<Node>> {
    let tolerance = view.tolerance() * 0.6;
    cameras
        .iter()
        .filter_map(|camera| {
            let (frame, top) = drawing(camera, view)?;
            let apex = camera.position();
            let mut segments = vec![
                (frame[0], frame[1]),
                (frame[1], frame[2]),
                (frame[2], frame[3]),
                (frame[3], frame[0]),
                (top[0], top[1]),
                (top[1], top[2]),
                (top[2], top[0]),
            ];
            segments.extend(frame.iter().map(|&corner| (apex, corner)));
            let distance = segments
                .into_iter()
                .filter_map(|(a, b)| {
                    Some(segment_distance(view.project(a)?, view.project(b)?, pixel))
                })
                .fold(f32::MAX, f32::min);
            (distance <= tolerance).then_some((distance, camera.node))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, node)| node)
}

fn segment_distance(a: Vec2, b: Vec2, pixel: Vec2) -> f32 {
    let along = b - a;
    let t = ((pixel - a).dot(along) / along.length_squared().max(1e-9)).clamp(0.0, 1.0);
    pixel.distance(a + along * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_volumes_have_their_planes_where_the_projection_puts_them() {
        let camera = SceneCamera {
            node: mishmesh_store::Handle::from_row(mishmesh_store::RowRef {
                index: 1,
                generation: 1,
            }),
            projection: Projection::Perspective {
                aspect_ratio: Some(2.0),
                yfov: std::f32::consts::FRAC_PI_2,
                zfar: Some(10.0),
                znear: 0.5,
            },
            pose: Mat4::IDENTITY,
        };
        let near = frustum_plane(&camera, Plane::Near).unwrap();
        // 90° vertical: half height = depth; twice as wide.
        assert!(
            (near[2] - Vec3::new(1.0, 0.5, -0.5)).length() < 1e-5,
            "{near:?}"
        );
        let far = frustum_plane(&camera, Plane::Far).unwrap();
        assert!(
            (far[2] - Vec3::new(20.0, 10.0, -10.0)).length() < 1e-4,
            "{far:?}"
        );
        let infinite = SceneCamera {
            projection: Projection::Perspective {
                aspect_ratio: None,
                yfov: 1.0,
                zfar: None,
                znear: 0.1,
            },
            ..camera.clone()
        };
        assert!(frustum_plane(&infinite, Plane::Far).is_none());
    }
    use glam::Quat;

    fn camera(rotation: Quat, projection: Projection) -> SceneCamera {
        SceneCamera {
            node: Handle::from_bits(0),
            projection,
            pose: Mat4::from_rotation_translation(rotation, Vec3::new(1.0, 2.0, 3.0)),
        }
    }

    #[test]
    fn the_lens_looks_where_the_camera_does() {
        // Turned to look along -X, rolled a little.
        let rotation =
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2) * Quat::from_rotation_z(0.3);
        let scene = camera(rotation, Projection::default());
        let (view, _, _) = lens(&scene, Vec2::new(800.0, 600.0), 5.0);
        let inverse = view.view().inverse();
        assert!(
            inverse
                .transform_point3(Vec3::ZERO)
                .distance(scene.position())
                < 1e-4
        );
        let up = inverse.transform_vector3(Vec3::Y);
        let wanted = scene.pose.transform_vector3(Vec3::Y);
        assert!(up.distance(wanted) < 1e-4, "{up} {wanted}");
        let forward = inverse.transform_vector3(Vec3::NEG_Z);
        assert!(forward.distance(Vec3::NEG_X) < 1e-4, "{forward}");
    }

    #[test]
    fn a_wide_camera_in_a_narrow_view_fits_its_width() {
        let scene = camera(
            Quat::IDENTITY,
            Projection::Perspective {
                aspect_ratio: Some(2.0),
                yfov: 0.6,
                zfar: None,
                znear: 0.1,
            },
        );
        let (view, min, max) = lens(&scene, Vec2::new(400.0, 400.0), 5.0);
        // The frame is full width and half the height, and the view wider than the camera's.
        assert_eq!((min.x, max.x), (0.0, 400.0));
        assert!((max.y - min.y - 200.0).abs() < 1e-3);
        assert!(view.fov_y > 0.6);
        let (tall, min, max) = lens(&scene, Vec2::new(1000.0, 400.0), 5.0);
        assert!((tall.fov_y - 0.6).abs() < 1e-5);
        assert_eq!((min.y, max.y), (0.0, 400.0));
        assert!((max.x - min.x - 800.0).abs() < 1e-3);
    }
}
