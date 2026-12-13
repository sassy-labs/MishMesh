//! The polygon form as flat arrays, for files: live elements numbered from zero in id order,
//! faces as sizes plus a list of their points, edges only where they say something faces don't
//! (sharp, or used by no face). Selection isn't part of it (ADR-0013).

use super::{AttributeValues, Chunked, Domain, PolygonMesh};
use crate::primitive::{AttributeData, ComponentType, ElementKind, Encoding, Values};

/// A polygon form in flat arrays (see the module docs).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlatMesh {
    /// Three per point.
    pub positions: Vec<f32>,
    /// Corner count per face.
    pub face_sizes: Vec<u32>,
    /// Every face's points in winding order, one face after the other.
    pub face_points: Vec<u32>,
    /// Material slot per face.
    pub face_slots: Vec<u32>,
    /// Point pairs of sharp edges (each pair low to high, pairs sorted, as all edge lists).
    pub sharp_edges: Vec<u32>,
    /// Point pairs of edges no face uses.
    pub loose_edges: Vec<u32>,
    /// By domain (points first), target (none first) and name.
    pub attributes: Vec<FlatAttribute>,
}

/// One attribute's values for every point or every corner (faces' corners in order).
#[derive(Clone, Debug, PartialEq)]
pub struct FlatAttribute {
    pub name: String,
    pub domain: Domain,
    /// The morph target a point attribute holds deltas for.
    pub target: Option<u32>,
    pub data: AttributeData,
}

impl PolygonMesh {
    /// The polygon form as flat arrays. Attributes are listed by domain, target and name, so
    /// equal forms give equal arrays whatever order their attributes were added in.
    pub fn to_flat(&self) -> FlatMesh {
        let points: Vec<u32> = self.points().collect();
        let mut number = vec![u32::MAX; self.points.slots.slots as usize];
        for (i, &p) in points.iter().enumerate() {
            number[p as usize] = i as u32;
        }
        let faces: Vec<u32> = self.faces().collect();
        let corners: Vec<u32> = faces.iter().flat_map(|&f| self.face_corners(f)).collect();
        // Edges as sorted point pairs, so the arrays don't depend on edge ids.
        let edges = |keep: &dyn Fn(u32) -> bool| -> Vec<u32> {
            let mut pairs: Vec<[u32; 2]> = self
                .edges()
                .filter(|&e| keep(e))
                .map(|e| {
                    let [a, b] = self.edge_points(e).map(|p| number[p as usize]);
                    [a.min(b), a.max(b)]
                })
                .collect();
            pairs.sort_unstable();
            pairs.into_iter().flatten().collect()
        };
        let mut flat = FlatMesh {
            positions: points.iter().flat_map(|&p| self.position(p)).collect(),
            face_sizes: faces.iter().map(|&f| self.face_len(f)).collect(),
            face_points: corners
                .iter()
                .map(|&c| number[self.corner_point(c) as usize])
                .collect(),
            face_slots: faces.iter().map(|&f| self.face_slot(f)).collect(),
            sharp_edges: edges(&|e| self.is_sharp(e)),
            loose_edges: edges(&|e| self.is_loose_edge(e)),
            attributes: self
                .attributes
                .iter()
                .map(|a| {
                    let ids = match a.domain {
                        Domain::Point => &points,
                        Domain::Corner => &corners,
                    };
                    FlatAttribute {
                        name: a.name.clone(),
                        domain: a.domain,
                        target: a.target,
                        data: AttributeData {
                            encoding: a.encoding,
                            values: match &a.values {
                                AttributeValues::F32(c) => Values::F32(gather(c, ids)),
                                AttributeValues::U32(c) => Values::U32(gather(c, ids)),
                                AttributeValues::I32(c) => Values::I32(gather(c, ids)),
                            },
                        },
                    }
                })
                .collect(),
        };
        flat.attributes.sort_by(|a, b| {
            let key = |x: &FlatAttribute| (x.domain == Domain::Corner, x.target, x.name.clone());
            key(a).cmp(&key(b))
        });
        flat
    }

