//! Accessor decoding and encoding: strides, offsets, normalized integers, matrix column padding,
//! zero-filled accessors without a buffer view, and sparse substitution.

use mishmesh_mesh::primitive::{AttributeData, ComponentType, ElementKind, Encoding, Values};

use crate::ImportError;
use crate::json;

/// Bytes one element takes when tightly packed. For byte and short matrices each column starts on
/// a 4-byte boundary, as the spec requires.
pub(crate) fn element_size(encoding: Encoding) -> usize {
    let size = encoding.component.size();
    match encoding.kind.matrix_columns() {
        Some(n) => n * (n * size).next_multiple_of(4),
        None => encoding.kind.components() * size,
    }
}

/// Byte offset of component `index` within an element.
fn component_offset(encoding: Encoding, index: usize) -> usize {
    let size = encoding.component.size();
    match encoding.kind.matrix_columns() {
        Some(n) => (index / n) * (n * size).next_multiple_of(4) + (index % n) * size,
        None => index * size,
    }
}

fn read_component(bytes: &[u8], component: ComponentType) -> f64 {
    let le2 = || [bytes[0], bytes[1]];
    let le4 = || [bytes[0], bytes[1], bytes[2], bytes[3]];
    match component {
        ComponentType::I8 => f64::from(bytes[0] as i8),
        ComponentType::U8 => f64::from(bytes[0]),
        ComponentType::I16 => f64::from(i16::from_le_bytes(le2())),
        ComponentType::U16 => f64::from(u16::from_le_bytes(le2())),
        ComponentType::U32 => f64::from(u32::from_le_bytes(le4())),
        ComponentType::F32 => f64::from(f32::from_le_bytes(le4())),
    }
}

/// Normalized integer → float, per the spec's formulas.
fn denormalize(value: f64, component: ComponentType) -> f32 {
    let value = match component {
        ComponentType::I8 => (value / 127.0).max(-1.0),
        ComponentType::U8 => value / 255.0,
        ComponentType::I16 => (value / 32767.0).max(-1.0),
        ComponentType::U16 => value / 65535.0,
        ComponentType::U32 | ComponentType::F32 => value,
    };
    value as f32
}

/// A float as a normalized integer of `component` stores and reads it back.
pub(crate) fn round_to(value: f32, component: ComponentType) -> f32 {
    denormalize(normalize(f64::from(value), component), component)
}

/// Float → normalized integer.
pub(crate) fn normalize(value: f64, component: ComponentType) -> f64 {
    match component {
        ComponentType::I8 => (value.clamp(-1.0, 1.0) * 127.0).round(),
        ComponentType::U8 => (value.clamp(0.0, 1.0) * 255.0).round(),
        ComponentType::I16 => (value.clamp(-1.0, 1.0) * 32767.0).round(),
        ComponentType::U16 => (value.clamp(0.0, 1.0) * 65535.0).round(),
        ComponentType::U32 | ComponentType::F32 => value,
    }
}

/// The bytes of a buffer view, checked against its buffer.
fn view_bytes<'b>(
    root: &json::Root,
    buffers: &'b [Vec<u8>],
    view: u32,
) -> Result<(&'b [u8], Option<usize>), ImportError> {
    let view = root
        .buffer_views
        .get(view as usize)
        .ok_or_else(|| ImportError::Invalid(format!("buffer view {view} doesn't exist")))?;
    let buffer = buffers
        .get(view.buffer as usize)
        .ok_or_else(|| ImportError::Invalid(format!("buffer {} doesn't exist", view.buffer)))?;
    let bytes = view
        .byte_offset
        .checked_add(view.byte_length)
        .and_then(|end| buffer.get(view.byte_offset..end))
        .ok_or_else(|| ImportError::Invalid("buffer view runs past its buffer".into()))?;
    Ok((bytes, view.byte_stride))
}

