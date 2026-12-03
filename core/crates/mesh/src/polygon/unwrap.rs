//! Generating a UV set from the geometry (ADR-0040).
//!
//! - [`smart_project`] cuts the mesh into charts of faces that face roughly the same way, projects
//!   each chart flat along its direction, and packs the charts into the unit square without
//!   overlaps, all at one scale (like Blender's Smart UV Project).
//! - [`cube_project`] projects each face along the axis it faces most, in metres over `size`, and
//!   doesn't pack: for tiling textures (like Blender's Cube Projection).
//!
//! UVs are seen from outside the face: `u` to the right and `v` down, as glTF's image space
//! has it, so an image isn't mirrored. Upright faces keep +Y up.

use std::collections::HashMap;

use super::PolygonMesh;
use super::uv::shelf_pack;

type V3 = [f32; 3];

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(a: V3) -> f32 {
    dot(a, a).sqrt()
}

fn normalized(a: V3) -> Option<V3> {
    let l = length(a);
    (l > 1e-12 && l.is_finite()).then(|| [a[0] / l, a[1] / l, a[2] / l])
}

/// A face's unit normal (Newell's method, so n-gons that aren't flat work too) and its area.
/// Degenerate faces face +Y with no area.
fn normal_and_area(mesh: &PolygonMesh, face: u32) -> (V3, f32) {
    let points: Vec<V3> = mesh.face_points(face).map(|p| mesh.position(p)).collect();
    let mut n = [0.0f32; 3];
    for (i, &a) in points.iter().enumerate() {
        let b = points[(i + 1) % points.len()];
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let area = length(n) * 0.5;
    (normalized(n).unwrap_or([0.0, 1.0, 0.0]), area)
}

/// The right and up directions of a plane seen along `-direction` (from outside): up is +Y
/// projected onto the plane, or -Z for planes facing up or down.
fn basis(direction: V3) -> (V3, V3) {
    let forward = if direction[1].abs() < 0.999 {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, -direction[1].signum()]
    };
    let right = normalized(cross(forward, direction)).unwrap_or([1.0, 0.0, 0.0]);
    let up = cross(direction, right);
    (right, up)
}

