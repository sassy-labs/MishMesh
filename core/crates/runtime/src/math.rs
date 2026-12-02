//! Rotation conversions for UIs that edit Euler angles. The document stores quaternions.

/// Quaternion `(x, y, z, w)` from Euler angles in degrees, applied X then Y then Z around the
/// fixed axes (Blender's "XYZ Euler").
pub fn quat_from_euler_degrees(euler: [f32; 3]) -> [f32; 4] {
    let [x, y, z] = euler.map(|a| (f64::from(a)).to_radians() * 0.5);
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    [
        sx * cy * cz - cx * sy * sz,
        cx * sy * cz + sx * cy * sz,
        cx * cy * sz - sx * sy * cz,
        cx * cy * cz + sx * sy * sz,
    ]
    .map(|v| v as f32)
}

/// Euler angles in degrees (same convention) from a quaternion `(x, y, z, w)`.
pub fn euler_degrees_from_quat(q: [f32; 4]) -> [f32; 3] {
    // Normalize in f64 first: f32 quaternions are slightly off unit length, which near ±90°
    // pitch (gimbal lock) would otherwise show as e.g. 89.985°.
    let q = q.map(f64::from);
    let length = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    let [x, y, z, w] = if length > 0.0 {
        q.map(|v| v / length)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let roll = (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y));
    let pitch = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0).asin();
    let yaw = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z));
    [roll, pitch, yaw].map(|a| a.to_degrees() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn euler_round_trips() {
        for euler in [
            [0.0, 0.0, 0.0],
            [90.0, 0.0, 0.0],
            [10.0, -20.0, 30.0],
            [-170.0, 45.0, 120.0],
        ] {
            let back = euler_degrees_from_quat(quat_from_euler_degrees(euler));
            for (a, b) in euler.iter().zip(back) {
                assert!((a - b).abs() < 1e-3, "{euler:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn gimbal_lock_reads_back_exactly() {
        for pitch in [90.0, -90.0] {
            let back = euler_degrees_from_quat(quat_from_euler_degrees([0.0, pitch, 0.0]));
            assert!((back[1] - pitch).abs() < 1e-4, "{back:?}");
        }
    }

    #[test]
    fn ninety_degrees_about_y() {
        let q = quat_from_euler_degrees([0.0, 90.0, 0.0]);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        for (a, b) in q.iter().zip([0.0, half, 0.0, half]) {
            assert!((a - b).abs() < 1e-6, "{q:?}");
        }
    }
}
