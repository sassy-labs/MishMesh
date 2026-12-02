//! Primitive shapes built as polygon forms: plane, cube, UV sphere, ico sphere, cylinder, cone
//! and torus, Y up and centred on the origin, with `NORMAL` and `TEXCOORD_0` on corners. Flat
//! sides meet at sharp edges, so their normals don't blend; curved sides are smooth.

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};

use crate::primitive::{ComponentType, ElementKind, Encoding};

use super::{AttributeValues, Chunked, Domain, PolygonMesh};

/// A shape and its dimensions (metres) and resolution.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// A square in the XZ plane, facing up, cut into `cuts` × `cuts` quads.
    Plane { size: f32, cuts: u32 },
    /// A cube, each side cut into `cuts` × `cuts` quads.
    Cube { size: f32, cuts: u32 },
    UvSphere {
        radius: f32,
        segments: u32,
        rings: u32,
    },
    /// An icosahedron subdivided `subdivisions` times, pushed out onto the sphere.
    IcoSphere { radius: f32, subdivisions: u32 },
    /// Capped with n-gons; `radius_top` 0 makes a cone.
    Cylinder {
        radius_bottom: f32,
        radius_top: f32,
        depth: f32,
        segments: u32,
    },
    /// Around Y, the ring in the XZ plane.
    Torus {
        major_radius: f32,
        minor_radius: f32,
        major_segments: u32,
        minor_segments: u32,
    },
}

impl Shape {
    /// Its usual name, for the node and mesh made from it.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Plane { .. } => "Plane",
            Self::Cube { .. } => "Cube",
            Self::UvSphere { .. } => "Sphere",
            Self::IcoSphere { .. } => "Icosphere",
            Self::Cylinder { radius_top, .. } if *radius_top <= 0.0 => "Cone",
            Self::Cylinder { .. } => "Cylinder",
            Self::Torus { .. } => "Torus",
        }
    }

    /// Builds the shape.
    pub fn build(&self) -> PolygonMesh {
        let mut builder = Builder::default();
        match *self {
            Self::Plane { size, cuts } => builder.grid(
                [-size / 2.0, 0.0, size / 2.0],
                [size, 0.0, 0.0],
                [0.0, 0.0, -size],
                cuts.max(1),
                ([0.0, 0.0], [1.0, 1.0]),
            ),
            Self::Cube { size, cuts } => builder.cube(size, cuts.max(1)),
            Self::UvSphere {
                radius,
                segments,
                rings,
            } => builder.uv_sphere(radius, segments.max(3), rings.max(2)),
            Self::IcoSphere {
                radius,
                subdivisions,
            } => builder.ico_sphere(radius, subdivisions.min(7)),
            Self::Cylinder {
                radius_bottom,
                radius_top,
                depth,
                segments,
            } => builder.cylinder(radius_bottom, radius_top, depth, segments.max(3)),
            Self::Torus {
                major_radius,
                minor_radius,
                major_segments,
                minor_segments,
            } => builder.torus(
                major_radius,
                minor_radius,
                major_segments.max(3),
                minor_segments.max(3),
            ),
        }
        builder.finish()
    }
}

/// Points welded by position, faces with their corners' UVs, and which edges are sharp.
#[derive(Default)]
struct Builder {
    mesh: PolygonMesh,
    welded: HashMap<[i64; 3], u32>,
    uvs: Vec<(u32, [f32; 2])>,
    sharp: Vec<(u32, u32)>,
}

impl Builder {
    /// The point at `position`, shared with any added before at the same place.
    fn point(&mut self, position: [f32; 3]) -> u32 {
        let key = position.map(|v| (f64::from(v) * 1e5).round() as i64);
        if let Some(&point) = self.welded.get(&key) {
            return point;
        }
        let point = self.mesh.add_point(position);
        self.welded.insert(key, point);
        point
    }

    fn face(&mut self, points: &[u32], uvs: &[[f32; 2]]) {
        // Collapsed corners (a cone's tip, a sphere's pole) leave fewer sides.
        let mut kept: Vec<(u32, [f32; 2])> = Vec::with_capacity(points.len());
        for (&p, &uv) in points.iter().zip(uvs) {
            if kept.last().map(|k| k.0) != Some(p) {
                kept.push((p, uv));
            }
        }
        while kept.len() > 1 && kept.first().map(|k| k.0) == kept.last().map(|k| k.0) {
            kept.pop();
        }
        if kept.len() < 3 {
            return;
        }
        let ids: Vec<u32> = kept.iter().map(|k| k.0).collect();
        let face = self.mesh.add_face(&ids, 0);
        let corners: Vec<u32> = self.mesh.face_corners(face).collect();
        for (corner, (_, uv)) in corners.into_iter().zip(kept) {
            self.uvs.push((corner, uv));
        }
    }

