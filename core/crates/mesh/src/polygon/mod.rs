//! The polygon form: points, edges, faces and corners with BMesh-style adjacency, so faces can
//! have any number of sides and geometry can be non-manifold.
//!
//! - A **point** has a position and one of its edges, the entry into its *disk cycle* (the edges
//!   around it).
//! - An **edge** joins two points and links into the disk cycle of each, and holds one of its
//!   corners, the entry into its *radial cycle* (the corners of the faces that use it).
//! - A **face** holds its first corner and its corner count.
//! - A **corner** is a face's use of a point and of the edge from that point to the next corner's;
//!   it links to the face's next and previous corners and into its edge's radial cycle.
//!
//! Elements live in slot columns: an id is a slot index, local to the mesh, that stays the same
//! while the element lives. Deleting frees the slot for reuse; nothing shifts. Columns are stored in
//! copy-on-write chunks, so cloning a polygon form only copies chunk pointers and an edit pays for
//! the chunks it touches. A chunk that is still the same `Arc` as before an edit didn't change,
//! which is how GPU mirrors find what to upload.
//!
//! Attributes beyond position (UVs, colours, normals, skin data, morph targets) are named columns
//! on the point or corner domain ([`Attribute`]). Faces carry a material slot; what a slot means is
//! up to the owner (the document maps slots to glTF materials).
//!
//! See `docs/architecture/04-mesh-representation.md` and ADR-0013.

mod bevel;
mod derive;
mod dissolve;
mod edit;
mod extrude;
mod flat;
mod loop_cut;
mod merge;
mod promote;
mod rebuild;
pub mod shapes;
mod slice;
mod subdivide;
mod transform;
pub mod unwrap;
pub mod uv;

pub use derive::{DerivedPrimitive, Sources, derive, derive_with_sources, refresh, triangulate};
pub use edit::SelectOp;
pub use flat::{FlatAttribute, FlatMesh, INDEX_ENCODING};
pub use loop_cut::EdgeRing;
pub use promote::{PromoteInput, promote, triangles};
pub use slice::{BisectClear, CutPoint, KnifeView};

use std::sync::Arc;

use crate::primitive::Encoding;

/// "No element": the end of a list, or an unset link.
pub const NONE: u32 = u32::MAX;

/// Elements per storage chunk.
const CHUNK: usize = 4096;

/// A column of per-element values, `width` values per element, in copy-on-write chunks.
#[derive(Clone, Debug)]
pub struct Chunked<T> {
    width: usize,
    chunks: Vec<Arc<Vec<T>>>,
}

impl<T: Copy + Default> Chunked<T> {
    pub fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            chunks: Vec::new(),
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// The values of element `index`.
    pub fn get(&self, index: u32) -> &[T] {
        let (chunk, offset) = (index as usize / CHUNK, index as usize % CHUNK);
        &self.chunks[chunk][offset * self.width..(offset + 1) * self.width]
    }

    /// Mutable values of element `index`, copying its chunk first if anything else shares it.
    pub fn get_mut(&mut self, index: u32) -> &mut [T] {
        let (chunk, offset) = (index as usize / CHUNK, index as usize % CHUNK);
        let width = self.width;
        &mut Arc::make_mut(&mut self.chunks[chunk])[offset * width..(offset + 1) * width]
    }

    pub fn set(&mut self, index: u32, values: &[T]) {
        self.get_mut(index).copy_from_slice(values);
    }

    /// Adds default-filled chunks until `slots` elements fit.
    fn grow_to(&mut self, slots: u32) {
        while self.chunks.len() * CHUNK < slots as usize {
            self.chunks
                .push(Arc::new(vec![T::default(); CHUNK * self.width]));
        }
    }

    /// The storage chunks, for GPU mirrors: an unchanged chunk is the same `Arc`.
    pub fn chunks(&self) -> &[Arc<Vec<T>>] {
        &self.chunks
    }
}

impl<T: Copy + Default> Chunked<T> {
    /// The value of a one-wide column.
    pub fn at(&self, index: u32) -> T {
        self.get(index)[0]
    }

    pub fn put(&mut self, index: u32, value: T) {
        self.get_mut(index)[0] = value;
    }
}

/// Slot bookkeeping for one domain: which slots hold an element, and which are free for reuse.
#[derive(Clone, Debug)]
struct Slots {
    live: Chunked<bool>,
    free: Vec<u32>,
    /// Slots in use or freed; ids are below this.
    slots: u32,
    count: u32,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            live: Chunked::new(1),
            free: Vec::new(),
            slots: 0,
            count: 0,
        }
    }
}