/// Reads `count` elements of `encoding` starting at `offset`, `stride` bytes apart, into `out`.
fn read_elements(
    bytes: &[u8],
    offset: usize,
    stride: usize,
    count: usize,
    encoding: Encoding,
    out: &mut Vec<f64>,
) -> Result<(), ImportError> {
    let size = element_size(encoding);
    if count > 0 {
        let end = offset + stride * (count - 1) + size;
        if end > bytes.len() {
            return Err(ImportError::Invalid(
                "accessor runs past its buffer view".into(),
            ));
        }
    }
    let component_size = encoding.component.size();
    for element in 0..count {
        let start = offset + element * stride;
        for index in 0..encoding.kind.components() {
            let at = start + component_offset(encoding, index);
            out.push(read_component(
                &bytes[at..at + component_size],
                encoding.component,
            ));
        }
    }
    Ok(())
}

/// Decodes accessor `index` into values plus the encoding it used.
pub(crate) fn read_accessor(
    root: &json::Root,
    buffers: &[Vec<u8>],
    index: u32,
) -> Result<AttributeData, ImportError> {
    let accessor = root
        .accessors
        .get(index as usize)
        .ok_or_else(|| ImportError::Invalid(format!("accessor {index} doesn't exist")))?;
    let invalid = |reason: &str| ImportError::Invalid(format!("accessor {index}: {reason}"));
    let encoding = encoding(root, index)?;
    let components = encoding.kind.components();

    let mut raw = Vec::with_capacity(accessor.count * components);
    match accessor.buffer_view {
        Some(view) => {
            let (bytes, stride) = view_bytes(root, buffers, view)?;
            let stride = stride.unwrap_or_else(|| element_size(encoding));
            read_elements(
                bytes,
                accessor.byte_offset,
                stride,
                accessor.count,
                encoding,
                &mut raw,
            )?;
        }
        None => raw.resize(accessor.count * components, 0.0),
    }

    if let Some(sparse) = &accessor.sparse {
        let index_component = ComponentType::from_gl(sparse.indices.component_type)
            .filter(|c| {
                matches!(
                    c,
                    ComponentType::U8 | ComponentType::U16 | ComponentType::U32
                )
            })
            .ok_or_else(|| invalid("sparse indices must be unsigned integers"))?;
        let index_encoding = Encoding {
            component: index_component,
            normalized: false,
            kind: ElementKind::Scalar,
        };
        let (bytes, _) = view_bytes(root, buffers, sparse.indices.buffer_view)?;
        let mut indices = Vec::with_capacity(sparse.count);
        read_elements(
            bytes,
            sparse.indices.byte_offset,
            index_component.size(),
            sparse.count,
            index_encoding,
            &mut indices,
        )?;
        let (bytes, _) = view_bytes(root, buffers, sparse.values.buffer_view)?;
        let mut values = Vec::with_capacity(sparse.count * components);
        read_elements(
            bytes,
            sparse.values.byte_offset,
            element_size(encoding),
            sparse.count,
            encoding,
            &mut values,
        )?;
        for (element, target) in indices.iter().enumerate() {
            let target = *target as usize;
            if target >= accessor.count {
                return Err(invalid("sparse index out of range"));
            }
            raw[target * components..][..components]
                .copy_from_slice(&values[element * components..][..components]);
        }
    }

    Ok(from_stored(&raw, encoding))
}

/// The encoding accessor `index` declares.
pub(crate) fn encoding(root: &json::Root, index: u32) -> Result<Encoding, ImportError> {
    let accessor = root
        .accessors
        .get(index as usize)
        .ok_or_else(|| ImportError::Invalid(format!("accessor {index} doesn't exist")))?;
    let invalid = |reason: &str| ImportError::Invalid(format!("accessor {index}: {reason}"));
    let encoding = Encoding {
        component: ComponentType::from_gl(accessor.component_type)
            .ok_or_else(|| invalid("unknown componentType"))?,
        normalized: accessor.normalized,
        kind: ElementKind::from_gltf(&accessor.kind).ok_or_else(|| invalid("unknown type"))?,
    };
    if encoding.normalized && matches!(encoding.component, ComponentType::U32 | ComponentType::F32)
    {
        return Err(invalid("only 8- and 16-bit components can be normalized"));
    }
    Ok(encoding)
}