    /// A grid of `cuts` × `cuts` quads from `origin` along `u` and `v` (counter-clockwise seen
    /// from where `u × v` points), its UVs spanning `uv`.
    fn grid(
        &mut self,
        origin: [f32; 3],
        u: [f32; 3],
        v: [f32; 3],
        cuts: u32,
        uv: ([f32; 2], [f32; 2]),
    ) {
        let at = |i: u32, j: u32| {
            let (s, t) = (i as f32 / cuts as f32, j as f32 / cuts as f32);
            [0, 1, 2].map(|k| origin[k] + u[k] * s + v[k] * t)
        };
        let uv_at = |i: u32, j: u32| {
            let (s, t) = (i as f32 / cuts as f32, j as f32 / cuts as f32);
            // glTF's V runs down the image.
            [
                uv.0[0] + (uv.1[0] - uv.0[0]) * s,
                uv.1[1] - (uv.1[1] - uv.0[1]) * t,
            ]
        };
        for j in 0..cuts {
            for i in 0..cuts {
                let corners = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
                let points = corners.map(|(a, b)| self.point(at(a, b)));
                self.face(&points, &corners.map(|(a, b)| uv_at(a, b)));
            }
        }
        // The grid's border, sharp where it meets another side.
        for k in 0..cuts {
            for (a, b) in [
                ((k, 0), (k + 1, 0)),
                ((cuts, k), (cuts, k + 1)),
                ((k, cuts), (k + 1, cuts)),
                ((0, k), (0, k + 1)),
            ] {
                let (p, q) = (self.point(at(a.0, a.1)), self.point(at(b.0, b.1)));
                self.sharp.push((p, q));
            }
        }
    }

    fn cube(&mut self, size: f32, cuts: u32) {
        let h = size / 2.0;
        // Each side as origin, u, v, laid out in a cross on the UV square: 4 wide, 3 tall.
        // Origin, u, v, and its cell in the cross.
        type Side = ([f32; 3], [f32; 3], [f32; 3], [f32; 2]);
        let sides: [Side; 6] = [
            // +Z (front)
            ([-h, -h, h], [size, 0.0, 0.0], [0.0, size, 0.0], [1.0, 1.0]),
            // +X (right)
            ([h, -h, h], [0.0, 0.0, -size], [0.0, size, 0.0], [2.0, 1.0]),
            // -Z (back)
            ([h, -h, -h], [-size, 0.0, 0.0], [0.0, size, 0.0], [3.0, 1.0]),
            // -X (left)
            ([-h, -h, -h], [0.0, 0.0, size], [0.0, size, 0.0], [0.0, 1.0]),
            // +Y (top)
            ([-h, h, h], [size, 0.0, 0.0], [0.0, 0.0, -size], [1.0, 0.0]),
            // -Y (bottom)
            ([-h, -h, -h], [size, 0.0, 0.0], [0.0, 0.0, size], [1.0, 2.0]),
        ];
        for (origin, u, v, cell) in sides {
            let min = [cell[0] / 4.0, cell[1] / 3.0];
            let max = [(cell[0] + 1.0) / 4.0, (cell[1] + 1.0) / 3.0];
            // The grid's UVs run up from min; the cross reads top row first.
            self.grid(origin, u, v, cuts, (min, max));
        }
    }

    fn uv_sphere(&mut self, radius: f32, segments: u32, rings: u32) {
        let at = |s: u32, r: u32| {
            let theta = PI * r as f32 / rings as f32;
            let phi = TAU * s as f32 / segments as f32;
            [
                radius * theta.sin() * phi.sin(),
                radius * theta.cos(),
                radius * theta.sin() * phi.cos(),
            ]
        };
        let uv = |s: u32, r: u32| [s as f32 / segments as f32, r as f32 / rings as f32];
        for r in 0..rings {
            for s in 0..segments {
                let corners = [(s, r), (s, r + 1), (s + 1, r + 1), (s + 1, r)];
                let points = corners.map(|(a, b)| self.point(at(a % segments, b)));
                self.face(&points, &corners.map(|(a, b)| uv(a, b)));
            }
        }
    }