impl Slots {
    /// Takes a free slot (or a new one); the caller grows its columns to `self.slots`.
    fn allocate(&mut self) -> u32 {
        let id = self.free.pop().unwrap_or_else(|| {
            self.slots += 1;
            self.live.grow_to(self.slots);
            self.slots - 1
        });
        self.live.put(id, true);
        self.count += 1;
        id
    }

    fn release(&mut self, id: u32) {
        debug_assert!(self.is_live(id));
        self.live.put(id, false);
        self.free.push(id);
        self.count -= 1;
    }

    fn is_live(&self, id: u32) -> bool {
        id < self.slots && self.live.at(id)
    }

    fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.slots).filter(|&id| self.live.at(id))
    }
}

/// The domain an attribute's values belong to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Domain {
    Point,
    Corner,
}

/// Values of one attribute, matching [`crate::primitive::Values`]' variants.
#[derive(Clone, Debug)]
pub enum AttributeValues {
    F32(Chunked<f32>),
    U32(Chunked<u32>),
    I32(Chunked<i32>),
}

impl AttributeValues {
    fn grow_to(&mut self, slots: u32) {
        match self {
            Self::F32(c) => c.grow_to(slots),
            Self::U32(c) => c.grow_to(slots),
            Self::I32(c) => c.grow_to(slots),
        }
    }

    /// Element `index`'s components as `f64`.
    pub fn get_f64(&self, index: u32) -> Vec<f64> {
        match self {
            Self::F32(c) => c.get(index).iter().map(|&v| f64::from(v)).collect(),
            Self::U32(c) => c.get(index).iter().map(|&v| f64::from(v)).collect(),
            Self::I32(c) => c.get(index).iter().map(|&v| f64::from(v)).collect(),
        }
    }

    /// Element `index`'s components as raw bits, for exact comparison and hashing.
    pub fn bits(&self, index: u32, out: &mut Vec<u32>) {
        match self {
            Self::F32(c) => out.extend(c.get(index).iter().map(|&v| canonical_bits(v))),
            Self::U32(c) => out.extend_from_slice(c.get(index)),
            Self::I32(c) => out.extend(c.get(index).iter().map(|&v| v as u32)),
        }
    }

    pub fn set_f64(&mut self, index: u32, values: &[f64]) {
        match self {
            Self::F32(c) => {
                for (out, &v) in c.get_mut(index).iter_mut().zip(values) {
                    *out = v as f32;
                }
            }
            Self::U32(c) => {
                for (out, &v) in c.get_mut(index).iter_mut().zip(values) {
                    *out = v as u32;
                }
            }
            Self::I32(c) => {
                for (out, &v) in c.get_mut(index).iter_mut().zip(values) {
                    *out = v as i32;
                }
            }
        }
    }

    /// Copies element `from`'s values to element `to`.
    pub fn copy(&mut self, from: u32, to: u32) {
        match self {
            Self::F32(c) => {
                let v = c.get(from).to_vec();
                c.set(to, &v);
            }
            Self::U32(c) => {
                let v = c.get(from).to_vec();
                c.set(to, &v);
            }
            Self::I32(c) => {
                let v = c.get(from).to_vec();
                c.set(to, &v);
            }
        }
    }
}

/// `f32` bits with `-0.0` folded into `0.0`, so equal values compare equal.
pub(crate) fn canonical_bits(value: f32) -> u32 {
    if value == 0.0 { 0 } else { value.to_bits() }
}

/// A named attribute column: `TEXCOORD_0` on corners, `JOINTS_0` on points, and so on. Morph
/// target deltas are point attributes with `target: Some(index)`.
#[derive(Clone, Debug)]
pub struct Attribute {
    pub name: String,
    pub domain: Domain,
    pub target: Option<u32>,
    /// How the values were stored in glTF, to write them back the same way.
    pub encoding: Encoding,
    pub values: AttributeValues,
}

#[derive(Clone, Debug, Default)]
struct Points {
    slots: Slots,
    position: Option<Chunked<[f32; 3]>>,
    edge: Option<Chunked<u32>>,
    selected: Option<Chunked<bool>>,
    /// How selected each unselected point is, from 0 to 1 (soft selection, ADR-0055); `None`
    /// until one is painted.
    soft: Option<Chunked<f32>>,
}

