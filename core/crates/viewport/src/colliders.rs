//! Colliders and triggers drawn in the viewport (ADR-0029): selected nodes' implicit shapes as
//! wireframes in the world, at the node's transform (a box's edges, a sphere's three great
//! circles, a capsule's or cylinder's end circles and sides). Colliders draw green, triggers
//! dashed-looking light blue. A mesh geometry is drawn as its edges when its node is hidden (a
//! fitted convex hull), otherwise the mesh shows itself. A selected node's children's colliders
//! draw too, so a fitted collider shows with its mesh.

use glam::{Mat4, Vec3};
use mishmesh_document::{Collider, Mesh, Node, NodeVisibility, Shape, ShapeKind, Trigger};
use mishmesh_store::{Handle, Read};

use crate::gizmo::{OverlayVertex, View, circle, ribbon};

const COLLIDER: [f32; 4] = [0.35, 0.85, 0.45, 0.9];
const TRIGGER: [f32; 4] = [0.45, 0.75, 1.0, 0.9];

/// The outline of `shape` in its node's space, as polylines.
fn outline(shape: &Shape) -> Vec<Vec<Vec3>> {
    match shape.kind {
        ShapeKind::Box => {
            let h = Vec3::from(shape.size) * 0.5;
            let corner = |x: f32, y: f32, z: f32| Vec3::new(x * h.x, y * h.y, z * h.z);
            let mut lines = Vec::new();
            for y in [-1.0, 1.0] {
                lines.push(vec![
                    corner(-1.0, y, -1.0),
                    corner(1.0, y, -1.0),
                    corner(1.0, y, 1.0),
                    corner(-1.0, y, 1.0),
                    corner(-1.0, y, -1.0),
                ]);
            }
            for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                lines.push(vec![corner(x, -1.0, z), corner(x, 1.0, z)]);
            }
            lines
        }
        ShapeKind::Sphere => [Vec3::X, Vec3::Y, Vec3::Z]
            .into_iter()
            .map(|normal| circle(Vec3::ZERO, normal, shape.radius))
            .collect(),
        // Its edges (an endless side drawn 10 long, open), and a short line along its normal, or
        // both ways when it's double sided.
        ShapeKind::Plane => {
            let reach = |size: f32| if size > 0.0 { size * 0.5 } else { 5.0 };
            let (x, z) = (reach(shape.size[0]), reach(shape.size[2]));
            let corner = |a: f32, b: f32| Vec3::new(a * x, 0.0, b * z);
            let mut lines = Vec::new();
            if shape.size[2] > 0.0 {
                lines.push(vec![corner(-1.0, -1.0), corner(1.0, -1.0)]);
                lines.push(vec![corner(-1.0, 1.0), corner(1.0, 1.0)]);
            }
            if shape.size[0] > 0.0 {
                lines.push(vec![corner(-1.0, -1.0), corner(-1.0, 1.0)]);
                lines.push(vec![corner(1.0, -1.0), corner(1.0, 1.0)]);
            }
            lines.push(vec![corner(-1.0, 0.0), corner(1.0, 0.0)]);
            lines.push(vec![corner(0.0, -1.0), corner(0.0, 1.0)]);
            let normal = x.min(z) * 0.4;
            let below = if shape.double_sided { -normal } else { 0.0 };
            lines.push(vec![Vec3::Y * below, Vec3::Y * normal]);
            lines
        }
        ShapeKind::Capsule | ShapeKind::Cylinder => {
            let half = shape.height * 0.5;
            let (top, bottom) = (shape.radius_top, shape.radius_bottom);
            let mut lines = vec![
                circle(Vec3::Y * half, Vec3::Y, top),
                circle(-Vec3::Y * half, Vec3::Y, bottom),
            ];
            for side in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
                lines.push(vec![
                    Vec3::Y * half + side * top,
                    -Vec3::Y * half + side * bottom,
                ]);
            }
            if shape.kind == ShapeKind::Capsule {
                // The end caps: half circles over each end.
                for (centre, radius, up) in
                    [(Vec3::Y * half, top, 1.0), (-Vec3::Y * half, bottom, -1.0)]
                {
                    for normal in [Vec3::X, Vec3::Z] {
                        let arc: Vec<Vec3> = circle(centre, normal, radius)
                            .into_iter()
                            .filter(|p| (p.y - centre.y) * up >= -1e-4)
                            .collect();
                        lines.push(arc);
                    }
                }
            }
            lines
        }
    }
}