/// Decoded data from values as `encoding` stores them (normalized types as their integers).
pub(crate) fn from_stored(raw: &[f64], encoding: Encoding) -> AttributeData {
    let values = if encoding.normalized {
        Values::F32(
            raw.iter()
                .map(|&v| denormalize(v, encoding.component))
                .collect(),
        )
    } else {
        match encoding.component {
            ComponentType::F32 => Values::F32(raw.iter().map(|&v| v as f32).collect()),
            ComponentType::U8 | ComponentType::U16 | ComponentType::U32 => {
                Values::U32(raw.iter().map(|&v| v as u32).collect())
            }
            ComponentType::I8 | ComponentType::I16 => {
                Values::I32(raw.iter().map(|&v| v as i32).collect())
            }
        }
    };
    AttributeData { encoding, values }
}

/// `data` as a glTF buffer would hold it, tightly packed: its component type, little-endian,
/// normalized integers as stored, matrix columns padded to 4 bytes (ADR-0048).
pub fn accessor_bytes(data: &AttributeData) -> Vec<u8> {
    encode(data, element_size(data.encoding)).bytes
}

/// Encoded data and the per-component bounds of the stored values (glTF's `min`/`max`, which for
/// normalized types are the stored integers).
pub(crate) struct Encoded {
    pub bytes: Vec<u8>,
    pub min: Vec<f64>,
    pub max: Vec<f64>,
}

/// Encodes `data` with its encoding, each element `stride` bytes apart (at least the element
/// size; extra bytes are zero padding).
pub(crate) fn encode(data: &AttributeData, stride: usize) -> Encoded {
    let encoding = data.encoding;
    let components = encoding.kind.components();
    let count = data.count();
    let size = encoding.component.size();
    let mut bytes = vec![
        0u8;
        if count == 0 {
            0
        } else {
            stride * (count - 1) + element_size(encoding)
        }
    ];
    let mut min = vec![f64::INFINITY; components];
    let mut max = vec![f64::NEG_INFINITY; components];
    for element in 0..count {
        for index in 0..components {
            let value = data.values.get(element * components + index);
            let stored = stored(value, encoding);
            min[index] = min[index].min(stored);
            max[index] = max[index].max(stored);
            let at = element * stride + component_offset(encoding, index);
            let out = &mut bytes[at..at + size];
            match encoding.component {
                ComponentType::I8 => out.copy_from_slice(&(stored as i8).to_le_bytes()),
                ComponentType::U8 => out.copy_from_slice(&(stored as u8).to_le_bytes()),
                ComponentType::I16 => out.copy_from_slice(&(stored as i16).to_le_bytes()),
                ComponentType::U16 => out.copy_from_slice(&(stored as u16).to_le_bytes()),
                ComponentType::U32 => out.copy_from_slice(&(stored as u32).to_le_bytes()),
                ComponentType::F32 => out.copy_from_slice(&(stored as f32).to_le_bytes()),
            }
        }
    }
    if count == 0 {
        min.clear();
        max.clear();
    }
    Encoded { bytes, min, max }
}

/// A value as `encoding` stores it: the integer of a normalized type, or the value rounded to
/// the component type.
pub(crate) fn stored(value: f64, encoding: Encoding) -> f64 {
    if encoding.normalized {
        normalize(value, encoding.component)
    } else {
        stored_value(value, encoding.component)
    }
}

