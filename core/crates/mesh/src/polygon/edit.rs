//! Editing helpers: element selection and normals.
//!
//! Selection is kept consistent across domains, as in Blender: after selecting in one domain,
//! [`PolygonMesh::flush_selection`] derives the others from it. From points, an edge or face is
//! selected when all its points are; from edges, points of selected edges are selected and faces
//! whose edges all are; from faces, the points and edges of selected faces are.

use std::collections::HashMap;

use glam::Vec3;

use super::derive::vec3;
use super::{AttributeValues, Chunked, PolygonMesh, SelectDomain};

/// How a selection request combines with the current selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectOp {
    Replace,
    Add,
    Toggle,
    /// Deselects them.
    Remove,
}

impl PolygonMesh {
    /// Where a ray from `origin` along `direction` first meets a face (each fanned from its first
    /// point into triangles): the distance along the ray, in `direction`'s lengths, and that
    /// triangle's unnormalized normal, by its winding.
    pub fn raycast(&self, origin: Vec3, direction: Vec3) -> Option<(f32, Vec3)> {
        let mut best: Option<(f32, Vec3)> = None;
        for face in self.faces() {
            let mut points = self.face_points(face).map(|p| vec3(self.position(p)));
            let (Some(a), Some(mut b)) = (points.next(), points.next()) else {
                continue;
            };
            for c in points {
                let (e1, e2) = (b - a, c - a);
                b = c;
                let p = direction.cross(e2);
                let det = e1.dot(p);
                if det.abs() < 1e-12 {
                    continue;
                }
                let inv = 1.0 / det;
                let s = origin - a;
                let u = s.dot(p) * inv;
                if !(0.0..=1.0).contains(&u) {
                    continue;
                }
                let q = s.cross(e1);
                let v = direction.dot(q) * inv;
                if v < 0.0 || u + v > 1.0 {
                    continue;
                }
                let t = e2.dot(q) * inv;
                if t > 0.0 && best.is_none_or(|(nearest, _)| t < nearest) {
                    best = Some((t, e1.cross(e2)));
                }
            }
        }
        best
    }

    fn domain_ids(&self, domain: SelectDomain) -> Vec<u32> {
        match domain {
            SelectDomain::Point => self.points().collect(),
            SelectDomain::Edge => self.edges().collect(),
            SelectDomain::Face => self.faces().collect(),
        }
    }

    /// Selects `ids` of `domain` (all of it for `Replace` with no ids clears it), then derives the
    /// other domains' selection.
    pub fn select(&mut self, domain: SelectDomain, ids: &[u32], op: SelectOp) {
        if op == SelectOp::Replace {
            // A new selection starts without soft amounts too.
            self.clear_soft();
            for id in self.domain_ids(domain) {
                self.set_selected(domain, id, false);
            }
        }
        for &id in ids {
            let selected = match op {
                SelectOp::Toggle => !self.is_selected(domain, id),
                SelectOp::Remove => false,
                SelectOp::Replace | SelectOp::Add => true,
            };
            self.set_selected(domain, id, selected);
        }
        self.flush_selection(domain);
    }

    /// How selected point `point` is, from 0 to 1 (ADR-0055): 1 when it's selected, otherwise
    /// its soft amount.
    pub fn amount(&self, point: u32) -> f32 {
        if self.is_selected(SelectDomain::Point, point) {
            1.0
        } else {
            self.soft(point)
        }
    }

    /// An unselected point's soft selection amount, from 0 to 1.
    pub fn soft(&self, point: u32) -> f32 {
        self.points.soft.as_ref().map_or(0.0, |soft| soft.at(point))
    }

    /// Sets a point's soft selection amount (clamped to 0..1).
    pub fn set_soft(&mut self, point: u32, amount: f32) {
        let slots = self.points.slots.slots;
        let soft = self.points.soft.get_or_insert_with(|| Chunked::new(1));
        soft.grow_to(slots);
        soft.put(point, amount.clamp(0.0, 1.0));
    }