/// A point projected onto the plane: right, and up as `-v` (glTF's `v` points down).
fn project(point: V3, (right, up): (V3, V3)) -> [f32; 2] {
    [dot(point, right), -dot(point, up)]
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// The convex hull of `points` (Andrew's monotone chain), counter-clockwise.
fn hull(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    sorted.dedup();
    if sorted.len() < 3 {
        return sorted;
    }
    let turn = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut out: Vec<[f32; 2]> = Vec::with_capacity(sorted.len() * 2);
    for pass in [false, true] {
        let start = out.len();
        let ordered: Box<dyn Iterator<Item = &[f32; 2]>> = if pass {
            Box::new(sorted.iter().rev())
        } else {
            Box::new(sorted.iter())
        };
        for &p in ordered {
            while out.len() >= start + 2 && turn(out[out.len() - 2], out[out.len() - 1], p) <= 0.0 {
                out.pop();
            }
            out.push(p);
        }
        out.pop();
    }
    out
}

fn rotate([u, v]: [f32; 2], (cos, sin): (f32, f32)) -> [f32; 2] {
    [u * cos - v * sin, u * sin + v * cos]
}

fn bounds(points: impl IntoIterator<Item = [f32; 2]>) -> ([f32; 2], [f32; 2]) {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for p in points {
        for k in 0..2 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    (min, max)
}

/// The rotation (cosine, sine) that gives `points` the smallest bounding box, among those
/// lining a hull edge up with an axis. Unturned unless turning saves more than 1%, so upright
/// charts stay upright.
fn best_rotation(points: &[[f32; 2]]) -> (f32, f32) {
    let area = |r: (f32, f32)| {
        let (min, max) = bounds(points.iter().map(|&p| rotate(p, r)));
        (max[0] - min[0]) * (max[1] - min[1])
    };
    let mut best = ((1.0, 0.0), area((1.0, 0.0)));
    let hull = hull(points);
    for (i, &a) in hull.iter().enumerate() {
        let b = hull[(i + 1) % hull.len()];
        let (du, dv) = (b[0] - a[0], b[1] - a[1]);
        let l = (du * du + dv * dv).sqrt();
        if l <= 1e-12 {
            continue;
        }
        // Turning by minus the edge's angle lays it along u.
        let r = (du / l, -dv / l);
        let candidate = area(r);
        if candidate < best.1 * 0.99 {
            best = (r, candidate);
        }
    }
    best.0
}

/// Smart UV Project: every live face's corners get a UV in the unit square.
///
/// Faces are grouped by direction: taking faces largest first, a face whose normal is more than
/// `angle_limit` (radians) from every direction so far starts a new one; each direction then
/// moves to its faces' area-weighted mean normal, twice. Each face goes to the direction closest
/// to its normal, and edge-connected faces with the same direction make a chart. Charts are
/// projected along their direction (so lengths keep their proportions everywhere), turned to
/// their smallest bounding box, and packed `margin` apart.
pub fn smart_project(mesh: &PolygonMesh, angle_limit: f32, margin: f32) -> HashMap<u32, [f32; 2]> {
    let faces: Vec<u32> = mesh.faces().collect();
    if faces.is_empty() {
        return HashMap::new();
    }
    let index: HashMap<u32, usize> = faces.iter().enumerate().map(|(i, &f)| (f, i)).collect();
    let shape: Vec<(V3, f32)> = faces.iter().map(|&f| normal_and_area(mesh, f)).collect();

    // Directions, seeded from the largest faces.
    let cos_limit = angle_limit.clamp(0.0, std::f32::consts::PI).cos();
    let mut order: Vec<usize> = (0..faces.len()).collect();
    order.sort_by(|&a, &b| shape[b].1.total_cmp(&shape[a].1).then(a.cmp(&b)));
    let mut directions: Vec<V3> = Vec::new();
    for &i in &order {
        let n = shape[i].0;
        if directions.iter().all(|&d| dot(d, n) < cos_limit) {
            directions.push(n);
        }
    }
    let closest = |directions: &[V3], n: V3| -> usize {
        let mut best = 0;
        for (k, &d) in directions.iter().enumerate() {
            if dot(d, n) > dot(directions[best], n) {
                best = k;
            }
        }
        best
    };
    for _ in 0..2 {
        let mut sums = vec![[0.0f32; 3]; directions.len()];
        for &(n, area) in &shape {
            let k = closest(&directions, n);
            for c in 0..3 {
                sums[k][c] += n[c] * area.max(1e-12);
            }
        }
        for (d, sum) in directions.iter_mut().zip(sums) {
            if let Some(mean) = normalized(sum) {
                *d = mean;
            }
        }
    }
    let assigned: Vec<usize> = shape
        .iter()
        .map(|&(n, _)| closest(&directions, n))
        .collect();

    // Charts: faces joined across edges, both with the same direction.
    let mut parent: Vec<usize> = (0..faces.len()).collect();
    for (i, &face) in faces.iter().enumerate() {
        for corner in mesh.face_corners(face) {
            let mut other = mesh.corner_radial_next(corner);
            while other != corner {
                let j = index[&mesh.corner_face(other)];
                if assigned[j] == assigned[i] {
                    let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                    parent[a.max(b)] = a.min(b);
                }
                other = mesh.corner_radial_next(other);
            }
        }
    }
    let mut charts: Vec<Vec<usize>> = Vec::new();
    let mut chart_of: HashMap<usize, usize> = HashMap::new();
    for i in 0..faces.len() {
        let root = find(&mut parent, i);
        let k = *chart_of.entry(root).or_insert_with(|| {
            charts.push(Vec::new());
            charts.len() - 1
        });
        charts[k].push(i);
    }

    // Each chart flat, turned, and moved to the origin.
    let mut flat: Vec<Vec<(u32, [f32; 2])>> = Vec::with_capacity(charts.len());
    let mut sizes: Vec<[f32; 2]> = Vec::with_capacity(charts.len());
    for chart in &charts {
        let frame = basis(directions[assigned[chart[0]]]);
        let mut corners: Vec<(u32, [f32; 2])> = chart
            .iter()
            .flat_map(|&i| mesh.face_corners(faces[i]).collect::<Vec<_>>())
            .map(|c| (c, project(mesh.position(mesh.corner_point(c)), frame)))
            .collect();
        let points: Vec<[f32; 2]> = corners.iter().map(|&(_, uv)| uv).collect();
        let turn = best_rotation(&points);
        for (_, uv) in &mut corners {
            *uv = rotate(*uv, turn);
        }
        let (min, max) = bounds(corners.iter().map(|&(_, uv)| uv));
        for (_, uv) in &mut corners {
            *uv = [uv[0] - min[0], uv[1] - min[1]];
        }
        sizes.push([max[0] - min[0], max[1] - min[1]]);
        flat.push(corners);
    }

    let (scale, at) = shelf_pack(&sizes, margin);
    let mut out = HashMap::new();
    for (corners, to) in flat.into_iter().zip(at) {
        for (corner, [u, v]) in corners {
            out.insert(corner, [u * scale + to[0], v * scale + to[1]]);
        }
    }
    out
}

/// Cube Projection: each live face's corners get a UV from projecting along the axis (±X, ±Y,
/// ±Z) its normal is closest to, `size` metres to one UV unit. Not packed: faces overlap, and a
/// tiling texture repeats every `size` metres.
pub fn cube_project(mesh: &PolygonMesh, size: f32) -> HashMap<u32, [f32; 2]> {
    let size = if size.is_finite() && size > 0.0 {
        size
    } else {
        1.0
    };
    let mut out = HashMap::new();
    for face in mesh.faces() {
        let (n, _) = normal_and_area(mesh, face);
        let axis = (0..3)
            .max_by(|&a, &b| n[a].abs().total_cmp(&n[b].abs()))
            .expect("three axes");
        let mut direction = [0.0; 3];
        direction[axis] = if n[axis] < 0.0 { -1.0 } else { 1.0 };
        let frame = basis(direction);
        for corner in mesh.face_corners(face) {
            let [u, v] = project(mesh.position(mesh.corner_point(corner)), frame);
            out.insert(corner, [u / size, v / size]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::polygon::shapes::Shape;

    fn chart_count(mesh: &PolygonMesh, uvs: &HashMap<u32, [f32; 2]>) -> usize {
        let mut mesh = mesh.clone();
        crate::polygon::uv::add_set(&mut mesh, "TEXCOORD_9", |c| uvs[&c]);
        crate::polygon::uv::islands(&mesh, "TEXCOORD_9").len()
    }

    fn face_area(mesh: &PolygonMesh, uvs: &HashMap<u32, [f32; 2]>, face: u32) -> f32 {
        let p: Vec<[f32; 2]> = mesh.face_corners(face).map(|c| uvs[&c]).collect();
        let mut twice = 0.0;
        for i in 0..p.len() {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            twice += a[0] * b[1] - b[0] * a[1];
        }
        twice * 0.5
    }

    #[test]
    fn a_cube_unwraps_to_six_equal_unmirrored_squares_in_the_unit_square() {
        let mesh = Shape::Cube { size: 2.0, cuts: 1 }.build();
        let uvs = smart_project(&mesh, 66f32.to_radians(), 0.01);
        assert_eq!(uvs.len(), mesh.corner_count() as usize);
        assert_eq!(chart_count(&mesh, &uvs), 6);
        assert!(uvs.values().flatten().all(|&x| (0.0..=1.0).contains(&x)));
        let areas: Vec<f32> = mesh.faces().map(|f| face_area(&mesh, &uvs, f)).collect();
        // Seen in glTF's image space (v down), a face's corners turn the other way round than
        // in 3D, so every face has the same sign: none is mirrored.
        assert!(areas.iter().all(|&a| a < 0.0), "{areas:?}");
        for &a in &areas {
            assert!((a - areas[0]).abs() < 1e-4, "{areas:?}");
        }
    }

    #[test]
    fn charts_never_overlap() {
        let mesh = Shape::Torus {
            major_radius: 1.0,
            minor_radius: 0.3,
            major_segments: 24,
            minor_segments: 12,
        }
        .build();
        let uvs = smart_project(&mesh, 66f32.to_radians(), 0.005);
        assert!(uvs.values().flatten().all(|&x| (0.0..=1.0).contains(&x)));
        // Charts' boxes are apart (they're packed by box).
        let mut with = mesh.clone();
        crate::polygon::uv::add_set(&mut with, "TEXCOORD_9", |c| uvs[&c]);
        let attribute = with.attribute("TEXCOORD_9").unwrap();
        let boxes: Vec<_> = crate::polygon::uv::islands(&with, "TEXCOORD_9")
            .iter()
            .map(|faces| crate::polygon::uv::bounds(&with, attribute, faces))
            .collect();
        assert!(boxes.len() > 6);
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let apart = a.1[0] <= b.0[0] + 1e-5
                    || b.1[0] <= a.0[0] + 1e-5
                    || a.1[1] <= b.0[1] + 1e-5
                    || b.1[1] <= a.0[1] + 1e-5;
                assert!(apart, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_wider_angle_makes_fewer_charts() {
        let mesh = Shape::UvSphere {
            radius: 1.0,
            segments: 16,
            rings: 8,
        }
        .build();
        let narrow = chart_count(&mesh, &smart_project(&mesh, 30f32.to_radians(), 0.0));
        let wide = chart_count(&mesh, &smart_project(&mesh, 80f32.to_radians(), 0.0));
        assert!(wide < narrow, "{wide} {narrow}");
    }

    #[test]
    fn cube_projection_is_in_metres_and_upright() {
        let mesh = Shape::Cube { size: 2.0, cuts: 1 }.build();
        let uvs = cube_project(&mesh, 0.5);
        for face in mesh.faces() {
            let (n, _) = normal_and_area(&mesh, face);
            let p: Vec<[f32; 2]> = mesh.face_corners(face).map(|c| uvs[&c]).collect();
            let (min, max) = bounds(p.iter().copied());
            // A 2 m side over 0.5 m per unit.
            assert!((max[0] - min[0] - 4.0).abs() < 1e-5 && (max[1] - min[1] - 4.0).abs() < 1e-5);
            if n[1].abs() < 0.5 {
                // A side: higher corners have smaller v.
                let corners: Vec<u32> = mesh.face_corners(face).collect();
                let top = corners
                    .iter()
                    .max_by(|&&a, &&b| {
                        let y = |c: u32| mesh.position(mesh.corner_point(c))[1];
                        y(a).total_cmp(&y(b))
                    })
                    .unwrap();
                assert_eq!(uvs[top][1], min[1]);
            }
        }
    }
}
