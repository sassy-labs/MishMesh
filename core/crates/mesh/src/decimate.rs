//! Decimating triangle primitives with meshoptimizer's simplifier: edges collapse where that
//! changes the shape least (quadric error), weighing normals and UVs too so seams and shading hold.
//! The result keeps the primitive's attributes and morph targets for the vertices that remain.

use std::collections::HashMap;
use std::sync::Arc;

use meshopt::{SimplifyOptions, VertexDataAdapter};

use crate::primitive::{AttributeData, Attributes, Values};

/// A decimated primitive: its attributes, indices and morph targets.
pub struct Decimated {
    pub attributes: Attributes,
    pub indices: Vec<u32>,
    pub targets: Vec<Attributes>,
}

fn float(data: &AttributeData, element: usize, width: usize) -> Vec<f32> {
    let components = data.encoding.kind.components();
    (0..width)
        .map(|i| {
            if i < components && element < data.count() {
                data.values.get(element * components + i) as f32
            } else {
                0.0
            }
        })
        .collect()
}

/// Keeps only `kept` elements of `data`, in that order.
fn subset(data: &AttributeData, kept: &[u32]) -> AttributeData {
    let width = data.encoding.kind.components();
    let pick = || {
        kept.iter()
            .flat_map(move |&e| (0..width).map(move |k| e as usize * width + k))
    };
    let values = match &data.values {
        Values::F32(v) => Values::F32(pick().map(|i| v[i]).collect()),
        Values::U32(v) => Values::U32(pick().map(|i| v[i]).collect()),
        Values::I32(v) => Values::I32(pick().map(|i| v[i]).collect()),
        Values::F64(v) => Values::F64(pick().map(|i| v[i]).collect()),
        Values::I64(v) => Values::I64(pick().map(|i| v[i]).collect()),
        Values::U64(v) => Values::U64(pick().map(|i| v[i]).collect()),
    };
    AttributeData {
        encoding: data.encoding,
        values,
    }
}

/// Simplifies a triangle list to about `ratio` of its triangles, deviating at most `error`
/// (relative to the mesh's size; 1.0 for no limit). `lock_border` keeps open edges in place, for
/// a primitive that meets others there. `None` without positions or triangles.
pub fn decimate(
    attributes: &Attributes,
    indices: &[u32],
    targets: &[Attributes],
    ratio: f32,
    error: f32,
    lock_border: bool,
) -> Option<Decimated> {
    let positions = attributes.iter().find(|(n, _)| n == "POSITION")?.1.clone();
    let count = positions.count();
    if count == 0 || indices.len() < 3 {
        return None;
    }
    let points: Vec<[f32; 3]> = (0..count)
        .map(|e| {
            let v = float(&positions, e, 3);
            [v[0], v[1], v[2]]
        })
        .collect();
    // Normals and the first UVs steer the simplifier, so it keeps seams and creases.
    let mut weights: Vec<f32> = Vec::new();
    let mut sources: Vec<(&AttributeData, usize)> = Vec::new();
    for (name, width, weight) in [("NORMAL", 3, 0.5), ("TEXCOORD_0", 2, 1.0)] {
        if let Some((_, data)) = attributes.iter().find(|(n, _)| n == name) {
            sources.push((data, width));
            weights.extend(std::iter::repeat_n(weight, width));
        }
    }
    let stride = weights.len().max(1);
    let mut extra: Vec<f32> = Vec::with_capacity(count * stride);
    for e in 0..count {
        for &(data, width) in &sources {
            extra.extend(float(data, e, width));
        }
        if sources.is_empty() {
            extra.push(0.0);
        }
    }
    if weights.is_empty() {
        weights.push(0.0);
    }
    let bytes: &[u8] = bytemuck_cast(&points);
    let adapter = VertexDataAdapter::new(bytes, 12, 0).ok()?;
    let target = ((indices.len() / 3) as f32 * ratio.clamp(0.0, 1.0)) as usize * 3;
    let options = if lock_border {
        SimplifyOptions::LockBorder
    } else {
        SimplifyOptions::None
    };
    let locks: Vec<bool> = vec![false; count];
    let simplified = meshopt::simplify_with_attributes_and_locks(
        indices,
        &adapter,
        &extra,
        &weights,
        stride * 4,
        &locks,
        target.max(3),
        error,
        options,
        None,
    );
    if simplified.is_empty() {
        return None;
    }
    // The vertices still used, in first-use order.
    let mut remap: HashMap<u32, u32> = HashMap::new();
    let mut kept: Vec<u32> = Vec::new();
    let indices: Vec<u32> = simplified
        .iter()
        .map(|&i| {
            *remap.entry(i).or_insert_with(|| {
                kept.push(i);
                kept.len() as u32 - 1
            })
        })
        .collect();
    let attributes = attributes
        .iter()
        .map(|(name, data)| (name.clone(), Arc::new(subset(data, &kept))))
        .collect();
    let targets = targets
        .iter()
        .map(|target| {
            target
                .iter()
                .map(|(name, data)| (name.clone(), Arc::new(subset(data, &kept))))
                .collect()
        })
        .collect();
    Some(Decimated {
        attributes,
        indices,
        targets,
    })
}

fn bytemuck_cast(points: &[[f32; 3]]) -> &[u8] {
    // SAFETY: `[f32; 3]` is plain old data with no padding.
    unsafe {
        std::slice::from_raw_parts(points.as_ptr().cast::<u8>(), std::mem::size_of_val(points))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::polygon::shapes::Shape;

    #[test]
    fn a_sphere_decimates_to_about_the_ratio_and_keeps_its_shape() {
        let sphere = Shape::UvSphere {
            radius: 1.0,
            segments: 64,
            rings: 32,
        }
        .build();
        let derived = crate::polygon::derive(&sphere).remove(0);
        let indices: Vec<u32> = (0..derived.indices.values.len())
            .map(|i| derived.indices.values.get(i) as u32)
            .collect();
        let before = indices.len() / 3;
        let result = decimate(
            &derived.attributes,
            &indices,
            &derived.targets,
            0.25,
            1.0,
            false,
        )
        .unwrap();
        let after = result.indices.len() / 3;
        assert!(
            after <= before / 3 && after > before / 8,
            "{before} → {after}"
        );
        let positions = &result
            .attributes
            .iter()
            .find(|(n, _)| n == "POSITION")
            .unwrap()
            .1;
        for e in 0..positions.count() {
            let v = float(positions, e, 3);
            let r = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            assert!((r - 1.0).abs() < 1e-4, "vertices stay on the sphere");
        }
        assert!(
            result
                .indices
                .iter()
                .all(|&i| (i as usize) < positions.count())
        );
    }
}
