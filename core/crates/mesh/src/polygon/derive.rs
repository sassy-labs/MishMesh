//! Deriving: turning a polygon form back into glTF triangle primitives, one per material slot.
//!
//! Faces are triangulated (quads along their shorter diagonal, other polygons by ear clipping in
//! their plane), and each distinct combination of a point and its corner values becomes one
//! vertex, so seams split vertices again. Indices are 16-bit where they fit.

use std::sync::Arc;

use glam::{Vec2, Vec3};

use super::{AttributeValues, Domain, PolygonMesh};
use crate::primitive::{
    AttributeData, Attributes, ComponentType, ElementKind, Encoding, SharedData, Values,
};

/// One derived primitive: triangles for the faces of one material slot.
#[derive(Clone, Debug, PartialEq)]
pub struct DerivedPrimitive {
    pub slot: u32,
    /// Sorted by name, like imported primitives.
    pub attributes: Attributes,
    pub indices: SharedData,
    /// Morph target deltas, one set per target.
    pub targets: Vec<Attributes>,
}

pub(crate) fn vec3(p: [f32; 3]) -> Vec3 {
    Vec3::from_array(p)
}

/// Whether a quad splits along its 0–2 diagonal (else 1–3): the shorter one, 0–2 on a tie, but
/// always through a reflex corner of a concave quad.
pub(crate) fn quad_splits_02(p: [Vec3; 4]) -> bool {
    let normal = (p[2] - p[0]).cross(p[3] - p[1]);
    let reflex = |i: usize| {
        let prev = p[(i + 3) % 4] - p[i];
        let next = p[(i + 1) % 4] - p[i];
        next.cross(prev).dot(normal) < 0.0
    };
    if reflex(0) || reflex(2) {
        return true;
    }
    if reflex(1) || reflex(3) {
        return false;
    }
    p[0].distance_squared(p[2]) <= p[1].distance_squared(p[3])
}

/// A face's triangles, as indices into its corner list.
pub fn triangulate(positions: &[Vec3]) -> Vec<[usize; 3]> {
    match positions.len() {
        3 => vec![[0, 1, 2]],
        4 => {
            let p = [positions[0], positions[1], positions[2], positions[3]];
            if quad_splits_02(p) {
                vec![[0, 1, 2], [0, 2, 3]]
            } else {
                vec![[0, 1, 3], [1, 2, 3]]
            }
        }
        _ => ear_clip(positions),
    }
}

/// Ear clipping in the polygon's plane (Newell's normal). Falls back to a fan for polygons it
/// can't clip (self-intersecting ones).
fn ear_clip(positions: &[Vec3]) -> Vec<[usize; 3]> {
    let n = positions.len();
    let mut normal = Vec3::ZERO;
    for i in 0..n {
        let (a, b) = (positions[i], positions[(i + 1) % n]);
        normal += Vec3::new(
            (a.y - b.y) * (a.z + b.z),
            (a.z - b.z) * (a.x + b.x),
            (a.x - b.x) * (a.y + b.y),
        );
    }
    let normal = normal.normalize_or(Vec3::Z);
    let u = normal.any_orthonormal_vector();
    let v = normal.cross(u);
    let flat: Vec<Vec2> = positions
        .iter()
        .map(|p| Vec2::new(p.dot(u), p.dot(v)))
        .collect();
    let cross = |o: Vec2, a: Vec2, b: Vec2| (a - o).perp_dot(b - o);

    let mut remaining: Vec<usize> = (0..n).collect();
    let mut triangles = Vec::with_capacity(n - 2);
    while remaining.len() > 3 {
        let m = remaining.len();
        let ear = (0..m).find(|&i| {
            let (a, b, c) = (
                remaining[(i + m - 1) % m],
                remaining[i],
                remaining[(i + 1) % m],
            );
            if cross(flat[a], flat[b], flat[c]) <= 0.0 {
                return false;
            }
            remaining.iter().all(|&k| {
                k == a
                    || k == b
                    || k == c
                    || !(cross(flat[a], flat[b], flat[k]) >= 0.0
                        && cross(flat[b], flat[c], flat[k]) >= 0.0
                        && cross(flat[c], flat[a], flat[k]) >= 0.0)
            })
        });
        let Some(i) = ear else {
            // Not a simple polygon: fan the rest.
            for k in 1..m - 1 {
                triangles.push([remaining[0], remaining[k], remaining[k + 1]]);
            }
            return triangles;
        };
        triangles.push([
            remaining[(i + m - 1) % m],
            remaining[i],
            remaining[(i + 1) % m],
        ]);
        remaining.remove(i);
    }
    triangles.push([remaining[0], remaining[1], remaining[2]]);
    triangles
}

