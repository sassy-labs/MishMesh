//! Subdividing faces: each chosen face splits into quads, one per corner, through its edges'
//! midpoints and its centre. Smooth subdivision is Catmull–Clark: points move by its rules where
//! all their faces are chosen (and boundaries follow the boundary rules), so subdividing a whole
//! mesh rounds it. Unchosen faces next to chosen ones take the new edge points as extra corners,
//! so nothing cracks. UVs and other corner values interpolate linearly; skin weights follow the
//! nearest old point.

use std::collections::{HashMap, HashSet};

use super::PolygonMesh;
use super::rebuild::{Mix, Rebuild, merged, scaled};

impl PolygonMesh {
    /// Subdivides `faces` (all of them for `None`) once; smoothly with `smooth`. Returns the new
    /// mesh and the faces the chosen ones split into.
    pub fn subdivided(&self, faces: Option<&[u32]>, smooth: bool) -> (PolygonMesh, Vec<u32>) {
        let chosen: HashSet<u32> = match faces {
            Some(faces) => faces.iter().copied().filter(|&f| self.is_face(f)).collect(),
            None => self.faces().collect(),
        };
        let edge_faces =
            |e: u32| -> Vec<u32> { self.edge_corners(e).map(|c| self.corner_face(c)).collect() };
        let face_mix = |f: u32| -> Mix {
            let n = f64::from(self.face_len(f));
            self.face_points(f).map(|p| (p, 1.0 / n)).collect()
        };
        let split: HashSet<u32> = self
            .edges()
            .filter(|&e| edge_faces(e).iter().any(|f| chosen.contains(f)))
            .collect();

        // Where each new point comes from.
        let edge_mix = |e: u32| -> Mix {
            let [a, b] = self.edge_points(e);
            let faces = edge_faces(e);
            if smooth && faces.len() == 2 && faces.iter().all(|f| chosen.contains(f)) {
                let mut mix: Mix = vec![(a, 0.25), (b, 0.25)];
                for &f in &faces {
                    mix.extend(scaled(&face_mix(f), 0.25));
                }
                merged(mix)
            } else {
                vec![(a, 0.5), (b, 0.5)]
            }
        };
        let point_mix = |p: u32| -> Mix {
            if !smooth {
                return vec![(p, 1.0)];
            }
            let corners = self.point_corners(p);
            if corners.is_empty()
                || corners
                    .iter()
                    .any(|&c| !chosen.contains(&self.corner_face(c)))
            {
                return vec![(p, 1.0)];
            }
            let edges: Vec<u32> = self.point_edges(p).collect();
            let boundary: Vec<u32> = edges
                .iter()
                .copied()
                .filter(|&e| self.edge_corners(e).count() != 2)
                .collect();
            if !boundary.is_empty() {
                // The boundary rule, along the two boundary edges; corners stay put.
                if boundary.len() != 2 {
                    return vec![(p, 1.0)];
                }
                let mut mix: Mix = vec![(p, 0.75)];
                for e in boundary {
                    mix.push((self.other_point(e, p), 0.125));
                }
                return merged(mix);
            }
            let n = edges.len() as f64;
            let faces: Vec<u32> = corners.iter().map(|&c| self.corner_face(c)).collect();
            let mut mix: Mix = vec![(p, (n - 3.0) / n)];
            for &f in &faces {
                mix.extend(scaled(&face_mix(f), 1.0 / (faces.len() as f64 * n)));
            }
            for &e in &edges {
                let [a, b] = self.edge_points(e);
                mix.extend([(a, 1.0 / n / n), (b, 1.0 / n / n)]);
            }
            merged(mix)
        };

        let mut build = Rebuild::new(self);
        let points: HashMap<u32, u32> = self
            .points()
            .map(|p| (p, build.point(&point_mix(p))))
            .collect();
        let mut edge_points: Vec<(u32, u32)> = split.iter().map(|&e| (e, 0)).collect();
        edge_points.sort_unstable();
        let edge_points: HashMap<u32, u32> = edge_points
            .into_iter()
            .map(|(e, _)| (e, build.point(&edge_mix(e))))
            .collect();

        let mut faces: Vec<u32> = self.faces().collect();
        faces.sort_unstable();
        let mut made = Vec::new();
        for f in faces {
            let corners: Vec<u32> = self.face_corners(f).collect();
            let n = corners.len();
            let slot = self.face_slot(f);
            if chosen.contains(&f) {
                let centre = build.point(&face_mix(f));
                let all: Mix = corners.iter().map(|&c| (c, 1.0 / n as f64)).collect();
                for i in 0..n {
                    let (c, next, prev) =
                        (corners[i], corners[(i + 1) % n], corners[(i + n - 1) % n]);
                    let quad = [
                        points[&self.corner_point(c)],
                        edge_points[&self.corner_edge(c)],
                        centre,
                        edge_points[&self.corner_edge(prev)],
                    ];
                    let mixes = [
                        vec![(c, 1.0)],
                        vec![(c, 0.5), (next, 0.5)],
                        all.clone(),
                        vec![(prev, 0.5), (c, 0.5)],
                    ];
                    if let Some(face) = build.face(&quad, &mixes, slot) {
                        made.push(face);
                    }
                }
            } else {
                let mut ring = Vec::with_capacity(n * 2);
                let mut mixes = Vec::with_capacity(n * 2);
                for i in 0..n {
                    let (c, next) = (corners[i], corners[(i + 1) % n]);
                    ring.push(points[&self.corner_point(c)]);
                    mixes.push(vec![(c, 1.0)]);
                    if let Some(&mid) = edge_points.get(&self.corner_edge(c)) {
                        ring.push(mid);
                        mixes.push(vec![(c, 0.5), (next, 0.5)]);
                    }
                }
                build.face(&ring, &mixes, slot);
            }
        }
        // Sharp edges stay sharp (both halves of a split one) unless smoothing rounds them.
        if !smooth {
            for e in self.edges().filter(|&e| self.is_sharp(e)) {
                let [a, b] = self.edge_points(e);
                let (a, b) = (points[&a], points[&b]);
                let pairs = match edge_points.get(&e) {
                    Some(&mid) => vec![(a, mid), (mid, b)],
                    None => vec![(a, b)],
                };
                for (p, q) in pairs {
                    if let Some(edge) = build.mesh.edge_between(p, q) {
                        build.mesh.set_sharp(edge, true);
                    }
                }
            }
        }
        (build.finish(), made)
    }
}

