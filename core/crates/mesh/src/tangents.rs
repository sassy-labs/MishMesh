//! MikkTSpace tangents (ADR-0034), as glTF asks clients to compute when a primitive has a normal
//! map but no `TANGENT`: the tangent frame normal map bakers use, through `bevy_mikktspace`
//! (byte-identical to the reference implementation).
//!
//! MikkTSpace gives every triangle corner its own tangent. Corners that share a vertex agree,
//! except where the vertex sits on a seam it can't see from positions, normals and texture
//! coordinates alone (such as the centre line of mirrored UVs). [`vertex_tangents`] keeps one per
//! vertex, for drawing; [`split`] adds vertices where corners disagree, for writing `TANGENT`.

use std::collections::HashMap;

use bevy_mikktspace::{Geometry, TangentSpace};

/// The tangent where MikkTSpace has none (a vertex no triangle uses): +X.
pub const DEFAULT_TANGENT: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

struct Triangles<'a> {
    positions: &'a [[f32; 3]],
    normals: &'a [[f32; 3]],
    uvs: &'a [[f32; 2]],
    triangles: &'a [[u32; 3]],
    corners: Vec<[f32; 4]>,
}

impl Triangles<'_> {
    fn vertex(&self, face: usize, corner: usize) -> usize {
        self.triangles[face][corner] as usize
    }
}

impl Geometry for Triangles<'_> {
    fn num_faces(&self) -> usize {
        self.triangles.len()
    }

    fn num_vertices_of_face(&self, _face: usize) -> usize {
        3
    }

    fn position(&self, face: usize, corner: usize) -> [f32; 3] {
        self.positions[self.vertex(face, corner)]
    }

    fn normal(&self, face: usize, corner: usize) -> [f32; 3] {
        self.normals[self.vertex(face, corner)]
    }

    fn tex_coord(&self, face: usize, corner: usize) -> [f32; 2] {
        self.uvs[self.vertex(face, corner)]
    }

    fn set_tangent(&mut self, tangent: Option<TangentSpace>, face: usize, corner: usize) {
        // glTF's V runs down the image, MikkTSpace's up: the bitangent glTF derives (normal ×
        // tangent × w) must point up the image, the way normal maps' green channel does, so the
        // sign flips (as three.js does for glTF).
        self.corners[face * 3 + corner] = tangent.map_or(DEFAULT_TANGENT, |t| {
            let [x, y, z, w] = t.tangent_encoded();
            [x, y, z, -w]
        });
    }
}

/// MikkTSpace tangents for every triangle corner (three per triangle, in order): unit `xyz` and
/// the bitangent's sign in `w`. `None` if a triangle names a vertex the attributes don't have.
pub fn corner_tangents(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    triangles: &[[u32; 3]],
) -> Option<Vec<[f32; 4]>> {
    let count = positions.len().min(normals.len()).min(uvs.len());
    if triangles.iter().flatten().any(|&v| v as usize >= count) {
        return None;
    }
    let mut geometry = Triangles {
        positions,
        normals,
        uvs,
        triangles,
        corners: vec![DEFAULT_TANGENT; triangles.len() * 3],
    };
    // The error type has no variants: generation can't fail.
    let _ = bevy_mikktspace::generate_tangents(&mut geometry);
    let mut corners = geometry.corners;
    // Degenerate UVs leave a zero tangent; glTF wants unit ones. Any direction perpendicular to
    // the normal will do there: the normal map has no direction to follow.
    for (corner, &vertex) in triangles.iter().flatten().enumerate() {
        let [x, y, z, w] = corners[corner];
        if x * x + y * y + z * z < 1e-12 {
            let [nx, ny, nz] = normals[vertex as usize];
            let axis = if nx.abs() < 0.9 {
                [1.0, 0.0, 0.0]
            } else {
                [0.0, 1.0, 0.0]
            };
            let along = axis[0] * nx + axis[1] * ny + axis[2] * nz;
            let length = (nx * nx + ny * ny + nz * nz).max(1e-12);
            let t = [0, 1, 2].map(|i| axis[i] - [nx, ny, nz][i] * along / length);
            let norm = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
            corners[corner] = [t[0] / norm, t[1] / norm, t[2] / norm, w];
        }
    }
    Some(corners)
}

/// One tangent per vertex: the first corner's that uses it ([`DEFAULT_TANGENT`] for vertices no
/// triangle uses).
pub fn vertex_tangents(
    vertex_count: usize,
    triangles: &[[u32; 3]],
    corners: &[[f32; 4]],
) -> Vec<[f32; 4]> {
    let mut tangents = vec![None; vertex_count];
    for (corner, &vertex) in triangles.iter().flatten().enumerate() {
        tangents[vertex as usize].get_or_insert(corners[corner]);
    }
    tangents
        .into_iter()
        .map(|t| t.unwrap_or(DEFAULT_TANGENT))
        .collect()
}

