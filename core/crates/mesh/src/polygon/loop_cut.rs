//! Loop cut: new edge loops across a ring of quads, as Blender's Ctrl+R.
//!
//! An edge's *ring* is the edges across from it, quad by quad: from each face the edge belongs
//! to, the edge opposite it, then on through that edge's other face, until the walk meets a face
//! that isn't a quad, a boundary or non-manifold edge, or comes back round (a closed ring). A
//! loop cut splits every ring edge into equal parts and every quad it crossed into a strip of
//! quads; a face beyond either end of an open ring just gains the new points on its edge.

use std::collections::{HashMap, HashSet};

use glam::Vec3;

use super::{AttributeValues, Domain, PolygonMesh, SelectDomain, SelectOp};

/// The ring of edges across quads from one edge (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeRing {
    /// The starting edge, then the ring's other edges.
    pub edges: Vec<u32>,
    /// The quads crossed.
    pub faces: Vec<u32>,
    /// Whether the ring comes back round to the starting edge.
    pub closed: bool,
}

/// Where a corner of a rebuilt face takes its values from.
#[derive(Clone, Copy)]
enum Source {
    Corner(u32),
    /// Between a corner and the next one in its face, `t` of the way.
    Between(u32, u32, f32),
}

impl PolygonMesh {
    /// The ring of edges across quads from `edge`, or `None` if `edge` isn't one.
    pub fn edge_ring(&self, edge: u32) -> Option<EdgeRing> {
        if !self.is_edge(edge) {
            return None;
        }
        let mut ring = EdgeRing {
            edges: vec![edge],
            faces: Vec::new(),
            closed: false,
        };
        let starts: Vec<u32> = self.edge_corners(edge).collect();
        if starts.len() > 2 {
            return Some(ring);
        }
        for start in starts {
            let mut corner = start;
            loop {
                let face = self.corner_face(corner);
                if self.face_len(face) != 4 || ring.faces.contains(&face) {
                    break;
                }
                ring.faces.push(face);
                let across = self.corner_next(self.corner_next(corner));
                let next = self.corner_edge(across);
                if next == edge {
                    ring.closed = true;
                    return Some(ring);
                }
                ring.edges.push(next);
                let others: Vec<u32> = self.edge_corners(next).filter(|&c| c != across).collect();
                let [other] = others[..] else {
                    break;
                };
                corner = other;
            }
        }
        Some(ring)
    }

    /// The cuts [`Self::loop_cut`] would make, as one segment per quad and cut, for previews.
    pub fn loop_cut_preview(&self, edge: u32, cuts: u32) -> Vec<[Vec3; 2]> {
        let Some(ring) = self.edge_ring(edge) else {
            return Vec::new();
        };
        let ring_edges: HashSet<u32> = ring.edges.iter().copied().collect();
        let mut segments = Vec::new();
        for &face in &ring.faces {
            let Some([c0, _, c2, _]) = self.ring_corners(face, &ring_edges) else {
                continue;
            };
            let at = |c: u32| Vec3::from(self.position(self.corner_point(c)));
            let (p0, p1) = (at(c0), at(self.corner_next(c0)));
            let (p2, p3) = (at(c2), at(self.corner_next(c2)));
            for k in 1..=cuts {
                let t = k as f32 / (cuts + 1) as f32;
                segments.push([p0.lerp(p1, t), p3.lerp(p2, t)]);
            }
        }
        segments
    }

