//! Node transforms (ADR-0045, ADR-0064): a node is edited as translation, rotation and scale
//! (TRS), and may be stored as a matrix. A matrix node keeps the matrix it came with, written back
//! to the bit for as long as its TRS is still what that matrix decomposes to.

use crate::{Node, TransformStorage};

/// Splits a column-major affine matrix into translation, rotation `(x, y, z, w)` and scale. glTF
/// requires node matrices to be decomposable (no shear).
pub fn decompose(matrix: &[f32; 16]) -> ([f32; 3], [f32; 4], [f32; 3]) {
    // In f64, so writing the parts back as a matrix gives the same f32s.
    let m = matrix.map(f64::from);
    let translation = [matrix[12], matrix[13], matrix[14]];
    let column = |c: usize| [m[c * 4], m[c * 4 + 1], m[c * 4 + 2]];
    let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let (x, y, z) = (column(0), column(1), column(2));
    let mut scale = [length(x), length(y), length(z)];
    let determinant = x[0] * (y[1] * z[2] - y[2] * z[1]) - y[0] * (x[1] * z[2] - x[2] * z[1])
        + z[0] * (x[1] * y[2] - x[2] * y[1]);
    if determinant < 0.0 {
        scale[0] = -scale[0];
    }
    if scale.contains(&0.0) {
        return (translation, [0.0, 0.0, 0.0, 1.0], scale.map(|v| v as f32));
    }
    // Rotation matrix r[row][column].
    let r = |row: usize, col: usize| m[col * 4 + row] / scale[col];
    let trace = r(0, 0) + r(1, 1) + r(2, 2);
    let rotation = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (r(2, 1) - r(1, 2)) / s,
            (r(0, 2) - r(2, 0)) / s,
            (r(1, 0) - r(0, 1)) / s,
            0.25 * s,
        ]
    } else if r(0, 0) > r(1, 1) && r(0, 0) > r(2, 2) {
        let s = (1.0 + r(0, 0) - r(1, 1) - r(2, 2)).sqrt() * 2.0;
        [
            0.25 * s,
            (r(0, 1) + r(1, 0)) / s,
            (r(0, 2) + r(2, 0)) / s,
            (r(2, 1) - r(1, 2)) / s,
        ]
    } else if r(1, 1) > r(2, 2) {
        let s = (1.0 + r(1, 1) - r(0, 0) - r(2, 2)).sqrt() * 2.0;
        [
            (r(0, 1) + r(1, 0)) / s,
            0.25 * s,
            (r(1, 2) + r(2, 1)) / s,
            (r(0, 2) - r(2, 0)) / s,
        ]
    } else {
        let s = (1.0 + r(2, 2) - r(0, 0) - r(1, 1)).sqrt() * 2.0;
        [
            (r(0, 2) + r(2, 0)) / s,
            (r(1, 2) + r(2, 1)) / s,
            0.25 * s,
            (r(1, 0) - r(0, 1)) / s,
        ]
    };
    (
        translation,
        rotation.map(|v| v as f32),
        scale.map(|v| v as f32),
    )
}

/// Translation, rotation `(x, y, z, w)` and scale as one column-major matrix (ADR-0045).
pub fn compose(translation: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> [f32; 16] {
    // In f64, so reading the matrix back gives the same parts.
    let [x, y, z, w] = rotation.map(f64::from);
    let [sx, sy, sz] = scale.map(f64::from);
    let [tx, ty, tz] = translation.map(f64::from);
    // A stored quaternion is unit only to f32 precision: normalized here, the columns keep the
    // scale exactly.
    let length = (x * x + y * y + z * z + w * w).sqrt();
    let [x, y, z, w] = if length > 0.0 {
        [x, y, z, w].map(|v| v / length)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (wx, wy, wz) = (w * x, w * y, w * z);
    [
        (1.0 - 2.0 * (yy + zz)) * sx,
        2.0 * (xy + wz) * sx,
        2.0 * (xz - wy) * sx,
        0.0,
        2.0 * (xy - wz) * sy,
        (1.0 - 2.0 * (xx + zz)) * sy,
        2.0 * (yz + wx) * sy,
        0.0,
        2.0 * (xz + wy) * sz,
        2.0 * (yz - wx) * sz,
        (1.0 - 2.0 * (xx + yy)) * sz,
        0.0,
        tx,
        ty,
        tz,
        1.0,
    ]
    .map(|v| v as f32)
}

impl TransformStorage {
    /// Whether the node is written as a matrix.
    pub fn is_matrix(&self) -> bool {
        matches!(self, Self::Matrix(_))
    }

    /// Matrix storage keeping `matrix`, the node's TRS being what it decomposes to.
    pub fn kept(matrix: [f32; 16]) -> Self {
        Self::Matrix(Some(matrix))
    }
}

impl Node {
    /// The matrix a matrix node is written as: the one it keeps while its TRS is still that
    /// matrix's, else one composed from its TRS. `None` for a TRS node.
    pub fn written_matrix(&self) -> Option<[f32; 16]> {
        let TransformStorage::Matrix(kept) = self.transform_storage else {
            return None;
        };
        let trs = (self.translation, self.rotation, self.scale);
        Some(
            kept.filter(|matrix| decompose(matrix) == trs)
                .unwrap_or_else(|| compose(self.translation, self.rotation, self.scale)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_matrix_is_written_until_the_trs_changes() {
        // 6° about Y (OrientationTest's ArrowY2), whose recomposition differs in the last bit.
        let (s, c) = (6f32.to_radians().sin(), 6f32.to_radians().cos());
        let matrix = [
            c, 0.0, s, 0.0, 0.0, 1.0, 0.0, 0.0, -s, 0.0, c, 0.0, 0.0, -5.0, 0.0, 1.0,
        ];
        let (translation, rotation, scale) = decompose(&matrix);
        let mut node = Node {
            translation,
            rotation,
            scale,
            transform_storage: TransformStorage::kept(matrix),
            ..Node::default()
        };
        assert_eq!(node.written_matrix(), Some(matrix));
        node.translation[0] = 1.0;
        let edited = node.written_matrix().unwrap();
        assert_eq!(edited, compose(node.translation, rotation, scale));
        // Put back, the kept matrix is the node's again.
        node.translation[0] = 0.0;
        assert_eq!(node.written_matrix(), Some(matrix));
        node.transform_storage = TransformStorage::Trs;
        assert_eq!(node.written_matrix(), None);
    }
}