    /// Clears every soft selection amount.
    pub fn clear_soft(&mut self) {
        self.points.soft = None;
    }

    /// Points that are selected at all, with how much: selected ones 1, others their soft amount
    /// if above 0.
    pub fn weighted_points(&self) -> Vec<(u32, f32)> {
        self.points()
            .map(|p| (p, self.amount(p)))
            .filter(|&(_, amount)| amount > 0.0)
            .collect()
    }

    /// Selects or deselects everything.
    pub fn select_all(&mut self, selected: bool) {
        self.clear_soft();
        for domain in [SelectDomain::Point, SelectDomain::Edge, SelectDomain::Face] {
            for id in self.domain_ids(domain) {
                self.set_selected(domain, id, selected);
            }
        }
    }

    /// Whether anything is selected (points cover every domain after a flush). Soft amounts
    /// don't count; see [`PolygonMesh::weighted_points`].
    pub fn has_selection(&self) -> bool {
        self.points()
            .any(|p| self.is_selected(SelectDomain::Point, p))
    }

    /// Whether any element of `domain` is selected.
    pub fn has_selected(&self, domain: SelectDomain) -> bool {
        self.domain_ids(domain)
            .into_iter()
            .any(|id| self.is_selected(domain, id))
    }

    /// Selected points, which after a flush include every point of a selected edge or face.
    pub fn selected_points(&self) -> Vec<u32> {
        self.points()
            .filter(|&p| self.is_selected(SelectDomain::Point, p))
            .collect()
    }

    /// Derives the other domains' selection from `from`'s (see the module docs).
    pub fn flush_selection(&mut self, from: SelectDomain) {
        use SelectDomain::{Edge, Face, Point};
        let edges: Vec<u32> = self.edges().collect();
        let faces: Vec<u32> = self.faces().collect();
        match from {
            Point => {
                for &e in &edges {
                    let [a, b] = self.edge_points(e);
                    let s = self.is_selected(Point, a) && self.is_selected(Point, b);
                    self.set_selected(Edge, e, s);
                }
                for &f in &faces {
                    let s = self.face_points(f).all(|p| self.is_selected(Point, p));
                    self.set_selected(Face, f, s);
                }
            }
            Edge => {
                for p in self.points().collect::<Vec<_>>() {
                    let s = self.point_edges(p).any(|e| self.is_selected(Edge, e));
                    self.set_selected(Point, p, s);
                }
                for &f in &faces {
                    let s = self
                        .face_corners(f)
                        .all(|c| self.is_selected(Edge, self.corner_edge(c)));
                    self.set_selected(Face, f, s);
                }
            }
            Face => {
                for &e in &edges {
                    let s = self
                        .edge_corners(e)
                        .any(|c| self.is_selected(Face, self.corner_face(c)));
                    self.set_selected(Edge, e, s);
                }
                for p in self.points().collect::<Vec<_>>() {
                    let s = self.point_edges(p).any(|e| self.is_selected(Edge, e));
                    self.set_selected(Point, p, s);
                }
            }
        }
    }

