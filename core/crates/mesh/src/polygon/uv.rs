//! UV sets in the polygon form: islands, moving them and packing them (ADR-0023).
//!
//! A UV set is a two-component attribute (`TEXCOORD_n`), on corners as promotion puts it, or on
//! points. An **island** is a set of faces joined by edges whose UVs match at both ends; a seam
//! is an edge where they don't, so the faces either side belong to different islands.

use std::collections::HashMap;

use super::{Attribute, AttributeValues, Chunked, Domain, PolygonMesh};
use crate::primitive::{ComponentType, ElementKind, Encoding};

/// The name of UV set `index`.
pub fn set_name(index: u32) -> String {
    format!("TEXCOORD_{index}")
}

/// The indices of the UV sets `mesh` has, in order.
pub fn sets(mesh: &PolygonMesh) -> Vec<u32> {
    let mut sets: Vec<u32> = mesh
        .attributes()
        .iter()
        .filter(|a| a.target.is_none())
        .filter_map(|a| a.name.strip_prefix("TEXCOORD_")?.parse().ok())
        .collect();
    sets.sort_unstable();
    sets
}

/// The UV at `corner` in `attribute` (a corner or point attribute).
pub fn corner_uv(mesh: &PolygonMesh, attribute: &Attribute, corner: u32) -> [f32; 2] {
    let element = match attribute.domain {
        Domain::Corner => corner,
        Domain::Point => mesh.corner_point(corner),
    };
    let values = attribute.values.get_f64(element);
    [
        values.first().copied().unwrap_or(0.0) as f32,
        values.get(1).copied().unwrap_or(0.0) as f32,
    ]
}

/// The faces of each island of UV set `name`, each island's faces in ascending order and the
/// islands by their first face. Empty if the mesh has no such set.
pub fn islands(mesh: &PolygonMesh, name: &str) -> Vec<Vec<u32>> {
    let Some(attribute) = mesh.attribute(name) else {
        return Vec::new();
    };
    let faces: Vec<u32> = mesh.faces().collect();
    let index: HashMap<u32, usize> = faces.iter().enumerate().map(|(i, &f)| (f, i)).collect();
    let mut parent: Vec<usize> = (0..faces.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let same =
        |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() <= 1e-6 && (a[1] - b[1]).abs() <= 1e-6;
    for &face in &faces {
        for corner in mesh.face_corners(face) {
            // The face across this corner's edge, and its UVs at the edge's two ends.
            let edge = mesh.corner_edge(corner);
            let point = mesh.corner_point(corner);
            let next = mesh.corner_next(corner);
            for other in mesh.edge_corners(edge) {
                let other_face = mesh.corner_face(other);
                if other_face == face {
                    continue;
                }
                // The other face runs the edge either way; match its corners by point.
                let other_next = mesh.corner_next(other);
                let (at_point, at_next) = if mesh.corner_point(other) == point {
                    (other, other_next)
                } else {
                    (other_next, other)
                };
                if same(
                    corner_uv(mesh, attribute, corner),
                    corner_uv(mesh, attribute, at_point),
                ) && same(
                    corner_uv(mesh, attribute, next),
                    corner_uv(mesh, attribute, at_next),
                ) {
                    let (a, b) = (
                        root(&mut parent, index[&face]),
                        root(&mut parent, index[&other_face]),
                    );
                    if a != b {
                        parent[a.max(b)] = a.min(b);
                    }
                }
            }
        }
    }
    let mut groups: HashMap<usize, Vec<u32>> = HashMap::new();
    for (i, &face) in faces.iter().enumerate() {
        groups.entry(root(&mut parent, i)).or_default().push(face);
    }
    let mut islands: Vec<Vec<u32>> = groups.into_values().collect();
    for island in &mut islands {
        island.sort_unstable();
    }
    islands.sort_unstable_by_key(|island| island[0]);
    islands
}

/// The UV bounds (min, max) of `faces` in `attribute`.
pub fn bounds(mesh: &PolygonMesh, attribute: &Attribute, faces: &[u32]) -> ([f32; 2], [f32; 2]) {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for &face in faces {
        for corner in mesh.face_corners(face) {
            let uv = corner_uv(mesh, attribute, corner);
            for i in 0..2 {
                min[i] = min[i].min(uv[i]);
                max[i] = max[i].max(uv[i]);
            }
        }
    }
    (min, max)
}

/// Moves the UVs of `faces` in set `name` by `offset`. On a point attribute, each point moves
/// once however many of the faces use it. Returns whether the set exists.
pub fn translate(mesh: &mut PolygonMesh, name: &str, faces: &[u32], offset: [f32; 2]) -> bool {
    let Some(domain) = mesh.attribute(name).map(|a| a.domain) else {
        return false;
    };
    let mut elements: Vec<u32> = faces
        .iter()
        .filter(|&&face| mesh.is_face(face))
        .flat_map(|&face| mesh.face_corners(face).collect::<Vec<_>>())
        .map(|corner| match domain {
            Domain::Corner => corner,
            Domain::Point => mesh.corner_point(corner),
        })
        .collect();
    elements.sort_unstable();
    elements.dedup();
    let attribute = mesh.attribute_mut(name).expect("found above");
    for element in elements {
        let mut values = attribute.values.get_f64(element);
        if values.len() >= 2 {
            values[0] += f64::from(offset[0]);
            values[1] += f64::from(offset[1]);
            attribute.values.set_f64(element, &values);
        }
    }
    true
}

/// Where packing puts one island: its UVs become `(uv - from) · scale + to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub scale: f32,
}