    /// Cuts `cuts` evenly spaced loops across `edge`'s ring (see the module docs) and selects
    /// them. New points take positions and point values in between their edge's ends, corners
    /// their face's corner values in between, and ring edges' pieces keep their sharpness.
    /// Returns the new points, or `None` if the ring crosses no quad.
    pub fn loop_cut(&mut self, edge: u32, cuts: u32) -> Option<Vec<u32>> {
        let ring = self.edge_ring(edge)?;
        if ring.faces.is_empty() {
            return None;
        }
        let n = cuts.max(1);
        let ring_edges: HashSet<u32> = ring.edges.iter().copied().collect();

        // Each ring edge's new points, from its first point to its second.
        let mut inserted: HashMap<u32, Vec<u32>> = HashMap::new();
        for &e in &ring.edges {
            let [a, b] = self.edge_points(e);
            let (pa, pb) = (Vec3::from(self.position(a)), Vec3::from(self.position(b)));
            let points = (1..=n)
                .map(|k| {
                    let t = k as f32 / (n + 1) as f32;
                    let point = self.add_point(pa.lerp(pb, t).to_array());
                    self.mix_values(Domain::Point, a, b, t, point);
                    point
                })
                .collect();
            inserted.insert(e, points);
        }

        let mut faces: Vec<u32> = ring
            .edges
            .iter()
            .flat_map(|&e| self.edge_corners(e))
            .map(|c| self.corner_face(c))
            .collect();
        faces.sort_unstable();
        faces.dedup();
        let crossed: HashSet<u32> = ring.faces.iter().copied().collect();
        let mut cut_edges: Vec<(u32, u32)> = Vec::new();
        for &face in &faces {
            let slot = self.face_slot(face);
            // The face's points with the new ones in place, and where each corner's values come
            // from, keeping track of where each original corner landed.
            let mut points: Vec<(u32, Source)> = Vec::new();
            let mut at_corner: HashMap<u32, usize> = HashMap::new();
            for corner in self.face_corners(face).collect::<Vec<_>>() {
                let point = self.corner_point(corner);
                at_corner.insert(corner, points.len());
                points.push((point, Source::Corner(corner)));
                let e = self.corner_edge(corner);
                if let Some(new) = inserted.get(&e) {
                    let forward = self.edge_points(e)[0] == point;
                    let next = self.corner_next(corner);
                    for k in 0..n as usize {
                        let index = if forward { k } else { n as usize - 1 - k };
                        let t = (k + 1) as f32 / (n + 1) as f32;
                        points.push((new[index], Source::Between(corner, next, t)));
                    }
                }
            }
            let ring_corners = if crossed.contains(&face) {
                self.ring_corners(face, &ring_edges)
            } else {
                None
            };
            match ring_corners {
                Some([c0, _, c2, _]) => {
                    // A strip of quads between the two cut edges.
                    let len = points.len();
                    let side = |from: usize| -> Vec<(u32, Source)> {
                        (0..n as usize + 2)
                            .map(|i| points[(from + i) % len])
                            .collect()
                    };
                    let left = side(at_corner[&c0]);
                    let mut right = side(at_corner[&c2]);
                    right.reverse();
                    for q in 0..=n as usize {
                        let quad = [left[q], left[q + 1], right[q + 1], right[q]];
                        self.add_rebuilt_face(&quad, slot);
                        if q > 0 {
                            cut_edges.push((left[q].0, right[q].0));
                        }
                    }
                }
                None => self.add_rebuilt_face(&points, slot),
            }
        }
        for &face in &faces {
            self.remove_face(face);
        }
        for &e in &ring.edges {
            let [a, b] = self.edge_points(e);
            let sharp = self.is_sharp(e);
            let chain: Vec<u32> = std::iter::once(a)
                .chain(inserted[&e].iter().copied())
                .chain(std::iter::once(b))
                .collect();
            for pair in chain.windows(2) {
                if let Some(piece) = self.edge_between(pair[0], pair[1]) {
                    self.set_sharp(piece, sharp);
                }
            }
            if self.is_loose_edge(e) {
                self.remove_edge(e);
            }
        }

        let loops: Vec<u32> = cut_edges
            .iter()
            .filter_map(|&(a, b)| self.edge_between(a, b))
            .collect();
        self.select_all(false);
        self.select(SelectDomain::Edge, &loops, SelectOp::Replace);
        Some(inserted.into_values().flatten().collect())
    }

    /// For a quad crossed by a ring: its four corners starting at one whose edge is in the ring,
    /// so the ring's other edge in it is the third's. `None` if the ring doesn't cross it that way.
    fn ring_corners(&self, face: u32, ring: &HashSet<u32>) -> Option<[u32; 4]> {
        let corners: Vec<u32> = self.face_corners(face).collect();
        let [a, b, c, d] = corners[..] else {
            return None;
        };
        let cut = |corner: u32| ring.contains(&self.corner_edge(corner));
        if cut(a) && cut(c) {
            Some([a, b, c, d])
        } else if cut(b) && cut(d) {
            Some([b, c, d, a])
        } else {
            None
        }
    }

    /// Adds a face through `points`, its corners' values taken from each point's source.
    fn add_rebuilt_face(&mut self, points: &[(u32, Source)], slot: u32) {
        let ids: Vec<u32> = points.iter().map(|&(p, _)| p).collect();
        let face = self.add_face(&ids, slot);
        let corners: Vec<u32> = self.face_corners(face).collect();
        for (&corner, &(_, source)) in corners.iter().zip(points) {
            match source {
                Source::Corner(from) => self.copy_values(Domain::Corner, from, corner),
                Source::Between(a, b, t) => self.mix_values(Domain::Corner, a, b, t, corner),
            }
        }
    }

