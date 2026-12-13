//! Promotion: building a polygon form from glTF triangle primitives.
//!
//! - Vertices **weld** into one point when their position, skin data (`JOINTS_n`, `WEIGHTS_n`) and
//!   morph target deltas are all equal. Those attributes live on points.
//! - Every other attribute (UVs, colours, normals, custom ones) lives on **corners**, so a seam is
//!   simply two faces whose corners at a point differ. `TANGENT` is dropped (ADR-0013).
//! - Edges where `NORMAL`s split are marked **sharp**.
//! - Pairs of triangles become **quads** where that loses nothing: the shared edge isn't sharp,
//!   both use the same slot, corner attributes match across it, the quad is convex and not bent by
//!   more than [`MAX_QUAD_BEND`], and deriving splits the quad along that same edge again.
//!   Squarest quads are formed first.
//! - Degenerate triangles (two corners on one point) are dropped.

use std::collections::HashMap;

use glam::Vec3;

use super::derive::{quad_splits_02, vec3};
use super::{AttributeValues, Chunked, Domain, PolygonMesh, canonical_bits};
use crate::primitive::{AttributeData, Attributes, PrimitiveMode, Values};

/// The largest angle between a quad's two triangles, in degrees, for promotion to pair them.
pub const MAX_QUAD_BEND: f32 = 30.0;

/// One glTF primitive to promote, with the material slot its faces get.
pub struct PromoteInput<'a> {
    pub mode: PrimitiveMode,
    pub attributes: &'a Attributes,
    pub indices: Option<&'a AttributeData>,
    pub targets: &'a [Attributes],
    pub slot: u32,
}

/// Point-domain attributes: the ones that decide welding.
fn on_points(name: &str) -> bool {
    name.starts_with("JOINTS_") || name.starts_with("WEIGHTS_")
}

/// Where a column's values come from: (primitive, data), or nothing for primitives that lack it.
struct Plan {
    name: String,
    domain: Domain,
    target: Option<u32>,
    index: usize,
    /// Per input primitive.
    sources: Vec<Option<std::sync::Arc<AttributeData>>>,
    fallback: f64,
    width: usize,
}