/// Lays out boxes of `sizes` (width, height) in the unit square without overlaps, `margin`
/// apart and from the edges, all scaled by one factor, as large as fits: tallest first, left to
/// right on shelves. Returns the factor and each box's lower corner. Boxes are never turned.
pub fn shelf_pack(sizes: &[[f32; 2]], margin: f32) -> (f32, Vec<[f32; 2]>) {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|&a, &b| sizes[b][1].total_cmp(&sizes[a][1]));
    let layout = |scale: f32| -> Option<Vec<[f32; 2]>> {
        let mut at = vec![[0.0; 2]; sizes.len()];
        let (mut x, mut y, mut shelf) = (margin, margin, 0.0f32);
        for &i in &order {
            let [w, h] = [sizes[i][0] * scale, sizes[i][1] * scale];
            if x + w + margin > 1.0 && x > margin {
                x = margin;
                y += shelf + margin;
                shelf = 0.0;
            }
            if x + w + margin > 1.0 + 1e-6 || y + h + margin > 1.0 + 1e-6 {
                return None;
            }
            at[i] = [x, y];
            x += w + margin;
            shelf = shelf.max(h);
        }
        Some(at)
    };
    let largest = sizes.iter().map(|s| s[0].max(s[1])).fold(0.0f32, f32::max);
    if largest <= 0.0 {
        return (
            1.0,
            layout(1.0).unwrap_or_else(|| vec![[margin; 2]; sizes.len()]),
        );
    }
    // The largest factor that fits, by bisection: no box can be larger than the square.
    let (mut low, mut high) = (0.0f32, (1.0 - 2.0 * margin).max(0.0) / largest);
    if layout(high).is_some() {
        low = high;
    } else {
        for _ in 0..40 {
            let middle = (low + high) * 0.5;
            if layout(middle).is_some() {
                low = middle;
            } else {
                high = middle;
            }
        }
    }
    let at = layout(low).unwrap_or_else(|| vec![[margin; 2]; sizes.len()]);
    (low, at)
}

/// Packs the islands of set `name` (see [`shelf_pack`]): where each island goes, in the order
/// [`islands`] gives them.
pub fn pack(mesh: &PolygonMesh, name: &str, margin: f32) -> Vec<(Vec<u32>, Placement)> {
    let Some(attribute) = mesh.attribute(name) else {
        return Vec::new();
    };
    let islands = islands(mesh, name);
    let boxes: Vec<([f32; 2], [f32; 2])> = islands
        .iter()
        .map(|faces| bounds(mesh, attribute, faces))
        .collect();
    let sizes: Vec<[f32; 2]> = boxes
        .iter()
        .map(|(min, max)| [max[0] - min[0], max[1] - min[1]])
        .collect();
    let (scale, at) = shelf_pack(&sizes, margin);
    islands
        .into_iter()
        .zip(boxes)
        .zip(at)
        .map(|((faces, (min, _)), to)| {
            (
                faces,
                Placement {
                    from: min,
                    to,
                    scale,
                },
            )
        })
        .collect()
}