/// Accumulates one primitive's vertices.
struct Builder {
    /// Per point slot, the first vertex made from it (`u32::MAX`: none yet); `next` chains the
    /// others, so welding a corner looks only at its own point's vertices.
    first: Vec<u32>,
    next: Vec<u32>,
    /// Per vertex: (point, corner).
    sources: Vec<(u32, u32)>,
    indices: Vec<u32>,
}

/// Fills `out` with a polygon's triangles as corner positions within it, as [`triangulate`].
fn triangulate_into(positions: &[Vec3], out: &mut Vec<[usize; 3]>) {
    out.clear();
    match positions.len() {
        3 => out.push([0, 1, 2]),
        4 => {
            let p = [positions[0], positions[1], positions[2], positions[3]];
            if quad_splits_02(p) {
                out.extend([[0, 1, 2], [0, 2, 3]]);
            } else {
                out.extend([[0, 1, 3], [1, 2, 3]]);
            }
        }
        _ => out.extend(ear_clip(positions)),
    }
}

/// Derives one triangle primitive per material slot, in slot order. Corners of one point with the
/// same corner attribute values become one vertex.
pub fn derive(mesh: &PolygonMesh) -> Vec<DerivedPrimitive> {
    derive_with_sources(mesh)
        .into_iter()
        .map(|(primitive, _)| primitive)
        .collect()
}

/// Each vertex's (point, corner) in a derived primitive, for [`refresh`].
pub type Sources = Arc<Vec<(u32, u32)>>;