/// Vertices split so every corner of a vertex has the same tangent: which original vertex each
/// new one copies (the originals first, in order, then the added ones), the triangles renumbered,
/// and each new vertex's tangent.
pub struct Split {
    pub sources: Vec<u32>,
    pub triangles: Vec<[u32; 3]>,
    pub tangents: Vec<[f32; 4]>,
}

/// Splits vertices whose corners got different tangents (see the module's notes).
pub fn split(vertex_count: usize, triangles: &[[u32; 3]], corners: &[[f32; 4]]) -> Split {
    let mut sources: Vec<u32> = (0..vertex_count as u32).collect();
    let mut tangents: Vec<Option<[f32; 4]>> = vec![None; vertex_count];
    // Added vertices, by original vertex and tangent bits.
    let mut added: HashMap<(u32, [u32; 4]), u32> = HashMap::new();
    let mut renumbered = Vec::with_capacity(triangles.len());
    for (face, triangle) in triangles.iter().enumerate() {
        let mut out = *triangle;
        for (corner, vertex) in out.iter_mut().enumerate() {
            let tangent = corners[face * 3 + corner];
            match tangents[*vertex as usize] {
                None => tangents[*vertex as usize] = Some(tangent),
                Some(existing) if existing == tangent => {}
                Some(_) => {
                    let key = (*vertex, tangent.map(f32::to_bits));
                    *vertex = *added.entry(key).or_insert_with(|| {
                        sources.push(*vertex);
                        tangents.push(Some(tangent));
                        (sources.len() - 1) as u32
                    });
                }
            }
        }
        renumbered.push(out);
    }
    Split {
        sources,
        triangles: renumbered,
        tangents: tangents
            .into_iter()
            .map(|t| t.unwrap_or(DEFAULT_TANGENT))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Positions, normals, texture coordinates and triangles.
    type Mesh = (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<[u32; 3]>);

    /// A unit quad in the XY plane facing +Z, UVs running with X and Y.
    fn quad(mirror: bool) -> Mesh {
        let positions = vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
        let u = |x: f32| if mirror { 1.0 - x } else { x };
        let uvs = positions.iter().map(|p| [u(p[0]), p[1]]).collect();
        (
            positions,
            vec![[0., 0., 1.]; 4],
            uvs,
            vec![[0, 1, 2], [0, 2, 3]],
        )
    }

    #[test]
    fn tangents_follow_u_and_flip_handedness_when_mirrored() {
        // V runs along +Y, so up the image (−V) is −Y: normal × tangent × w = Z × X × w = Y × w
        // must be −Y, so w = −1.
        let (p, n, uv, t) = quad(false);
        let corners = corner_tangents(&p, &n, &uv, &t).unwrap();
        for c in &corners {
            assert!(
                (c[0] - 1.0).abs() < 1e-5 && c[1].abs() < 1e-5 && c[3] == -1.0,
                "{c:?}"
            );
        }
        let (p, n, uv, t) = quad(true);
        let corners = corner_tangents(&p, &n, &uv, &t).unwrap();
        for c in &corners {
            // U runs along −X now and the bitangent stays −Y, so the frame is mirrored: w = +1.
            assert!((c[0] + 1.0).abs() < 1e-5 && c[3] == 1.0, "{c:?}");
        }
    }

    #[test]
    fn degenerate_uvs_still_give_unit_tangents_perpendicular_to_the_normal() {
        let (p, n, _, t) = quad(false);
        let corners = corner_tangents(&p, &n, &[[0.5, 0.5]; 4], &t).unwrap();
        for c in &corners {
            let length = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
            assert!((length - 1.0).abs() < 1e-5 && c[2].abs() < 1e-5, "{c:?}");
        }
    }

    #[test]
    fn out_of_range_triangles_give_none() {
        let (p, n, uv, _) = quad(false);
        assert!(corner_tangents(&p, &n, &uv, &[[0, 1, 9]]).is_none());
    }

    #[test]
    fn split_adds_vertices_only_where_corners_disagree() {
        let a = [1.0, 0.0, 0.0, 1.0];
        let b = [-1.0, 0.0, 0.0, -1.0];
        // Vertex 0 is shared by both triangles with different tangents; 1 and 2 aren't.
        let split = split(4, &[[0, 1, 2], [0, 2, 3]], &[a, a, a, b, a, b]);
        assert_eq!(split.sources, vec![0, 1, 2, 3, 0]);
        assert_eq!(split.triangles, vec![[0, 1, 2], [4, 2, 3]]);
        assert_eq!(split.tangents, vec![a, a, a, b, b]);
        assert_eq!(
            vertex_tangents(4, &[[0, 1, 2], [0, 2, 3]], &[a, a, a, b, a, b])[0],
            a
        );
    }
}
