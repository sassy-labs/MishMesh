//! Punctual lights (`KHR_lights_punctual`) of the shown scene: where they are and which way they
//! point, for shading, their overlay drawings and picking.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3};
use mishmesh_document::{Light, LightKind, Node};
use mishmesh_store::{Handle, Read};

use crate::gizmo::{OverlayVertex, View, circle, ribbon};

/// A light placed by a node of the shown scene.
#[derive(Clone, Debug)]
pub(crate) struct SceneLight {
    pub node: Handle<Node>,
    pub light: Light,
    /// World position (ignored for directional lights).
    pub position: Vec3,
    /// World direction the light shines in: the node's -Z axis (ignored for point lights).
    pub direction: Vec3,
}

/// The lights of the shown scene.
pub(crate) fn scene_lights(read: &impl Read) -> Vec<SceneLight> {
    if !read.has_table::<Light>() {
        return Vec::new();
    }
    // Lights at their animation pose (KHR_animation_pointer).
    let posed = mishmesh_runtime::posed::Posed::new(read);
    let read = &posed;
    crate::scene::shown_nodes(read)
        .into_iter()
        .filter_map(|(node, world): (Handle<Node>, Mat4)| {
            let light = read
                .get_row(mishmesh_document::light_of(read, node)?)
                .ok()?;
            Some(SceneLight {
                node,
                light,
                position: world.transform_point3(Vec3::ZERO),
                direction: world
                    .transform_vector3(Vec3::NEG_Z)
                    .normalize_or(Vec3::NEG_Z),
            })
        })
        .collect()
}

/// A light as the PBR shader reads it (`Light` in `pbr.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(crate) struct GpuLight {
    /// Position, range (0: unlimited).
    position: [f32; 4],
    /// Direction, kind (0 directional, 1 point, 2 spot).
    direction: [f32; 4],
    /// Colour times intensity.
    color: [f32; 4],
    /// The spot cone's angular falloff as scale and offset on the cosine of the angle (the
    /// spec's suggested implementation).
    cone: [f32; 4],
}

impl From<&SceneLight> for GpuLight {
    fn from(scene: &SceneLight) -> Self {
        let light = &scene.light;
        let kind = match light.kind {
            LightKind::Directional => 0.0,
            LightKind::Point => 1.0,
            LightKind::Spot => 2.0,
        };
        let (inner, outer) = (light.inner_cone_angle.cos(), light.outer_cone_angle.cos());
        let scale = 1.0 / (inner - outer).max(0.001);
        GpuLight {
            position: scene.position.extend(light.range.unwrap_or(0.0)).to_array(),
            direction: scene.direction.extend(kind).to_array(),
            color: (Vec3::from(light.color) * light.intensity)
                .extend(0.0)
                .to_array(),
            cone: [scale, -outer * scale, 0.0, 0.0],
        }
    }
}

/// The radius of a light's circle on screen, in pixels.
const RADIUS: f32 = 9.0;
/// How far a sun's or spot's line reaches, in pixels.
const REACH: f32 = 70.0;

