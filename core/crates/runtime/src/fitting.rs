//! Making colliders that fit a mesh (ADR-0029): a convex hull, or the box, sphere, capsule or
//! cylinder that best encloses it, or a plane on top of it (its thinnest way facing up).
//!
//! - `physics.fit_box`, `physics.fit_sphere`, `physics.fit_capsule`, `physics.fit_cylinder`,
//!   `physics.fit_plane`,
//!   `physics.fit_hull` (`{"max_points": n?}`), `physics.collide_mesh`: give each selected node
//!   with a mesh a collider fitted to it,
//!   replacing the collider it had. Implicit shapes are centred on the node using them and turned
//!   with it, so a fitted shape goes on a child node ("… Collider") placed to fit, which the gizmo
//!   moves and edit mode's handles resize; colliders on child nodes belong to the parent's rigid
//!   body. A hull is a new mesh of at most `max_points` points (64 by default), which the node's
//!   own collider uses as a convex hull (glTF's colliders name a mesh, in their node's space);
//!   "mesh" collides with the node's own mesh, its triangles.
//!
//! Fitting works in the mesh's own space, on its rest positions.

use std::sync::Arc;

use glam::{Mat3, Quat, Vec3};
use mishmesh_document::{
    Collider, EditableMesh, Mesh, Node, Polygons, Primitive, Shape, ShapeKind, Slot, Trigger,
};
use mishmesh_mesh::polygon::PolygonMesh;
use mishmesh_mesh::primitive::{ComponentType, ElementKind, Encoding};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Param, Registry};

pub(crate) fn register(registry: &mut Registry) {
    for kind in [
        "box", "sphere", "capsule", "cylinder", "plane", "hull", "mesh",
    ] {
        registry.register(FitCollider(kind));
    }
}

/// Corners to start a reduced hull from: the furthest apart along X, Y and Z, and the one
/// furthest from all those, without repeats.
fn extremes(corners: &[Vec3]) -> Vec<usize> {
    let mut chosen = Vec::new();
    let add = |i: usize, chosen: &mut Vec<usize>| {
        if !chosen.contains(&i) {
            chosen.push(i);
        }
    };
    for axis in 0..3 {
        let along = |i: &usize| corners[*i][axis];
        let indices = 0..corners.len();
        if let Some(low) = indices.clone().min_by(|a, b| along(a).total_cmp(&along(b))) {
            add(low, &mut chosen);
        }
        if let Some(high) = indices.max_by(|a, b| along(a).total_cmp(&along(b))) {
            add(high, &mut chosen);
        }
    }
    // A flat start (all extremes in a plane) can't be hulled: add the corner furthest from it.
    if let Some(far) = (0..corners.len()).max_by(|&a, &b| {
        let distance = |i: usize| {
            chosen
                .iter()
                .map(|&c| corners[i].distance_squared(corners[c]))
                .fold(f32::MAX, f32::min)
        };
        distance(a).total_cmp(&distance(b))
    }) {
        add(far, &mut chosen);
    }
    chosen
}

/// A mesh's rest positions, in its own space.
pub fn mesh_points(read: &impl Read, mesh: Handle<Mesh>) -> Vec<Vec3> {
    let mut points = Vec::new();
    for primitive in read.rows_by(Primitive::MESH, mesh) {
        let Ok(attributes) = read.get(Primitive::ATTRIBUTES, primitive) else {
            continue;
        };
        if let Some((_, data)) = attributes.iter().find(|(n, _)| n == "POSITION") {
            let width = data.encoding.kind.components();
            for e in 0..data.count() {
                points.push(Vec3::new(
                    data.values.get(e * width) as f32,
                    data.values.get(e * width + 1) as f32,
                    data.values.get(e * width + 2) as f32,
                ));
            }
        }
    }
    points
}

/// A shape fitted to points: its kind and measurements, and where it sits in their space.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub shape: Shape,
    pub centre: Vec3,
    pub rotation: Quat,
}