    /// Deletes the selected elements of `domain` with everything built on them, as Blender does:
    /// deleting points removes their edges and faces; deleting edges removes their faces, and
    /// points left without edges; deleting faces removes them, and edges and points only they
    /// used. Clears the selection. Returns the remaining points whose faces changed, whose normals
    /// need recomputing, or `None` if nothing was selected.
    pub fn delete_selected(&mut self, domain: SelectDomain) -> Option<Vec<u32>> {
        use SelectDomain::{Edge, Face, Point};
        let selected: Vec<u32> = self
            .domain_ids(domain)
            .into_iter()
            .filter(|&id| self.is_selected(domain, id))
            .collect();
        if selected.is_empty() {
            return None;
        }
        let (faces, edges, points): (Vec<u32>, Vec<u32>, Vec<u32>) = match domain {
            Point => {
                let edges: Vec<u32> = selected.iter().flat_map(|&p| self.point_edges(p)).collect();
                let faces = edges
                    .iter()
                    .flat_map(|&e| self.edge_corners(e))
                    .map(|c| self.corner_face(c))
                    .collect();
                (faces, edges, selected)
            }
            Edge => {
                let faces = selected
                    .iter()
                    .flat_map(|&e| self.edge_corners(e))
                    .map(|c| self.corner_face(c))
                    .collect();
                (faces, selected, Vec::new())
            }
            Face => (selected, Vec::new(), Vec::new()),
        };
        let mut faces = faces;
        faces.sort_unstable();
        faces.dedup();

        // Edges and points the deleted faces leave behind may go too.
        let rim_edges: Vec<u32> = faces
            .iter()
            .flat_map(|&f| self.face_corners(f))
            .map(|c| self.corner_edge(c))
            .collect();
        for &face in &faces {
            self.remove_face(face);
        }
        let mut edges = edges;
        if domain == Face {
            edges.extend(rim_edges.iter().filter(|&&e| self.is_loose_edge(e)));
        }
        edges.sort_unstable();
        edges.dedup();
        let mut rim_points: Vec<u32> = edges
            .iter()
            .chain(&rim_edges)
            .flat_map(|&e| self.edge_points(e))
            .collect();
        for &edge in &edges {
            self.remove_edge(edge);
        }
        let mut points = points;
        if domain != Point {
            points.extend(
                rim_points
                    .iter()
                    .filter(|&&p| self.point_edges(p).next().is_none()),
            );
        }
        points.sort_unstable();
        points.dedup();
        for &point in &points {
            self.remove_point(point);
        }
        rim_points.sort_unstable();
        rim_points.dedup();
        rim_points.retain(|&p| self.is_point(p));
        self.select_all(false);
        Some(rim_points)
    }

    /// A face's unit normal (Newell's method, so it works for any polygon), or zero if it's
    /// degenerate.
    pub fn face_normal(&self, face: u32) -> Vec3 {
        let points: Vec<Vec3> = self
            .face_points(face)
            .map(|p| vec3(self.position(p)))
            .collect();
        let mut normal = Vec3::ZERO;
        for (i, a) in points.iter().enumerate() {
            let b = points[(i + 1) % points.len()];
            normal += Vec3::new(
                (a.y - b.y) * (a.z + b.z),
                (a.z - b.z) * (a.x + b.x),
                (a.x - b.x) * (a.y + b.y),
            );
        }
        normal.normalize_or_zero()
    }

    /// A face's centre (the mean of its points).
    pub fn face_center(&self, face: u32) -> Vec3 {
        let mut sum = Vec3::ZERO;
        let mut n = 0.0;
        for p in self.face_points(face) {
            sum += vec3(self.position(p));
            n += 1.0;
        }
        sum / n
    }

