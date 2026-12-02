//! Extrude and inset: the selection gets a copy that stays joined to where it came from by new
//! side faces.
//!
//! As Blender's "extrude region": selected faces move onto copies of their points, and each edge
//! on the region's rim gets a side face back to the old points; selected edges outside any selected
//! face become faces; selected points with neither become edges. Points inside the region (every
//! edge around them between two selected faces) aren't copied, they just go with it. Everything
//! starts in place, the new elements selected, ready to be moved.
//!
//! Inset is the same split for faces only, with the copy meant to shrink within the faces' plane
//! instead of rising from it: [`PolygonMesh::inset_offsets`] says which way each rim point goes
//! for an even border, and no new edge is sharp, since the border lies in the surface.

use std::collections::{HashMap, HashSet};

use glam::Vec3;

use super::{Domain, PolygonMesh, SelectDomain};

/// The longest an inset offset gets, in widths.
const MAX_OFFSET: f32 = 4.0;

impl PolygonMesh {
    /// Extrudes the selection (see the module docs). Returns the points whose faces changed, whose
    /// normals need recomputing, or `None` if nothing selected has a rim to extrude from (nothing
    /// selected, or a closed surface selected whole).
    pub fn extrude_selected(&mut self) -> Option<Vec<u32>> {
        self.split_selection(false)
    }

    /// Insets the selected faces as one region, at zero width (see the module docs): the region's
    /// rim is copied and joined to the old rim by border faces, and the copy left selected. Move
    /// its rim points by [`Self::inset_offsets`] to give the border its width. Returns the points
    /// whose faces changed, or `None` if no selected face has a rim.
    pub fn inset_selected(&mut self) -> Option<Vec<u32>> {
        self.split_selection(true)
    }

