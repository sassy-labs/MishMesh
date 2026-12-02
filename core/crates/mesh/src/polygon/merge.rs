//! Merge: selected points welded into one, as Blender's M menu: all at their centre, each
//! connected group at its own centre (collapse), or those closer than a distance (by distance).
//!
//! Welding replaces points by survivors: faces through them are rebuilt on the survivors, losing
//! a corner wherever two in a row became the same point; a face left with fewer than three
//! points, or passing a point twice, goes, as does a face that now repeats another's points. Edges
//! carry over to the survivors (so a collapsed face can leave its edge), sharp if any edge they
//! came from was.

use std::collections::{BTreeSet, HashMap, HashSet};

use glam::Vec3;

use super::{Domain, PolygonMesh, SelectDomain};

impl PolygonMesh {
    /// Merges all selected points into one at their centre. Returns the points whose faces
    /// changed, or `None` if fewer than two are selected.
    pub fn merge_at_center(&mut self) -> Option<Vec<u32>> {
        let selected = self.selected_points();
        self.merge_groups(vec![selected], true)
    }

    /// Merges each connected group of selected points (joined by selected edges) into one at its
    /// centre. Returns the points whose faces changed, or `None` if no group has two points.
    pub fn merge_collapse(&mut self) -> Option<Vec<u32>> {
        let selected = self.selected_points();
        let index: HashMap<u32, usize> =
            selected.iter().enumerate().map(|(i, &p)| (p, i)).collect();
        let mut parent: Vec<usize> = (0..selected.len()).collect();
        for edge in self.edges() {
            let [a, b] = self.edge_points(edge);
            if let (Some(&i), Some(&j)) = (index.get(&a), index.get(&b)) {
                let (i, j) = (root(&mut parent, i), root(&mut parent, j));
                parent[i] = j;
            }
        }
        self.merge_groups(groups(&selected, &mut parent), true)
    }

    /// Merges selected points closer than `distance` to one another; each group keeps its first
    /// point where it is. Returns the points whose faces changed, or `None` if none were close.
    pub fn merge_by_distance(&mut self, distance: f32) -> Option<Vec<u32>> {
        let selected = self.selected_points();
        let mut order: Vec<usize> = (0..selected.len()).collect();
        let at = |i: usize| Vec3::from(self.position(selected[i]));
        order.sort_by(|&a, &b| at(a).x.total_cmp(&at(b).x));
        let mut parent: Vec<usize> = (0..selected.len()).collect();
        // Sweep along x: only points within `distance` in x can be close.
        for (k, &i) in order.iter().enumerate() {
            for &j in &order[k + 1..] {
                if at(j).x - at(i).x > distance {
                    break;
                }
                if at(i).distance(at(j)) <= distance {
                    let (i, j) = (root(&mut parent, i), root(&mut parent, j));
                    parent[i] = j;
                }
            }
        }
        self.merge_groups(groups(&selected, &mut parent), false)
    }