fn mean(points: &[Vec3]) -> Vec3 {
    points.iter().sum::<Vec3>() / points.len().max(1) as f32
}

/// The points' principal axes, the most spread first (columns of a rotation).
fn principal_axes(points: &[Vec3]) -> Mat3 {
    let centre = mean(points);
    let mut covariance = [[0.0f64; 3]; 3];
    for p in points {
        let d = (*p - centre).to_array().map(f64::from);
        for i in 0..3 {
            for j in 0..3 {
                covariance[i][j] += d[i] * d[j];
            }
        }
    }
    // Jacobi eigenvalue iteration on the symmetric 3×3 matrix.
    let mut a = covariance;
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0f64]];
    for _ in 0..32 {
        let (mut p, mut q, mut largest) = (0, 1, 0.0);
        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
            if a[i][j].abs() > largest {
                (p, q, largest) = (i, j, a[i][j].abs());
            }
        }
        if largest < 1e-12 {
            break;
        }
        let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
        let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
        let t = if theta == 0.0 { 1.0 } else { t };
        let (c, s) = (1.0 / (t * t + 1.0).sqrt(), t / (t * t + 1.0).sqrt());
        let mut next = a;
        for k in 0..3 {
            next[k][p] = c * a[k][p] - s * a[k][q];
            next[k][q] = s * a[k][p] + c * a[k][q];
        }
        let rotated = next;
        for k in 0..3 {
            next[p][k] = c * rotated[p][k] - s * rotated[q][k];
            next[q][k] = s * rotated[p][k] + c * rotated[q][k];
        }
        a = next;
        for row in &mut v {
            let (vp, vq) = (row[p], row[q]);
            row[p] = c * vp - s * vq;
            row[q] = s * vp + c * vq;
        }
    }
    let mut order = [0usize, 1, 2];
    order.sort_by(|&i, &j| a[j][j].total_cmp(&a[i][i]));
    let column = |k: usize| Vec3::new(v[0][k] as f32, v[1][k] as f32, v[2][k] as f32).normalize();
    let (x, y) = (column(order[0]), column(order[1]));
    // Right-handed.
    Mat3::from_cols(x, y, x.cross(y))
}

/// The smallest box around the points along `axes`: its centre and full extents.
fn box_along(points: &[Vec3], axes: Mat3) -> (Vec3, Vec3) {
    let inverse = axes.transpose();
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for p in points {
        let local = inverse * *p;
        min = min.min(local);
        max = max.max(local);
    }
    (axes * ((min + max) * 0.5), max - min)
}

/// A rotation turning +Y onto `axis`.
fn y_to(axis: Vec3) -> Quat {
    Quat::from_rotation_arc(Vec3::Y, axis.normalize())
}