    fn split_selection(&mut self, inset: bool) -> Option<Vec<u32>> {
        use SelectDomain::{Edge, Face, Point};
        let faces: Vec<u32> = self
            .faces()
            .filter(|&f| self.is_selected(Face, f))
            .collect();
        let region: HashSet<u32> = faces.iter().copied().collect();
        let interior = |mesh: &Self, edge: u32| mesh.inside_region(&region, edge);

        // Side faces, as (points along the old edge, corners to copy attributes from, slot).
        // A rim edge runs a→b in its selected face; its side face runs a→b too, so it winds
        // against the face outside the rim. A selected edge outside the region winds against its
        // face, if it has one.
        struct Side {
            from: [u32; 2],
            corners: Option<[u32; 2]>,
            slot: u32,
        }
        let mut sides: Vec<Side> = Vec::new();
        let mut rim_edges: HashSet<u32> = HashSet::new();
        for &face in &faces {
            for corner in self.face_corners(face) {
                let edge = self.corner_edge(corner);
                if !interior(self, edge) && rim_edges.insert(edge) {
                    let next = self.corner_next(corner);
                    sides.push(Side {
                        from: [self.corner_point(corner), self.corner_point(next)],
                        corners: Some([corner, next]),
                        slot: self.face_slot(face),
                    });
                }
            }
        }
        let region_edges: HashSet<u32> = faces
            .iter()
            .flat_map(|&f| self.face_corners(f))
            .map(|c| self.corner_edge(c))
            .collect();
        for edge in self.edges().collect::<Vec<_>>() {
            if inset || !self.is_selected(Edge, edge) || region_edges.contains(&edge) {
                continue;
            }
            rim_edges.insert(edge);
            sides.push(match self.edge_corners(edge).next() {
                Some(corner) => {
                    let next = self.corner_next(corner);
                    Side {
                        from: [self.corner_point(next), self.corner_point(corner)],
                        corners: Some([next, corner]),
                        slot: self.face_slot(self.corner_face(corner)),
                    }
                }
                None => Side {
                    from: self.edge_points(edge),
                    corners: None,
                    slot: 0,
                },
            });
        }
        let region_points: Vec<u32> = {
            let mut points: Vec<u32> = faces.iter().flat_map(|&f| self.face_points(f)).collect();
            points.sort_unstable();
            points.dedup();
            points
        };
        let lone: Vec<u32> = self
            .points()
            .filter(|&p| {
                !inset
                    && self.is_selected(Point, p)
                    && !self.point_edges(p).any(|e| self.is_selected(Edge, e))
                    && !region_points.contains(&p)
            })
            .collect();
        if sides.is_empty() && lone.is_empty() {
            return None;
        }

        // Points to copy: the rim's, and the selected points that extrude into edges. A region
        // point stays only if every edge around it is inside the region.
        let mut copied: Vec<u32> = region_points
            .iter()
            .copied()
            .filter(|&p| self.point_edges(p).any(|e| !interior(self, e)))
            .chain(sides.iter().flat_map(|s| s.from))
            .chain(lone.iter().copied())
            .collect();
        copied.sort_unstable();
        copied.dedup();
        // An edge out of a copied point is sharp where the surface it leaves has a sharp edge
        // there, so a flat-shaded box extrudes flat-shaded.
        let sharp_rise: HashSet<u32> = copied
            .iter()
            .copied()
            .filter(|&p| {
                self.point_edges(p).any(|e| {
                    self.is_sharp(e) && !rim_edges.contains(&e) && !region_edges.contains(&e)
                })
            })
            .collect();
        let mut copy_of: HashMap<u32, u32> = HashMap::new();
        for &point in &copied {
            let new = self.add_point(self.position(point));
            self.copy_values(Domain::Point, point, new);
            copy_of.insert(point, new);
        }
        let moved = |p: u32| copy_of.get(&p).copied().unwrap_or(p);

        // The region moves onto the copies: each face is rebuilt there, corner values and edge
        // sharpness carried over, and the old one removed.
        for &face in &faces {
            let old: Vec<u32> = self.face_corners(face).collect();
            let points: Vec<u32> = old.iter().map(|&c| moved(self.corner_point(c))).collect();
            let new = self.add_face(&points, self.face_slot(face));
            let new_corners: Vec<u32> = self.face_corners(new).collect();
            for (&from, &to) in old.iter().zip(&new_corners) {
                self.copy_values(Domain::Corner, from, to);
                // Rim edges get theirs with the side faces below.
                let sharp = self.is_sharp(self.corner_edge(from));
                self.set_sharp(self.corner_edge(to), sharp);
            }
        }
        for side in &sides {
            let [a, b] = side.from;
            let face = self.add_face(&[a, b, moved(b), moved(a)], side.slot);
            let new: Vec<u32> = self.face_corners(face).collect();
            if let Some([at_a, at_b]) = side.corners {
                for (corner, from) in new.iter().zip([at_a, at_b, at_b, at_a]) {
                    self.copy_values(Domain::Corner, from, *corner);
                }
            }
            let top = self.corner_edge(new[2]);
            let sharp = !inset && self.edge_between(a, b).is_some_and(|e| self.is_sharp(e));
            self.set_sharp(top, sharp);
            for (corner, point) in [(new[1], b), (new[3], a)] {
                self.set_sharp(
                    self.corner_edge(corner),
                    !inset && sharp_rise.contains(&point),
                );
            }
        }
        for &point in &lone {
            let edge = self.ensure_edge(point, moved(point));
            self.set_sharp(edge, sharp_rise.contains(&point));
        }
        for &face in &faces {
            self.remove_face(face);
        }
        for &edge in &region_edges {
            if self.is_edge(edge) && self.is_loose_edge(edge) {
                let [a, b] = self.edge_points(edge);
                self.remove_edge(edge);
                for point in [a, b] {
                    if self.point_edges(point).next().is_none() {
                        self.remove_point(point);
                    }
                }
            }
        }

        // The extruded copy is the new selection.
        self.select_all(false);
        let selected: Vec<u32> = region_points
            .iter()
            .chain(&copied)
            .map(|&p| moved(p))
            .filter(|&p| self.is_point(p))
            .collect();
        for &point in &selected {
            self.set_selected(Point, point, true);
        }
        self.flush_selection(Point);

        let mut touched: Vec<u32> = region_points
            .iter()
            .chain(&copied)
            .copied()
            .chain(copy_of.values().copied())
            .filter(|&p| self.is_point(p))
            .collect();
        touched.sort_unstable();
        touched.dedup();
        Some(touched)
    }

