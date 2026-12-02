//! Bevelling edges with one segment (a chamfer). At each point of a bevelled edge, every face's
//! corner moves `width` along the face's edges there: along its unbevelled edge (a point shared
//! with the face across it), or into the face where both its edges are bevelled. Each bevelled
//! edge becomes a face between its two faces' moved corners, and where three or more of these meet
//! around a point (a cube's corner with all its edges bevelled), a cap face closes the hole.
//! Edges with only one face aren't bevelled.

use std::collections::{HashMap, HashSet};

use glam::Vec3;

use super::PolygonMesh;
use super::rebuild::{Mix, Rebuild};

/// What a corner at a bevelled edge's point becomes: points along its edges or inside its face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Moved {
    /// On an unbevelled edge, `width` from the point: shared by both faces of the edge.
    Along { point: u32, edge: u32 },
    /// Inside the face, where both its edges at the point are bevelled.
    Inside { corner: u32 },
}

impl PolygonMesh {
    /// Bevels `edges` by `width`. Returns the new mesh and its new faces (bevels and caps), or
    /// `None` when none of the edges can be bevelled.
    pub fn bevelled(&self, edges: &[u32], width: f32) -> Option<(PolygonMesh, Vec<u32>)> {
        let bevelled: HashSet<u32> = edges
            .iter()
            .copied()
            .filter(|&e| self.is_edge(e) && self.edge_corners(e).count() == 2)
            .collect();
        if bevelled.is_empty() {
            return None;
        }
        let affected: HashSet<u32> = bevelled.iter().flat_map(|&e| self.edge_points(e)).collect();
        let at = |p: u32| Vec3::from(self.position(p));
        // How far along an edge the moved points go, as a fraction of its length from `point`.
        let fraction = |edge: u32| {
            let [a, b] = self.edge_points(edge);
            let length = (at(a) - at(b)).length();
            if length <= 0.0 {
                0.0
            } else {
                f64::from((width / length).min(0.5))
            }
        };
        let replacement = |c: u32| -> Vec<Moved> {
            let point = self.corner_point(c);
            let e_out = self.corner_edge(c);
            let e_in = self.corner_edge(self.corner_prev(c));
            match (bevelled.contains(&e_in), bevelled.contains(&e_out)) {
                (true, true) => vec![Moved::Inside { corner: c }],
                (false, true) => vec![Moved::Along { point, edge: e_in }],
                (true, false) => vec![Moved::Along { point, edge: e_out }],
                (false, false) => vec![
                    Moved::Along { point, edge: e_in },
                    Moved::Along { point, edge: e_out },
                ],
            }
        };

        let mut build = Rebuild::new(self);
        let mut points: HashMap<u32, u32> = HashMap::new();
        let mut sorted: Vec<u32> = self.points().collect();
        sorted.sort_unstable();
        for &p in &sorted {
            if !affected.contains(&p) {
                points.insert(p, build.point(&[(p, 1.0)]));
            }
        }
        let mut moved: HashMap<Moved, u32> = HashMap::new();
        let mut place = |build: &mut Rebuild<'_>, m: Moved| -> u32 {
            *moved.entry(m).or_insert_with(|| match m {
                Moved::Along { point, edge } => {
                    let t = fraction(edge);
                    build.point(&[(point, 1.0 - t), (self.other_point(edge, point), t)])
                }
                Moved::Inside { corner } => {
                    let point = self.corner_point(corner);
                    let (t_out, t_in) = (
                        fraction(self.corner_edge(corner)),
                        fraction(self.corner_edge(self.corner_prev(corner))),
                    );
                    let next = self.corner_point(self.corner_next(corner));
                    let prev = self.corner_point(self.corner_prev(corner));
                    build.point(&[(point, 1.0 - t_in - t_out), (prev, t_in), (next, t_out)])
                }
            })
        };
        // A moved point's corner values, for the face whose corner `c` it replaces.
        let corner_mix = |c: u32, m: Moved| -> Mix {
            match m {
                Moved::Along { edge, .. } => {
                    let t = fraction(edge);
                    let other = if self.corner_edge(c) == edge {
                        self.corner_next(c)
                    } else {
                        self.corner_prev(c)
                    };
                    vec![(c, 1.0 - t), (other, t)]
                }
                Moved::Inside { corner } => {
                    let (t_out, t_in) = (
                        fraction(self.corner_edge(corner)),
                        fraction(self.corner_edge(self.corner_prev(corner))),
                    );
                    vec![
                        (corner, 1.0 - t_in - t_out),
                        (self.corner_prev(corner), t_in),
                        (self.corner_next(corner), t_out),
                    ]
                }
            }
        };