/// [`derive`], with each primitive's vertex sources.
pub fn derive_with_sources(mesh: &PolygonMesh) -> Vec<(DerivedPrimitive, Sources)> {
    let corner_attributes: Vec<&super::Attribute> = mesh
        .attributes()
        .iter()
        .filter(|a| a.domain == Domain::Corner)
        .collect();
    let point_slots = mesh.point_slots() as usize;
    let mut builders: std::collections::BTreeMap<u32, Builder> = Default::default();
    let (mut key, mut other) = (Vec::new(), Vec::new());
    let mut positions = Vec::new();
    let mut corners = Vec::new();
    let mut triangles = Vec::new();
    for face in mesh.faces() {
        corners.clear();
        corners.extend(mesh.face_corners(face));
        positions.clear();
        positions.extend(
            corners
                .iter()
                .map(|&c| vec3(mesh.position(mesh.corner_point(c)))),
        );
        let builder = builders
            .entry(mesh.face_slot(face))
            .or_insert_with(|| Builder {
                first: vec![u32::MAX; point_slots],
                next: Vec::new(),
                sources: Vec::new(),
                indices: Vec::new(),
            });
        triangulate_into(&positions, &mut triangles);
        for triangle in &triangles {
            for &k in triangle {
                let corner = corners[k];
                let point = mesh.corner_point(corner);
                key.clear();
                for attribute in &corner_attributes {
                    attribute.values.bits(corner, &mut key);
                }
                let mut vertex = builder.first[point as usize];
                while vertex != u32::MAX {
                    let (_, source) = builder.sources[vertex as usize];
                    other.clear();
                    for attribute in &corner_attributes {
                        attribute.values.bits(source, &mut other);
                    }
                    if other == key {
                        break;
                    }
                    vertex = builder.next[vertex as usize];
                }
                if vertex == u32::MAX {
                    vertex = builder.sources.len() as u32;
                    builder.sources.push((point, corner));
                    builder.next.push(builder.first[point as usize]);
                    builder.first[point as usize] = vertex;
                }
                builder.indices.push(vertex);
            }
        }
    }

    builders
        .into_iter()
        .map(|(slot, builder)| {
            let mut attributes: Attributes = Vec::new();
            let mut positions: Vec<f32> = Vec::with_capacity(builder.sources.len() * 3);
            for &(point, _) in &builder.sources {
                positions.extend_from_slice(&mesh.position(point));
            }
            attributes.push((
                "POSITION".into(),
                Arc::new(AttributeData {
                    encoding: Encoding {
                        component: ComponentType::F32,
                        normalized: false,
                        kind: ElementKind::Vec3,
                    },
                    values: Values::F32(positions),
                }),
            ));
            let mut targets: Vec<Attributes> = Vec::new();
            for attribute in mesh.attributes() {
                let element = |&(point, corner): &(u32, u32)| match attribute.domain {
                    Domain::Point => point,
                    Domain::Corner => corner,
                };
                let values = match &attribute.values {
                    AttributeValues::F32(c) => Values::F32(gather(c, &builder.sources, element)),
                    AttributeValues::U32(c) => Values::U32(gather(c, &builder.sources, element)),
                    AttributeValues::I32(c) => Values::I32(gather(c, &builder.sources, element)),
                };
                let data = Arc::new(AttributeData {
                    encoding: attribute.encoding,
                    values,
                });
                match attribute.target {
                    None => attributes.push((attribute.name.clone(), data)),
                    Some(t) => {
                        let t = t as usize;
                        if targets.len() <= t {
                            targets.resize_with(t + 1, Vec::new);
                        }
                        targets[t].push((attribute.name.clone(), data));
                    }
                }
            }
            attributes.sort_by(|a, b| a.0.cmp(&b.0));
            for target in &mut targets {
                target.sort_by(|a, b| a.0.cmp(&b.0));
            }
            let component = if builder.sources.len() <= usize::from(u16::MAX) {
                ComponentType::U16
            } else {
                ComponentType::U32
            };
            let primitive = DerivedPrimitive {
                slot,
                attributes,
                indices: Arc::new(AttributeData {
                    encoding: Encoding {
                        component,
                        normalized: false,
                        kind: ElementKind::Scalar,
                    },
                    values: Values::U32(builder.indices),
                }),
                targets,
            };
            (primitive, Arc::new(builder.sources))
        })
        .collect()
}

/// A derived primitive's attributes with those named in `names` (`POSITION` or the mesh's own,
/// not morph targets') taken from `mesh` again, the rest shared. The mesh must have the topology
/// and corner values it was derived from with `sources` (a stroke moving points or painting
/// weights keeps them), though a quad may then split along its other diagonal if derived anew.
pub fn refresh(
    mesh: &PolygonMesh,
    attributes: &Attributes,
    sources: &[(u32, u32)],
    names: &[&str],
) -> Attributes {
    attributes
        .iter()
        .map(|(name, data)| {
            if !names.contains(&name.as_str()) {
                return (name.clone(), data.clone());
            }
            if name == "POSITION" {
                let mut positions: Vec<f32> = Vec::with_capacity(sources.len() * 3);
                for &(point, _) in sources {
                    positions.extend_from_slice(&mesh.position(point));
                }
                let values = Values::F32(positions);
                return (
                    name.clone(),
                    Arc::new(AttributeData {
                        encoding: data.encoding,
                        values,
                    }),
                );
            }
            let Some(attribute) = mesh
                .attributes()
                .iter()
                .find(|a| a.name == *name && a.target.is_none())
            else {
                return (name.clone(), data.clone());
            };
            let element = |&(point, corner): &(u32, u32)| match attribute.domain {
                Domain::Point => point,
                Domain::Corner => corner,
            };
            let values = match &attribute.values {
                AttributeValues::F32(c) => Values::F32(gather(c, sources, element)),
                AttributeValues::U32(c) => Values::U32(gather(c, sources, element)),
                AttributeValues::I32(c) => Values::I32(gather(c, sources, element)),
            };
            (
                name.clone(),
                Arc::new(AttributeData {
                    encoding: attribute.encoding,
                    values,
                }),
            )
        })
        .collect()
}