/// Builds a polygon form from `primitives`. Primitives that aren't triangles, strips or fans are
/// skipped (the caller keeps them as they are), as are ones without positions.
pub fn promote(primitives: &[PromoteInput]) -> PolygonMesh {
    let mut mesh = PolygonMesh::new();
    let usable = |p: &PromoteInput| {
        matches!(
            p.mode,
            PrimitiveMode::Triangles | PrimitiveMode::TriangleStrip | PrimitiveMode::TriangleFan
        ) && p.attributes.iter().any(|(n, _)| n == "POSITION")
    };

    // Columns: every attribute any primitive has (but POSITION and TANGENT), then morph deltas.
    let mut plans: Vec<Plan> = Vec::new();
    let add_plan = |mesh: &mut PolygonMesh,
                    plans: &mut Vec<Plan>,
                    name: &str,
                    target: Option<u32>,
                    data: &AttributeData| {
        let domain = if target.is_some() || on_points(name) {
            Domain::Point
        } else {
            Domain::Corner
        };
        let width = data.encoding.kind.components();
        let values = match data.values {
            Values::F32(_) => AttributeValues::F32(Chunked::new(width)),
            Values::U32(_) => AttributeValues::U32(Chunked::new(width)),
            Values::I32(_) => AttributeValues::I32(Chunked::new(width)),
            // Meshes with 64-bit values aren't promoted (`has_wide_values`); as floats otherwise.
            Values::F64(_) | Values::I64(_) | Values::U64(_) => {
                AttributeValues::F32(Chunked::new(width))
            }
        };
        let index = mesh.add_attribute(name, domain, target, data.encoding, values);
        plans.push(Plan {
            name: name.to_owned(),
            domain,
            target,
            index,
            sources: vec![None; primitives.len()],
            // A missing COLOR_n means white; anything else defaults to zero.
            fallback: if name.starts_with("COLOR_") { 1.0 } else { 0.0 },
            width,
        });
    };
    for p in primitives.iter().filter(|p| usable(p)) {
        let sets = std::iter::once((None, p.attributes)).chain(
            p.targets
                .iter()
                .enumerate()
                .map(|(t, a)| (Some(t as u32), a)),
        );
        for (target, attributes) in sets {
            for (name, data) in attributes {
                if (target.is_none() && name == "POSITION") || name == "TANGENT" {
                    continue;
                }
                if !plans
                    .iter()
                    .any(|plan| plan.name == *name && plan.target == target)
                {
                    add_plan(&mut mesh, &mut plans, name, target, data);
                }
            }
        }
    }
    for (pi, p) in primitives.iter().enumerate() {
        for plan in &mut plans {
            let set = match plan.target {
                None => Some(p.attributes),
                Some(t) => p.targets.get(t as usize),
            };
            plan.sources[pi] = set
                .and_then(|a| a.iter().find(|(n, _)| *n == plan.name))
                .map(|(_, d)| d.clone());
        }
    }

    let value = |plan: &Plan, pi: usize, vertex: usize, out: &mut Vec<f64>| {
        out.clear();
        match &plan.sources[pi] {
            Some(data) if vertex < data.count() => {
                let w = data.encoding.kind.components();
                out.extend((0..plan.width).map(|i| {
                    if i < w {
                        data.values.get(vertex * w + i)
                    } else {
                        plan.fallback
                    }
                }));
            }
            _ => out.extend(std::iter::repeat_n(plan.fallback, plan.width)),
        }
    };

    // Weld and build faces.
    let mut welded: HashMap<Vec<u64>, u32> = HashMap::new();
    let mut scratch = Vec::new();
    for (pi, p) in primitives.iter().enumerate() {
        if !usable(p) {
            continue;
        }
        let positions = &p
            .attributes
            .iter()
            .find(|(n, _)| n == "POSITION")
            .unwrap()
            .1;
        let count = positions.count();
        let position = |v: usize| [0, 1, 2].map(|i| positions.values.get(v * 3 + i) as f32);
        let source: Vec<u32> = match p.indices {
            Some(indices) => (0..indices.values.len())
                .map(|i| indices.values.get(i) as u32)
                .collect(),
            None => (0..count as u32).collect(),
        };
        let mut points = vec![u32::MAX; count];
        for [a, b, c] in triangles(p.mode, &source) {
            let mut corners = [0u32; 3];
            let mut skip = false;
            for (k, v) in [a, b, c].into_iter().enumerate() {
                let v = v as usize;
                if v >= count {
                    skip = true;
                    break;
                }
                if points[v] == u32::MAX {
                    let mut key: Vec<u64> = position(v)
                        .iter()
                        .map(|&x| u64::from(canonical_bits(x)))
                        .collect();
                    for plan in plans.iter().filter(|plan| plan.domain == Domain::Point) {
                        value(plan, pi, v, &mut scratch);
                        key.extend(scratch.iter().map(|x| x.to_bits()));
                    }
                    points[v] = *welded.entry(key).or_insert_with(|| {
                        let point = mesh.add_point(position(v));
                        for plan in plans.iter().filter(|plan| plan.domain == Domain::Point) {
                            value(plan, pi, v, &mut scratch);
                            mesh.attribute_at_mut(plan.index)
                                .values
                                .set_f64(point, &scratch);
                        }
                        point
                    });
                }
                corners[k] = points[v];
            }
            let [pa, pb, pc] = corners;
            if skip || pa == pb || pb == pc || pa == pc {
                continue;
            }
            let face = mesh.add_face(&corners, p.slot);
            let face_corners: Vec<u32> = mesh.face_corners(face).collect();
            for (corner, v) in face_corners.into_iter().zip([a, b, c]) {
                for plan in plans.iter().filter(|plan| plan.domain == Domain::Corner) {
                    value(plan, pi, v as usize, &mut scratch);
                    mesh.attribute_at_mut(plan.index)
                        .values
                        .set_f64(corner, &scratch);
                }
            }
        }
    }

    mark_normal_splits(&mut mesh);
    pair_quads(&mut mesh);
    mesh
}