/// A mesh's edges, as point pairs in its space: its polygon form's, or its triangles'. Up to a
/// few thousand, past which drawing them as ribbons each frame costs too much.
fn mesh_edges(read: &impl Read, mesh: Handle<Mesh>) -> Vec<[Vec3; 2]> {
    const LIMIT: usize = 4096;
    if let Some(editable) = mishmesh_runtime::edit::editable(read, mesh) {
        let form = &editable.form;
        return form
            .edges()
            .take(LIMIT)
            .map(|e| form.edge_points(e).map(|p| Vec3::from(form.position(p))))
            .collect();
    }
    let mut edges = Vec::new();
    for primitive in read.rows_by(mishmesh_document::Primitive::MESH, mesh) {
        let Ok(row) = read.get_row(primitive) else {
            continue;
        };
        let Some((_, positions)) = row.attributes.iter().find(|(n, _)| n == "POSITION") else {
            continue;
        };
        let at = |i: usize| {
            Vec3::new(
                positions.values.get(i * 3) as f32,
                positions.values.get(i * 3 + 1) as f32,
                positions.values.get(i * 3 + 2) as f32,
            )
        };
        let indices: Vec<usize> = match &row.indices {
            Some(indices) => (0..indices.values.len())
                .map(|i| indices.values.get(i) as usize)
                .collect(),
            None => (0..positions.count()).collect(),
        };
        for triangle in indices.chunks_exact(3) {
            for k in 0..3 {
                edges.push([at(triangle[k]), at(triangle[(k + 1) % 3])]);
            }
            if edges.len() >= LIMIT {
                return edges;
            }
        }
    }
    edges
}

fn hidden(read: &impl Read, node: Handle<Node>) -> bool {
    read.has_table::<NodeVisibility>()
        && read
            .rows_by(NodeVisibility::NODE, node)
            .next()
            .and_then(|row| read.get(NodeVisibility::VISIBLE, row).ok().copied())
            == Some(false)
}

/// The selected nodes' (and their children's) colliders and triggers.
pub(crate) fn overlay(
    read: &impl Read,
    view: &View,
    selection: &[Handle<Node>],
    out: &mut Vec<OverlayVertex>,
) {
    let posed = mishmesh_runtime::posed::Posed::new(read);
    let mut nodes: Vec<Handle<Node>> = selection.to_vec();
    for &node in selection {
        nodes.extend(read.rows_by(Node::PARENT, node));
    }
    nodes.sort_unstable_by_key(|n| (n.index(), n.generation()));
    nodes.dedup();
    for node in nodes {
        let world: Mat4 = crate::scene::world_matrix(&posed, node);
        // A hidden mesh collider (a fitted hull): its edges.
        if read.has_table::<Collider>()
            && let Some(row) = read.rows_by(Collider::NODE, node).next()
            && let Some(holder) = read.get(Collider::MESH, row).ok().copied().flatten()
            && read.contains(holder)
            && hidden(read, holder)
            && let Some(mesh) = read.get(Node::MESH, holder).ok().copied().flatten()
        {
            let holder_world = crate::scene::world_matrix(&posed, holder);
            let origin = holder_world.transform_point3(Vec3::ZERO);
            let pixel = view.pixel_size(origin);
            if pixel > 0.0 {
                let to_eye = view.toward_viewer(origin);
                for [a, b] in mesh_edges(read, mesh) {
                    let points = [
                        holder_world.transform_point3(a),
                        holder_world.transform_point3(b),
                    ];
                    ribbon(out, &points, to_eye, 1.5 * pixel, COLLIDER, |_| true);
                }
            }
        }
        let mut draw = |shape: Option<Handle<Shape>>, color: [f32; 4]| {
            let Some(shape) = shape.and_then(|s| read.get_row(s).ok()) else {
                return;
            };
            let origin = world.transform_point3(Vec3::ZERO);
            let pixel = view.pixel_size(origin);
            if pixel <= 0.0 {
                return;
            }
            let to_eye = view.toward_viewer(origin);
            for line in outline(&shape) {
                let points: Vec<Vec3> = line
                    .into_iter()
                    .map(|p| world.transform_point3(p))
                    .collect();
                ribbon(out, &points, to_eye, 1.5 * pixel, color, |_| true);
            }
        };
        if read.has_table::<Collider>()
            && let Some(row) = read.rows_by(Collider::NODE, node).next()
        {
            draw(
                read.get(Collider::SHAPE, row).ok().copied().flatten(),
                COLLIDER,
            );
        }
        if read.has_table::<Trigger>()
            && let Some(row) = read.rows_by(Trigger::NODE, node).next()
        {
            draw(
                read.get(Trigger::SHAPE, row).ok().copied().flatten(),
                TRIGGER,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_reach_the_shapes_extents() {
        let reach = |shape: &Shape| {
            outline(shape)
                .iter()
                .flatten()
                .map(|p| p.abs().max_element())
                .fold(0.0, f32::max)
        };
        let unit = Shape::default();
        assert!(
            (reach(&Shape {
                size: [2.0, 4.0, 6.0],
                ..unit.clone()
            }) - 3.0)
                .abs()
                < 1e-5
        );
        assert!(
            (reach(&Shape {
                kind: ShapeKind::Sphere,
                radius: 1.5,
                ..unit.clone()
            }) - 1.5)
                .abs()
                < 1e-4
        );
        let capsule = Shape {
            kind: ShapeKind::Capsule,
            height: 2.0,
            radius_top: 0.5,
            radius_bottom: 0.5,
            ..unit
        };
        // The caps reach past the end circles by their radius.
        assert!((reach(&capsule) - 1.5).abs() < 1e-4);
    }
}