    /// Builds a polygon form from flat arrays, checking that they describe one.
    pub fn from_flat(flat: &FlatMesh) -> Result<Self, String> {
        if !flat.positions.len().is_multiple_of(3) {
            return Err("positions aren't in threes".into());
        }
        let point_count = flat.positions.len() / 3;
        let faces = flat.face_sizes.len();
        if flat.face_slots.len() != faces {
            return Err("a material slot per face is needed".into());
        }
        let corner_count: usize = flat.face_sizes.iter().map(|&n| n as usize).sum();
        if flat.face_points.len() != corner_count {
            return Err("face points don't add up to the face sizes".into());
        }
        let in_range = |p: &u32| (*p as usize) < point_count;
        if !flat.face_points.iter().all(in_range)
            || !flat.sharp_edges.iter().all(in_range)
            || !flat.loose_edges.iter().all(in_range)
        {
            return Err("a point index is out of range".into());
        }
        if !flat.sharp_edges.len().is_multiple_of(2) || !flat.loose_edges.len().is_multiple_of(2) {
            return Err("edges aren't in pairs".into());
        }

        let mut mesh = PolygonMesh::new();
        let points: Vec<u32> = flat
            .positions
            .chunks(3)
            .map(|p| mesh.add_point([p[0], p[1], p[2]]))
            .collect();
        let mut corners = Vec::with_capacity(corner_count);
        let mut at = 0;
        for (&size, &slot) in flat.face_sizes.iter().zip(&flat.face_slots) {
            let ids: Vec<u32> = flat.face_points[at..at + size as usize]
                .iter()
                .map(|&p| points[p as usize])
                .collect();
            at += size as usize;
            let distinct =
                ids.len() >= 3 && (0..ids.len()).all(|i| ids[i] != ids[(i + 1) % ids.len()]) && {
                    let mut sorted = ids.clone();
                    sorted.sort_unstable();
                    sorted.windows(2).all(|w| w[0] != w[1])
                };
            if !distinct {
                return Err("a face has fewer than three points or repeats one".into());
            }
            let face = mesh.add_face(&ids, slot);
            corners.extend(mesh.face_corners(face));
        }
        for pair in flat.loose_edges.chunks(2) {
            if pair[0] == pair[1] {
                return Err("an edge joins a point to itself".into());
            }
            mesh.ensure_edge(points[pair[0] as usize], points[pair[1] as usize]);
        }
        for pair in flat.sharp_edges.chunks(2) {
            let edge = mesh
                .edge_between(points[pair[0] as usize], points[pair[1] as usize])
                .ok_or("a sharp edge isn't an edge")?;
            mesh.set_sharp(edge, true);
        }
        for attribute in &flat.attributes {
            let ids = match attribute.domain {
                Domain::Point => &points,
                Domain::Corner => &corners,
            };
            let width = attribute.data.encoding.kind.components();
            if attribute.data.values.len() != ids.len() * width {
                return Err(format!(
                    "{} doesn't have a value for each element",
                    attribute.name
                ));
            }
            let values = match &attribute.data.values {
                Values::F32(v) => AttributeValues::F32(scatter(v, width, ids)),
                Values::U32(v) => AttributeValues::U32(scatter(v, width, ids)),
                Values::I32(v) => AttributeValues::I32(scatter(v, width, ids)),
                Values::F64(_) | Values::I64(_) | Values::U64(_) => {
                    return Err(format!(
                        "{} has 64-bit values, which the polygon form doesn't hold",
                        attribute.name
                    ));
                }
            };
            let index = mesh.add_attribute(
                &attribute.name,
                attribute.domain,
                attribute.target,
                attribute.data.encoding,
                AttributeValues::F32(Chunked::new(width)),
            );
            mesh.attribute_at_mut(index).values = values;
        }
        Ok(mesh)
    }
}

/// The encoding flat arrays of point indices are written with.
pub const INDEX_ENCODING: Encoding = Encoding {
    component: ComponentType::U32,
    normalized: false,
    kind: ElementKind::Scalar,
};

fn gather<T: Copy + Default>(column: &Chunked<T>, ids: &[u32]) -> Vec<T> {
    ids.iter()
        .flat_map(|&id| column.get(id).iter().copied())
        .collect()
}

fn scatter<T: Copy + Default>(values: &[T], width: usize, ids: &[u32]) -> Chunked<T> {
    let mut column = Chunked::new(width);
    column.grow_to(ids.iter().max().map_or(0, |&m| m + 1));
    for (&id, value) in ids.iter().zip(values.chunks(width)) {
        column.set(id, value);
    }
    column
}

#[cfg(test)]
mod tests {
    use super::super::promote::tests::{grid, promote_one, split_cube};
    use super::super::{SelectDomain, SelectOp, derive};
    use super::*;

    #[test]
    fn flat_arrays_round_trip_the_polygon_form() {
        for (attributes, indices) in [grid(), split_cube()] {
            let mut mesh = promote_one(&attributes, &indices);
            // Holes in the slots, a loose edge and n-gons, as editing leaves them.
            let face = mesh.faces().next().unwrap();
            mesh.select(SelectDomain::Face, &[face], SelectOp::Replace);
            mesh.delete_selected(SelectDomain::Face).unwrap();
            let a = mesh.add_point([5.0, 5.0, 5.0]);
            let b = mesh.points().find(|&p| p != a).unwrap();
            mesh.ensure_edge(a, b);
            let flat = mesh.to_flat();
            let back = PolygonMesh::from_flat(&flat).unwrap();
            back.validate().unwrap();
            assert_eq!(back.to_flat(), flat);
            // What viewers see is the same, too.
            let derived = |m: &PolygonMesh| {
                derive(m)
                    .into_iter()
                    .map(|d| (d.slot, d.attributes, d.indices))
                    .collect::<Vec<_>>()
            };
            assert_eq!(derived(&back), derived(&mesh));
            assert_eq!(flat.loose_edges.len(), 2);
            assert_eq!(
                flat.sharp_edges.len() / 2,
                mesh.edges().filter(|&e| mesh.is_sharp(e)).count()
            );
        }
    }

    #[test]
    fn broken_flat_arrays_are_refused() {
        let (attributes, indices) = grid();
        let flat = promote_one(&attributes, &indices).to_flat();
        let broken = |change: fn(&mut FlatMesh)| {
            let mut copy = flat.clone();
            change(&mut copy);
            PolygonMesh::from_flat(&copy).unwrap_err()
        };
        broken(|f| {
            f.positions.pop();
        });
        broken(|f| f.face_sizes[0] += 1);
        broken(|f| f.face_points[0] = 99);
        broken(|f| f.face_points[1] = f.face_points[0]);
        broken(|f| f.face_slots.clear());
        broken(|f| f.sharp_edges.extend([0, 8]));
        broken(|f| f.attributes[0].data.values = Values::F32(vec![0.0]));
    }
}