        // The faces, with affected corners replaced; each corner's new points remembered.
        let mut faces: Vec<u32> = self.faces().collect();
        faces.sort_unstable();
        let mut replaced: HashMap<u32, Vec<(u32, Mix)>> = HashMap::new();
        for &f in &faces {
            let mut ring = Vec::new();
            let mut mixes = Vec::new();
            for c in self.face_corners(f).collect::<Vec<_>>() {
                let p = self.corner_point(c);
                if !affected.contains(&p) {
                    ring.push(points[&p]);
                    mixes.push(vec![(c, 1.0)]);
                    continue;
                }
                let mut made = Vec::new();
                for m in replacement(c) {
                    let point = place(&mut build, m);
                    let mix = corner_mix(c, m);
                    ring.push(point);
                    mixes.push(mix.clone());
                    made.push((point, mix));
                }
                replaced.insert(c, made);
            }
            build.face(&ring, &mixes, self.face_slot(f));
        }

        let mut made_faces = Vec::new();
        let mut sharp_pairs: Vec<(u32, u32)> = Vec::new();
        // A face along each bevelled edge, between its faces' moved corners.
        let mut bevel_order: Vec<u32> = bevelled.iter().copied().collect();
        bevel_order.sort_unstable();
        for e in bevel_order {
            let corners: Vec<u32> = self.edge_corners(e).collect();
            let (c1, c2) = (corners[0], corners[1]);
            let (n1, n2) = (self.corner_next(c1), self.corner_next(c2));
            let last = |c: u32| replaced[&c].last().cloned().expect("affected");
            let first = |c: u32| replaced[&c].first().cloned().expect("affected");
            let (p1a, p1b) = (last(c1), first(n1));
            let (p2b, p2a) = (last(c2), first(n2));
            // c1 runs a→b and c2 b→a: the bevel runs back along both faces' moved edges.
            let quad = [p1b.0, p1a.0, p2a.0, p2b.0];
            let mixes = [p1b.1, p1a.1, p2a.1, p2b.1];
            if let Some(face) = build.face(&quad, &mixes, self.face_slot(self.corner_face(c1))) {
                made_faces.push(face);
                if self.is_sharp(e) {
                    sharp_pairs.extend([(p1a.0, p1b.0), (p2a.0, p2b.0)]);
                }
            }
        }