/// Blender-style drawings of the lights, sized in pixels: a circle facing the viewer at each
/// light (two for point lights), a line the way suns and spots shine, and a spot's cone outline
/// at its outer angle. Selected lights draw in the selection colours (the active one last in
/// `selection`) and show their values in the world: a point light's range as a sphere, a spot's
/// cone out to its range with its inner angle inside.
pub(crate) fn overlay(
    lights: &[SceneLight],
    view: &View,
    selection: &[Handle<Node>],
    out: &mut Vec<OverlayVertex>,
) {
    for light in lights {
        let pixel = view.pixel_size(light.position);
        if pixel <= 0.0 {
            continue;
        }
        let color = match selection.iter().position(|&n| n == light.node) {
            Some(i) if i + 1 == selection.len() => [1.0, 0.75, 0.2, 1.0],
            Some(_) => [1.0, 0.45, 0.05, 1.0],
            None => [0.85, 0.85, 0.85, 0.9],
        };
        let to_eye = view.toward_viewer(light.position);
        let width = 1.5 * pixel;
        let line = |out: &mut Vec<OverlayVertex>, points: &[Vec3]| {
            ribbon(out, points, to_eye, width, color, |_| true)
        };
        line(out, &circle(light.position, to_eye, RADIUS * pixel));
        let selected = selection.contains(&light.node);
        // Selected, a light with a range shows it in the world: a point light's sphere, a spot's
        // cone out to it; the rest keep their size on screen.
        let range = light
            .light
            .range
            .filter(|r| r.is_finite() && *r > 0.0 && selected);
        let faint = [color[0], color[1], color[2], color[3] * 0.55];
        let reach = light.position + light.direction * REACH * pixel;
        match light.light.kind {
            LightKind::Point => {
                line(out, &circle(light.position, to_eye, 0.45 * RADIUS * pixel));
                if let Some(range) = range {
                    for normal in [Vec3::X, Vec3::Y, Vec3::Z, to_eye] {
                        ribbon(
                            out,
                            &circle(light.position, normal, range),
                            to_eye,
                            width,
                            faint,
                            |_| true,
                        );
                    }
                }
            }
            LightKind::Directional => line(out, &[light.position, reach]),
            LightKind::Spot => {
                let cone = |out: &mut Vec<OverlayVertex>, angle: f32, color: [f32; 4]| {
                    let angle = angle.clamp(0.0, 1.5);
                    // Out to the range (the rim's points are that far), or a fixed size on screen.
                    let (along, radius) = match range {
                        Some(range) => (range * angle.cos(), range * angle.sin()),
                        None => (REACH * pixel, REACH * pixel * angle.tan()),
                    };
                    let centre = light.position + light.direction * along;
                    let rim = circle(centre, light.direction, radius);
                    ribbon(out, &rim, to_eye, width, color, |_| true);
                    let quarter = rim.len() / 4;
                    for i in 0..4 {
                        ribbon(
                            out,
                            &[light.position, rim[i * quarter]],
                            to_eye,
                            width,
                            color,
                            |_| true,
                        );
                    }
                    centre
                };
                let centre = cone(out, light.light.outer_cone_angle, color);
                line(out, &[light.position, centre]);
                // Where the falloff starts, when selected.
                if selected && light.light.inner_cone_angle > 0.0 {
                    cone(out, light.light.inner_cone_angle, faint);
                }
            }
        }
    }
}

/// The light whose circle is at `pixel`, nearest first.
pub(crate) fn pick(lights: &[SceneLight], view: &View, pixel: Vec2) -> Option<Handle<Node>> {
    lights
        .iter()
        .filter_map(|light| {
            let distance = view.project(light.position)?.distance(pixel);
            (distance <= RADIUS + view.tolerance() * 0.5).then_some((distance, light.node))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, node)| node)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::OrbitCamera;

    fn spot(range: Option<f32>) -> SceneLight {
        SceneLight {
            node: Handle::from_row(mishmesh_store::RowRef {
                index: 1,
                generation: 1,
            }),
            light: Light {
                kind: LightKind::Spot,
                range,
                inner_cone_angle: 0.2,
                outer_cone_angle: 0.5,
                ..Light::default()
            },
            position: Vec3::ZERO,
            direction: Vec3::NEG_Z,
        }
    }

    /// The farthest overlay point from the light.
    fn reach(light: &SceneLight, selected: bool) -> f32 {
        let view = View::new(&OrbitCamera::default(), Vec2::new(800.0, 600.0));
        let mut out = Vec::new();
        let selection = if selected {
            vec![light.node]
        } else {
            Vec::new()
        };
        overlay(std::slice::from_ref(light), &view, &selection, &mut out);
        out.iter()
            .map(|v| Vec3::from(v.position).distance(light.position))
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_selected_spot_reaches_its_range() {
        let light = spot(Some(5.0));
        let selected = reach(&light, true);
        assert!((selected - 5.0).abs() < 0.2, "{selected}");
        // Unselected, it keeps its size on screen, whatever its range.
        assert!(reach(&light, false) < 5.0 * 0.5);
        assert!((reach(&spot(None), true) - reach(&spot(None), false)).abs() < 1e-3);
    }
}
