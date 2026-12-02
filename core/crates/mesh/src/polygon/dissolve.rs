//! Dissolve: selected elements go but the surface stays, as Blender's Ctrl+X (dissolve selection).
//!
//! - **Faces:** each connected patch of selected faces becomes one face; the edges and points
//!   inside it go.
//! - **Edges:** each selected edge between two faces goes, joining them into one.
//! - **Points:** each selected point goes, the faces around it joined into one; a point on the
//!   mesh's boundary keeps its two boundary edges until the cleanup below joins them.
//!
//! Joined faces keep their corners' values; a patch whose outline isn't a single loop (a ring
//! with a hole, or one touching itself at a point) is left alone. Afterwards a point left with
//! just two edges, where those edges came from dissolved elements or the point was selected, is
//! dissolved too: its edges join into one and its faces lose that corner, unless one of them is a
//! triangle.

use std::collections::{HashMap, HashSet};

use super::{Domain, PolygonMesh, SelectDomain, SelectOp};

/// What joining the edges at a point did: their far ends, and each face it rebuilt (old, new).
type Joined = ([u32; 2], Vec<(u32, u32)>);

impl PolygonMesh {
    /// Dissolves the selected elements of `domain` (see the module docs) and selects the faces
    /// that joined. Returns the points whose faces changed, or `None` if nothing changed.
    pub fn dissolve_selected(&mut self, domain: SelectDomain) -> Option<Vec<u32>> {
        let two_faced = |mesh: &Self, e: u32| {
            let faces: Vec<u32> = mesh.edge_corners(e).map(|c| mesh.corner_face(c)).collect();
            faces.len() == 2 && faces[0] != faces[1]
        };
        let selected_points: Vec<u32> = self.selected_points();
        let gone: Vec<u32> = match domain {
            SelectDomain::Face => self
                .edges()
                .filter(|&e| {
                    two_faced(self, e)
                        && self
                            .edge_corners(e)
                            .all(|c| self.is_selected(SelectDomain::Face, self.corner_face(c)))
                })
                .collect(),
            SelectDomain::Edge => self
                .edges()
                .filter(|&e| self.is_selected(SelectDomain::Edge, e) && two_faced(self, e))
                .collect(),
            SelectDomain::Point => {
                let mut edges: Vec<u32> = selected_points
                    .iter()
                    .flat_map(|&p| self.point_edges(p).collect::<Vec<_>>())
                    .filter(|&e| two_faced(self, e))
                    .collect();
                edges.sort_unstable();
                edges.dedup();
                edges
            }
        };
        // Points that may be left with two edges, to join afterwards.
        let mut candidates: Vec<u32> = match domain {
            SelectDomain::Face => Vec::new(),
            SelectDomain::Edge => gone.iter().flat_map(|&e| self.edge_points(e)).collect(),
            SelectDomain::Point => selected_points.clone(),
        };

        let (mut joined, mut touched) = self.join_faces(&gone);
        candidates.sort_unstable();
        candidates.dedup();
        let mut changed = !joined.is_empty();
        for point in candidates {
            if self.is_point(point)
                && let Some((ends, rebuilt)) = self.join_edges_at(point)
            {
                touched.extend(ends);
                changed = true;
                // A joined face that lost the corner is a new face now.
                for face in &mut joined {
                    if let Some(&(_, new)) = rebuilt.iter().find(|&&(old, _)| old == *face) {
                        *face = new;
                    }
                }
            }
        }
        if !changed {
            return None;
        }
        self.select_all(false);
        self.select(SelectDomain::Face, &joined, SelectOp::Replace);
        touched.sort_unstable();
        touched.dedup();
        touched.retain(|&p| self.is_point(p));
        Some(touched)
    }