#[derive(Clone, Debug, Default)]
struct Edges {
    slots: Slots,
    points: Option<Chunked<[u32; 2]>>,
    /// Next and previous edge around each endpoint: `[around points[0], around points[1]]`.
    disk_next: Option<Chunked<[u32; 2]>>,
    disk_prev: Option<Chunked<[u32; 2]>>,
    corner: Option<Chunked<u32>>,
    sharp: Option<Chunked<bool>>,
    selected: Option<Chunked<bool>>,
}

#[derive(Clone, Debug, Default)]
struct Faces {
    slots: Slots,
    corner: Option<Chunked<u32>>,
    len: Option<Chunked<u32>>,
    slot: Option<Chunked<u32>>,
    selected: Option<Chunked<bool>>,
}

#[derive(Clone, Debug, Default)]
struct Corners {
    slots: Slots,
    point: Option<Chunked<u32>>,
    edge: Option<Chunked<u32>>,
    face: Option<Chunked<u32>>,
    next: Option<Chunked<u32>>,
    prev: Option<Chunked<u32>>,
    radial_next: Option<Chunked<u32>>,
    radial_prev: Option<Chunked<u32>>,
}

/// Columns are created on first use so `Default` stays cheap; these accessors hide that.
macro_rules! column {
    ($get:ident, $get_mut:ident, $domain:ident . $field:ident : $ty:ty) => {
        fn $get(&self) -> &Chunked<$ty> {
            self.$domain.$field.as_ref().expect("grown before use")
        }
        fn $get_mut(&mut self) -> &mut Chunked<$ty> {
            self.$domain.$field.get_or_insert_with(|| Chunked::new(1))
        }
    };
}

/// A mesh's polygon form. Cloning is cheap (chunk pointers only).
#[derive(Clone, Debug, Default)]
pub struct PolygonMesh {
    points: Points,
    edges: Edges,
    faces: Faces,
    corners: Corners,
    attributes: Vec<Attribute>,
}

impl PolygonMesh {
    pub fn new() -> Self {
        Self::default()
    }

    column!(p_position, p_position_mut, points.position: [f32; 3]);
    column!(p_edge, p_edge_mut, points.edge: u32);
    column!(p_selected, p_selected_mut, points.selected: bool);
    column!(e_points, e_points_mut, edges.points: [u32; 2]);
    column!(e_disk_next, e_disk_next_mut, edges.disk_next: [u32; 2]);
    column!(e_disk_prev, e_disk_prev_mut, edges.disk_prev: [u32; 2]);
    column!(e_corner, e_corner_mut, edges.corner: u32);
    column!(e_sharp, e_sharp_mut, edges.sharp: bool);
    column!(e_selected, e_selected_mut, edges.selected: bool);
    column!(f_corner, f_corner_mut, faces.corner: u32);
    column!(f_len, f_len_mut, faces.len: u32);
    column!(f_slot, f_slot_mut, faces.slot: u32);
    column!(f_selected, f_selected_mut, faces.selected: bool);
    column!(c_point, c_point_mut, corners.point: u32);
    column!(c_edge, c_edge_mut, corners.edge: u32);
    column!(c_face, c_face_mut, corners.face: u32);
    column!(c_next, c_next_mut, corners.next: u32);
    column!(c_prev, c_prev_mut, corners.prev: u32);
    column!(c_radial_next, c_radial_next_mut, corners.radial_next: u32);
    column!(c_radial_prev, c_radial_prev_mut, corners.radial_prev: u32);

    // ---- Counts and iteration ----

    pub fn point_count(&self) -> u32 {
        self.points.slots.count
    }

    pub fn edge_count(&self) -> u32 {
        self.edges.slots.count
    }

    pub fn face_count(&self) -> u32 {
        self.faces.slots.count
    }

    pub fn corner_count(&self) -> u32 {
        self.corners.slots.count
    }