    /// Recomputes the `NORMAL` corner values that depend on the moved `points`: every corner of
    /// every point of a face touching one of them. A corner's normal is the angle-weighted mean of
    /// the face normals in its smooth fan, the faces around its point reachable without crossing
    /// a sharp or non-manifold edge. Does nothing for meshes without normals.
    pub fn recompute_normals(&mut self, points: &[u32]) {
        let Some(index) = self
            .attributes()
            .iter()
            .position(|a| a.name == "NORMAL" && a.target.is_none())
        else {
            return;
        };
        let mut affected: Vec<u32> = Vec::new();
        for &p in points {
            if !self.is_point(p) {
                continue;
            }
            for corner in self.point_corners(p) {
                affected.extend(self.face_points(self.corner_face(corner)));
            }
        }
        affected.sort_unstable();
        affected.dedup();

        let mut face_normals: HashMap<u32, Vec3> = HashMap::new();
        let mut updates: Vec<(u32, Vec3)> = Vec::new();
        for p in affected {
            let corners = self.point_corners(p);
            // Union corners at `p` that share a smooth, manifold edge.
            let mut parent: Vec<usize> = (0..corners.len()).collect();
            fn root(parent: &mut [usize], i: usize) -> usize {
                let mut i = i;
                while parent[i] != i {
                    parent[i] = parent[parent[i]];
                    i = parent[i];
                }
                i
            }
            let slot: HashMap<u32, usize> =
                corners.iter().enumerate().map(|(i, &c)| (c, i)).collect();
            for (i, &c) in corners.iter().enumerate() {
                for edge in [self.corner_edge(c), self.corner_edge(self.corner_prev(c))] {
                    if self.is_sharp(edge) || self.edge_corners(edge).count() != 2 {
                        continue;
                    }
                    for other in self.edge_corners(edge) {
                        let at = self.corner_at(other, p);
                        if let Some(&j) = slot.get(&at) {
                            let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                            parent[a] = b;
                        }
                    }
                }
            }
            let mut sums: HashMap<usize, Vec3> = HashMap::new();
            let weighted: Vec<Vec3> = corners
                .iter()
                .map(|&c| {
                    let face = self.corner_face(c);
                    let n = *face_normals
                        .entry(face)
                        .or_insert_with(|| self.face_normal(face));
                    let here = vec3(self.position(p));
                    let next = vec3(self.position(self.corner_point(self.corner_next(c)))) - here;
                    let prev = vec3(self.position(self.corner_point(self.corner_prev(c)))) - here;
                    let angle = if next.length_squared() > 0.0 && prev.length_squared() > 0.0 {
                        next.angle_between(prev)
                    } else {
                        0.0
                    };
                    n * angle
                })
                .collect();
            for (i, w) in weighted.iter().enumerate() {
                *sums.entry(root(&mut parent, i)).or_default() += *w;
            }
            for (i, &c) in corners.iter().enumerate() {
                let sum = sums[&root(&mut parent, i)];
                let face = self.corner_face(c);
                // Degenerate faces (fresh extrusions, say) have no direction yet: keep what's there.
                if let Some(normal) = sum
                    .try_normalize()
                    .or_else(|| face_normals[&face].try_normalize())
                {
                    updates.push((c, normal));
                }
            }
        }
        let attribute = self.attribute_at_mut(index);
        if let AttributeValues::F32(values) = &mut attribute.values {
            for (corner, normal) in updates {
                values.set(corner, &normal.to_array());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::promote::tests::{grid, promote_one, split_cube};
    use super::*;

    #[test]
    fn selecting_faces_selects_their_points_and_edges() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        let face = mesh.faces().next().unwrap();
        mesh.select(SelectDomain::Face, &[face], SelectOp::Replace);
        assert_eq!(mesh.selected_points().len(), 4);
        assert_eq!(
            mesh.edges()
                .filter(|&e| mesh.is_selected(SelectDomain::Edge, e))
                .count(),
            4
        );
        // Selecting the points of a second face from point mode selects that face too.
        let other: Vec<u32> = mesh.face_points(mesh.faces().nth(1).unwrap()).collect();
        mesh.select(SelectDomain::Point, &other, SelectOp::Add);
        assert_eq!(
            mesh.faces()
                .filter(|&f| mesh.is_selected(SelectDomain::Face, f))
                .count(),
            2
        );
        mesh.select(SelectDomain::Face, &[face], SelectOp::Toggle);
        assert_eq!(
            mesh.faces()
                .filter(|&f| mesh.is_selected(SelectDomain::Face, f))
                .count(),
            1
        );
        mesh.select_all(false);
        assert!(!mesh.has_selection());
    }

    #[test]
    fn deleting_removes_what_the_elements_carry() {
        let (attributes, indices) = grid();
        let fresh = || promote_one(&attributes, &indices);
        let point_at = |mesh: &PolygonMesh, at: [f32; 3]| {
            mesh.points().find(|&p| mesh.position(p) == at).unwrap()
        };
        let counts = |mesh: &PolygonMesh| {
            mesh.validate().unwrap();
            (mesh.point_count(), mesh.edge_count(), mesh.face_count())
        };
        // A 2×2 grid of quads: 9 points, 12 edges, 4 faces.
        assert_eq!(counts(&fresh()), (9, 12, 4));
        assert_eq!(fresh().delete_selected(SelectDomain::Point), None);

        // The centre point takes every face and its four spokes, leaving the outer ring.
        let mut mesh = fresh();
        let centre = point_at(&mesh, [1.0, 0.0, 1.0]);
        mesh.select(SelectDomain::Point, &[centre], SelectOp::Replace);
        let rim = mesh.delete_selected(SelectDomain::Point).unwrap();
        assert_eq!(counts(&mesh), (8, 8, 0));
        assert_eq!(rim.len(), 8);
        assert!(!mesh.has_selection());

        // A spoke takes its two faces; every point still has edges.
        let mut mesh = fresh();
        let spoke = mesh
            .edge_between(centre, point_at(&mesh, [1.0, 0.0, 0.0]))
            .unwrap();
        mesh.select(SelectDomain::Edge, &[spoke], SelectOp::Replace);
        mesh.delete_selected(SelectDomain::Edge).unwrap();
        assert_eq!(counts(&mesh), (9, 11, 2));

        // A corner face takes its two outer edges and the corner point, which only it used.
        let mut mesh = fresh();
        let corner = point_at(&mesh, [0.0, 0.0, 0.0]);
        let face = mesh
            .faces()
            .find(|&f| mesh.face_points(f).any(|p| p == corner))
            .unwrap();
        mesh.select(SelectDomain::Face, &[face], SelectOp::Replace);
        let rim = mesh.delete_selected(SelectDomain::Face).unwrap();
        assert_eq!(counts(&mesh), (8, 10, 3));
        assert!(!mesh.is_point(corner));
        assert_eq!(rim.len(), 3, "the face's remaining points");
    }

    #[test]
    fn normals_follow_moved_points_but_stay_split_at_sharp_edges() {
        let (attributes, indices) = split_cube();
        let mut mesh = promote_one(&attributes, &indices);
        // Recomputing an untouched cube keeps its flat, split normals.
        let all: Vec<u32> = mesh.points().collect();
        let before: Vec<Vec<f64>> = (0..mesh.corner_count())
            .map(|c| mesh.attribute("NORMAL").unwrap().values.get_f64(c))
            .collect();
        mesh.recompute_normals(&all);
        for (c, expected) in before.iter().enumerate() {
            let got = mesh.attribute("NORMAL").unwrap().values.get_f64(c as u32);
            for (g, e) in got.iter().zip(expected) {
                assert!((g - e).abs() < 1e-6, "corner {c}: {got:?} vs {expected:?}");
            }
        }
        // Lifting a top corner tilts the normals of the faces around it.
        let top = mesh
            .points()
            .find(|&p| mesh.position(p) == [1.0, 1.0, 1.0])
            .unwrap();
        mesh.set_position(top, [1.0, 2.0, 1.0]);
        mesh.recompute_normals(&[top]);
        let top_face = mesh
            .faces()
            .find(|&f| mesh.face_points(f).all(|p| mesh.position(p)[1] >= 1.0))
            .unwrap();
        let corner = mesh.face_corners(top_face).next().unwrap();
        let n = mesh.attribute("NORMAL").unwrap().values.get_f64(corner);
        assert!(n[1] < 0.99 && n[1] > 0.5, "tilted: {n:?}");
        assert!(
            (Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32) - mesh.face_normal(top_face))
                .length()
                < 1e-5
        );
    }
}