    /// Which way, and how far per unit of width, each rim point of the selected faces moves so the
    /// border an inset leaves is equally wide everywhere: inwards in the faces' plane, along the
    /// bisector of its two rim edges, longer where they meet at an angle. Points inside the region
    /// stay put and aren't listed.
    pub fn inset_offsets(&self) -> Vec<(u32, Vec3)> {
        let region: HashSet<u32> = self
            .faces()
            .filter(|&f| self.is_selected(SelectDomain::Face, f))
            .collect();
        let mut inwards: HashMap<u32, Vec<Vec3>> = HashMap::new();
        for &face in &region {
            let normal = self.face_normal(face);
            for corner in self.face_corners(face) {
                if self.inside_region(&region, self.corner_edge(corner)) {
                    continue;
                }
                let a = self.corner_point(corner);
                let b = self.corner_point(self.corner_next(corner));
                // Faces wind anticlockwise about their normal, so inside is to the edge's left.
                let along = Vec3::from(self.position(b)) - Vec3::from(self.position(a));
                let inward = normal.cross(along).normalize_or_zero();
                inwards.entry(a).or_default().push(inward);
                inwards.entry(b).or_default().push(inward);
            }
        }
        let mut offsets: Vec<(u32, Vec3)> = inwards
            .into_iter()
            .map(|(point, inward)| {
                let offset = match inward[..] {
                    // Distance `width` from both edges' lines.
                    [n1, n2] if 1.0 + n1.dot(n2) > 1e-3 => (n1 + n2) / (1.0 + n1.dot(n2)),
                    [n1, _] => n1,
                    _ => inward.iter().sum::<Vec3>() / inward.len() as f32,
                };
                // Where the rim nearly doubles back, even width would send the point far off:
                // stop at four widths (a corner of about 30°).
                (point, offset.clamp_length_max(MAX_OFFSET))
            })
            .collect();
        offsets.sort_unstable_by_key(|&(point, _)| point);
        offsets
    }

    /// Whether `edge` is inside the region of `faces`: every face using it is one of them, and at
    /// least two do.
    fn inside_region(&self, faces: &HashSet<u32>, edge: u32) -> bool {
        let mut count = 0;
        for corner in self.edge_corners(edge) {
            if !faces.contains(&self.corner_face(corner)) {
                return false;
            }
            count += 1;
        }
        count >= 2
    }