    pub fn points(&self) -> impl Iterator<Item = u32> + '_ {
        self.points.slots.iter()
    }

    pub fn edges(&self) -> impl Iterator<Item = u32> + '_ {
        self.edges.slots.iter()
    }

    pub fn faces(&self) -> impl Iterator<Item = u32> + '_ {
        self.faces.slots.iter()
    }

    pub fn is_point(&self, id: u32) -> bool {
        self.points.slots.is_live(id)
    }

    pub fn is_edge(&self, id: u32) -> bool {
        self.edges.slots.is_live(id)
    }

    pub fn is_face(&self, id: u32) -> bool {
        self.faces.slots.is_live(id)
    }

    // ---- Columns, for GPU mirrors ----

    /// Slots in use or freed per domain: ids are below these.
    pub fn point_slots(&self) -> u32 {
        self.points.slots.slots
    }

    pub fn edge_slots(&self) -> u32 {
        self.edges.slots.slots
    }

    /// Which point slots hold a point.
    pub fn point_live_column(&self) -> &Chunked<bool> {
        &self.points.slots.live
    }

    pub fn edge_live_column(&self) -> &Chunked<bool> {
        &self.edges.slots.live
    }

    /// Point positions; `None` before the first point.
    pub fn position_column(&self) -> Option<&Chunked<[f32; 3]>> {
        self.points.position.as_ref()
    }

    pub fn edge_points_column(&self) -> Option<&Chunked<[u32; 2]>> {
        self.edges.points.as_ref()
    }

    /// The soft selection amounts (ADR-0055), if any point has been given one.
    pub fn soft_column(&self) -> Option<&Chunked<f32>> {
        self.points.soft.as_ref()
    }

    pub fn selected_column(&self, domain: SelectDomain) -> Option<&Chunked<bool>> {
        match domain {
            SelectDomain::Point => self.points.selected.as_ref(),
            SelectDomain::Edge => self.edges.selected.as_ref(),
            SelectDomain::Face => self.faces.selected.as_ref(),
        }
    }

    // ---- Element data ----

    pub fn position(&self, point: u32) -> [f32; 3] {
        self.p_position().at(point)
    }

    pub fn set_position(&mut self, point: u32, position: [f32; 3]) {
        self.p_position_mut().put(point, position);
    }

    pub fn edge_points(&self, edge: u32) -> [u32; 2] {
        self.e_points().at(edge)
    }

    pub fn is_sharp(&self, edge: u32) -> bool {
        self.e_sharp().at(edge)
    }

    pub fn set_sharp(&mut self, edge: u32, sharp: bool) {
        self.e_sharp_mut().put(edge, sharp);
    }

    /// The face's material slot.
    pub fn face_slot(&self, face: u32) -> u32 {
        self.f_slot().at(face)
    }

    pub fn set_face_slot(&mut self, face: u32, slot: u32) {
        self.f_slot_mut().put(face, slot);
    }

    pub fn face_len(&self, face: u32) -> u32 {
        self.f_len().at(face)
    }

    pub fn corner_point(&self, corner: u32) -> u32 {
        self.c_point().at(corner)
    }

    pub fn corner_edge(&self, corner: u32) -> u32 {
        self.c_edge().at(corner)
    }

    pub fn corner_face(&self, corner: u32) -> u32 {
        self.c_face().at(corner)
    }

    pub fn corner_next(&self, corner: u32) -> u32 {
        self.c_next().at(corner)
    }

    pub fn corner_prev(&self, corner: u32) -> u32 {
        self.c_prev().at(corner)
    }

    /// The next corner around the corner's edge (itself if the edge has one face).
    pub fn corner_radial_next(&self, corner: u32) -> u32 {
        self.c_radial_next().at(corner)
    }

    pub fn is_selected(&self, domain: SelectDomain, id: u32) -> bool {
        match domain {
            SelectDomain::Point => self.p_selected().at(id),
            SelectDomain::Edge => self.e_selected().at(id),
            SelectDomain::Face => self.f_selected().at(id),
        }
    }

    pub fn set_selected(&mut self, domain: SelectDomain, id: u32, selected: bool) {
        match domain {
            SelectDomain::Point => self.p_selected_mut().put(id, selected),
            SelectDomain::Edge => self.e_selected_mut().put(id, selected),
            SelectDomain::Face => self.f_selected_mut().put(id, selected),
        }
    }

    // ---- Adjacency ----

    /// The face's corners in order.
    pub fn face_corners(&self, face: u32) -> impl Iterator<Item = u32> + '_ {
        let first = self.f_corner().at(face);
        let mut corner = first;
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let current = corner;
            corner = self.corner_next(current);
            done = corner == first;
            Some(current)
        })
    }

    /// The face's points in order.
    pub fn face_points(&self, face: u32) -> impl Iterator<Item = u32> + '_ {
        self.face_corners(face).map(|c| self.corner_point(c))
    }

    /// The edges around a point (its disk cycle).
    pub fn point_edges(&self, point: u32) -> impl Iterator<Item = u32> + '_ {
        let first = self.p_edge().at(point);
        let mut edge = first;
        let mut done = first == NONE;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let current = edge;
            edge = self.disk_next(current, point);
            done = edge == first;
            Some(current)
        })
    }

    /// The corners of the faces that use an edge (its radial cycle).
    pub fn edge_corners(&self, edge: u32) -> impl Iterator<Item = u32> + '_ {
        let first = self.e_corner().at(edge);
        let mut corner = first;
        let mut done = first == NONE;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let current = corner;
            corner = self.corner_radial_next(current);
            done = corner == first;
            Some(current)
        })
    }

    /// The corners that use a point, across all its faces.
    pub fn point_corners(&self, point: u32) -> Vec<u32> {
        let mut corners: Vec<u32> = self
            .point_edges(point)
            .flat_map(|edge| self.edge_corners(edge))
            .map(|corner| self.corner_at(corner, point))
            .collect();
        corners.sort_unstable();
        corners.dedup();
        corners
    }

    /// The corner at `point` of the face that `corner` belongs to, where `corner`'s edge touches
    /// `point`: `corner` itself if it starts there, else the next one.
    pub fn corner_at(&self, corner: u32, point: u32) -> u32 {
        if self.corner_point(corner) == point {
            corner
        } else {
            self.corner_next(corner)
        }
    }

    /// The edge joining `a` and `b`, if there is one.
    pub fn edge_between(&self, a: u32, b: u32) -> Option<u32> {
        self.point_edges(a).find(|&e| {
            let [p, q] = self.edge_points(e);
            (p == a && q == b) || (p == b && q == a)
        })
    }

    /// The other endpoint of `edge`.
    pub fn other_point(&self, edge: u32, point: u32) -> u32 {
        let [a, b] = self.edge_points(edge);
        if a == point { b } else { a }
    }

    fn side(&self, edge: u32, point: u32) -> usize {
        usize::from(self.edge_points(edge)[0] != point)
    }

    fn disk_next(&self, edge: u32, point: u32) -> u32 {
        self.e_disk_next().at(edge)[self.side(edge, point)]
    }

    fn set_disk_next(&mut self, edge: u32, point: u32, next: u32) {
        let side = self.side(edge, point);
        self.e_disk_next_mut().get_mut(edge)[0][side] = next;
    }

    fn disk_prev(&self, edge: u32, point: u32) -> u32 {
        self.e_disk_prev().at(edge)[self.side(edge, point)]
    }

    fn set_disk_prev(&mut self, edge: u32, point: u32, prev: u32) {
        let side = self.side(edge, point);
        self.e_disk_prev_mut().get_mut(edge)[0][side] = prev;
    }

    // ---- Attributes ----

    pub fn attributes(&self) -> &[Attribute] {
        &self.attributes
    }

    pub fn attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes
            .iter()
            .find(|a| a.name == name && a.target.is_none())
    }

    pub fn attribute_mut(&mut self, name: &str) -> Option<&mut Attribute> {
        self.attributes
            .iter_mut()
            .find(|a| a.name == name && a.target.is_none())
    }

    /// Adds an attribute column, filled with zeros. Returns its index in [`Self::attributes`].
    pub fn add_attribute(
        &mut self,
        name: &str,
        domain: Domain,
        target: Option<u32>,
        encoding: Encoding,
        mut values: AttributeValues,
    ) -> usize {
        values.grow_to(match domain {
            Domain::Point => self.points.slots.slots,
            Domain::Corner => self.corners.slots.slots,
        });
        self.attributes.push(Attribute {
            name: name.to_owned(),
            domain,
            target,
            encoding,
            values,
        });
        self.attributes.len() - 1
    }

    /// Removes the attribute at `index` in [`Self::attributes`].
    pub fn remove_attribute(&mut self, index: usize) -> Attribute {
        self.attributes.remove(index)
    }

    pub fn attribute_at_mut(&mut self, index: usize) -> &mut Attribute {
        &mut self.attributes[index]
    }

    fn grow_attributes(&mut self, domain: Domain) {
        let slots = match domain {
            Domain::Point => self.points.slots.slots,
            Domain::Corner => self.corners.slots.slots,
        };
        for attribute in self.attributes.iter_mut().filter(|a| a.domain == domain) {
            attribute.values.grow_to(slots);
        }
    }

    // ---- Construction ----

    pub fn add_point(&mut self, position: [f32; 3]) -> u32 {
        let id = self.points.slots.allocate();
        let slots = self.points.slots.slots;
        self.p_position_mut().grow_to(slots);
        self.p_edge_mut().grow_to(slots);
        self.p_selected_mut().grow_to(slots);
        self.grow_attributes(Domain::Point);
        self.set_position(id, position);
        self.p_edge_mut().put(id, NONE);
        self.p_selected_mut().put(id, false);
        if let Some(soft) = &mut self.points.soft {
            soft.grow_to(slots);
            soft.put(id, 0.0);
        }
        id
    }

    /// The edge joining `a` and `b`, created if it doesn't exist yet.
    pub fn ensure_edge(&mut self, a: u32, b: u32) -> u32 {
        assert_ne!(a, b, "an edge needs two different points");
        if let Some(edge) = self.edge_between(a, b) {
            return edge;
        }
        let id = self.edges.slots.allocate();
        let slots = self.edges.slots.slots;
        self.e_points_mut().grow_to(slots);
        self.e_disk_next_mut().grow_to(slots);
        self.e_disk_prev_mut().grow_to(slots);
        self.e_corner_mut().grow_to(slots);
        self.e_sharp_mut().grow_to(slots);
        self.e_selected_mut().grow_to(slots);
        self.e_points_mut().put(id, [a, b]);
        self.e_corner_mut().put(id, NONE);
        self.e_sharp_mut().put(id, false);
        self.e_selected_mut().put(id, false);
        self.e_disk_next_mut().put(id, [id, id]);
        self.e_disk_prev_mut().put(id, [id, id]);
        for point in [a, b] {
            self.disk_insert(id, point);
        }
        id
    }

    /// Links `edge` into `point`'s disk cycle.
    fn disk_insert(&mut self, edge: u32, point: u32) {
        let first = self.p_edge().at(point);
        if first == NONE {
            self.p_edge_mut().put(point, edge);
            self.set_disk_next(edge, point, edge);
            self.set_disk_prev(edge, point, edge);
        } else {
            let prev = self.disk_prev(first, point);
            self.set_disk_next(prev, point, edge);
            self.set_disk_prev(edge, point, prev);
            self.set_disk_next(edge, point, first);
            self.set_disk_prev(first, point, edge);
        }
    }

    fn disk_remove(&mut self, edge: u32, point: u32) {
        let next = self.disk_next(edge, point);
        let prev = self.disk_prev(edge, point);
        if next == edge {
            self.p_edge_mut().put(point, NONE);
        } else {
            self.set_disk_next(prev, point, next);
            self.set_disk_prev(next, point, prev);
            if self.p_edge().at(point) == edge {
                self.p_edge_mut().put(point, next);
            }
        }
    }

    /// Adds a face through `points` (in winding order, at least three, consecutive ones
    /// different), creating the edges it needs. Corner attributes start at zero.
    pub fn add_face(&mut self, points: &[u32], slot: u32) -> u32 {
        assert!(points.len() >= 3, "a face needs at least three points");
        let face = self.faces.slots.allocate();
        let slots = self.faces.slots.slots;
        self.f_corner_mut().grow_to(slots);
        self.f_len_mut().grow_to(slots);
        self.f_slot_mut().grow_to(slots);
        self.f_selected_mut().grow_to(slots);
        self.f_len_mut().put(face, points.len() as u32);
        self.f_slot_mut().put(face, slot);
        self.f_selected_mut().put(face, false);

        let corners: Vec<u32> = points.iter().map(|_| self.allocate_corner()).collect();
        self.f_corner_mut().put(face, corners[0]);
        let n = points.len();
        for i in 0..n {
            let corner = corners[i];
            let edge = self.ensure_edge(points[i], points[(i + 1) % n]);
            self.c_point_mut().put(corner, points[i]);
            self.c_edge_mut().put(corner, edge);
            self.c_face_mut().put(corner, face);
            self.c_next_mut().put(corner, corners[(i + 1) % n]);
            self.c_prev_mut().put(corner, corners[(i + n - 1) % n]);
            self.radial_insert(corner, edge);
        }
        face
    }

    fn allocate_corner(&mut self) -> u32 {
        let id = self.corners.slots.allocate();
        let slots = self.corners.slots.slots;
        self.c_point_mut().grow_to(slots);
        self.c_edge_mut().grow_to(slots);
        self.c_face_mut().grow_to(slots);
        self.c_next_mut().grow_to(slots);
        self.c_prev_mut().grow_to(slots);
        self.c_radial_next_mut().grow_to(slots);
        self.c_radial_prev_mut().grow_to(slots);
        self.grow_attributes(Domain::Corner);
        id
    }

    fn radial_insert(&mut self, corner: u32, edge: u32) {
        let first = self.e_corner().at(edge);
        if first == NONE {
            self.e_corner_mut().put(edge, corner);
            self.c_radial_next_mut().put(corner, corner);
            self.c_radial_prev_mut().put(corner, corner);
        } else {
            let prev = self.c_radial_prev().at(first);
            self.c_radial_next_mut().put(prev, corner);
            self.c_radial_prev_mut().put(corner, prev);
            self.c_radial_next_mut().put(corner, first);
            self.c_radial_prev_mut().put(first, corner);
        }
    }

    fn radial_remove(&mut self, corner: u32) {
        let edge = self.corner_edge(corner);
        let next = self.c_radial_next().at(corner);
        let prev = self.c_radial_prev().at(corner);
        if next == corner {
            self.e_corner_mut().put(edge, NONE);
        } else {
            self.c_radial_next_mut().put(prev, next);
            self.c_radial_prev_mut().put(next, prev);
            if self.e_corner().at(edge) == corner {
                self.e_corner_mut().put(edge, next);
            }
        }
    }

    /// Removes a face and its corners. Its edges and points stay, even if nothing uses them now.
    pub fn remove_face(&mut self, face: u32) {
        let corners: Vec<u32> = self.face_corners(face).collect();
        for corner in corners {
            self.radial_remove(corner);
            self.corners.slots.release(corner);
        }
        self.faces.slots.release(face);
    }

    /// Removes an edge no face uses.
    pub fn remove_edge(&mut self, edge: u32) {
        assert_eq!(self.e_corner().at(edge), NONE, "the edge still has faces");
        let [a, b] = self.edge_points(edge);
        self.disk_remove(edge, a);
        self.disk_remove(edge, b);
        self.edges.slots.release(edge);
    }

    /// Removes a point no edge uses.
    pub fn remove_point(&mut self, point: u32) {
        assert_eq!(self.p_edge().at(point), NONE, "the point still has edges");
        self.points.slots.release(point);
    }

    /// Whether an edge has no faces.
    pub fn is_loose_edge(&self, edge: u32) -> bool {
        self.e_corner().at(edge) == NONE
    }

    /// Checks every link and count, for tests. Returns the first inconsistency found.
    pub fn validate(&self) -> Result<(), String> {
        let mut corners_seen = 0;
        for face in self.faces() {
            let corners: Vec<u32> = self.face_corners(face).collect();
            if corners.len() as u32 != self.face_len(face) {
                return Err(format!(
                    "face {face}: {} corners, len {}",
                    corners.len(),
                    self.face_len(face)
                ));
            }
            corners_seen += corners.len() as u32;
            for &corner in &corners {
                if !self.corners.slots.is_live(corner) || self.corner_face(corner) != face {
                    return Err(format!("face {face}: corner {corner} doesn't belong to it"));
                }
                let next = self.corner_next(corner);
                if self.corner_prev(next) != corner {
                    return Err(format!("corner {corner}: next/prev mismatch"));
                }
                let edge = self.corner_edge(corner);
                let [a, b] = self.edge_points(edge);
                let (p, q) = (self.corner_point(corner), self.corner_point(next));
                if !((a == p && b == q) || (a == q && b == p)) {
                    return Err(format!(
                        "corner {corner}: edge {edge} doesn't join {p} and {q}"
                    ));
                }
                if !self.edge_corners(edge).any(|c| c == corner) {
                    return Err(format!(
                        "corner {corner}: missing from edge {edge}'s radial cycle"
                    ));
                }
            }
        }
        if corners_seen != self.corner_count() {
            return Err(format!(
                "{} corners, {corners_seen} in faces",
                self.corner_count()
            ));
        }
        for edge in self.edges() {
            let [a, b] = self.edge_points(edge);
            for point in [a, b] {
                if !self.is_point(point) {
                    return Err(format!("edge {edge}: point {point} isn't live"));
                }
                if !self.point_edges(point).any(|e| e == edge) {
                    return Err(format!("edge {edge}: missing from point {point}'s disk"));
                }
                let next = self.disk_next(edge, point);
                if self.disk_prev(next, point) != edge {
                    return Err(format!("edge {edge}: disk links around {point} mismatch"));
                }
            }
            for corner in self.edge_corners(edge) {
                if self.corner_edge(corner) != edge {
                    return Err(format!(
                        "edge {edge}: radial corner {corner} uses another edge"
                    ));
                }
                if self.c_radial_prev().at(self.corner_radial_next(corner)) != corner {
                    return Err(format!("edge {edge}: radial links mismatch"));
                }
            }
        }
        for point in self.points() {
            for edge in self.point_edges(point) {
                let [a, b] = self.edge_points(edge);
                if a != point && b != point {
                    return Err(format!("point {point}: disk edge {edge} doesn't touch it"));
                }
            }
        }
        Ok(())
    }
}

