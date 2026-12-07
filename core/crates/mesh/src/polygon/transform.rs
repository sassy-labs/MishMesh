//! Moving a whole polygon form by a matrix (applying a node's transform, ADR-0045).

use std::collections::HashMap;

use glam::{Mat3, Mat4, Vec3};

use super::{Domain, PolygonMesh, SelectDomain};

impl PolygonMesh {
    /// Moves every point by `matrix`. `NORMAL`s turn with it (normalized), morph target deltas of
    /// positions and normals with its linear part, and a mirroring matrix flips every face so
    /// faces still face out.
    pub fn transform(&mut self, matrix: &Mat4) {
        let linear = Mat3::from_mat4(*matrix);
        let normal_matrix = linear.inverse().transpose();
        let points: Vec<u32> = self.points().collect();
        for &p in &points {
            let at = matrix.transform_point3(Vec3::from(self.position(p)));
            self.set_position(p, at.to_array());
        }
        for index in 0..self.attributes().len() {
            let attribute = &self.attributes()[index];
            let (name, domain, delta) = (
                attribute.name.clone(),
                attribute.domain,
                attribute.target.is_some(),
            );
            let map: Box<dyn Fn(Vec3) -> Vec3> = match (name.as_str(), delta) {
                ("POSITION", true) => Box::new(move |v| linear * v),
                ("NORMAL", true) => Box::new(move |v| normal_matrix * v),
                ("NORMAL", false) => Box::new(move |v| (normal_matrix * v).normalize_or_zero()),
                _ => continue,
            };
            let ids: Vec<u32> = match domain {
                Domain::Point => points.clone(),
                Domain::Corner => self
                    .faces()
                    .flat_map(|f| self.face_corners(f).collect::<Vec<_>>())
                    .collect(),
            };
            let values = &mut self.attribute_at_mut(index).values;
            for id in ids {
                let mut v = values.get_f64(id);
                if v.len() < 3 {
                    continue;
                }
                let moved = map(Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32));
                for (slot, c) in v.iter_mut().zip(moved.to_array()) {
                    *slot = f64::from(c);
                }
                values.set_f64(id, &v);
            }
        }
        if linear.determinant() < 0.0 {
            self.flip_faces();
        }
    }

    /// Reverses every face's winding, keeping each corner's values with its point, and the
    /// faces' slots and selection.
    pub fn flip_faces(&mut self) {
        let corner_attributes: Vec<usize> = (0..self.attributes().len())
            .filter(|&i| self.attributes()[i].domain == Domain::Corner)
            .collect();
        let faces: Vec<u32> = self.faces().collect();
        // A flipped face may reuse an id still waiting in `faces`: never flip it twice.
        let mut flipped: std::collections::HashSet<u32> = std::collections::HashSet::new();
        for face in faces {
            if flipped.contains(&face) {
                continue;
            }
            let points: Vec<u32> = self.face_points(face).collect();
            let corners: Vec<u32> = self.face_corners(face).collect();
            // Each corner's values, by its point.
            let mut values: HashMap<u32, Vec<Vec<f64>>> = HashMap::new();
            for (&point, &corner) in points.iter().zip(&corners) {
                values.insert(
                    point,
                    corner_attributes
                        .iter()
                        .map(|&i| self.attributes()[i].values.get_f64(corner))
                        .collect(),
                );
            }
            let slot = self.face_slot(face);
            let selected = self.is_selected(SelectDomain::Face, face);
            self.remove_face(face);
            let reversed: Vec<u32> = points.iter().rev().copied().collect();
            let made = self.add_face(&reversed, slot);
            flipped.insert(made);
            let new_corners: Vec<u32> = self.face_corners(made).collect();
            for corner in new_corners {
                let point = self.corner_point(corner);
                let Some(saved) = values.get(&point) else {
                    continue;
                };
                for (&i, v) in corner_attributes.iter().zip(saved) {
                    self.attribute_at_mut(i).values.set_f64(corner, v);
                }
            }
            if selected {
                self.set_selected(SelectDomain::Face, made, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::shapes::Shape;
    use super::*;

    #[test]
    fn mirroring_flips_faces_outward() {
        let mut mesh = Shape::Cube { size: 2.0, cuts: 1 }.build();
        let faces = mesh.faces().count();
        let outward = |mesh: &PolygonMesh| {
            mesh.faces()
                .all(|f| mesh.face_normal(f).dot(mesh.face_center(f)) > 0.0)
        };
        assert!(outward(&mesh));
        mesh.transform(&Mat4::from_scale(Vec3::new(-1.0, 2.0, 1.0)));
        assert_eq!(mesh.faces().count(), faces);
        assert!(outward(&mesh));
        mesh.validate().unwrap();
    }
}