/// The triangles of a triangle list, strip or fan over `source` vertex indices, wound as the
/// primitive winds them; none for other modes.
pub fn triangles(mode: PrimitiveMode, source: &[u32]) -> Vec<[u32; 3]> {
    let n = source.len();
    match mode {
        PrimitiveMode::Triangles => source.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect(),
        // Every other strip triangle swaps its first two vertices to keep the winding.
        PrimitiveMode::TriangleStrip => (0..n.saturating_sub(2))
            .map(|i| {
                if i % 2 == 0 {
                    [source[i], source[i + 1], source[i + 2]]
                } else {
                    [source[i + 1], source[i], source[i + 2]]
                }
            })
            .collect(),
        PrimitiveMode::TriangleFan => (1..n.saturating_sub(1))
            .map(|i| [source[0], source[i], source[i + 1]])
            .collect(),
        _ => Vec::new(),
    }
}

/// Marks edges sharp where the faces around them disagree on `NORMAL` at either end.
fn mark_normal_splits(mesh: &mut PolygonMesh) {
    let Some(normals) = mesh.attribute("NORMAL") else {
        return;
    };
    let mut sharp = Vec::new();
    let (mut first, mut other) = (Vec::new(), Vec::new());
    for edge in mesh.edges() {
        let [a, b] = mesh.edge_points(edge);
        let split = [a, b].into_iter().any(|point| {
            let mut corners = mesh.edge_corners(edge).map(|c| mesh.corner_at(c, point));
            let Some(c0) = corners.next() else {
                return false;
            };
            first.clear();
            normals.values.bits(c0, &mut first);
            corners.any(|c| {
                other.clear();
                normals.values.bits(c, &mut other);
                other != first
            })
        });
        if split {
            sharp.push(edge);
        }
    }
    for edge in sharp {
        mesh.set_sharp(edge, true);
    }
}

/// A candidate quad: two triangles across `edge`, with its points in winding order and the
/// corners their values come from.
struct Pair {
    edge: u32,
    faces: [u32; 2],
    points: [u32; 4],
    corners: [u32; 4],
    score: f32,
}

fn pair_quads(mesh: &mut PolygonMesh) {
    let mut pairs = Vec::new();
    let (mut x, mut y) = (Vec::new(), Vec::new());
    'edges: for edge in mesh.edges() {
        if mesh.is_sharp(edge) {
            continue;
        }
        let radial: Vec<u32> = mesh.edge_corners(edge).collect();
        let &[c1, c2] = radial.as_slice() else {
            continue;
        };
        let (f1, f2) = (mesh.corner_face(c1), mesh.corner_face(c2));
        if f1 == f2
            || mesh.face_len(f1) != 3
            || mesh.face_len(f2) != 3
            || mesh.face_slot(f1) != mesh.face_slot(f2)
        {
            continue;
        }
        // f1 runs a → b → p, and f2 must run b → a → q (consistent winding).
        let a = mesh.corner_point(c1);
        let n1 = mesh.corner_next(c1);
        let b = mesh.corner_point(n1);
        if mesh.corner_point(c2) != b {
            continue;
        }
        let p1 = mesh.corner_next(n1);
        let a2 = mesh.corner_next(c2);
        let q2 = mesh.corner_prev(c2);
        // Corner attributes must match across the shared edge at both ends.
        for (u, v) in [(c1, a2), (n1, c2)] {
            for attribute in mesh
                .attributes()
                .iter()
                .filter(|a| a.domain == Domain::Corner)
            {
                x.clear();
                y.clear();
                attribute.values.bits(u, &mut x);
                attribute.values.bits(v, &mut y);
                if x != y {
                    continue 'edges;
                }
            }
        }
        let points = [a, mesh.corner_point(q2), b, mesh.corner_point(p1)];
        let positions = points.map(|p| vec3(mesh.position(p)));
        let Some(score) = quad_score(positions) else {
            continue;
        };
        // Deriving must split the quad along a–b (corners 0 and 2) again.
        if !quad_splits_02(positions) {
            continue;
        }
        pairs.push(Pair {
            edge,
            faces: [f1, f2],
            points,
            corners: [c1, q2, n1, p1],
            score,
        });
    }

    pairs.sort_by(|p, q| p.score.total_cmp(&q.score));
    let mut used = std::collections::HashSet::new();
    let corner_attributes: Vec<usize> = (0..mesh.attributes().len())
        .filter(|&i| mesh.attributes()[i].domain == Domain::Corner)
        .collect();
    for pair in pairs {
        if used.contains(&pair.faces[0]) || used.contains(&pair.faces[1]) {
            continue;
        }
        used.extend(pair.faces);
        let slot = mesh.face_slot(pair.faces[0]);
        let values: Vec<Vec<Vec<f64>>> = corner_attributes
            .iter()
            .map(|&i| {
                pair.corners
                    .iter()
                    .map(|&c| mesh.attributes()[i].values.get_f64(c))
                    .collect()
            })
            .collect();
        mesh.remove_face(pair.faces[0]);
        mesh.remove_face(pair.faces[1]);
        mesh.remove_edge(pair.edge);
        let quad = mesh.add_face(&pair.points, slot);
        let corners: Vec<u32> = mesh.face_corners(quad).collect();
        for (k, &i) in corner_attributes.iter().enumerate() {
            for (corner, value) in corners.iter().zip(&values[k]) {
                mesh.attribute_at_mut(i).values.set_f64(*corner, value);
            }
        }
    }
}