    /// Removes `edges` (each between two faces), joining the faces on either side: each patch of
    /// faces they connect becomes one face through the patch's outline. Patches whose outline
    /// isn't one loop stay as they are. Returns the new faces and their points.
    fn join_faces(&mut self, edges: &[u32]) -> (Vec<u32>, Vec<u32>) {
        let gone: HashSet<u32> = edges.iter().copied().collect();
        // Patches: faces connected across the edges, as union-find over face ids.
        let mut parent: HashMap<u32, u32> = HashMap::new();
        fn root(parent: &mut HashMap<u32, u32>, f: u32) -> u32 {
            let mut f = f;
            while let Some(&p) = parent.get(&f) {
                if p == f {
                    break;
                }
                let grand = parent.get(&p).copied().unwrap_or(p);
                parent.insert(f, grand);
                f = p;
            }
            f
        }
        for &e in edges {
            let faces: Vec<u32> = self.edge_corners(e).map(|c| self.corner_face(c)).collect();
            for &f in &faces {
                parent.entry(f).or_insert(f);
            }
            let (a, b) = (root(&mut parent, faces[0]), root(&mut parent, faces[1]));
            parent.insert(a, b);
        }
        let mut patches: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut order: Vec<u32> = Vec::new();
        let mut faces: Vec<u32> = parent.keys().copied().collect();
        faces.sort_unstable();
        for f in faces {
            let r = root(&mut parent, f);
            patches
                .entry(r)
                .or_insert_with(|| {
                    order.push(r);
                    Vec::new()
                })
                .push(f);
        }

        let mut joined = Vec::new();
        let mut touched = Vec::new();
        for r in order {
            let patch = &patches[&r];
            // The outline: corners whose edge stays, chained point to point.
            let mut from: HashMap<u32, Vec<u32>> = HashMap::new();
            let mut count = 0;
            for &face in patch {
                for corner in self.face_corners(face) {
                    if !gone.contains(&self.corner_edge(corner)) {
                        from.entry(self.corner_point(corner))
                            .or_default()
                            .push(corner);
                        count += 1;
                    }
                }
            }
            if count < 3 || from.values().any(|c| c.len() != 1) {
                continue;
            }
            let start = from
                .values()
                .map(|c| c[0])
                .min()
                .expect("three or more corners");
            let mut outline = vec![start];
            loop {
                let next_point = self.corner_point(self.corner_next(*outline.last().unwrap()));
                let next = from[&next_point][0];
                if next == start {
                    break;
                }
                outline.push(next);
                if outline.len() > count {
                    break;
                }
            }
            if outline.len() != count {
                continue;
            }
            let points: Vec<u32> = outline.iter().map(|&c| self.corner_point(c)).collect();
            let face = self.add_face(&points, self.face_slot(patch[0]));
            let corners: Vec<u32> = self.face_corners(face).collect();
            for (&corner, &old) in corners.iter().zip(&outline) {
                self.copy_values(Domain::Corner, old, corner);
            }
            let inner: Vec<u32> = patch
                .iter()
                .flat_map(|&f| self.face_corners(f).collect::<Vec<_>>())
                .filter(|&c| gone.contains(&self.corner_edge(c)))
                .map(|c| self.corner_edge(c))
                .collect();
            for &old in patch {
                self.remove_face(old);
            }
            for edge in inner {
                if self.is_edge(edge) && self.is_loose_edge(edge) {
                    let ends = self.edge_points(edge);
                    self.remove_edge(edge);
                    for point in ends {
                        if self.point_edges(point).next().is_none() {
                            self.remove_point(point);
                        }
                    }
                }
            }
            joined.push(face);
            touched.extend(points);
        }
        (joined, touched)
    }

    /// If `point` has exactly two edges, replaces them by one between their other ends, its faces
    /// losing their corner there. Not if a face would drop below three corners or the two ends
    /// are already joined. Returns the two ends, and each face rebuilt with the new one.
    fn join_edges_at(&mut self, point: u32) -> Option<Joined> {
        let edges: Vec<u32> = self.point_edges(point).collect();
        let [e1, e2] = edges[..] else {
            return None;
        };
        let (a, b) = (self.other_point(e1, point), self.other_point(e2, point));
        if a == b || self.edge_between(a, b).is_some() {
            return None;
        }
        let corners = self.point_corners(point);
        let faces: Vec<u32> = corners.iter().map(|&c| self.corner_face(c)).collect();
        if faces.iter().any(|&f| self.face_len(f) <= 3) {
            return None;
        }
        let sharp = self.is_sharp(e1) || self.is_sharp(e2);
        let mut rebuilt = Vec::new();
        for &face in &faces {
            let kept: Vec<u32> = self
                .face_corners(face)
                .filter(|&c| self.corner_point(c) != point)
                .collect();
            let points: Vec<u32> = kept.iter().map(|&c| self.corner_point(c)).collect();
            let new = self.add_face(&points, self.face_slot(face));
            let corners: Vec<u32> = self.face_corners(new).collect();
            for (&corner, &old) in corners.iter().zip(&kept) {
                self.copy_values(Domain::Corner, old, corner);
            }
            rebuilt.push((face, new));
        }
        for &face in &faces {
            self.remove_face(face);
        }
        self.remove_edge(e1);
        self.remove_edge(e2);
        self.remove_point(point);
        let edge = self.ensure_edge(a, b);
        self.set_sharp(edge, sharp);
        Some(([a, b], rebuilt))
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

    fn point_at(mesh: &PolygonMesh, at: [f32; 3]) -> u32 {
        mesh.points().find(|&p| mesh.position(p) == at).unwrap()
    }

    #[test]
    fn dissolving_faces_joins_each_patch() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        assert_eq!(mesh.dissolve_selected(SelectDomain::Face), None);
        // All four quads of the 2×2 grid: one octagon-outlined face, the centre point gone.
        mesh.select_all(true);
        mesh.dissolve_selected(SelectDomain::Face).unwrap();
        assert_eq!(counts(&mesh), (8, 8, 1));
        let face = mesh.faces().next().unwrap();
        assert_eq!(mesh.face_len(face), 8);
        assert!(mesh.is_selected(SelectDomain::Face, face));
        assert!(mesh.face_normal(face).y > 0.99, "still facing up");
        // Corner values come along.
        let uv = mesh.attribute("TEXCOORD_0").unwrap();
        for corner in mesh.face_corners(face) {
            let [x, _, z] = mesh.position(mesh.corner_point(corner));
            assert_eq!(
                uv.values.get_f64(corner),
                [f64::from(x) / 2.0, f64::from(z) / 2.0]
            );
        }

        // A closed box selected whole has no outline: nothing changes.
        let (attributes, indices) = split_cube();
        let mut cube = promote_one(&attributes, &indices);
        cube.select_all(true);
        assert_eq!(cube.dissolve_selected(SelectDomain::Face), None);
        assert_eq!(counts(&cube), (8, 12, 6));
    }