/// A non-normalized value as the component type will store it.
fn stored_value(value: f64, component: ComponentType) -> f64 {
    match component {
        ComponentType::F32 => f64::from(value as f32),
        ComponentType::I8 => value.round().clamp(-128.0, 127.0),
        ComponentType::U8 => value.round().clamp(0.0, 255.0),
        ComponentType::I16 => value.round().clamp(-32768.0, 32767.0),
        ComponentType::U16 => value.round().clamp(0.0, 65535.0),
        ComponentType::U32 => value.round().clamp(0.0, f64::from(u32::MAX)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root_with(accessor: json::Accessor, views: Vec<json::BufferView>) -> json::Root {
        json::Root {
            accessors: vec![accessor],
            buffer_views: views,
            ..Default::default()
        }
    }

    fn view(
        byte_offset: usize,
        byte_length: usize,
        byte_stride: Option<usize>,
    ) -> json::BufferView {
        json::BufferView {
            buffer: 0,
            byte_offset,
            byte_length,
            byte_stride,
            ..Default::default()
        }
    }

    fn accessor(component_type: u32, kind: &str, count: usize) -> json::Accessor {
        json::Accessor {
            buffer_view: Some(0),
            component_type,
            count,
            kind: kind.into(),
            ..Default::default()
        }
    }

    #[test]
    fn strided_normalized_u16_texcoords() {
        // Two VEC2 u16 elements, 8 bytes apart, with 4 bytes of other data interleaved.
        let mut bytes = Vec::new();
        for (u, v) in [(0u16, 65535u16), (32768, 16384)] {
            bytes.extend_from_slice(&u.to_le_bytes());
            bytes.extend_from_slice(&v.to_le_bytes());
            bytes.extend_from_slice(&[0xAA; 4]);
        }
        let mut accessor = accessor(5123, "VEC2", 2);
        accessor.normalized = true;
        let root = root_with(accessor, vec![view(0, bytes.len(), Some(8))]);
        let data = read_accessor(&root, &[bytes], 0).unwrap();
        let Values::F32(values) = &data.values else {
            panic!()
        };
        assert_eq!(values[..2], [0.0, 1.0]);
        assert!((values[2] - 0.500_007_6).abs() < 1e-6 && (values[3] - 0.250_003_8).abs() < 1e-6);

        let encoded = encode(&data, 4);
        assert_eq!(encoded.bytes, [0, 0, 255, 255, 0, 128, 0, 64]);
        assert_eq!(
            (encoded.min, encoded.max),
            (vec![0.0, 16384.0], vec![32768.0, 65535.0])
        );
    }

    #[test]
    fn signed_normalized_bytes_clamp_at_minus_one() {
        let bytes = vec![0x80, 0x81, 0x7F, 0x00]; // -128, -127, 127, 0
        let mut accessor = accessor(5120, "SCALAR", 4);
        accessor.normalized = true;
        let root = root_with(accessor, vec![view(0, 4, None)]);
        let data = read_accessor(&root, &[bytes], 0).unwrap();
        assert_eq!(data.values, Values::F32(vec![-1.0, -1.0, 1.0, 0.0]));
    }

    #[test]
    fn byte_matrices_pad_columns() {
        // MAT2 of u8: each 2-byte column padded to 4 bytes.
        let bytes = vec![1, 2, 0, 0, 3, 4, 0, 0];
        let root = root_with(accessor(5121, "MAT2", 1), vec![view(0, 8, None)]);
        let data = read_accessor(&root, std::slice::from_ref(&bytes), 0).unwrap();
        assert_eq!(data.values, Values::U32(vec![1, 2, 3, 4]));
        assert_eq!(encode(&data, element_size(data.encoding)).bytes, bytes);
    }

    #[test]
    fn sparse_substitution_without_buffer_view() {
        // Base: 4 zeroed VEC3 floats; sparse replaces elements 1 and 3.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[1u8, 3, 0, 0]); // u8 indices, padded
        for v in [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let mut accessor = accessor(5126, "VEC3", 4);
        accessor.buffer_view = None;
        accessor.sparse = Some(json::Sparse {
            count: 2,
            indices: json::SparseIndices {
                buffer_view: 0,
                byte_offset: 0,
                component_type: 5121,
            },
            values: json::SparseValues {
                buffer_view: 1,
                byte_offset: 0,
            },
        });
        let root = root_with(accessor, vec![view(0, 4, None), view(4, 24, None)]);
        let data = read_accessor(&root, &[bytes], 0).unwrap();
        assert_eq!(
            data.values,
            Values::F32(vec![0., 0., 0., 1., 2., 3., 0., 0., 0., 4., 5., 6.])
        );
    }

    #[test]
    fn out_of_range_accessors_are_rejected() {
        let root = root_with(accessor(5126, "VEC3", 2), vec![view(0, 20, None)]);
        assert!(
            read_accessor(&root, &[vec![0; 20]], 0).is_err(),
            "needs 24 bytes"
        );
        let root = root_with(accessor(5126, "VEC3", 1), vec![view(0, 64, None)]);
        assert!(
            read_accessor(&root, &[vec![0; 12]], 0).is_err(),
            "view past buffer"
        );
    }
}
