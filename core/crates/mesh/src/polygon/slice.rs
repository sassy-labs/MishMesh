//! Slicing: cutting faces along paths, as Blender's knife (K) and bisect.
//!
//! Both come down to *chords*: paths across one face from a point on its boundary to another,
//! perhaps through points inside it. A face cut by chords is replaced by the pieces they split it
//! into; a face that only shares an edge a cut crosses gains the new point on that edge, as loop
//! cut leaves the faces beyond a ring.
//!
//! - The **knife** follows a path of points on the surface. Between two path points it cuts
//!   where a plane meets the faces: the plane through both points and the viewer's eye (or along
//!   the view direction in an orthographic view), so the cut looks straight on screen. The walk
//!   goes face to face from the first point to the second over the surface, never through it, so
//!   faces behind aren't cut. Path points inside a face join the chords on either side of them; a
//!   cut that starts or ends inside a face, without reaching its boundary, is dropped there, as a
//!   face can't hold a dangling edge.
//! - **Bisect** cuts the selected faces where a plane meets them, optionally removing what lies
//!   on one side.

use std::collections::{HashMap, HashSet};

use glam::Vec3;

use super::derive::vec3;
use super::{AttributeValues, Domain, PolygonMesh, SelectDomain, SelectOp};

/// A point a cut passes through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CutPoint {
    /// An existing point.
    Point(u32),
    /// On an edge, `t` of the way from its first point to its second.
    Edge(u32, f32),
    /// Inside a face, at a position (in the face's plane, near enough).
    Inside(u32, [f32; 3]),
}

/// How the knife's cut runs between two path points: in the plane through both and the eye, or
/// along a view direction (orthographic), or, with neither, across the surface (the plane through
/// both points along their faces' normal).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KnifeView {
    Eye(Vec3),
    Direction(Vec3),
    Surface,
}

/// What bisect removes besides cutting: the faces behind the plane (against its normal), or in
/// front of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BisectClear {
    pub inner: bool,
    pub outer: bool,
}

/// One face's chord: its points, the first and last on the face's boundary.
type Chord = (u32, Vec<CutPoint>);

/// Where a corner of a rebuilt face takes its values from.
#[derive(Clone, Debug)]
enum Source {
    Corner(u32),
    /// Between a corner and the next one in its face, `t` of the way.
    Between(u32, u32, f32),
    /// A mix of the face's corners, for a point inside it.
    Mix(Vec<(u32, f64)>),
}

/// What [`PolygonMesh::cut`] did.
struct Cut {
    /// Points of every rebuilt face, whose normals need recomputing.
    touched: Vec<u32>,
    /// The edges along the chords.
    edges: Vec<u32>,
    /// Each replaced face and its pieces.
    replaced: HashMap<u32, Vec<u32>>,
}

/// Parameters closer than this along an edge are the same point.
const SAME_T: f32 = 1e-4;