    /// Sets element `to`'s values of `domain` `t` of the way from `a`'s to `b`'s. Values that
    /// can't be blended take the nearer end's: integers, and skin joints with their weights.
    pub(crate) fn mix_values(&mut self, domain: Domain, a: u32, b: u32, t: f32, to: u32) {
        for attribute in self.attributes.iter_mut().filter(|x| x.domain == domain) {
            let blend = matches!(attribute.values, AttributeValues::F32(_))
                && !attribute.name.starts_with("JOINTS_")
                && !attribute.name.starts_with("WEIGHTS_");
            if blend {
                let (va, vb) = (attribute.values.get_f64(a), attribute.values.get_f64(b));
                let t = f64::from(t);
                let mixed: Vec<f64> = va.iter().zip(&vb).map(|(x, y)| x + (y - x) * t).collect();
                attribute.values.set_f64(to, &mixed);
            } else {
                attribute.values.copy(if t < 0.5 { a } else { b }, to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::promote::tests::{grid, promote_one, split_cube};
    use super::*;

    fn counts(mesh: &PolygonMesh) -> (u32, u32, u32) {
        mesh.validate().unwrap();
        (mesh.point_count(), mesh.edge_count(), mesh.face_count())
    }

    fn edge_at(mesh: &PolygonMesh, a: [f32; 3], b: [f32; 3]) -> u32 {
        let point = |at: [f32; 3]| mesh.points().find(|&p| mesh.position(p) == at).unwrap();
        mesh.edge_between(point(a), point(b)).unwrap()
    }

    #[test]
    fn rings_stop_at_boundaries_and_close_round_a_box() {
        let (attributes, indices) = grid();
        let mesh = promote_one(&attributes, &indices);
        // Up the 2×2 grid's first column of quads, from the boundary: three edges, two quads.
        let ring = mesh
            .edge_ring(edge_at(&mesh, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]))
            .unwrap();
        assert_eq!(
            (ring.edges.len(), ring.faces.len(), ring.closed),
            (3, 2, false)
        );
        // Starting in the middle walks both ways.
        let ring = mesh
            .edge_ring(edge_at(&mesh, [0.0, 0.0, 1.0], [1.0, 0.0, 1.0]))
            .unwrap();
        assert_eq!(
            (ring.edges.len(), ring.faces.len(), ring.closed),
            (3, 2, false)
        );

        let (attributes, indices) = split_cube();
        let cube = promote_one(&attributes, &indices);
        let ring = cube
            .edge_ring(edge_at(&cube, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]))
            .unwrap();
        assert_eq!(
            (ring.edges.len(), ring.faces.len(), ring.closed),
            (4, 4, true)
        );
    }

    #[test]
    fn cutting_a_box_adds_a_closed_selected_loop() {
        let (attributes, indices) = split_cube();
        let mut mesh = promote_one(&attributes, &indices);
        let edge = edge_at(&mesh, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        assert_eq!(mesh.loop_cut_preview(edge, 1).len(), 4);
        let new = mesh.loop_cut(edge, 1).unwrap();
        assert_eq!(new.len(), 4);
        // Four points halfway along x, four loop edges, four more faces; still closed.
        assert_eq!(counts(&mesh), (12, 20, 10));
        assert!(mesh.edges().all(|e| mesh.edge_corners(e).count() == 2));
        for &p in &new {
            assert_eq!(mesh.position(p)[0], 0.5);
        }
        let selected: Vec<u32> = mesh
            .edges()
            .filter(|&e| mesh.is_selected(SelectDomain::Edge, e))
            .collect();
        assert_eq!(selected.len(), 4);
        // The box's edges are cut into sharp pieces; the loop itself is smooth, so each side
        // stays flat-shaded.
        assert_eq!(mesh.edges().filter(|&e| mesh.is_sharp(e)).count(), 16);
        assert!(selected.iter().all(|&e| !mesh.is_sharp(e)));
        let normal = mesh.attribute("NORMAL").unwrap();
        for face in mesh.faces() {
            let n = mesh.face_normal(face);
            for corner in mesh.face_corners(face) {
                let v = normal.values.get_f64(corner);
                let v = Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32);
                assert!((v - n).length() < 1e-5, "{v} vs {n}");
            }
        }
    }

    #[test]
    fn several_cuts_split_evenly_and_carry_uvs() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        let edge = edge_at(&mesh, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let new = mesh.loop_cut(edge, 3).unwrap();
        // Three ring edges get three points each; two quads become eight.
        assert_eq!(new.len(), 9);
        assert_eq!(counts(&mesh), (18, 12 + 9 + 6, 10));
        let mut xs: Vec<f32> = new.iter().map(|&p| mesh.position(p)[0]).collect();
        xs.sort_by(f32::total_cmp);
        xs.dedup();
        assert_eq!(xs, [0.25, 0.5, 0.75]);
        // UVs follow the grid (u = x / 2, v = z / 2) at every corner, old and new.
        let uv = mesh.attribute("TEXCOORD_0").unwrap();
        for face in mesh.faces() {
            for corner in mesh.face_corners(face) {
                let [x, _, z] = mesh.position(mesh.corner_point(corner));
                let got = uv.values.get_f64(corner);
                assert!(
                    (got[0] - f64::from(x) / 2.0).abs() < 1e-6
                        && (got[1] - f64::from(z) / 2.0).abs() < 1e-6,
                    "{got:?} at {x}, {z}"
                );
            }
        }
        // The other column's quads, which share no ring edge, are untouched quads.
        assert_eq!(mesh.faces().filter(|&f| mesh.face_len(f) == 4).count(), 10);
    }
}