/// One value per vertex of `column`, each from its source's element.
fn gather<T: Copy + Default>(
    column: &super::Chunked<T>,
    sources: &[(u32, u32)],
    element: impl Fn(&(u32, u32)) -> u32,
) -> Vec<T> {
    let mut out = Vec::with_capacity(sources.len() * column.width());
    for source in sources {
        out.extend_from_slice(column.get(element(source)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::promote::tests::{grid, promote_one, split_cube};
    use super::*;

    /// Triangles as sets of (position, all other attribute values) per corner, rotated so the
    /// smallest corner comes first, for order-independent comparison.
    fn triangle_set(attributes: &Attributes, indices: &AttributeData) -> Vec<Vec<Vec<u64>>> {
        let vertex = |v: usize| -> Vec<u64> {
            attributes
                .iter()
                .filter(|(name, _)| name != "TANGENT")
                .flat_map(|(_, data)| {
                    let w = data.encoding.kind.components();
                    (0..w).map(move |i| data.values.get(v * w + i).to_bits())
                })
                .collect()
        };
        let mut triangles: Vec<Vec<Vec<u64>>> = (0..indices.values.len() / 3)
            .map(|t| {
                let mut corners: Vec<Vec<u64>> = (0..3)
                    .map(|k| vertex(indices.values.get(t * 3 + k) as usize))
                    .collect();
                let smallest = (0..3).min_by_key(|&k| corners[k].clone()).unwrap();
                corners.rotate_left(smallest);
                corners
            })
            .collect();
        triangles.sort();
        triangles
    }

    fn round_trips(attributes: Attributes, indices: AttributeData) {
        let mesh = promote_one(&attributes, &indices);
        let derived = derive(&mesh);
        assert_eq!(derived.len(), 1);
        let out = &derived[0];
        assert_eq!(
            triangle_set(&out.attributes, &out.indices),
            triangle_set(&attributes, &indices)
        );
    }

    #[test]
    fn a_grid_derives_its_original_triangles() {
        let (attributes, indices) = grid();
        round_trips(attributes, indices);
    }

    #[test]
    fn a_split_cube_derives_its_seams_again() {
        let (attributes, indices) = split_cube();
        let mesh = promote_one(&attributes, &indices);
        let derived = derive(&mesh);
        assert_eq!(
            derived[0].attributes[0].1.count(),
            24,
            "one vertex per face corner"
        );
        round_trips(attributes, indices);
    }

    #[test]
    fn polygons_triangulate_by_ear_clipping() {
        // An L-shaped hexagon: fanning from corner 0 would cover the notch.
        let l = [
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
        ]
        .map(vec3);
        let triangles = triangulate(&l);
        assert_eq!(triangles.len(), 4);
        let area: f32 = triangles
            .iter()
            .map(|t| (l[t[1]] - l[t[0]]).cross(l[t[2]] - l[t[0]]).z * 0.5)
            .sum();
        assert!((area - 3.0).abs() < 1e-5, "covers exactly the L: {area}");
        assert!(
            triangles
                .iter()
                .all(|t| (l[t[1]] - l[t[0]]).cross(l[t[2]] - l[t[0]]).z > 0.0),
            "keeps the winding"
        );
    }

    #[test]
    fn concave_quads_split_through_their_reflex_corner() {
        // An arrowhead whose corner 1 is reflex: only the 1–3 diagonal stays inside.
        let dart = [
            [0.0, 0.0, 0.0],
            [1.0, 0.4, 0.0],
            [2.0, 0.0, 0.0],
            [1.0, 2.0, 0.0],
        ]
        .map(vec3);
        assert!(!quad_splits_02(dart));
    }
}