    /// Copies every attribute value of `domain` from element `from` to element `to`.
    pub(crate) fn copy_values(&mut self, domain: Domain, from: u32, to: u32) {
        for attribute in self.attributes.iter_mut().filter(|a| a.domain == domain) {
            attribute.values.copy(from, to);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::promote::tests::{grid, promote_one, split_cube};
    use super::super::{SelectDomain, SelectOp};
    use super::*;

    fn counts(mesh: &PolygonMesh) -> (u32, u32, u32) {
        mesh.validate().unwrap();
        (mesh.point_count(), mesh.edge_count(), mesh.face_count())
    }

    fn lift(mesh: &mut PolygonMesh, by: [f32; 3]) {
        let selected = mesh.selected_points();
        for &p in &selected {
            let [x, y, z] = mesh.position(p);
            mesh.set_position(p, [x + by[0], y + by[1], z + by[2]]);
        }
        mesh.recompute_normals(&selected);
    }

    #[test]
    fn extruding_a_box_face_adds_a_flat_shaded_section() {
        let (attributes, indices) = split_cube();
        let mut mesh = promote_one(&attributes, &indices);
        assert_eq!(counts(&mesh), (8, 12, 6));
        assert_eq!(mesh.extrude_selected(), None, "nothing selected");

        let top = mesh
            .faces()
            .find(|&f| mesh.face_points(f).all(|p| mesh.position(p)[1] == 1.0))
            .unwrap();
        mesh.select(SelectDomain::Face, &[top], SelectOp::Replace);
        mesh.extrude_selected().unwrap();
        // Four new points, four top and four rising edges, four side faces.
        assert_eq!(counts(&mesh), (12, 20, 10));
        assert!(
            mesh.edges().all(|e| mesh.edge_corners(e).count() == 2),
            "still closed"
        );
        assert_eq!(mesh.selected_points().len(), 4);
        let selected_faces: Vec<u32> = mesh
            .faces()
            .filter(|&f| mesh.is_selected(SelectDomain::Face, f))
            .collect();
        assert_eq!(selected_faces.len(), 1, "the moved top");

        lift(&mut mesh, [0.0, 1.0, 0.0]);
        // Every face winds outwards and keeps flat normals: the box is now two units tall.
        let centre = Vec3::new(0.5, 1.0, 0.5);
        let normal = mesh.attribute("NORMAL").unwrap();
        for face in mesh.faces() {
            let n = mesh.face_normal(face);
            assert!(n.dot(mesh.face_center(face) - centre) > 0.0, "face {face}");
            for corner in mesh.face_corners(face) {
                let v = normal.values.get_f64(corner);
                let v = Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32);
                assert!((v - n).length() < 1e-5, "face {face}: {v} vs {n}");
            }
        }
        assert!(
            mesh.edges().all(|e| mesh.is_sharp(e)),
            "box edges stay sharp"
        );
    }

    #[test]
    fn extruding_edges_and_points() {
        let (attributes, indices) = grid();
        let fresh = || promote_one(&attributes, &indices);
        let point_at = |mesh: &PolygonMesh, at: [f32; 3]| {
            mesh.points().find(|&p| mesh.position(p) == at).unwrap()
        };

        // A corner face of the 2×2 grid: its four points copied, four side faces.
        let mut mesh = fresh();
        let corner = point_at(&mesh, [0.0, 0.0, 0.0]);
        let face = mesh
            .faces()
            .find(|&f| mesh.face_points(f).any(|p| p == corner))
            .unwrap();
        mesh.select(SelectDomain::Face, &[face], SelectOp::Replace);
        mesh.extrude_selected().unwrap();
        assert_eq!(counts(&mesh), (13, 20, 8));
        lift(&mut mesh, [0.0, 1.0, 0.0]);
        for face in mesh.faces() {
            assert!(
                mesh.face_normal(face).dot(Vec3::Y) > -1e-6,
                "nothing faces down"
            );
        }

        // A boundary edge becomes a face winding with its neighbour.
        let mut mesh = fresh();
        let edge = mesh
            .edge_between(corner, point_at(&mesh, [1.0, 0.0, 0.0]))
            .unwrap();
        mesh.select(SelectDomain::Edge, &[edge], SelectOp::Replace);
        mesh.extrude_selected().unwrap();
        assert_eq!(counts(&mesh), (11, 15, 5));
        lift(&mut mesh, [0.0, 0.0, -1.0]);
        assert!(
            mesh.faces()
                .all(|f| mesh.face_normal(f).dot(Vec3::Y) > 0.99)
        );

        // A lone point becomes an edge.
        let mut mesh = fresh();
        mesh.select(SelectDomain::Point, &[corner], SelectOp::Replace);
        mesh.extrude_selected().unwrap();
        assert_eq!(counts(&mesh), (10, 13, 4));
        assert_eq!(mesh.selected_points().len(), 1);
        assert_ne!(mesh.selected_points(), [corner]);

        // Everything of a closed surface has no rim: nothing to do.
        let (attributes, indices) = split_cube();
        let mut cube = promote_one(&attributes, &indices);
        cube.select_all(true);
        assert_eq!(cube.extrude_selected(), None);
    }

    fn inset(mesh: &mut PolygonMesh, width: f32) {
        let offsets = mesh.inset_offsets();
        let moved: Vec<u32> = offsets.iter().map(|&(p, _)| p).collect();
        for (point, offset) in offsets {
            let at = Vec3::from(mesh.position(point)) + offset * width;
            mesh.set_position(point, at.to_array());
        }
        mesh.recompute_normals(&moved);
    }

    #[test]
    fn insetting_a_box_face_leaves_an_even_flat_border() {
        let (attributes, indices) = split_cube();
        let mut mesh = promote_one(&attributes, &indices);
        let top = mesh
            .faces()
            .find(|&f| mesh.face_points(f).all(|p| mesh.position(p)[1] == 1.0))
            .unwrap();
        mesh.select(SelectDomain::Face, &[top], SelectOp::Replace);
        mesh.inset_selected().unwrap();
        // The top's four border faces replace its four sides' worth of extrusion.
        assert_eq!(counts(&mesh), (12, 20, 10));
        inset(&mut mesh, 0.25);

        let inner: Vec<[f32; 3]> = {
            let mut points: Vec<[f32; 3]> = mesh
                .selected_points()
                .iter()
                .map(|&p| mesh.position(p))
                .collect();
            points.sort_by(|a, b| a.partial_cmp(b).unwrap());
            points
        };
        assert_eq!(
            inner,
            [
                [0.25, 1.0, 0.25],
                [0.25, 1.0, 0.75],
                [0.75, 1.0, 0.25],
                [0.75, 1.0, 0.75]
            ]
        );
        // The border lies in the top: its faces face up, with up normals and no new sharp edges.
        let normal = mesh.attribute("NORMAL").unwrap();
        for face in mesh.faces() {
            if mesh.face_points(face).all(|p| mesh.position(p)[1] == 1.0) {
                assert!((mesh.face_normal(face) - Vec3::Y).length() < 1e-6);
                for corner in mesh.face_corners(face) {
                    assert_eq!(normal.values.get_f64(corner), [0.0, 1.0, 0.0]);
                }
            }
        }
        let sharp = mesh.edges().filter(|&e| mesh.is_sharp(e)).count();
        assert_eq!(sharp, 12, "only the box's own edges");
    }

    #[test]
    fn inset_offsets_keep_the_border_even_along_straight_rims() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        // The two faces along z ∈ [0, 1]: a 2×1 strip with a point halfway along each long side.
        let strip: Vec<u32> = mesh
            .faces()
            .filter(|&f| mesh.face_points(f).all(|p| mesh.position(p)[2] <= 1.0))
            .collect();
        assert_eq!(strip.len(), 2);
        mesh.select(SelectDomain::Face, &strip, SelectOp::Replace);
        mesh.inset_selected().unwrap();
        mesh.validate().unwrap();
        let offsets = mesh.inset_offsets();
        assert_eq!(offsets.len(), 6);
        inset(&mut mesh, 0.2);
        for p in mesh.selected_points() {
            let [x, _, z] = mesh.position(p);
            for (v, low, high) in [(x, 0.2, 1.8), (z, 0.2, 0.8)] {
                assert!(v >= low - 1e-6 && v <= high + 1e-6, "{x}, {z}");
            }
            assert!(
                [0.2, 1.0, 1.8].iter().any(|&e| (x - e).abs() < 1e-6),
                "middle points move straight in: {x}"
            );
        }
        for face in mesh.faces() {
            assert!(mesh.face_normal(face).dot(Vec3::Y) > 0.99, "nothing flips");
        }
    }
}