impl PolygonMesh {
    /// A face-relative cut point for a position on `face`: an existing point or a point on one of
    /// its edges if `at` is within a hair of it (relative to the face's size), or else inside.
    pub fn snap_cut_point(&self, face: u32, at: Vec3) -> CutPoint {
        let points: Vec<u32> = self.face_points(face).collect();
        let size = points
            .iter()
            .map(|&p| vec3(self.position(p)).distance(self.face_center(face)))
            .fold(0.0f32, f32::max);
        let near = size * 1e-4;
        if let Some(&p) = points
            .iter()
            .find(|&&p| vec3(self.position(p)).distance(at) <= near)
        {
            return CutPoint::Point(p);
        }
        for corner in self.face_corners(face) {
            let edge = self.corner_edge(corner);
            let [a, b] = self.edge_points(edge).map(|p| vec3(self.position(p)));
            let ab = b - a;
            if ab.length_squared() == 0.0 {
                continue;
            }
            let t = ((at - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0);
            if (a + ab * t).distance(at) <= near {
                return CutPoint::Edge(edge, t);
            }
        }
        CutPoint::Inside(face, at.to_array())
    }

    /// Where a cut point is.
    pub fn cut_position(&self, point: CutPoint) -> Vec3 {
        match point {
            CutPoint::Point(p) => vec3(self.position(p)),
            CutPoint::Edge(e, t) => {
                let [a, b] = self.edge_points(e).map(|p| vec3(self.position(p)));
                a.lerp(b, t)
            }
            CutPoint::Inside(_, at) => vec3(at),
        }
    }

    /// Whether a cut point refers to live elements.
    pub fn is_cut_point(&self, point: CutPoint) -> bool {
        match point {
            CutPoint::Point(p) => self.is_point(p),
            CutPoint::Edge(e, t) => self.is_edge(e) && (0.0..=1.0).contains(&t),
            CutPoint::Inside(f, at) => self.is_face(f) && at.iter().all(|v| v.is_finite()),
        }
    }

    /// The faces a cut point lies on.
    fn cut_faces(&self, point: CutPoint) -> Vec<u32> {
        let mut faces: Vec<u32> = match point {
            CutPoint::Point(p) => self
                .point_corners(p)
                .into_iter()
                .map(|c| self.corner_face(c))
                .collect(),
            CutPoint::Edge(e, _) => self.edge_corners(e).map(|c| self.corner_face(c)).collect(),
            CutPoint::Inside(f, _) => vec![f],
        };
        faces.sort_unstable();
        faces.dedup();
        faces
    }

    /// Where the plane through `origin` with `normal` (unit) crosses `face`'s boundary: existing
    /// points on it and points on edges whose ends lie on either side. `eps` is how far off the
    /// plane still counts as on it.
    fn plane_crossings(&self, face: u32, origin: Vec3, normal: Vec3, eps: f32) -> Vec<CutPoint> {
        let mut out = Vec::new();
        for corner in self.face_corners(face) {
            let p = self.corner_point(corner);
            let q = self.corner_point(self.corner_next(corner));
            let dp = normal.dot(vec3(self.position(p)) - origin);
            let dq = normal.dot(vec3(self.position(q)) - origin);
            if dp.abs() <= eps {
                out.push(CutPoint::Point(p));
            } else if dq.abs() > eps && (dp < 0.0) != (dq < 0.0) {
                let edge = self.corner_edge(corner);
                let t = dp / (dp - dq);
                let t = if self.edge_points(edge)[0] == p {
                    t
                } else {
                    1.0 - t
                };
                out.push(CutPoint::Edge(edge, t));
            }
        }
        out
    }

    /// The chords the knife cuts along `path` (see the module docs).
    fn knife_chords(&self, path: &[CutPoint], view: KnifeView) -> Vec<Chord> {
        let mut pieces: Vec<Chord> = Vec::new();
        for pair in path.windows(2) {
            self.knife_segment(pair[0], pair[1], view, &mut pieces);
        }
        // Join chords meeting inside a face; drop those that end inside one.
        let mut chords: Vec<Chord> = Vec::new();
        for (face, points) in pieces {
            match chords.last_mut() {
                Some((last, joined))
                    if *last == face
                        && matches!(joined.last(), Some(CutPoint::Inside(..)))
                        && joined.last() == points.first() =>
                {
                    joined.extend_from_slice(&points[1..]);
                }
                _ => chords.push((face, points)),
            }
        }
        chords.retain(|(_, points)| {
            !matches!(points.first(), Some(CutPoint::Inside(..)))
                && !matches!(points.last(), Some(CutPoint::Inside(..)))
        });
        chords
    }

    /// Walks the surface from `a` to `b`, pushing a chord per face crossed.
    fn knife_segment(&self, a: CutPoint, b: CutPoint, view: KnifeView, out: &mut Vec<Chord>) {
        if !self.is_cut_point(a) || !self.is_cut_point(b) {
            return;
        }
        let (pa, pb) = (self.cut_position(a), self.cut_position(b));
        let u = pb - pa;
        if u.length_squared() < 1e-12 {
            return;
        }
        let surface = || {
            let n: Vec3 = self
                .cut_faces(a)
                .into_iter()
                .chain(self.cut_faces(b))
                .map(|f| self.face_normal(f))
                .sum();
            u.cross(n)
        };
        let normal = match view {
            KnifeView::Eye(eye) => (pa - eye).cross(pb - eye),
            KnifeView::Direction(d) => d.cross(u),
            KnifeView::Surface => surface(),
        };
        let normal = if normal.length_squared() > 1e-12 * u.length_squared() {
            normal
        } else {
            surface()
        };
        let Some(normal) = normal.try_normalize() else {
            return;
        };
        let eps = 1e-5 * u.length();
        let along = |point: CutPoint| u.dot(self.cut_position(point) - pa) / u.length_squared();
        const STEP: f32 = 1e-5;
        // Where two faces lead on, the one facing the viewer: the knife cuts what's seen.
        let facing = |face: u32| match view {
            KnifeView::Eye(eye) => self.face_normal(face).dot(eye - self.face_center(face)) > 0.0,
            KnifeView::Direction(d) => self.face_normal(face).dot(d) < 0.0,
            KnifeView::Surface => true,
        };
        let ends = self.cut_faces(b);
        let mut current = a;
        let mut s = 0.0;
        let mut previous: Option<u32> = None;
        for _ in 0..=self.face_count() {
            let candidates: Vec<u32> = self
                .cut_faces(current)
                .into_iter()
                .filter(|&f| Some(f) != previous)
                .collect();
            let mut next: Option<(u32, CutPoint, f32, bool)> = None;
            for &face in &candidates {
                let crossings: Vec<(CutPoint, f32)> = self
                    .plane_crossings(face, pa, normal, eps)
                    .into_iter()
                    .map(|c| (c, along(c)))
                    .collect();
                let ahead = crossings
                    .iter()
                    .filter(|&&(_, t)| t > s + STEP)
                    .min_by(|x, y| x.1.total_cmp(&y.1))
                    .copied();
                // B's face, with nothing in the way: the segment ends here.
                if ends.contains(&face) && ahead.is_none_or(|(_, t)| t >= 1.0 - STEP) {
                    out.push((face, vec![current, b]));
                    return;
                }
                if let Some((point, t)) = ahead {
                    let front = facing(face);
                    if next.is_none_or(|(_, _, best, best_front)| (front, -t) > (best_front, -best))
                    {
                        next = Some((face, point, t, front));
                    }
                }
            }
            let Some((face, point, t, _)) = next else {
                return;
            };
            if t > 1.0 + STEP {
                // Past B without reaching its face: B lies elsewhere along the plane.
                return;
            }
            out.push((face, vec![current, point]));
            previous = Some(face);
            current = point;
            s = t;
        }
    }

    /// The knife's cut along `path` as segments, for previews.
    pub fn knife_preview(&self, path: &[CutPoint], view: KnifeView) -> Vec<[Vec3; 2]> {
        let mut pieces = Vec::new();
        for pair in path.windows(2) {
            self.knife_segment(pair[0], pair[1], view, &mut pieces);
        }
        pieces
            .iter()
            .flat_map(|(_, points)| points.windows(2))
            .map(|pair| [self.cut_position(pair[0]), self.cut_position(pair[1])])
            .collect()
    }

    /// Cuts along `path` (see the module docs) and selects the cut's edges. Returns the points
    /// whose faces changed, or `None` if the path cuts nothing.
    pub fn knife(&mut self, path: &[CutPoint], view: KnifeView) -> Option<Vec<u32>> {
        let chords = self.knife_chords(path, view);
        let cut = self.cut(&chords)?;
        self.select_all(false);
        self.select(SelectDomain::Edge, &cut.edges, SelectOp::Replace);
        Some(cut.touched)
    }

    /// The chords bisect cuts across the selected faces. Faces with an edge in the plane are left
    /// alone (convex faces never have one and both sides too).
    fn bisect_chords(&self, origin: Vec3, normal: Vec3, eps: f32) -> Vec<Chord> {
        let mut chords = Vec::new();
        for face in self.faces() {
            if !self.is_selected(SelectDomain::Face, face) {
                continue;
            }
            let side: Vec<f32> = self
                .face_points(face)
                .map(|p| normal.dot(vec3(self.position(p)) - origin))
                .map(|d| if d.abs() <= eps { 0.0 } else { d.signum() })
                .collect();
            let n = side.len();
            if !side.contains(&1.0) || !side.contains(&-1.0) {
                continue;
            }
            if (0..n).any(|i| side[i] == 0.0 && side[(i + 1) % n] == 0.0) {
                continue;
            }
            // Points on the plane only count where the boundary passes through, not where it
            // touches it and turns back.
            let points: Vec<u32> = self.face_points(face).collect();
            let crossings: Vec<CutPoint> = self
                .plane_crossings(face, origin, normal, eps)
                .into_iter()
                .filter(|c| match *c {
                    CutPoint::Point(p) => {
                        let i = points.iter().position(|&q| q == p).unwrap_or(0);
                        side[(i + n - 1) % n] != side[(i + 1) % n]
                    }
                    _ => true,
                })
                .collect();
            // Pair them up along the line the plane cuts the face's plane in.
            let line = normal.cross(self.face_normal(face));
            let mut sorted: Vec<(f32, CutPoint)> = crossings
                .into_iter()
                .map(|c| (line.dot(self.cut_position(c)), c))
                .collect();
            if !sorted.len().is_multiple_of(2) {
                continue;
            }
            sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
            for pair in sorted.chunks(2) {
                chords.push((face, vec![pair[0].1, pair[1].1]));
            }
        }
        chords
    }

    /// Where bisect would cut the selected faces, as segments, for previews.
    pub fn bisect_preview(&self, origin: Vec3, normal: Vec3) -> Vec<[Vec3; 2]> {
        let Some(normal) = normal.try_normalize() else {
            return Vec::new();
        };
        self.bisect_chords(origin, normal, self.plane_eps())
            .iter()
            .map(|(_, points)| [points[0], points[1]].map(|p| self.cut_position(p)))
            .collect()
    }

    /// How far off a plane still counts as on it: a millionth of the mesh's extent.
    fn plane_eps(&self) -> f32 {
        let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for p in self.points() {
            let at = vec3(self.position(p));
            min = min.min(at);
            max = max.max(at);
        }
        (max - min).max_element().max(0.0) * 1e-6
    }

    /// Cuts the selected faces where the plane through `origin` with `normal` meets them, removes
    /// the side(s) `clear` asks for, and selects the cut's edges. Returns the points whose faces
    /// changed, or `None` if nothing changed.
    pub fn bisect(&mut self, origin: Vec3, normal: Vec3, clear: BisectClear) -> Option<Vec<u32>> {
        let normal = normal.try_normalize()?;
        let eps = self.plane_eps();
        let selected: Vec<u32> = self
            .faces()
            .filter(|&f| self.is_selected(SelectDomain::Face, f))
            .collect();
        let chords = self.bisect_chords(origin, normal, eps);
        let cut = self.cut(&chords);
        let (mut touched, edges) = match &cut {
            Some(cut) => (cut.touched.clone(), cut.edges.clone()),
            None => (Vec::new(), Vec::new()),
        };
        if clear.inner || clear.outer {
            let faces: Vec<u32> = selected
                .iter()
                .flat_map(|f| match cut.as_ref().and_then(|c| c.replaced.get(f)) {
                    Some(pieces) => pieces.clone(),
                    None => vec![*f],
                })
                .filter(|&f| {
                    let d: Vec<f32> = self
                        .face_points(f)
                        .map(|p| normal.dot(vec3(self.position(p)) - origin))
                        .collect();
                    (clear.inner && d.iter().all(|&d| d <= eps) && d.iter().any(|&d| d < -eps))
                        || (clear.outer
                            && d.iter().all(|&d| d >= -eps)
                            && d.iter().any(|&d| d > eps))
                })
                .collect();
            touched.extend(self.remove_faces(&faces));
        }
        if cut.is_none() && touched.is_empty() {
            return None;
        }
        let edges: Vec<u32> = edges.into_iter().filter(|&e| self.is_edge(e)).collect();
        self.select_all(false);
        self.select(SelectDomain::Edge, &edges, SelectOp::Replace);
        touched.sort_unstable();
        touched.dedup();
        touched.retain(|&p| self.is_point(p));
        Some(touched)
    }

    /// Removes faces with the edges and points only they used. Returns their remaining points.
    fn remove_faces(&mut self, faces: &[u32]) -> Vec<u32> {
        let edges: Vec<u32> = faces
            .iter()
            .flat_map(|&f| self.face_corners(f))
            .map(|c| self.corner_edge(c))
            .collect();
        for &face in faces {
            self.remove_face(face);
        }
        let mut edges = edges;
        edges.sort_unstable();
        edges.dedup();
        let mut points = Vec::new();
        for edge in edges {
            points.extend(self.edge_points(edge));
            if self.is_loose_edge(edge) {
                self.remove_edge(edge);
            }
        }
        points.sort_unstable();
        points.dedup();
        points.retain(|&p| {
            if self.point_edges(p).next().is_none() {
                self.remove_point(p);
                false
            } else {
                true
            }
        });
        points
    }

    /// Splits faces along `chords`: makes the points chords pass through (on edges, shared by
    /// the faces on either side, and inside faces), rebuilds every face they touch with its pieces
    /// and removes the old ones. Chords that cross another, or join neighbours along an edge,
    /// are skipped. `None` if nothing changed.
    fn cut(&mut self, chords: &[Chord]) -> Option<Cut> {
        // New points on edges, sorted along each edge.
        let mut on_edges: HashMap<u32, Vec<(f32, u32)>> = HashMap::new();
        // New points inside faces, with the face corners their values mix.
        let mut inside: HashMap<u32, Vec<(u32, f64)>> = HashMap::new();
        let mut resolved: Vec<(u32, Vec<u32>)> = Vec::new();
        for (face, points) in chords {
            if !self.is_face(*face) || points.len() < 2 {
                continue;
            }
            let mut ids = Vec::with_capacity(points.len());
            for &point in points {
                let id = match point {
                    CutPoint::Point(p) => p,
                    CutPoint::Edge(e, t) => {
                        let [a, b] = self.edge_points(e);
                        if t <= SAME_T {
                            a
                        } else if t >= 1.0 - SAME_T {
                            b
                        } else if let Some(&(_, p)) = on_edges
                            .get(&e)
                            .and_then(|list| list.iter().find(|(u, _)| (u - t).abs() < SAME_T))
                        {
                            p
                        } else {
                            let at = vec3(self.position(a)).lerp(vec3(self.position(b)), t);
                            let p = self.add_point(at.to_array());
                            self.mix_values(Domain::Point, a, b, t, p);
                            on_edges.entry(e).or_default().push((t, p));
                            p
                        }
                    }
                    CutPoint::Inside(f, at) => {
                        let weights = self.inside_weights(f, vec3(at));
                        let points: Vec<(u32, f64)> = weights
                            .iter()
                            .map(|&(c, w)| (self.corner_point(c), w))
                            .collect();
                        let p = self.add_point(at);
                        self.mix_many(Domain::Point, &points, p);
                        inside.insert(p, weights);
                        p
                    }
                };
                if ids.last() != Some(&id) {
                    ids.push(id);
                }
            }
            if ids.len() >= 2 && ids.first() != ids.last() {
                resolved.push((*face, ids));
            }
        }
        for list in on_edges.values_mut() {
            list.sort_by(|a, b| a.0.total_cmp(&b.0));
        }

        let mut faces: Vec<u32> = on_edges
            .keys()
            .flat_map(|&e| self.edge_corners(e).collect::<Vec<_>>())
            .map(|c| self.corner_face(c))
            .chain(resolved.iter().map(|(f, _)| *f))
            .collect();
        faces.sort_unstable();
        faces.dedup();

        let mut cut = Cut {
            touched: Vec::new(),
            edges: Vec::new(),
            replaced: HashMap::new(),
        };
        let mut chord_edges: Vec<(u32, u32)> = Vec::new();
        for &face in &faces {
            let slot = self.face_slot(face);
            let mut boundary: Vec<(u32, Source)> = Vec::new();
            for corner in self.face_corners(face).collect::<Vec<_>>() {
                let point = self.corner_point(corner);
                boundary.push((point, Source::Corner(corner)));
                let e = self.corner_edge(corner);
                if let Some(list) = on_edges.get(&e) {
                    let forward = self.edge_points(e)[0] == point;
                    let next = self.corner_next(corner);
                    let ordered: Vec<(f32, u32)> = if forward {
                        list.clone()
                    } else {
                        list.iter().rev().map(|&(t, p)| (1.0 - t, p)).collect()
                    };
                    for (t, p) in ordered {
                        boundary.push((p, Source::Between(corner, next, t)));
                    }
                }
            }
            let mut polygons = vec![boundary];
            for (_, ids) in resolved.iter().filter(|(f, _)| *f == face) {
                let (start, end) = (ids[0], ids[ids.len() - 1]);
                let middle = &ids[1..ids.len() - 1];
                let found = polygons.iter().enumerate().find_map(|(k, poly)| {
                    let i = poly.iter().position(|&(p, _)| p == start)?;
                    let j = poly.iter().position(|&(p, _)| p == end)?;
                    Some((k, i, j))
                });
                let Some((k, i, j)) = found else {
                    continue;
                };
                let len = polygons[k].len();
                if middle.is_empty() && ((i + 1) % len == j || (j + 1) % len == i) {
                    continue; // already an edge
                }
                // A chord point inside the face mustn't be on the boundary already.
                if middle
                    .iter()
                    .any(|m| polygons[k].iter().any(|&(p, _)| p == *m))
                {
                    continue;
                }
                let poly = polygons.swap_remove(k);
                let span = |from: usize, to: usize| -> Vec<(u32, Source)> {
                    let count = (to + len - from) % len + 1;
                    (0..count).map(|n| poly[(from + n) % len].clone()).collect()
                };
                let interior = |p: u32| (p, Source::Mix(inside[&p].clone()));
                let mut first = span(i, j);
                first.extend(middle.iter().rev().map(|&p| interior(p)));
                let mut second = span(j, i);
                second.extend(middle.iter().map(|&p| interior(p)));
                polygons.push(first);
                polygons.push(second);
                let path: Vec<u32> = ids.clone();
                chord_edges.extend(path.windows(2).map(|w| (w[0], w[1])));
            }
            if polygons.len() == 1 && polygons[0].len() == self.face_len(face) as usize {
                continue; // untouched
            }
            let mut pieces = Vec::new();
            for poly in &polygons {
                cut.touched.extend(poly.iter().map(|&(p, _)| p));
                pieces.push(self.add_sourced_face(poly, slot));
            }
            cut.replaced.insert(face, pieces);
        }
        if cut.replaced.is_empty() {
            // Nothing to cut: take back any points made.
            for p in on_edges
                .values()
                .flatten()
                .map(|&(_, p)| p)
                .chain(inside.keys().copied())
            {
                self.remove_point(p);
            }
            return None;
        }
        for &face in cut.replaced.keys() {
            self.remove_face(face);
        }
        for (&e, list) in &on_edges {
            let [a, b] = self.edge_points(e);
            let sharp = self.is_sharp(e);
            let chain: Vec<u32> = std::iter::once(a)
                .chain(list.iter().map(|&(_, p)| p))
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
        // Points made inside a face whose chord was skipped belong to nothing.
        for &p in inside.keys() {
            if self.point_edges(p).next().is_none() {
                self.remove_point(p);
            }
        }
        cut.touched.sort_unstable();
        cut.touched.dedup();
        cut.touched.retain(|&p| self.is_point(p));
        let mut seen = HashSet::new();
        cut.edges = chord_edges
            .into_iter()
            .filter_map(|(a, b)| self.edge_between(a, b))
            .filter(|&e| seen.insert(e))
            .collect();
        Some(cut)
    }

    /// Adds a face through `points`, its corners' values taken from each point's source.
    fn add_sourced_face(&mut self, points: &[(u32, Source)], slot: u32) -> u32 {
        let ids: Vec<u32> = points.iter().map(|(p, _)| *p).collect();
        let face = self.add_face(&ids, slot);
        let corners: Vec<u32> = self.face_corners(face).collect();
        for (&corner, (_, source)) in corners.iter().zip(points) {
            match source {
                Source::Corner(from) => self.copy_values(Domain::Corner, *from, corner),
                Source::Between(a, b, t) => self.mix_values(Domain::Corner, *a, *b, *t, corner),
                Source::Mix(mix) => self.mix_many(Domain::Corner, mix, corner),
            }
        }
        face
    }

    /// Weights of `face`'s corners for a point inside it: inverse squared distances, so a point
    /// on a corner takes that corner's values.
    fn inside_weights(&self, face: u32, at: Vec3) -> Vec<(u32, f64)> {
        let corners: Vec<u32> = self.face_corners(face).collect();
        let distances: Vec<f64> = corners
            .iter()
            .map(|&c| f64::from(vec3(self.position(self.corner_point(c))).distance_squared(at)))
            .collect();
        if let Some(i) = distances.iter().position(|&d| d < 1e-18) {
            return vec![(corners[i], 1.0)];
        }
        let total: f64 = distances.iter().map(|d| 1.0 / d).sum();
        corners
            .iter()
            .zip(&distances)
            .map(|(&c, d)| (c, 1.0 / d / total))
            .collect()
    }

    /// Sets element `to`'s values of `domain` to a weighted mix of others'. Values that can't be
    /// blended take the most weighted source's: integers, and skin joints with their weights.
    fn mix_many(&mut self, domain: Domain, mix: &[(u32, f64)], to: u32) {
        let strongest = mix
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(to, |m| m.0);
        for attribute in self.attributes.iter_mut().filter(|x| x.domain == domain) {
            let blend = matches!(attribute.values, AttributeValues::F32(_))
                && !attribute.name.starts_with("JOINTS_")
                && !attribute.name.starts_with("WEIGHTS_");
            if blend {
                let mut sum: Vec<f64> = Vec::new();
                for &(id, w) in mix {
                    let v = attribute.values.get_f64(id);
                    sum.resize(v.len(), 0.0);
                    for (s, x) in sum.iter_mut().zip(v) {
                        *s += x * w;
                    }
                }
                attribute.values.set_f64(to, &sum);
            } else {
                attribute.values.copy(strongest, to);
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

    fn point_at(mesh: &PolygonMesh, at: [f32; 3]) -> u32 {
        mesh.points().find(|&p| mesh.position(p) == at).unwrap()
    }

    fn face_at(mesh: &PolygonMesh, at: Vec3) -> u32 {
        mesh.faces()
            .find(|&f| mesh.face_center(f).distance(at) < 1e-5)
            .unwrap()
    }

    fn selected_edges(mesh: &PolygonMesh) -> Vec<u32> {
        mesh.edges()
            .filter(|&e| mesh.is_selected(SelectDomain::Edge, e))
            .collect()
    }

    /// The grid is on y = 0, seen from above.
    const ABOVE: KnifeView = KnifeView::Direction(Vec3::NEG_Y);

    #[test]
    fn the_knife_cuts_across_faces_from_edge_to_edge() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        assert_eq!(counts(&mesh), (9, 12, 4));
        // From the left boundary's middle of the near row to the right one: across two quads
        // and the edge between them.
        let left = mesh.snap_cut_point(
            face_at(&mesh, Vec3::new(0.5, 0.0, 0.5)),
            Vec3::new(0.0, 0.0, 0.5),
        );
        assert!(matches!(left, CutPoint::Edge(..)));
        let right = mesh.snap_cut_point(
            face_at(&mesh, Vec3::new(1.5, 0.0, 0.5)),
            Vec3::new(2.0, 0.0, 0.5),
        );
        assert_eq!(mesh.knife_preview(&[left, right], ABOVE).len(), 2);
        let touched = mesh.knife(&[left, right], ABOVE).unwrap();
        // Three new points, two new edges across, the three split edges' extra pieces; the two
        // quads are four now.
        assert_eq!(counts(&mesh), (12, 12 + 3 + 2, 6));
        assert!(touched.len() >= 3);
        let cut = selected_edges(&mesh);
        assert_eq!(cut.len(), 2);
        for e in cut {
            for p in mesh.edge_points(e) {
                assert_eq!(mesh.position(p)[2], 0.5);
            }
        }
        // UVs carry on across the new corners (u = x / 2, v = z / 2).
        let uv = mesh.attribute("TEXCOORD_0").unwrap();
        for face in mesh.faces() {
            for corner in mesh.face_corners(face) {
                let [x, _, z] = mesh.position(mesh.corner_point(corner));
                let got = uv.values.get_f64(corner);
                assert!((got[0] - f64::from(x) / 2.0).abs() < 1e-6);
                assert!((got[1] - f64::from(z) / 2.0).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn knife_points_inside_a_face_bend_the_cut_and_dangling_ends_drop() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        let face = face_at(&mesh, Vec3::new(0.5, 0.0, 0.5));
        let corner = point_at(&mesh, [0.0, 0.0, 0.0]);
        let inside = mesh.snap_cut_point(face, Vec3::new(0.6, 0.0, 0.3));
        assert!(matches!(inside, CutPoint::Inside(..)));
        let far = point_at(&mesh, [1.0, 0.0, 1.0]);
        // Corner to corner through a point inside: one face becomes two, with a bent cut.
        mesh.knife(
            &[CutPoint::Point(corner), inside, CutPoint::Point(far)],
            ABOVE,
        )
        .unwrap();
        assert_eq!(counts(&mesh), (10, 14, 5));
        assert_eq!(selected_edges(&mesh).len(), 2);

        // A cut that ends inside a face changes nothing.
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        let face = face_at(&mesh, Vec3::new(0.5, 0.0, 0.5));
        let start = mesh.snap_cut_point(face, Vec3::new(0.0, 0.0, 0.5));
        let end = mesh.snap_cut_point(face, Vec3::new(0.5, 0.0, 0.5));
        assert!(mesh.knife(&[start, end], ABOVE).is_none());
        assert_eq!(counts(&mesh), (9, 12, 4));
    }

    #[test]
    fn the_knife_follows_the_surface_round_a_box_not_through_it() {
        let (attributes, indices) = split_cube();
        let mut mesh = promote_one(&attributes, &indices);
        // From the middle of the front face (z = 1) over the top edge to the top face's middle,
        // as seen from the front and above: the back and bottom stay whole.
        let front = face_at(&mesh, Vec3::new(0.5, 0.5, 1.0));
        let top = face_at(&mesh, Vec3::new(0.5, 1.0, 0.5));
        let a = mesh.snap_cut_point(front, Vec3::new(0.5, 0.0, 1.0));
        let b = mesh.snap_cut_point(top, Vec3::new(0.5, 1.0, 0.0));
        let eye = Vec3::new(0.5, 5.0, 5.0);
        mesh.knife(&[a, b], KnifeView::Eye(eye)).unwrap();
        // Front and top split in two; three new points (bottom-front, top-front, top-back
        // edges' middles).
        assert_eq!(counts(&mesh).2, 8);
        assert_eq!(mesh.point_count(), 11);
        assert_eq!(selected_edges(&mesh).len(), 2);
        // Still closed: every edge has two faces.
        assert!(mesh.edges().all(|e| mesh.edge_corners(e).count() == 2));
    }

    #[test]
    fn bisect_cuts_the_selection_and_clears_a_side() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        // Only the near row is selected.
        let near: Vec<u32> = mesh
            .faces()
            .filter(|&f| mesh.face_center(f).z < 1.0)
            .collect();
        mesh.select(SelectDomain::Face, &near, SelectOp::Replace);
        let origin = Vec3::new(0.0, 0.0, 0.25);
        assert_eq!(mesh.bisect_preview(origin, Vec3::Z).len(), 2);
        mesh.bisect(origin, Vec3::Z, BisectClear::default())
            .unwrap();
        assert_eq!(counts(&mesh), (12, 17, 6));
        assert_eq!(selected_edges(&mesh).len(), 2);

        // Clearing the inner side (z < 0.25) of everything.
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        mesh.select_all(true);
        mesh.bisect(
            Vec3::new(0.0, 0.0, 0.25),
            Vec3::Z,
            BisectClear {
                inner: true,
                outer: false,
            },
        )
        .unwrap();
        mesh.validate().unwrap();
        assert_eq!(mesh.face_count(), 4);
        assert!(mesh.points().all(|p| mesh.position(p)[2] >= 0.25 - 1e-6));
        // A plane through existing points splits nothing, and a plane missing the mesh does
        // nothing at all.
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        mesh.select_all(true);
        assert!(
            mesh.bisect(Vec3::new(0.0, 0.0, 1.0), Vec3::Z, BisectClear::default())
                .is_none()
        );
        assert!(
            mesh.bisect(Vec3::new(0.0, 0.0, 9.0), Vec3::Z, BisectClear::default())
                .is_none()
        );
        assert_eq!(counts(&mesh), (9, 12, 4));
    }

    #[test]
    fn bisect_cuts_diagonally_through_corners() {
        let (attributes, indices) = grid();
        let mut mesh = promote_one(&attributes, &indices);
        mesh.select_all(true);
        // The diagonal x = z through three points: the two quads on it split corner to corner.
        let normal = Vec3::new(1.0, 0.0, -1.0);
        mesh.bisect(Vec3::ZERO, normal, BisectClear::default())
            .unwrap();
        assert_eq!(counts(&mesh), (9, 14, 6));
        assert_eq!(selected_edges(&mesh).len(), 2);
    }
}
