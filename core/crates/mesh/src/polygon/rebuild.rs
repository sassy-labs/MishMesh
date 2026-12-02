//! Building a new polygon form from an old one, for operations that change most of the topology
//! (subdivide, bevel): each new point and corner is a weighted mix of old points or corners, and
//! every attribute follows that mix. Skin attributes (`JOINTS_n`, `WEIGHTS_n`) and integer ones
//! can't be blended meaningfully; they take the most weighted source's values instead.

use super::{AttributeValues, Chunked, Domain, PolygonMesh};

/// Old elements and their weights; the weights should sum to one.
pub type Mix = Vec<(u32, f64)>;

/// Merges repeated sources in `mix`.
pub fn merged(mut mix: Mix) -> Mix {
    mix.sort_unstable_by_key(|(id, _)| *id);
    let mut out: Mix = Vec::with_capacity(mix.len());
    for (id, w) in mix {
        match out.last_mut() {
            Some((last, total)) if *last == id => *total += w,
            _ => out.push((id, w)),
        }
    }
    out
}

/// Scales every weight of `mix` by `by`, for adding mixes together.
pub fn scaled(mix: &[(u32, f64)], by: f64) -> impl Iterator<Item = (u32, f64)> + '_ {
    mix.iter().map(move |&(id, w)| (id, w * by))
}

pub struct Rebuild<'a> {
    old: &'a PolygonMesh,
    pub mesh: PolygonMesh,
}

fn blends(name: &str) -> bool {
    !(name.starts_with("JOINTS_") || name.starts_with("WEIGHTS_"))
}

impl<'a> Rebuild<'a> {
    /// An empty mesh with `old`'s attributes.
    pub fn new(old: &'a PolygonMesh) -> Self {
        let mut mesh = PolygonMesh::new();
        for attribute in old.attributes() {
            let values = match &attribute.values {
                AttributeValues::F32(c) => AttributeValues::F32(Chunked::new(c.width())),
                AttributeValues::U32(c) => AttributeValues::U32(Chunked::new(c.width())),
                AttributeValues::I32(c) => AttributeValues::I32(Chunked::new(c.width())),
            };
            mesh.add_attribute(
                &attribute.name,
                attribute.domain,
                attribute.target,
                attribute.encoding,
                values,
            );
        }
        Self { old, mesh }
    }

    fn values(&self, index: usize, mix: &[(u32, f64)]) -> Vec<f64> {
        let attribute = &self.old.attributes()[index];
        let float = matches!(attribute.values, AttributeValues::F32(_));
        if !float || !blends(&attribute.name) {
            let strongest = mix
                .iter()
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(0, |m| m.0);
            return attribute.values.get_f64(strongest);
        }
        let mut sum: Vec<f64> = Vec::new();
        for &(id, w) in mix {
            let v = attribute.values.get_f64(id);
            if sum.is_empty() {
                sum = vec![0.0; v.len()];
            }
            for (s, x) in sum.iter_mut().zip(v) {
                *s += x * w;
            }
        }
        sum
    }

    /// A point mixed from old points (its position and point attributes).
    pub fn point(&mut self, mix: &[(u32, f64)]) -> u32 {
        let mut position = [0.0f64; 3];
        for &(id, w) in mix {
            let p = self.old.position(id);
            for k in 0..3 {
                position[k] += f64::from(p[k]) * w;
            }
        }
        self.point_at(position.map(|v| v as f32), mix)
    }

    /// A point at `position` whose attributes are mixed from old points.
    pub fn point_at(&mut self, position: [f32; 3], mix: &[(u32, f64)]) -> u32 {
        let point = self.mesh.add_point(position);
        for index in 0..self.old.attributes().len() {
            if self.old.attributes()[index].domain == Domain::Point {
                let values = self.values(index, mix);
                self.mesh
                    .attribute_at_mut(index)
                    .values
                    .set_f64(point, &values);
            }
        }
        point
    }

    /// A face of new points, each corner's attributes mixed from old corners.
    pub fn face(&mut self, points: &[u32], corners: &[Mix], slot: u32) -> Option<u32> {
        let mut unique = points.to_vec();
        unique.sort_unstable();
        unique.dedup();
        if unique.len() < 3 || unique.len() != points.len() {
            return None;
        }
        let face = self.mesh.add_face(points, slot);
        let made: Vec<u32> = self.mesh.face_corners(face).collect();
        for index in 0..self.old.attributes().len() {
            if self.old.attributes()[index].domain != Domain::Corner {
                continue;
            }
            for (&corner, mix) in made.iter().zip(corners) {
                let values = self.values(index, mix);
                self.mesh
                    .attribute_at_mut(index)
                    .values
                    .set_f64(corner, &values);
            }
        }
        Some(face)
    }

    /// Recomputes every normal and returns the mesh.
    pub fn finish(mut self) -> PolygonMesh {
        let points: Vec<u32> = self.mesh.points().collect();
        self.mesh.recompute_normals(&points);
        self.mesh
    }
}