/// Adds UV set `name` on corners (32-bit floats) with `uv(corner)` for every live corner, and
/// zero elsewhere. Replaces a set of that name.
pub fn add_set(mesh: &mut PolygonMesh, name: &str, mut uv: impl FnMut(u32) -> [f32; 2]) {
    if let Some(i) = mesh
        .attributes()
        .iter()
        .position(|a| a.name == name && a.target.is_none())
    {
        mesh.remove_attribute(i);
    }
    let index = mesh.add_attribute(
        name,
        Domain::Corner,
        None,
        Encoding {
            component: ComponentType::F32,
            normalized: false,
            kind: ElementKind::Vec2,
        },
        AttributeValues::F32(Chunked::new(2)),
    );
    let corners: Vec<u32> = mesh
        .faces()
        .flat_map(|face| mesh.face_corners(face).collect::<Vec<_>>())
        .collect();
    let values: Vec<(u32, [f32; 2])> = corners.into_iter().map(|c| (c, uv(c))).collect();
    let attribute = mesh.attribute_at_mut(index);
    for (corner, [u, v]) in values {
        attribute
            .values
            .set_f64(corner, &[f64::from(u), f64::from(v)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::polygon::tests::cube;

    /// The cube with a UV set: faces 0 and 1 share an edge's UVs (one island), the others each
    /// have their own square.
    fn mapped() -> PolygonMesh {
        let mut mesh = cube();
        let faces: Vec<u32> = mesh.faces().collect();
        let mut uvs: HashMap<u32, [f32; 2]> = HashMap::new();
        for (i, &face) in faces.iter().enumerate() {
            let offset = i as f32 * 2.0;
            for (k, corner) in mesh.face_corners(face).enumerate() {
                let square = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]][k];
                uvs.insert(corner, [square[0] + offset, square[1]]);
            }
        }
        add_set(&mut mesh, "TEXCOORD_0", |corner| uvs[&corner]);
        mesh
    }

    #[test]
    fn every_face_on_its_own_square_is_its_own_island() {
        let mesh = mapped();
        assert_eq!(islands(&mesh, "TEXCOORD_0").len(), 6);
        assert!(islands(&mesh, "TEXCOORD_1").is_empty());
        assert_eq!(sets(&mesh), vec![0]);
    }

    #[test]
    fn matching_uvs_across_an_edge_join_faces() {
        let mut mesh = cube();
        // The same UV everywhere: no seams, so the cube is one island.
        add_set(&mut mesh, "TEXCOORD_0", |_| [0.5, 0.5]);
        assert_eq!(islands(&mesh, "TEXCOORD_0").len(), 1);
    }

    #[test]
    fn translating_moves_only_the_given_faces() {
        let mut mesh = mapped();
        let face = mesh.faces().next().unwrap();
        let other = mesh.faces().nth(1).unwrap();
        let attribute = mesh.attribute("TEXCOORD_0").unwrap().clone();
        let before = bounds(&mesh, &attribute, &[other]);
        assert!(translate(&mut mesh, "TEXCOORD_0", &[face], [0.25, -0.5]));
        let attribute = mesh.attribute("TEXCOORD_0").unwrap();
        assert_eq!(
            bounds(&mesh, attribute, &[face]),
            ([0.25, -0.5], [1.25, 0.5])
        );
        assert_eq!(bounds(&mesh, attribute, &[other]), before);
    }

    #[test]
    fn packing_fits_the_islands_in_the_square_without_overlaps() {
        let mut mesh = mapped();
        let placed = pack(&mesh, "TEXCOORD_0", 0.01);
        assert_eq!(placed.len(), 6);
        let attribute = mesh.attribute("TEXCOORD_0").unwrap().clone();
        let mut boxes = Vec::new();
        for (faces, placement) in &placed {
            let (min, max) = bounds(&mesh, &attribute, faces);
            let a = [placement.to[0], placement.to[1]];
            let b = [
                a[0] + (max[0] - min[0]) * placement.scale,
                a[1] + (max[1] - min[1]) * placement.scale,
            ];
            assert!(a[0] >= 0.0 && a[1] >= 0.0 && b[0] <= 1.0 + 1e-5 && b[1] <= 1.0 + 1e-5);
            boxes.push((a, b));
        }
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let apart = a.1[0] <= b.0[0] + 1e-6
                    || b.1[0] <= a.0[0] + 1e-6
                    || a.1[1] <= b.0[1] + 1e-6
                    || b.1[1] <= a.0[1] + 1e-6;
                assert!(apart, "{a:?} overlaps {b:?}");
            }
        }
        // Six unit squares: three to a row at best with margins, so a little under a third.
        let scale = placed[0].1.scale;
        assert!(scale > 0.3 && scale < 1.0 / 3.0, "{scale}");
        // Writing the packed set as a new one keeps the old.
        let corners: HashMap<u32, [f32; 2]> = placed
            .iter()
            .flat_map(|(faces, p)| {
                let mesh = &mesh;
                let attribute = &attribute;
                faces.iter().flat_map(move |&f| {
                    mesh.face_corners(f).map(move |c| {
                        let uv = corner_uv(mesh, attribute, c);
                        (
                            c,
                            [
                                (uv[0] - p.from[0]) * p.scale + p.to[0],
                                (uv[1] - p.from[1]) * p.scale + p.to[1],
                            ],
                        )
                    })
                })
            })
            .collect();
        add_set(&mut mesh, "TEXCOORD_1", |c| corners[&c]);
        assert_eq!(sets(&mesh), vec![0, 1]);
        assert_eq!(islands(&mesh, "TEXCOORD_1").len(), 6);
    }

    #[test]
    fn one_box_fills_the_square_less_its_margins() {
        let (scale, at) = shelf_pack(&[[2.0, 1.0]], 0.05);
        assert!((scale - 0.45).abs() < 1e-4, "{scale}");
        assert_eq!(at, vec![[0.05, 0.05]]);
    }
}