    fn ico_sphere(&mut self, radius: f32, subdivisions: u32) {
        let t = (1.0 + 5f32.sqrt()) / 2.0;
        let mut vertices: Vec<[f32; 3]> = [
            [-1.0, t, 0.0],
            [1.0, t, 0.0],
            [-1.0, -t, 0.0],
            [1.0, -t, 0.0],
            [0.0, -1.0, t],
            [0.0, 1.0, t],
            [0.0, -1.0, -t],
            [0.0, 1.0, -t],
            [t, 0.0, -1.0],
            [t, 0.0, 1.0],
            [-t, 0.0, -1.0],
            [-t, 0.0, 1.0],
        ]
        .map(normalize)
        .to_vec();
        let mut triangles: Vec<[usize; 3]> = vec![
            [0, 11, 5],
            [0, 5, 1],
            [0, 1, 7],
            [0, 7, 10],
            [0, 10, 11],
            [1, 5, 9],
            [5, 11, 4],
            [11, 10, 2],
            [10, 7, 6],
            [7, 1, 8],
            [3, 9, 4],
            [3, 4, 2],
            [3, 2, 6],
            [3, 6, 8],
            [3, 8, 9],
            [4, 9, 5],
            [2, 4, 11],
            [6, 2, 10],
            [8, 6, 7],
            [9, 8, 1],
        ];
        for _ in 0..subdivisions {
            let mut middle: HashMap<(usize, usize), usize> = HashMap::new();
            let mut split = |a: usize, b: usize, vertices: &mut Vec<[f32; 3]>| {
                *middle.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let (p, q) = (vertices[a], vertices[b]);
                    vertices.push(normalize([0, 1, 2].map(|k| (p[k] + q[k]) / 2.0)));
                    vertices.len() - 1
                })
            };
            let mut next = Vec::with_capacity(triangles.len() * 4);
            for [a, b, c] in triangles {
                let ab = split(a, b, &mut vertices);
                let bc = split(b, c, &mut vertices);
                let ca = split(c, a, &mut vertices);
                next.extend([[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]);
            }
            triangles = next;
        }
        for triangle in triangles {
            let positions = triangle.map(|i| vertices[i].map(|v| v * radius));
            // Spherical UVs, with a triangle crossing the seam kept on one side of it.
            let mut uvs = triangle.map(|i| {
                let [x, y, z] = vertices[i];
                [0.5 + x.atan2(z) / TAU, 0.5 - y.asin() / PI]
            });
            let max_u = uvs.iter().map(|uv| uv[0]).fold(0.0, f32::max);
            for uv in &mut uvs {
                if max_u - uv[0] > 0.5 {
                    uv[0] += 1.0;
                }
            }
            let points = positions.map(|p| self.point(p));
            self.face(&points, &uvs);
        }
    }

    fn cylinder(&mut self, bottom: f32, top: f32, depth: f32, segments: u32) {
        let h = depth / 2.0;
        let ring = |radius: f32, y: f32, s: u32| {
            let phi = TAU * s as f32 / segments as f32;
            [radius * phi.sin(), y, radius * phi.cos()]
        };
        // The side, in the UV square's upper half.
        for s in 0..segments {
            let corners = [
                (s, -h, bottom),
                (s + 1, -h, bottom),
                (s + 1, h, top),
                (s, h, top),
            ];
            let points = corners.map(|(a, y, r)| self.point(ring(r, y, a % segments)));
            let uvs = corners
                .map(|(a, y, _)| [a as f32 / segments as f32, if y > 0.0 { 0.0 } else { 0.5 }]);
            self.face(&points, &uvs);
        }
        // The caps as n-gons, in the lower half: bottom left, top right.
        let cap = |s: u32, centre: f32| {
            let phi = TAU * s as f32 / segments as f32;
            [centre + 0.24 * phi.sin(), 0.75 - 0.24 * phi.cos()]
        };
        if top > 0.0 {
            let points: Vec<u32> = (0..segments).map(|s| self.point(ring(top, h, s))).collect();
            let uvs: Vec<[f32; 2]> = (0..segments).map(|s| cap(s, 0.75)).collect();
            self.face(&points, &uvs);
            for s in 0..segments {
                self.sharp
                    .push((points[s as usize], points[((s + 1) % segments) as usize]));
            }
        }
        if bottom > 0.0 {
            let points: Vec<u32> = (0..segments)
                .rev()
                .map(|s| self.point(ring(bottom, -h, s)))
                .collect();
            let uvs: Vec<[f32; 2]> = (0..segments).rev().map(|s| cap(s, 0.25)).collect();
            self.face(&points, &uvs);
            for s in 0..segments as usize {
                self.sharp
                    .push((points[s], points[(s + 1) % segments as usize]));
            }
        }
    }

    fn torus(&mut self, major: f32, minor: f32, major_segments: u32, minor_segments: u32) {
        let at = |i: u32, j: u32| {
            let u = TAU * i as f32 / major_segments as f32;
            let v = TAU * j as f32 / minor_segments as f32;
            let r = major + minor * v.cos();
            [r * u.sin(), minor * v.sin(), r * u.cos()]
        };
        let uv = |i: u32, j: u32| {
            [
                i as f32 / major_segments as f32,
                j as f32 / minor_segments as f32,
            ]
        };
        for i in 0..major_segments {
            for j in 0..minor_segments {
                let corners = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
                let points =
                    corners.map(|(a, b)| self.point(at(a % major_segments, b % minor_segments)));
                self.face(&points, &corners.map(|(a, b)| uv(a, b)));
            }
        }
    }

    fn finish(mut self) -> PolygonMesh {
        let float = |kind| Encoding {
            component: ComponentType::F32,
            normalized: false,
            kind,
        };
        let normal = self.mesh.add_attribute(
            "NORMAL",
            Domain::Corner,
            None,
            float(ElementKind::Vec3),
            AttributeValues::F32(Chunked::new(3)),
        );
        let texcoord = self.mesh.add_attribute(
            "TEXCOORD_0",
            Domain::Corner,
            None,
            float(ElementKind::Vec2),
            AttributeValues::F32(Chunked::new(2)),
        );
        let _ = normal;
        if let AttributeValues::F32(values) = &mut self.mesh.attribute_at_mut(texcoord).values {
            for &(corner, uv) in &self.uvs {
                values.set(corner, &uv);
            }
        }
        for &(a, b) in &self.sharp {
            if let Some(edge) = self.mesh.edge_between(a, b)
                && self.mesh.edge_corners(edge).count() == 2
            {
                // Only where two sides meet at an angle: a plane's border stays as it is.
                let faces: Vec<u32> = self
                    .mesh
                    .edge_corners(edge)
                    .map(|c| self.mesh.corner_face(c))
                    .collect();
                let (n0, n1) = (
                    self.mesh.face_normal(faces[0]),
                    self.mesh.face_normal(faces[1]),
                );
                if n0.dot(n1) < 0.999 {
                    self.mesh.set_sharp(edge, true);
                }
            }
        }
        let points: Vec<u32> = self.mesh.points().collect();
        self.mesh.recompute_normals(&points);
        self.mesh
    }
}