/// The element kinds that can be selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SelectDomain {
    #[default]
    Point,
    Edge,
    Face,
}

mishmesh_store::reflect_unit_enum!(SelectDomain { Point, Edge, Face });

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit cube of six quads, wound counter-clockwise from outside.
    pub(crate) fn cube() -> PolygonMesh {
        let mut mesh = PolygonMesh::new();
        let p: Vec<u32> = (0..8)
            .map(|i| mesh.add_point([(i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32]))
            .collect();
        for face in [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ] {
            mesh.add_face(&face.map(|i| p[i]), 0);
        }
        mesh
    }

    #[test]
    fn a_cube_links_up() {
        let mesh = cube();
        mesh.validate().unwrap();
        assert_eq!(
            (
                mesh.point_count(),
                mesh.edge_count(),
                mesh.face_count(),
                mesh.corner_count()
            ),
            (8, 12, 6, 24)
        );
        for edge in mesh.edges() {
            assert_eq!(
                mesh.edge_corners(edge).count(),
                2,
                "closed: two faces per edge"
            );
        }
        for point in mesh.points() {
            assert_eq!(mesh.point_edges(point).count(), 3);
            assert_eq!(mesh.point_corners(point).len(), 3);
        }
        assert!(mesh.edge_between(0, 1).is_some());
        assert!(mesh.edge_between(0, 7).is_none());
    }

    #[test]
    fn removing_faces_edges_and_points_keeps_links_consistent() {
        let mut mesh = cube();
        let top = mesh.faces().nth(3).unwrap();
        mesh.remove_face(top);
        mesh.validate().unwrap();
        assert_eq!((mesh.face_count(), mesh.corner_count()), (5, 20));
        let loose: Vec<u32> = mesh
            .edges()
            .filter(|&e| mesh.edge_corners(e).count() == 1)
            .collect();
        assert_eq!(loose.len(), 4, "the hole's rim");

        // Remove everything, face by face, then the bare edges and points.
        for face in mesh.faces().collect::<Vec<_>>() {
            mesh.remove_face(face);
            mesh.validate().unwrap();
        }
        for edge in mesh.edges().collect::<Vec<_>>() {
            mesh.remove_edge(edge);
            mesh.validate().unwrap();
        }
        for point in mesh.points().collect::<Vec<_>>() {
            mesh.remove_point(point);
        }
        assert_eq!(
            mesh.point_count() + mesh.edge_count() + mesh.corner_count(),
            0
        );
        // Freed slots are reused.
        let p = mesh.add_point([0.0; 3]);
        assert!(p < 8);
    }

    #[test]
    fn clones_share_untouched_chunks() {
        let mesh = cube();
        let mut edited = mesh.clone();
        edited.set_position(0, [5.0, 5.0, 5.0]);
        assert_eq!(mesh.position(0), [0.0, 0.0, 0.0]);
        assert!(!Arc::ptr_eq(
            &mesh.p_position().chunks()[0],
            &edited.p_position().chunks()[0]
        ));
        assert!(Arc::ptr_eq(
            &mesh.c_point().chunks()[0],
            &edited.c_point().chunks()[0]
        ));
    }

    #[test]
    fn non_manifold_edges_hold_any_number_of_faces() {
        let mut mesh = PolygonMesh::new();
        let a = mesh.add_point([0.0, 0.0, 0.0]);
        let b = mesh.add_point([1.0, 0.0, 0.0]);
        let fins: Vec<u32> = (0..3)
            .map(|i| mesh.add_point([0.5, (i as f32).cos(), (i as f32).sin()]))
            .collect();
        for &fin in &fins {
            mesh.add_face(&[a, b, fin], 0);
        }
        mesh.validate().unwrap();
        let shared = mesh.edge_between(a, b).unwrap();
        assert_eq!(mesh.edge_corners(shared).count(), 3);
    }
}