/// Fits `kind` around `points`; `None` without points.
pub fn fit(points: &[Vec3], kind: ShapeKind) -> Option<Fit> {
    if points.is_empty() {
        return None;
    }
    let axes = principal_axes(points);
    Some(match kind {
        // The box's face across its thinnest side, the upper one: a floor's top.
        ShapeKind::Plane => {
            let (aligned_centre, aligned) = box_along(points, Mat3::IDENTITY);
            let (centre, size) = box_along(points, axes);
            let thinnest = |s: Vec3| s.min_element();
            let (centre, size, frame) = if thinnest(size) < thinnest(aligned) * 0.95 {
                (centre, size, axes)
            } else {
                (aligned_centre, aligned, Mat3::IDENTITY)
            };
            // Upwards unless another side is clearly thinner (a cube's top, not a side).
            let k = [1, 0, 2]
                .into_iter()
                .reduce(|best, a| if size[a] < size[best] * 0.98 { a } else { best })
                .expect("three");
            // The thin axis, pointing up rather than down.
            let mut normal = frame.col(k);
            if normal.y < -1e-4 || (normal.y.abs() <= 1e-4 && normal.dot(Vec3::ONE) < 0.0) {
                normal = -normal;
            }
            let rotation = y_to(normal);
            let reach = |local: Vec3| {
                let d = frame.transpose() * (rotation * local);
                (0..3).map(|i| d[i].abs() * size[i]).sum::<f32>()
            };
            Fit {
                shape: Shape {
                    kind,
                    size: [reach(Vec3::X).max(1e-4), 0.0, reach(Vec3::Z).max(1e-4)],
                    ..Shape::default()
                },
                centre: centre + normal * size[k] * 0.5,
                rotation,
            }
        }
        ShapeKind::Box => {
            // Along the mesh's own axes or its principal ones, whichever is smaller.
            let (aligned_centre, aligned) = box_along(points, Mat3::IDENTITY);
            let (centre, size) = box_along(points, axes);
            let volume = |s: Vec3| s.x * s.y * s.z;
            let (centre, size, rotation) = if volume(size) < volume(aligned) * 0.95 {
                (centre, size, Quat::from_mat3(&axes))
            } else {
                (aligned_centre, aligned, Quat::IDENTITY)
            };
            Fit {
                shape: Shape {
                    kind,
                    size: size.to_array(),
                    ..Shape::default()
                },
                centre,
                rotation,
            }
        }
        ShapeKind::Sphere => {
            // Ritter's sphere, then grown point by point.
            let far = |from: Vec3| {
                *points
                    .iter()
                    .max_by(|a, b| {
                        a.distance_squared(from)
                            .total_cmp(&b.distance_squared(from))
                    })
                    .expect("not empty")
            };
            let a = far(points[0]);
            let b = far(a);
            let mut centre = (a + b) * 0.5;
            let mut radius = a.distance(b) * 0.5;
            for &p in points {
                let d = p.distance(centre);
                if d > radius {
                    let grown = (radius + d) * 0.5;
                    centre += (p - centre) * ((grown - radius) / d);
                    radius = grown;
                }
            }
            // Also try the box's centre, which suits symmetric meshes better.
            let (box_centre, _) = box_along(points, Mat3::IDENTITY);
            let box_radius = points
                .iter()
                .map(|p| p.distance(box_centre))
                .fold(0.0, f32::max);
            if box_radius < radius {
                (centre, radius) = (box_centre, box_radius);
            }
            Fit {
                shape: Shape {
                    kind,
                    radius,
                    ..Shape::default()
                },
                centre,
                rotation: Quat::IDENTITY,
            }
        }
        ShapeKind::Capsule | ShapeKind::Cylinder => {
            // Along the longest principal axis (or the mesh's own Y when that's as long).
            let (_, aligned) = box_along(points, Mat3::IDENTITY);
            let axis = if aligned.y >= aligned.x.max(aligned.z) * 0.98 {
                Vec3::Y
            } else {
                axes.x_axis
            };
            let centre = mean(points);
            let radial = |p: Vec3| {
                let d = p - centre;
                (d - axis * d.dot(axis)).length()
            };
            // The radius around the axis through the points' middle, not their mean.
            let mut middle = centre;
            for _ in 0..2 {
                let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
                for p in points {
                    let d = *p - middle;
                    let off = d - axis * d.dot(axis);
                    lo = lo.min(off);
                    hi = hi.max(off);
                }
                middle += (lo + hi) * 0.5;
            }
            let _ = radial;
            let radial = |p: Vec3| {
                let d = p - middle;
                (d - axis * d.dot(axis)).length()
            };
            let radius = points.iter().map(|&p| radial(p)).fold(0.0, f32::max);
            let along = |p: Vec3| (p - middle).dot(axis);
            let (low, high) = if kind == ShapeKind::Cylinder {
                points
                    .iter()
                    .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &p| {
                        (lo.min(along(p)), hi.max(along(p)))
                    })
            } else {
                // The segment whose rounded ends just reach every point.
                let mut low = f32::INFINITY;
                let mut high = f32::NEG_INFINITY;
                for &p in points {
                    let reach = (radius * radius - radial(p).powi(2)).max(0.0).sqrt();
                    low = low.min(along(p) + reach);
                    high = high.max(along(p) - reach);
                }
                if low > high {
                    let mid = (low + high) * 0.5;
                    (mid, mid)
                } else {
                    (low, high)
                }
            };
            Fit {
                shape: Shape {
                    kind,
                    height: high - low,
                    radius_top: radius,
                    radius_bottom: radius,
                    radius,
                    ..Shape::default()
                },
                centre: middle + axis * ((low + high) * 0.5),
                rotation: y_to(axis),
            }
        }
    })
}