/// Adds `source`'s geometry to `target`, moved by `transform` (a column-major 4×4 matrix applied
/// to positions; normals turn with it), its faces in material slot `slot`. Attributes `target`
/// has take `source`'s values of the same name; `target` gains none. Returns the new points and
/// faces.
pub fn append(
    target: &mut PolygonMesh,
    source: &PolygonMesh,
    transform: &glam::Mat4,
    slot: u32,
) -> (Vec<u32>, Vec<u32>) {
    let normal_matrix = glam::Mat3::from_mat4(*transform).inverse().transpose();
    let mut points: HashMap<u32, u32> = HashMap::new();
    for p in source.points() {
        let at = transform.transform_point3(glam::Vec3::from(source.position(p)));
        points.insert(p, target.add_point(at.to_array()));
    }
    let shared: Vec<(usize, usize)> = target
        .attributes()
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            let j = source
                .attributes()
                .iter()
                .position(|b| b.name == a.name && b.target == a.target && b.domain == a.domain)?;
            Some((i, j))
        })
        .collect();
    for &(i, j) in &shared {
        if target.attributes()[i].domain == Domain::Point {
            for (&from, &to) in &points {
                let values = source.attributes()[j].values.get_f64(from);
                target.attribute_at_mut(i).values.set_f64(to, &values);
            }
        }
    }
    let mut faces = Vec::new();
    for face in source.faces() {
        let ids: Vec<u32> = source.face_points(face).map(|p| points[&p]).collect();
        let made = target.add_face(&ids, slot);
        let corners: Vec<(u32, u32)> = source
            .face_corners(face)
            .zip(target.face_corners(made))
            .collect();
        for &(i, j) in &shared {
            if target.attributes()[i].domain != Domain::Corner {
                continue;
            }
            let normal = target.attributes()[i].name == "NORMAL";
            for &(from, to) in &corners {
                let mut values = source.attributes()[j].values.get_f64(from);
                if normal && values.len() == 3 {
                    let n = (normal_matrix
                        * glam::Vec3::new(values[0] as f32, values[1] as f32, values[2] as f32))
                    .normalize_or_zero();
                    values = n.to_array().iter().map(|&v| f64::from(v)).collect();
                }
                target.attribute_at_mut(i).values.set_f64(to, &values);
            }
        }
        faces.push(made);
    }
    for edge in source.edges() {
        if source.is_sharp(edge) {
            let [a, b] = source.edge_points(edge);
            if let Some(e) = target.edge_between(points[&a], points[&b]) {
                target.set_sharp(e, true);
            }
        }
    }
    let mut new_points: Vec<u32> = points.into_values().collect();
    new_points.sort_unstable();
    (new_points, faces)
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|c| c / length)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shapes() -> Vec<Shape> {
        vec![
            Shape::Plane { size: 2.0, cuts: 3 },
            Shape::Cube { size: 2.0, cuts: 1 },
            Shape::Cube { size: 2.0, cuts: 3 },
            Shape::UvSphere {
                radius: 1.0,
                segments: 16,
                rings: 8,
            },
            Shape::IcoSphere {
                radius: 1.0,
                subdivisions: 2,
            },
            Shape::Cylinder {
                radius_bottom: 1.0,
                radius_top: 1.0,
                depth: 2.0,
                segments: 12,
            },
            Shape::Cylinder {
                radius_bottom: 1.0,
                radius_top: 0.0,
                depth: 2.0,
                segments: 12,
            },
            Shape::Torus {
                major_radius: 1.0,
                minor_radius: 0.25,
                major_segments: 24,
                minor_segments: 8,
            },
        ]
    }

    #[test]
    fn shapes_are_valid_and_closed_where_solid() {
        for shape in shapes() {
            let mesh = shape.build();
            mesh.validate().unwrap_or_else(|e| panic!("{shape:?}: {e}"));
            // Solids have every edge between two faces.
            if !matches!(shape, Shape::Plane { .. }) {
                for edge in mesh.edges() {
                    assert_eq!(mesh.edge_corners(edge).count(), 2, "{shape:?}: open edge");
                }
                // Euler characteristic: 2 for a sphere's topology, 0 for a torus'.
                let chi =
                    mesh.point_count() as i64 - mesh.edge_count() as i64 + mesh.face_count() as i64;
                let expected = if matches!(shape, Shape::Torus { .. }) {
                    0
                } else {
                    2
                };
                assert_eq!(chi, expected, "{shape:?}");
            }
        }
    }

    #[test]
    fn normals_point_outwards() {
        for shape in shapes() {
            let mesh = shape.build();
            let normals = mesh.attribute("NORMAL").unwrap();
            for face in mesh.faces() {
                let n = mesh.face_normal(face);
                let centre = mesh
                    .face_points(face)
                    .map(|p| glam::Vec3::from(mesh.position(p)))
                    .sum::<glam::Vec3>()
                    / mesh.face_len(face) as f32;
                let outward = match shape {
                    Shape::Plane { .. } => glam::Vec3::Y,
                    Shape::Torus { major_radius, .. } => {
                        let ring =
                            glam::Vec3::new(centre.x, 0.0, centre.z).normalize() * major_radius;
                        centre - ring
                    }
                    Shape::Cylinder { .. } if n.y.abs() > 0.99 => glam::Vec3::Y * centre.y,
                    Shape::Cylinder { .. } => glam::Vec3::new(centre.x, 0.0, centre.z),
                    _ => centre,
                };
                assert!(n.dot(outward) > 0.0, "{shape:?}: face {face} faces in");
                for corner in mesh.face_corners(face) {
                    let v = normals.values.get_f64(corner);
                    let v = glam::Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32);
                    assert!(v.dot(n) > 0.2, "{shape:?}: corner normal off the face");
                }
            }
        }
        // A cube's corners are flat shaded: each corner's normal is its face's.
        let cube = Shape::Cube { size: 1.0, cuts: 1 }.build();
        let normals = cube.attribute("NORMAL").unwrap();
        for face in cube.faces() {
            let n = cube.face_normal(face);
            for corner in cube.face_corners(face) {
                let v = normals.values.get_f64(corner);
                assert!((v[0] as f32 - n.x).abs() < 1e-5 && (v[1] as f32 - n.y).abs() < 1e-5);
            }
        }
    }
}