/// How far a quad is from a rectangle (sum of its corners' deviation from 90°, in radians), or
/// `None` if it's concave, degenerate or bent too much to pair.
fn quad_score(p: [Vec3; 4]) -> Option<f32> {
    let n1 = (p[1] - p[0]).cross(p[2] - p[0]);
    let n2 = (p[2] - p[0]).cross(p[3] - p[0]);
    if n1.length_squared() == 0.0 || n2.length_squared() == 0.0 {
        return None;
    }
    if n1.angle_between(n2) > MAX_QUAD_BEND.to_radians() {
        return None;
    }
    let normal = n1 + n2;
    let mut score = 0.0;
    for i in 0..4 {
        let prev = p[(i + 3) % 4] - p[i];
        let next = p[(i + 1) % 4] - p[i];
        if next.cross(prev).dot(normal) <= 0.0 {
            return None;
        }
        score += (next.angle_between(prev) - std::f32::consts::FRAC_PI_2).abs();
    }
    Some(score)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::primitive::{ComponentType, ElementKind, Encoding};

    pub(crate) fn data(kind: ElementKind, values: Vec<f32>) -> Arc<AttributeData> {
        Arc::new(AttributeData {
            encoding: Encoding {
                component: ComponentType::F32,
                normalized: false,
                kind,
            },
            values: Values::F32(values),
        })
    }

    pub(crate) fn indices(values: Vec<u32>) -> AttributeData {
        AttributeData {
            encoding: Encoding {
                component: ComponentType::U16,
                normalized: false,
                kind: ElementKind::Scalar,
            },
            values: Values::U32(values),
        }
    }

    /// A 2×2 grid of unit squares on y = 0, as 8 triangles over 9 shared vertices, with UVs.
    pub(crate) fn grid() -> (Attributes, AttributeData) {
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        for z in 0..3 {
            for x in 0..3 {
                positions.extend([x as f32, 0.0, z as f32]);
                uvs.extend([x as f32 / 2.0, z as f32 / 2.0]);
            }
        }
        let mut idx = Vec::new();
        for z in 0..2 {
            for x in 0..2 {
                let i = z * 3 + x;
                // Counter-clockwise seen from +Y.
                idx.extend([i, i + 3, i + 4, i, i + 4, i + 1]);
            }
        }
        (
            vec![
                ("POSITION".into(), data(ElementKind::Vec3, positions)),
                ("TEXCOORD_0".into(), data(ElementKind::Vec2, uvs)),
            ],
            indices(idx),
        )
    }

    /// A unit cube with a separate vertex per face corner (24) and flat normals.
    pub(crate) fn split_cube() -> (Attributes, AttributeData) {
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut idx = Vec::new();
        for axis in 0..3 {
            for side in [0.0f32, 1.0] {
                let mut normal = [0.0f32; 3];
                normal[axis] = if side == 0.0 { -1.0 } else { 1.0 };
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let base = (positions.len() / 3) as u32;
                for (du, dv) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                    let mut p = [0.0f32; 3];
                    p[axis] = side;
                    p[u] = du;
                    p[v] = dv;
                    positions.extend(p);
                    normals.extend(normal);
                }
                let quad = if side == 1.0 {
                    [0, 1, 2, 0, 2, 3]
                } else {
                    [0, 2, 1, 0, 3, 2]
                };
                idx.extend(quad.map(|i| base + i));
            }
        }
        (
            vec![
                ("NORMAL".into(), data(ElementKind::Vec3, normals)),
                ("POSITION".into(), data(ElementKind::Vec3, positions)),
            ],
            indices(idx),
        )
    }

    pub(crate) fn promote_one(attributes: &Attributes, indices: &AttributeData) -> PolygonMesh {
        promote(&[PromoteInput {
            mode: PrimitiveMode::Triangles,
            attributes,
            indices: Some(indices),
            targets: &[],
            slot: 0,
        }])
    }

    #[test]
    fn a_triangulated_grid_becomes_four_quads() {
        let (attributes, indices) = grid();
        let mesh = promote_one(&attributes, &indices);
        mesh.validate().unwrap();
        assert_eq!(
            (mesh.point_count(), mesh.face_count(), mesh.edge_count()),
            (9, 4, 12)
        );
        assert!(mesh.faces().all(|f| mesh.face_len(f) == 4));
        let uv = mesh.attribute("TEXCOORD_0").unwrap();
        assert_eq!(uv.domain, Domain::Corner);
    }

    #[test]
    fn a_split_cube_welds_to_eight_points_with_sharp_edges() {
        let (attributes, indices) = split_cube();
        let mesh = promote_one(&attributes, &indices);
        mesh.validate().unwrap();
        assert_eq!(
            (mesh.point_count(), mesh.face_count(), mesh.edge_count()),
            (8, 6, 12)
        );
        assert!(
            mesh.edges().all(|e| mesh.is_sharp(e)),
            "normals split at every cube edge"
        );
    }

    #[test]
    fn positions_differing_only_in_the_sign_of_zero_weld() {
        // The grid, with its last triangle using a copy of vertex 0 at (-0.0, -0.0, -0.0): files
        // do this (AnisotropyStrengthTest's poles), and the copy is the same position.
        let positions = vec![
            0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, -0.0, -0.0, -0.0,
        ];
        let attributes = vec![("POSITION".into(), data(ElementKind::Vec3, positions))];
        let mesh = promote_one(&attributes, &indices(vec![0, 2, 3, 4, 3, 1]));
        mesh.validate().unwrap();
        // Vertex 4 welds to vertex 0, so the triangles share an edge and pair into a quad.
        assert_eq!(
            (mesh.point_count(), mesh.face_count(), mesh.edge_count()),
            (4, 1, 4)
        );
    }

    #[test]
    fn skin_data_keeps_points_apart_and_tangents_are_dropped() {
        let (mut attributes, indices) = grid();
        // Two vertices at the same position with different joints don't weld.
        let mut joints = vec![0.0f32; 9 * 4];
        joints[4 * 4] = 1.0;
        attributes.push(("JOINTS_0".into(), data(ElementKind::Vec4, joints)));
        attributes.push(("TANGENT".into(), data(ElementKind::Vec4, vec![0.0; 9 * 4])));
        let mesh = promote_one(&attributes, &indices);
        assert_eq!(mesh.attribute("JOINTS_0").unwrap().domain, Domain::Point);
        assert!(mesh.attribute("TANGENT").is_none());
        assert_eq!(mesh.point_count(), 9);
    }

    #[test]
    fn quads_are_only_paired_along_the_edge_derive_would_split_again() {
        // A long, thin rhombus split along its long diagonal stays two triangles.
        let positions = vec![0.0, 0.0, 0.0, 2.0, 0.0, -0.2, 4.0, 0.0, 0.0, 2.0, 0.0, 0.2];
        let attributes = vec![("POSITION".into(), data(ElementKind::Vec3, positions))];
        let long = promote_one(&attributes, &indices(vec![0, 2, 1, 0, 3, 2]));
        assert_eq!(long.face_count(), 2);
        let short = promote_one(&attributes, &indices(vec![1, 3, 2, 1, 0, 3]));
        assert_eq!(short.face_count(), 1);
    }
}