    /// Welds each group (of two or more points) into its first point, moved to the group's
    /// centre if `centre`. Selects the survivors.
    fn merge_groups(&mut self, groups: Vec<Vec<u32>>, centre: bool) -> Option<Vec<u32>> {
        let groups: Vec<Vec<u32>> = groups.into_iter().filter(|g| g.len() > 1).collect();
        if groups.is_empty() {
            return None;
        }
        let mut survivor: HashMap<u32, u32> = HashMap::new();
        for group in &groups {
            for &point in &group[1..] {
                survivor.insert(point, group[0]);
            }
            if centre {
                let sum: Vec3 = group.iter().map(|&p| Vec3::from(self.position(p))).sum();
                self.set_position(group[0], (sum / group.len() as f32).to_array());
            }
        }
        let welded = |p: u32| survivor.get(&p).copied().unwrap_or(p);

        // Everything touching a merged point is rebuilt.
        let edges: Vec<u32> = {
            let mut edges: Vec<u32> = survivor
                .keys()
                .flat_map(|&p| self.point_edges(p).collect::<Vec<_>>())
                .collect();
            edges.sort_unstable();
            edges.dedup();
            edges
        };
        let faces: Vec<u32> = {
            let mut faces: Vec<u32> = edges
                .iter()
                .flat_map(|&e| self.edge_corners(e).collect::<Vec<_>>())
                .map(|c| self.corner_face(c))
                .collect();
            faces.sort_unstable();
            faces.dedup();
            faces
        };
        let carried: Vec<([u32; 2], bool)> = edges
            .iter()
            .filter_map(|&e| {
                let [a, b] = self.edge_points(e).map(welded);
                (a != b).then(|| ([a, b], self.is_sharp(e)))
            })
            .collect();

        // Each rebuilt face: its points and the corners their values come from.
        let mut rebuilt: Vec<(Vec<(u32, u32)>, u32)> = Vec::new();
        for &face in &faces {
            let mut points: Vec<(u32, u32)> = Vec::new();
            for corner in self.face_corners(face) {
                let point = welded(self.corner_point(corner));
                if points.last().map(|&(p, _)| p) != Some(point) {
                    points.push((point, corner));
                }
            }
            while points.len() > 1 && points[0].0 == points[points.len() - 1].0 {
                points.pop();
            }
            let distinct: HashSet<u32> = points.iter().map(|&(p, _)| p).collect();
            if points.len() >= 3 && distinct.len() == points.len() {
                rebuilt.push((points, self.face_slot(face)));
            }
        }

        // Faces the rest of the mesh already has, by point set, so merging doesn't double any.
        let old: HashSet<u32> = faces.iter().copied().collect();
        let mut existing: HashSet<BTreeSet<u32>> = HashSet::new();
        let mut near: Vec<u32> = rebuilt
            .iter()
            .flat_map(|(points, _)| points.iter().map(|&(p, _)| p))
            .collect();
        near.sort_unstable();
        near.dedup();
        for &point in &near {
            for corner in self.point_corners(point) {
                let face = self.corner_face(corner);
                if !old.contains(&face) {
                    existing.insert(self.face_points(face).collect());
                }
            }
        }
        // New faces go in before the old ones go, so the corners they copy from still exist.
        for (points, slot) in rebuilt {
            let key: BTreeSet<u32> = points.iter().map(|&(p, _)| p).collect();
            if !existing.insert(key) {
                continue;
            }
            let ids: Vec<u32> = points.iter().map(|&(p, _)| p).collect();
            let face = self.add_face(&ids, slot);
            let corners: Vec<u32> = self.face_corners(face).collect();
            for (&corner, &(_, from)) in corners.iter().zip(&points) {
                self.copy_values(Domain::Corner, from, corner);
            }
        }
        for &face in &faces {
            self.remove_face(face);
        }
        for &edge in &edges {
            self.remove_edge(edge);
        }
        for &point in survivor.keys() {
            self.remove_point(point);
        }
        for ([a, b], sharp) in carried {
            let edge = self.ensure_edge(a, b);
            if sharp {
                self.set_sharp(edge, true);
            }
        }

        let survivors: Vec<u32> = groups.iter().map(|g| g[0]).collect();
        self.select_all(false);
        self.select(SelectDomain::Point, &survivors, super::SelectOp::Replace);
        near.extend(&survivors);
        near.sort_unstable();
        near.dedup();
        Some(near)
    }
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// The members of each union-find set, in `items` order.
fn groups(items: &[u32], parent: &mut [usize]) -> Vec<Vec<u32>> {
    let mut by_root: HashMap<usize, Vec<u32>> = HashMap::new();
    let mut roots = Vec::new();
    for (i, &item) in items.iter().enumerate() {
        let r = root(parent, i);
        by_root
            .entry(r)
            .or_insert_with(|| {
                roots.push(r);
                Vec::new()
            })
            .push(item);
    }
    roots
        .into_iter()
        .map(|r| by_root.remove(&r).unwrap())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::SelectOp;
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
    fn merging_an_edge_at_its_centre_turns_quads_into_triangles() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        assert_eq!(mesh.merge_at_center(), None, "nothing selected");
        // The middle row's left edge: its two quads become triangles.
        let ends = [
            point_at(&mesh, [0.0, 0.0, 1.0]),
            point_at(&mesh, [1.0, 0.0, 1.0]),
        ];
        mesh.select(SelectDomain::Point, &ends, SelectOp::Replace);
        mesh.merge_at_center().unwrap();
        assert_eq!(counts(&mesh), (8, 11, 4));
        let merged = mesh.selected_points();
        assert_eq!(merged.len(), 1);
        assert_eq!(mesh.position(merged[0]), [0.5, 0.0, 1.0]);
        assert_eq!(mesh.faces().filter(|&f| mesh.face_len(f) == 3).count(), 2);
        // Corner values stay with their corners.
        let uv = mesh.attribute("TEXCOORD_0").unwrap();
        for face in mesh.faces() {
            for corner in mesh.face_corners(face) {
                let [x, _, z] = mesh.position(mesh.corner_point(corner));
                if mesh.corner_point(corner) != merged[0] {
                    assert_eq!(
                        uv.values.get_f64(corner),
                        [f64::from(x) / 2.0, f64::from(z) / 2.0]
                    );
                }
            }
        }
    }