    #[test]
    fn dissolving_an_edge_joins_its_faces_and_tidies_its_ends() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        // The spoke from the centre to the boundary's middle: its two quads become one face, and
        // the boundary point, left with two edges in a straight line, goes as well.
        let spoke = mesh
            .edge_between(
                point_at(&mesh, [1.0, 0.0, 1.0]),
                point_at(&mesh, [1.0, 0.0, 0.0]),
            )
            .unwrap();
        mesh.select(SelectDomain::Edge, &[spoke], SelectOp::Replace);
        mesh.dissolve_selected(SelectDomain::Edge).unwrap();
        assert_eq!(counts(&mesh), (8, 10, 3));
        let joined: Vec<u32> = mesh
            .faces()
            .filter(|&f| mesh.is_selected(SelectDomain::Face, f))
            .collect();
        assert_eq!(joined.len(), 1);
        assert_eq!(
            mesh.face_len(joined[0]),
            5,
            "two quads less their shared edge and a point"
        );
    }

    #[test]
    fn dissolving_points_merges_their_fans() {
        let (attributes, indices) = grid();
        // The centre point: its four quads become one face around it.
        let mut mesh = promote_one(&attributes, &indices);
        let centre = point_at(&mesh, [1.0, 0.0, 1.0]);
        mesh.select(SelectDomain::Point, &[centre], SelectOp::Replace);
        mesh.dissolve_selected(SelectDomain::Point).unwrap();
        assert_eq!(counts(&mesh), (8, 8, 1));

        // A boundary point between two quads: they join, and its two boundary edges become one.
        let mut mesh = promote_one(&attributes, &indices);
        let side = point_at(&mesh, [1.0, 0.0, 0.0]);
        mesh.select(SelectDomain::Point, &[side], SelectOp::Replace);
        mesh.dissolve_selected(SelectDomain::Point).unwrap();
        assert_eq!(counts(&mesh), (8, 10, 3));
        assert!(!mesh.is_point(side));

        // A corner point of the grid (two edges, one quad) just cuts the corner off.
        let mut mesh = promote_one(&attributes, &indices);
        let corner = point_at(&mesh, [0.0, 0.0, 0.0]);
        mesh.select(SelectDomain::Point, &[corner], SelectOp::Replace);
        mesh.dissolve_selected(SelectDomain::Point).unwrap();
        assert_eq!(counts(&mesh), (8, 11, 4));
        assert_eq!(mesh.faces().filter(|&f| mesh.face_len(f) == 3).count(), 1);
    }

    #[test]
    fn a_ring_around_a_hole_stays() {
        // A 3×3 grid of quads with every quad but the middle one selected: the patch's outline
        // is two loops, which one face can't have.
        let mut mesh = PolygonMesh::new();
        let p: Vec<u32> = (0..16)
            .map(|i| mesh.add_point([(i % 4) as f32, 0.0, (i / 4) as f32]))
            .collect();
        let mut ring = Vec::new();
        for z in 0..3 {
            for x in 0..3 {
                let i = z * 4 + x;
                let face = mesh.add_face(&[p[i], p[i + 4], p[i + 5], p[i + 1]], 0);
                if (x, z) != (1, 1) {
                    ring.push(face);
                }
            }
        }
        mesh.select(SelectDomain::Face, &ring, SelectOp::Replace);
        assert_eq!(mesh.dissolve_selected(SelectDomain::Face), None);
        assert_eq!(counts(&mesh), (16, 24, 9));
    }
}