#[cfg(test)]
mod tests {
    use crate::polygon::shapes::Shape;

    #[test]
    fn a_smoothed_cube_rounds_and_a_simple_one_stays_square() {
        let cube = Shape::Cube { size: 2.0, cuts: 1 }.build();
        let (simple, made) = cube.subdivided(None, false);
        simple.validate().unwrap();
        assert_eq!(simple.face_count(), 24);
        assert_eq!(made.len(), 24);
        let reach = |mesh: &super::PolygonMesh| {
            mesh.points()
                .map(|p| glam::Vec3::from(mesh.position(p)).length())
                .fold(0.0, f32::max)
        };
        assert!((reach(&simple) - 3f32.sqrt()).abs() < 1e-5);
        let (smooth, _) = cube.subdivided(None, true);
        let (smoother, _) = smooth.subdivided(None, true);
        smoother.validate().unwrap();
        assert_eq!(smoother.face_count(), 96);
        // Catmull–Clark pulls the corners in: towards a sphere.
        assert!(reach(&smoother) < 1.5, "{}", reach(&smoother));
        for p in smoother.points() {
            assert!(glam::Vec3::from(smoother.position(p)).length() > 0.8);
        }
    }

    #[test]
    fn subdividing_some_faces_keeps_the_rest_attached() {
        let plane = Shape::Plane { size: 2.0, cuts: 2 }.build();
        let first = plane.faces().next().unwrap();
        let (mesh, made) = plane.subdivided(Some(&[first]), false);
        mesh.validate().unwrap();
        assert_eq!(made.len(), 4);
        assert_eq!(mesh.face_count(), 3 + 4);
        // Its two neighbours each gained a corner, where the split edges' midpoints are.
        let lengths: Vec<u32> = mesh.faces().map(|f| mesh.face_len(f)).collect();
        assert_eq!(lengths.iter().filter(|&&n| n == 5).count(), 2);
        // UVs interpolate: every corner's UV stays within the unit square.
        let uv = mesh.attribute("TEXCOORD_0").unwrap();
        for f in mesh.faces() {
            for c in mesh.face_corners(f) {
                let v = uv.values.get_f64(c);
                assert!((0.0..=1.0).contains(&v[0]) && (0.0..=1.0).contains(&v[1]));
            }
        }
    }
}