        // Caps where three or more moved points ring a point.
        for &p in &sorted {
            if !affected.contains(&p) {
                continue;
            }
            let corners = self.point_corners(p);
            let Some(&start) = corners.first() else {
                continue;
            };
            let mut order = vec![start];
            let mut closed = false;
            let mut c = start;
            for _ in 0..corners.len() + 1 {
                let across = self.corner_prev(c);
                if self.edge_corners(self.corner_edge(across)).count() != 2 {
                    break;
                }
                let next = self.corner_radial_next(across);
                if self.corner_point(next) != p {
                    break;
                }
                if next == start {
                    closed = true;
                    break;
                }
                order.push(next);
                c = next;
            }
            if !closed {
                continue;
            }
            let mut ring: Vec<(u32, Mix)> = Vec::new();
            for &c in &order {
                for entry in replaced[&c].iter().rev() {
                    if ring.last().map(|r| r.0) != Some(entry.0) {
                        ring.push(entry.clone());
                    }
                }
            }
            while ring.len() > 1 && ring.first().map(|r| r.0) == ring.last().map(|r| r.0) {
                ring.pop();
            }
            if ring.len() < 3 {
                continue;
            }
            // Facing the way the faces around it do.
            let outward: Vec3 = order
                .iter()
                .map(|&c| self.face_normal(self.corner_face(c)))
                .sum();
            let positions: Vec<Vec3> = ring
                .iter()
                .map(|r| Vec3::from(build.mesh.position(r.0)))
                .collect();
            let mut normal = Vec3::ZERO;
            for i in 0..positions.len() {
                let (a, b) = (positions[i], positions[(i + 1) % positions.len()]);
                normal += Vec3::new(
                    (a.y - b.y) * (a.z + b.z),
                    (a.z - b.z) * (a.x + b.x),
                    (a.x - b.x) * (a.y + b.y),
                );
            }
            if normal.dot(outward) < 0.0 {
                ring.reverse();
            }
            let (ids, mixes): (Vec<u32>, Vec<Mix>) = ring.into_iter().unzip();
            let slot = self.face_slot(self.corner_face(start));
            if let Some(face) = build.face(&ids, &mixes, slot) {
                made_faces.push(face);
            }
        }

        // Unbevelled sharp edges stay sharp, between their ends' new points.
        for e in self
            .edges()
            .filter(|&e| self.is_sharp(e) && !bevelled.contains(&e))
        {
            let [a, b] = self.edge_points(e);
            let end = |p: u32| match points.get(&p) {
                Some(&q) => Some(q),
                None => moved.get(&Moved::Along { point: p, edge: e }).copied(),
            };
            if let (Some(a), Some(b)) = (end(a), end(b)) {
                sharp_pairs.push((a, b));
            }
        }
        for (a, b) in sharp_pairs {
            if let Some(edge) = build.mesh.edge_between(a, b) {
                build.mesh.set_sharp(edge, true);
            }
        }
        Some((build.finish(), made_faces))
    }
}

#[cfg(test)]
mod tests {
    use crate::polygon::shapes::Shape;

    #[test]
    fn bevelling_a_cubes_edges() {
        let cube = Shape::Cube { size: 2.0, cuts: 1 }.build();
        // One edge: a chamfer face, and the two end faces gain a corner each.
        let edge = cube.edges().next().unwrap();
        let (one, made) = cube.bevelled(&[edge], 0.25).unwrap();
        one.validate().unwrap();
        assert_eq!(made.len(), 1);
        assert_eq!(one.face_count(), 7);
        for e in one.edges() {
            assert_eq!(one.edge_corners(e).count(), 2, "closed");
        }
        // Every edge: 12 chamfers and 8 corner triangles.
        let all: Vec<u32> = cube.edges().collect();
        let (every, made) = cube.bevelled(&all, 0.25).unwrap();
        every.validate().unwrap();
        assert_eq!(made.len(), 12 + 8);
        assert_eq!(every.face_count(), 6 + 12 + 8);
        let chi =
            every.point_count() as i64 - every.edge_count() as i64 + every.face_count() as i64;
        assert_eq!(chi, 2);
        for e in every.edges() {
            assert_eq!(every.edge_corners(e).count(), 2, "closed");
        }
        // The flat sides shrank by the width on each side.
        let reach = every
            .points()
            .map(|p| every.position(p)[0].abs())
            .fold(0.0, f32::max);
        assert!((reach - 1.0).abs() < 1e-5);
        for f in every.faces() {
            assert!(every.face_normal(f).length() > 0.99);
        }
    }

    #[test]
    fn bevelling_two_edges_meeting_at_a_corner() {
        let cube = Shape::Cube { size: 2.0, cuts: 1 }.build();
        let corner = cube.points().next().unwrap();
        let edges: Vec<u32> = cube.point_edges(corner).take(2).collect();
        let (mesh, made) = cube.bevelled(&edges, 0.2).unwrap();
        mesh.validate().unwrap();
        assert_eq!(made.len(), 2);
        for e in mesh.edges() {
            assert_eq!(mesh.edge_corners(e).count(), 2, "closed");
        }
    }
}