/// The convex hull of `points` with at most `max_points` corners, as a polygon form of
/// triangles, every edge sharp. `None` for fewer than four points not all in a plane.
///
/// With more corners than that, it keeps the ones that matter most: starting from the
/// extremes, it adds the corner furthest outside the hull so far until it has `max_points`.
pub fn hull(points: &[Vec3], max_points: usize) -> Option<PolygonMesh> {
    use rapier3d::parry::math::Vector3;
    let convert = |p: &Vec3| Vector3::new(p.x, p.y, p.z);
    let input: Vec<Vector3> = points.iter().map(convert).collect();
    let (mut vertices, mut triangles) =
        rapier3d::parry::transformation::try_convex_hull(&input).ok()?;
    let budget = max_points.max(4);
    if vertices.len() > budget {
        // Too many corners: grow a hull from the extremes, each time adding the corner that sticks
        // out of it furthest, so what's left out sticks out least.
        let corners: Vec<Vec3> = vertices.iter().map(|v| Vec3::new(v.x, v.y, v.z)).collect();
        let mut chosen = extremes(&corners);
        let outside = |chosen: &[usize]| -> Option<(Vec<Vector3>, Vec<[u32; 3]>, usize)> {
            let subset: Vec<Vector3> = chosen.iter().map(|&i| vertices[i]).collect();
            let (hull_points, hull_triangles) =
                rapier3d::parry::transformation::try_convex_hull(&subset).ok()?;
            let planes: Vec<(Vec3, f32)> = hull_triangles
                .iter()
                .filter_map(|&[a, b, c]| {
                    let [a, b, c] = [a, b, c].map(|i| {
                        let p = hull_points[i as usize];
                        Vec3::new(p.x, p.y, p.z)
                    });
                    let normal = (b - a).cross(c - a).try_normalize()?;
                    Some((normal, normal.dot(a)))
                })
                .collect();
            let (furthest, _) = corners
                .iter()
                .enumerate()
                .filter(|(i, _)| !chosen.contains(i))
                .map(|(i, c)| {
                    let out = planes
                        .iter()
                        .map(|&(n, d)| n.dot(*c) - d)
                        .fold(f32::MIN, f32::max);
                    (i, out)
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            Some((hull_points, hull_triangles, furthest))
        };
        loop {
            let (hull_points, hull_triangles, furthest) = outside(&chosen)?;
            if chosen.len() >= budget {
                (vertices, triangles) = (hull_points, hull_triangles);
                break;
            }
            chosen.push(furthest);
        }
    }
    if triangles.len() < 4 {
        return None;
    }
    let mut form = PolygonMesh::new();
    let ids: Vec<u32> = vertices
        .iter()
        .map(|v| form.add_point([v.x, v.y, v.z]))
        .collect();
    for [a, b, c] in triangles {
        form.add_face(&[ids[a as usize], ids[b as usize], ids[c as usize]], 0);
    }
    form.add_attribute(
        "NORMAL",
        mishmesh_mesh::polygon::Domain::Corner,
        None,
        Encoding {
            component: ComponentType::F32,
            normalized: false,
            kind: ElementKind::Vec3,
        },
        mishmesh_mesh::polygon::AttributeValues::F32(mishmesh_mesh::polygon::Chunked::new(3)),
    );
    for edge in form.edges().collect::<Vec<_>>() {
        form.set_sharp(edge, true);
    }
    let all: Vec<u32> = form.points().collect();
    form.recompute_normals(&all);
    Some(form)
}

/// Whether anything still uses `mesh`: a node showing it, or a collider or trigger.
fn mesh_used(tx: &Transaction<'_>, mesh: Handle<Mesh>) -> bool {
    tx.rows::<Node>()
        .any(|n| tx.get(Node::MESH, n).ok().copied().flatten() == Some(mesh))
        || (tx.has_table::<Collider>()
            && (tx
                .rows::<Collider>()
                .any(|c| tx.get(Collider::MESH, c).ok().copied().flatten() == Some(mesh))
                || tx
                    .rows::<Trigger>()
                    .any(|t| tx.get(Trigger::MESH, t).ok().copied().flatten() == Some(mesh))))
}

/// Removes `node`'s collider rows, a hull mesh nothing else uses, and the child nodes earlier
/// fits made for it.
fn clear_collider(tx: &mut Transaction<'_>, node: Handle<Node>) -> Result<(), CommandError> {
    if tx.has_table::<Collider>() {
        for row in tx.rows_by(Collider::NODE, node).collect::<Vec<_>>() {
            let mesh = tx.get(Collider::MESH, row)?.filter(|&m| tx.contains(m));
            tx.delete(row)?;
            if let Some(mesh) = mesh
                && !mesh_used(tx, mesh)
            {
                tx.delete(mesh)?;
            }
        }
    }
    let name = tx.get(Node::NAME, node)?.clone().unwrap_or_default();
    for child in tx.rows_by(Node::PARENT, node).collect::<Vec<_>>() {
        let child_name = tx.get(Node::NAME, child)?.clone().unwrap_or_default();
        if child_name == format!("{name} Collider") {
            let mesh = tx.get(Node::MESH, child)?.filter(|&m| tx.contains(m));
            tx.delete(child)?;
            // A hull mesh nothing else uses goes with it.
            if let Some(mesh) = mesh
                && !mesh_used(tx, mesh)
            {
                tx.delete(mesh)?;
            }
        }
    }
    Ok(())
}

/// Fits colliders of one kind to the selected nodes' meshes (see the module docs).
struct FitCollider(&'static str);

impl Command for FitCollider {
    fn info(&self) -> CommandInfo {
        let (id, label) = match self.0 {
            "box" => ("physics.fit_box", "Fit Box Collider"),
            "sphere" => ("physics.fit_sphere", "Fit Sphere Collider"),
            "capsule" => ("physics.fit_capsule", "Fit Capsule Collider"),
            "cylinder" => ("physics.fit_cylinder", "Fit Cylinder Collider"),
            "plane" => ("physics.fit_plane", "Fit Plane Collider"),
            "hull" => ("physics.fit_hull", "Fit Convex Hull Collider"),
            _ => ("physics.collide_mesh", "Collide with Mesh"),
        };
        CommandInfo {
            id,
            label,
            menu: Some("Node/Collider"),
            shortcuts: &[],
        }
    }

    // The hull's corner limit, to raise afterwards (Adjust Last Operation) where it's too coarse.
    fn params(&self) -> &'static [Param] {
        if self.0 == "hull" {
            const { &[Param::count("max_points", "Max points", 64, 4, 255)] }
        } else {
            &[]
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.active_mesh.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let kind = self.0;
        let max_points = args
            .get("max_points")
            .and_then(Value::as_u64)
            .map_or(64, |n| n.clamp(4, 255) as usize);
        let nodes: Vec<Handle<Node>> = context
            .selection
            .iter()
            .copied()
            .filter(|&n| tx.contains(n) && tx.get(Node::MESH, n).ok().copied().flatten().is_some())
            .collect();
        if nodes.is_empty() {
            return Err(CommandError::InvalidArguments(
                "select a node with a mesh to fit a collider to".into(),
            ));
        }
        for node in nodes {
            let mesh = tx.get(Node::MESH, node)?.expect("filtered above");
            clear_collider(tx, node)?;
            let name = tx
                .get(Node::NAME, node)?
                .clone()
                .unwrap_or_else(|| "Node".into());
            let points = mesh_points(tx, mesh);
            let child = |tx: &mut Transaction<'_>, translation: Vec3, rotation: Quat| {
                let child =
                    crate::commands::add_node(tx, context, format!("{name} Collider"), Some(node))?;
                tx.set(Node::TRANSLATION, child, translation.to_array())?;
                tx.set(Node::ROTATION, child, rotation.to_array())?;
                Ok::<_, CommandError>(child)
            };
            match kind {
                "mesh" => {
                    tx.insert_row(Collider {
                        node: Some(node),
                        mesh: Some(mesh),
                        ..Collider::default()
                    });
                }
                "hull" => {
                    let form = hull(&points, max_points).ok_or_else(|| {
                        CommandError::InvalidArguments("the mesh is flat or empty".into())
                    })?;
                    let hull_mesh = tx.insert_row(Mesh {
                        name: Some(format!("{name} Hull")),
                        polygons: Some(Polygons(Arc::new(EditableMesh {
                            form,
                            slots: vec![Slot::default()],
                        }))),
                        ..Mesh::default()
                    });
                    mishmesh_document::derive_mesh(tx, hull_mesh)?;
                    // On the node itself: the hull is in its space.
                    tx.insert_row(Collider {
                        node: Some(node),
                        mesh: Some(hull_mesh),
                        convex_hull: true,
                        ..Collider::default()
                    });
                }
                other => {
                    let shape_kind = match other {
                        "box" => ShapeKind::Box,
                        "sphere" => ShapeKind::Sphere,
                        "capsule" => ShapeKind::Capsule,
                        "cylinder" => ShapeKind::Cylinder,
                        "plane" => ShapeKind::Plane,
                        _ => {
                            return Err(CommandError::InvalidArguments(format!(
                                "unknown shape `{other}`"
                            )));
                        }
                    };
                    let Some(fit) = fit(&points, shape_kind) else {
                        return Err(CommandError::InvalidArguments("the mesh is empty".into()));
                    };
                    let shape = tx.insert_row(Shape {
                        name: Some(format!("{name} {other}")),
                        ..fit.shape
                    });
                    // On a child placed to fit, which edit mode's handles and the gizmo adjust.
                    let holder = child(tx, fit.centre, fit.rotation)?;
                    tx.insert_row(Collider {
                        node: Some(holder),
                        shape: Some(shape),
                        ..Collider::default()
                    });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Document;

    fn cloud(rotation: Quat, offset: Vec3, size: Vec3) -> Vec<Vec3> {
        let mut points = Vec::new();
        for i in 0..=4 {
            for j in 0..=4 {
                for k in 0..=4 {
                    let unit = Vec3::new(i as f32, j as f32, k as f32) / 4.0 - 0.5;
                    points.push(rotation * (unit * size) + offset);
                }
            }
        }
        points
    }

    #[test]
    fn boxes_fit_turned_and_offset_points() {
        let rotation = Quat::from_rotation_z(0.5) * Quat::from_rotation_x(0.3);
        let offset = Vec3::new(1.0, 2.0, -3.0);
        let points = cloud(rotation, offset, Vec3::new(4.0, 1.0, 2.0));
        let fit = fit(&points, ShapeKind::Box).unwrap();
        assert!(fit.centre.distance(offset) < 1e-3, "{:?}", fit.centre);
        let mut size = fit.shape.size;
        size.sort_by(f32::total_cmp);
        assert!(
            (size[0] - 1.0).abs() < 1e-3 && (size[2] - 4.0).abs() < 1e-3,
            "{size:?}"
        );
    }

    #[test]
    fn a_plane_fits_on_top_across_the_thinnest_side() {
        // A slab 4 wide, 0.2 thick, 2 deep, its top at y = 1.
        let points: Vec<Vec3> = [-1.0f32, 1.0]
            .into_iter()
            .flat_map(|x| [-1.0f32, 1.0].map(move |z| (x, z)))
            .flat_map(|(x, z)| [0.8f32, 1.0].map(move |y| Vec3::new(x * 2.0, y, z)))
            .collect();
        let slab = fit(&points, ShapeKind::Plane).unwrap();
        assert!(slab.centre.distance(Vec3::Y) < 1e-4, "{}", slab.centre);
        assert!((slab.rotation * Vec3::Y).distance(Vec3::Y) < 1e-4);
        let [x, _, z] = slab.shape.size;
        assert!((x - 4.0).abs() < 1e-4 && (z - 2.0).abs() < 1e-4, "{x} {z}");
        // A wall, thin along X: the plane faces +X, on the wall's +X face.
        let wall: Vec<Vec3> = points.iter().map(|p| Vec3::new(p.y, p.x, p.z)).collect();
        let cube: Vec<Vec3> = (0..8)
            .map(|i| {
                Vec3::new(
                    if i & 1 == 0 { -1.0 } else { 1.0 },
                    if i & 2 == 0 { -1.0 } else { 1.0 },
                    if i & 4 == 0 { -1.0 } else { 1.0 },
                )
            })
            .collect();
        let cube = fit(&cube, ShapeKind::Plane).unwrap();
        assert!(
            (cube.rotation * Vec3::Y).distance(Vec3::Y) < 1e-4,
            "a cube's top"
        );
        let wall = fit(&wall, ShapeKind::Plane).unwrap();
        assert!((wall.rotation * Vec3::Y).distance(Vec3::X) < 1e-4);
        assert!((wall.centre.x - 1.0).abs() < 1e-4);
    }

    #[test]
    fn spheres_capsules_and_cylinders_enclose_their_points() {
        let points = cloud(
            Quat::from_rotation_x(1.0),
            Vec3::X,
            Vec3::new(1.0, 3.0, 1.0),
        );
        for kind in [ShapeKind::Sphere, ShapeKind::Capsule, ShapeKind::Cylinder] {
            let fit = fit(&points, kind).unwrap();
            let inverse = fit.rotation.inverse();
            for &p in &points {
                let local = inverse * (p - fit.centre);
                let inside = match kind {
                    ShapeKind::Sphere => local.length() <= fit.shape.radius + 1e-3,
                    ShapeKind::Cylinder => {
                        Vec3::new(local.x, 0.0, local.z).length() <= fit.shape.radius + 1e-3
                            && local.y.abs() <= fit.shape.height / 2.0 + 1e-3
                    }
                    _ => {
                        let y = local
                            .y
                            .clamp(-fit.shape.height / 2.0, fit.shape.height / 2.0);
                        local.distance(Vec3::new(0.0, y, 0.0)) <= fit.shape.radius + 1e-3
                    }
                };
                assert!(inside, "{kind:?} misses {p:?}");
            }
            if kind != ShapeKind::Sphere {
                // Along the long side: much taller than wide.
                assert!(
                    fit.shape.height > fit.shape.radius,
                    "{kind:?} {:?}",
                    fit.shape
                );
            }
        }
    }

    #[test]
    fn colliders_fit_selected_meshes() {
        let mut document = Document::new();
        document.run("mesh.add_uv_sphere", &json!({})).unwrap();
        let node = *document.selection().last().unwrap();
        document.run("physics.fit_sphere", &json!({})).unwrap();
        let read = document.store();
        let holder = read.rows_by(Node::PARENT, node).next().unwrap();
        let collider = read.rows_by(Collider::NODE, holder).next().unwrap();
        let shape = read.get(Collider::SHAPE, collider).unwrap().unwrap();
        assert!((read.get(Shape::RADIUS, shape).unwrap() - 1.0).abs() < 1e-3);
        assert!(crate::edit::has_values(read, holder));

        // A hull replaces it and its child: the node's own collider, a new mesh of at most 64
        // points in the node's space.
        let meshes = document.store().rows::<Mesh>().count();
        document.run("physics.fit_hull", &json!({})).unwrap();
        let read = document.store();
        assert_eq!(read.rows_by(Node::PARENT, node).count(), 0);
        let collider = read.rows_by(Collider::NODE, node).next().unwrap();
        assert!(*read.get(Collider::CONVEX_HULL, collider).unwrap());
        let hull_mesh = read.get(Collider::MESH, collider).unwrap().unwrap();
        assert_ne!(read.get(Node::MESH, node).unwrap(), &Some(hull_mesh));
        assert_eq!(read.rows::<Mesh>().count(), meshes + 1);
        let form = crate::edit::editable(read, hull_mesh).unwrap();
        assert!(form.form.point_count() <= 64 && form.form.point_count() >= 4);
        form.form.validate().unwrap();

        // A capsule replaces the hull, whose mesh goes.
        document.run("physics.fit_capsule", &json!({})).unwrap();
        let read = document.store();
        assert_eq!(read.rows_by(Node::PARENT, node).count(), 1);
        assert_eq!(read.rows::<Mesh>().count(), meshes);

        // Colliding with the mesh: the node's own mesh, on the node.
        document.run("physics.collide_mesh", &json!({})).unwrap();
        let read = document.store();
        assert_eq!(read.rows_by(Node::PARENT, node).count(), 0);
        let collider = read.rows_by(Collider::NODE, node).next().unwrap();
        assert_eq!(
            read.get(Collider::MESH, collider).unwrap(),
            read.get(Node::MESH, node).unwrap()
        );
        assert_eq!(read.rows::<Mesh>().count(), meshes);
    }

    #[test]
    fn a_reduced_hull_leaves_out_as_little_as_it_can() {
        // A flattened ellipsoid of 400 points, every one a corner of its hull.
        let points: Vec<Vec3> = (0..400)
            .map(|i| {
                let t = (i as f32 + 0.5) / 400.0;
                let polar = (1.0 - 2.0 * t).acos();
                let around = i as f32 * std::f32::consts::PI * (3.0 - 5f32.sqrt());
                Vec3::new(
                    4.0 * polar.sin() * around.cos(),
                    polar.sin() * around.sin(),
                    0.5 * polar.cos(),
                )
            })
            .collect();
        let furthest_out = |form: &PolygonMesh| {
            let corners: Vec<Vec3> = form
                .points()
                .map(|p| Vec3::from(form.position(p)))
                .collect();
            let planes: Vec<(Vec3, f32)> = form
                .faces()
                .map(|f| {
                    let ring: Vec<Vec3> = form
                        .face_points(f)
                        .map(|p| Vec3::from(form.position(p)))
                        .collect();
                    let normal = (ring[1] - ring[0]).cross(ring[2] - ring[0]).normalize();
                    (normal, normal.dot(ring[0]))
                })
                .collect();
            assert!(corners.len() <= 32);
            points
                .iter()
                .map(|p| {
                    planes
                        .iter()
                        .map(|&(n, d)| n.dot(*p) - d)
                        .fold(f32::MIN, f32::max)
                })
                .fold(0.0, f32::max)
        };
        let reduced = hull(&points, 32).unwrap();
        // Spreading 32 corners evenly apart left points up to 0.27 out of this 8 × 2 × 1 shape;
        // adding the furthest out each time leaves them about 0.11 out.
        assert!(furthest_out(&reduced) < 0.15, "{}", furthest_out(&reduced));

        // Under the limit, every point is in.
        let cube: Vec<Vec3> = (0..8)
            .map(|i| Vec3::new((i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2 & 1) as f32))
            .chain((0..50).map(|i| Vec3::splat(0.2 + i as f32 * 0.01)))
            .collect();
        assert_eq!(hull(&cube, 32).unwrap().point_count(), 8);
    }
}