    #[test]
    fn merging_a_whole_face_leaves_a_fan_and_collapse_keeps_groups_apart() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        // A corner quad at its centre: it goes, its two neighbours become triangles.
        let corner = point_at(&mesh, [0.0, 0.0, 0.0]);
        let face = mesh
            .faces()
            .find(|&f| mesh.face_points(f).any(|p| p == corner))
            .unwrap();
        mesh.select(SelectDomain::Face, &[face], SelectOp::Replace);
        mesh.merge_at_center().unwrap();
        assert_eq!(counts(&mesh), (6, 8, 3));

        // Collapse: two separate edges on opposite sides stay two points.
        let mut mesh = promote_one(&attributes, &indices);
        let left = mesh
            .edge_between(
                point_at(&mesh, [0.0, 0.0, 0.0]),
                point_at(&mesh, [0.0, 0.0, 1.0]),
            )
            .unwrap();
        let right = mesh
            .edge_between(
                point_at(&mesh, [2.0, 0.0, 1.0]),
                point_at(&mesh, [2.0, 0.0, 2.0]),
            )
            .unwrap();
        mesh.select(SelectDomain::Edge, &[left, right], SelectOp::Replace);
        mesh.merge_collapse().unwrap();
        assert_eq!(counts(&mesh), (7, 10, 4));
        let mut merged: Vec<[f32; 3]> = mesh
            .selected_points()
            .iter()
            .map(|&p| mesh.position(p))
            .collect();
        merged.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(merged, [[0.0, 0.0, 0.5], [2.0, 0.0, 1.5]]);
    }

    #[test]
    fn merging_by_distance_welds_split_points_and_shared_edges() {
        // A box whose faces don't share points: six separate quads, 24 points.
        let (attributes, indices) = split_cube();
        let mut mesh = promote_one(&attributes, &indices);
        let mut loose = PolygonMesh::new();
        for face in mesh.faces() {
            let points: Vec<u32> = mesh
                .face_points(face)
                .map(|p| loose.add_point(mesh.position(p)))
                .collect();
            loose.add_face(&points, 0);
        }
        mesh = loose;
        assert_eq!(counts(&mesh), (24, 24, 6));
        mesh.select_all(true);
        assert_eq!(mesh.merge_by_distance(1e-4).unwrap().len(), 8);
        assert_eq!(counts(&mesh), (8, 12, 6));
        assert!(
            mesh.edges().all(|e| mesh.edge_corners(e).count() == 2),
            "closed"
        );
        // Nothing else is within reach.
        assert_eq!(mesh.merge_by_distance(1e-4), None);
    }

    #[test]
    fn merging_a_box_flat_removes_doubled_faces() {
        let (attributes, indices) = split_cube();
        let mut mesh = promote_one(&attributes, &indices);
        // Squash the top onto the bottom: each top point onto the one below it.
        mesh.select_all(true);
        let pairs: Vec<Vec<u32>> = mesh
            .points()
            .filter(|&p| mesh.position(p)[1] == 0.0)
            .map(|p| {
                let [x, _, z] = mesh.position(p);
                vec![p, point_at(&mesh, [x, 1.0, z])]
            })
            .collect();
        mesh.merge_groups(pairs, false).unwrap();
        // The sides collapse to edges; the top lands on the bottom and is dropped as a double.
        assert_eq!(counts(&mesh), (4, 4, 1));
    }
}
