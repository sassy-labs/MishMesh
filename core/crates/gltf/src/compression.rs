//! Compression extensions, decoded on open (ADR-0017): `EXT_meshopt_compression` and
//! `KHR_meshopt_compression` (buffer views, through meshoptimizer),
//! `KHR_draco_mesh_compression` (primitives, through draco-oxide), and `KHR_texture_basisu` (KTX2
//! images, through basisu).
//!
//! A compressed buffer view names the compressed bytes in its extension. Decoding writes each
//! one's data into a buffer of its own and points the view at it, so accessors and images read it
//! like any other view; the views' original buffers are usually fallback placeholders without
//! data.

use draco_oxide_core::attribute::ComponentDataType;
use draco_oxide_core::types::PointIdx;
use image::ImageEncoder;
use mishmesh_mesh::primitive::{AttributeData, ComponentType, ElementKind, Encoding};
use serde_json::Value;

use crate::{ImportError, accessor, json};

pub const MESHOPT_EXT: &str = "EXT_meshopt_compression";
pub const MESHOPT_KHR: &str = "KHR_meshopt_compression";

/// Whether a buffer is a fallback placeholder for compressed views.
pub(crate) fn is_fallback(buffer: &json::Buffer) -> bool {
    buffer.extensions.as_ref().is_some_and(|extensions| {
        [MESHOPT_EXT, MESHOPT_KHR].iter().any(|name| {
            extensions
                .get(*name)
                .and_then(|e| e.get("fallback"))
                .and_then(Value::as_bool)
                == Some(true)
        })
    })
}

/// Decodes every compressed buffer view into a new buffer and points the view at it. Returns the
/// views that went through the octahedral filter, whose unit vectors come out only roughly unit
/// length.
pub(crate) fn decode_meshopt_views(
    root: &mut json::Root,
    buffers: &mut Vec<Vec<u8>>,
) -> Result<Vec<u32>, ImportError> {
    let mut octahedral = Vec::new();
    for (index, view) in root.buffer_views.iter_mut().enumerate() {
        let Some(extension) = take_meshopt(&mut view.extensions) else {
            continue;
        };
        let invalid = |reason: &str| {
            ImportError::Invalid(format!("buffer view {index}: meshopt compression {reason}"))
        };
        let field = |name: &str| {
            extension
                .get(name)
                .and_then(Value::as_u64)
                .map(|v| v as usize)
        };
        let (Some(source), Some(length), Some(stride), Some(count)) = (
            field("buffer"),
            field("byteLength"),
            field("byteStride"),
            field("count"),
        ) else {
            return Err(invalid(
                "is missing buffer, byteLength, byteStride or count",
            ));
        };
        let offset = field("byteOffset").unwrap_or(0);
        let compressed = buffers
            .get(source)
            .and_then(|buffer| buffer.get(offset..offset.checked_add(length)?))
            .ok_or_else(|| invalid("runs past its buffer"))?;
        let size = count
            .checked_mul(stride)
            .filter(|&size| size == view.byte_length)
            .ok_or_else(|| invalid("doesn't decode to the view's length"))?;
        let mut data = vec![0u8; size];
        let text = |name: &str| extension.get(name).and_then(Value::as_str);
        let mode = text("mode").unwrap_or_default();
        let filter = text("filter").unwrap_or("NONE");
        match mode {
            "ATTRIBUTES" if stride % 4 == 0 && (4..=256).contains(&stride) => {}
            "TRIANGLES" | "INDICES" if matches!(stride, 2 | 4) && filter == "NONE" => {}
            _ => return Err(invalid(&format!("has mode {mode:?} with stride {stride}"))),
        }
        let decoder = match mode {
            "ATTRIBUTES" => meshopt::ffi::meshopt_decodeVertexBuffer,
            "TRIANGLES" => meshopt::ffi::meshopt_decodeIndexBuffer,
            _ => meshopt::ffi::meshopt_decodeIndexSequence,
        };
        // SAFETY: `data` holds `count` elements of `stride` bytes, as the decoders write, and
        // they read no more than `compressed.len()` bytes; they're safe for untrusted input.
        let result = unsafe {
            decoder(
                data.as_mut_ptr().cast(),
                count,
                stride,
                compressed.as_ptr(),
                compressed.len(),
            )
        };
        if result != 0 {
            return Err(invalid(&format!("failed to decode (error {result})")));
        }
        let filter_fn = match (filter, stride) {
            ("NONE", _) => None,
            ("OCTAHEDRAL", 4 | 8) => {
                Some(meshopt::ffi::meshopt_decodeFilterOct as unsafe extern "C" fn(_, _, _))
            }
            ("QUATERNION", 8) => Some(meshopt::ffi::meshopt_decodeFilterQuat as _),
            ("EXPONENTIAL", _) => Some(meshopt::ffi::meshopt_decodeFilterExp as _),
            ("COLOR", 4 | 8) => Some(meshopt::ffi::meshopt_decodeFilterColor as _),
            _ => {
                return Err(invalid(&format!(
                    "has filter {filter:?} with stride {stride}"
                )));
            }
        };
        if filter == "OCTAHEDRAL" {
            octahedral.push(index as u32);
        }
        if let Some(filter_fn) = filter_fn {
            // SAFETY: the filters rewrite `count` elements of `stride` bytes in place, and the
            // stride is one each filter accepts (checked above; attribute strides are multiples
            // of 4, as the exponential filter needs).
            unsafe { filter_fn(data.as_mut_ptr().cast(), count, stride) };
        }
        view.buffer = buffers.len() as u32;
        view.byte_offset = 0;
        buffers.push(data);
    }
    Ok(octahedral)
}

/// Takes either meshopt extension out of a buffer view's extensions.
fn take_meshopt(extensions: &mut json::Extensions) -> Option<Value> {
    crate::khr::take(extensions, MESHOPT_KHR).or_else(|| crate::khr::take(extensions, MESHOPT_EXT))
}

pub const DRACO: &str = "KHR_draco_mesh_compression";

/// A Draco-compressed primitive, decoded: its indices and the attributes the stream holds, in
/// the encodings the primitive's accessors declare.
pub(crate) struct DracoPrimitive {
    pub indices: AttributeData,
    pub attributes: Vec<(String, AttributeData)>,
}

/// Decodes the Draco stream a primitive's `KHR_draco_mesh_compression` extension names.
pub(crate) fn decode_draco(
    extension: &Value,
    primitive: &json::Primitive,
    root: &json::Root,
    buffers: &[Vec<u8>],
) -> Result<DracoPrimitive, ImportError> {
    let invalid = |reason: String| ImportError::Invalid(format!("Draco primitive: {reason}"));
    let view = extension
        .get("bufferView")
        .and_then(Value::as_u64)
        .and_then(|v| root.buffer_views.get(v as usize))
        .ok_or_else(|| invalid("no valid bufferView".into()))?;
    let bytes = buffers
        .get(view.buffer as usize)
        .and_then(|b| b.get(view.byte_offset..view.byte_offset.checked_add(view.byte_length)?))
        .ok_or_else(|| invalid("its buffer view runs past its buffer".into()))?;
    let mesh = draco_oxide_decoder::Decoder::new()
        .decode_mesh(bytes)
        .map_err(|e| invalid(e.to_string()))?;

    let indices: Vec<f64> = mesh
        .faces
        .iter()
        .flat_map(|face| face.map(|p| usize::from(p) as f64))
        .collect();
    let index_encoding = match primitive.indices {
        Some(index) => accessor::encoding(root, index)?,
        None => Encoding {
            component: ComponentType::U32,
            normalized: false,
            kind: ElementKind::Scalar,
        },
    };
    let ids = extension
        .get("attributes")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("no attributes".into()))?;
    let mut attributes = Vec::with_capacity(ids.len());
    for (name, id) in ids {
        let Some(&index) = primitive.attributes.get(name) else {
            continue;
        };
        let encoding = accessor::encoding(root, index)?;
        let attribute = id
            .as_u64()
            .and_then(|id| {
                mesh.attributes
                    .iter()
                    .find(|a| a.get_id().as_usize() as u64 == id)
            })
            .ok_or_else(|| invalid(format!("{name}'s attribute {id} isn't in the stream")))?;
        let components = encoding.kind.components();
        if attribute.get_num_components() != components {
            return Err(invalid(format!(
                "{name} has {} components in the stream, {components} in its accessor",
                attribute.get_num_components()
            )));
        }
        let float = attribute.get_component_type().is_float();
        let mut raw = draco_values(attribute)
            .ok_or_else(|| invalid(format!("{name} has unreadable data")))?;
        // Dequantized floats for an accessor of normalized integers are stored as those.
        if float && encoding.normalized {
            for value in &mut raw {
                *value = accessor::normalize(*value, encoding.component);
            }
        }
        attributes.push((name.clone(), accessor::from_stored(&raw, encoding)));
    }
    Ok(DracoPrimitive {
        indices: accessor::from_stored(&indices, index_encoding),
        attributes,
    })
}

/// A decoded Draco attribute's values per point, component by component; `None` if they run
/// past its data or have an unsupported component type.
pub(crate) fn draco_values(attribute: &draco_oxide_core::attribute::Attribute) -> Option<Vec<f64>> {
    let components = attribute.get_num_components();
    let component = attribute.get_component_type();
    let size = component.size();
    let data = attribute.get_data_as_bytes();
    let mut raw = Vec::with_capacity(attribute.len() * components);
    for point in 0..attribute.len() {
        let value = usize::from(attribute.get_unique_val_idx(PointIdx::from(point)));
        for c in 0..components {
            let at = (value * components + c) * size;
            raw.push(read_component(data.get(at..at + size)?, component)?);
        }
    }
    Some(raw)
}

/// One component of a Draco attribute value.
fn read_component(bytes: &[u8], component: ComponentDataType) -> Option<f64> {
    Some(match component {
        ComponentDataType::I8 => f64::from(bytes[0] as i8),
        ComponentDataType::U8 => f64::from(bytes[0]),
        ComponentDataType::I16 => f64::from(i16::from_le_bytes(bytes.try_into().ok()?)),
        ComponentDataType::U16 => f64::from(u16::from_le_bytes(bytes.try_into().ok()?)),
        ComponentDataType::I32 => f64::from(i32::from_le_bytes(bytes.try_into().ok()?)),
        ComponentDataType::U32 => f64::from(u32::from_le_bytes(bytes.try_into().ok()?)),
        ComponentDataType::F32 => f64::from(f32::from_le_bytes(bytes.try_into().ok()?)),
        ComponentDataType::F64 => f64::from_le_bytes(bytes.try_into().ok()?),
        _ => return None,
    })
}

/// Takes `KHR_draco_mesh_compression` out of a primitive's extensions.
pub(crate) fn take_draco(extensions: &mut json::Extensions) -> Option<Value> {
    crate::khr::take(extensions, DRACO)
}

pub const BASISU: &str = "KHR_texture_basisu";

/// The identifier every KTX2 file starts with.
const KTX2_MAGIC: [u8; 12] = [
    0xAB, b'K', b'T', b'X', b' ', b'2', b'0', 0xBB, b'\r', b'\n', 0x1A, b'\n',
];

/// Whether an image is a KTX2 file.
pub(crate) fn is_ktx2(data: &[u8]) -> bool {
    data.starts_with(&KTX2_MAGIC)
}

/// Transcodes a KTX2 file with Basis Universal data to a PNG of its top mip level (RGBA8).
pub(crate) fn ktx2_to_png(data: &[u8]) -> Result<Vec<u8>, String> {
    let texture = basisu::Transcoder::new(data).map_err(|e| format!("{e:?}"))?;
    let (width, height) = texture.base_dimensions();
    let rgba = texture
        .transcode(0, basisu::TargetFormat::Rgba32, basisu::DecodeFlags::NONE)
        .map_err(|e| format!("{e:?}"))?;
    let mut png = Vec::new();
    // Fast compression: the PNG only carries the pixels until the document saves.
    image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
    .map_err(|e| e.to_string())?;
    Ok(png)
}

/// Takes `KHR_texture_basisu` out of a texture's extensions, returning its image.
pub(crate) fn take_basisu_source(extensions: &mut json::Extensions) -> Option<u32> {
    crate::khr::take(extensions, BASISU)?
        .get("source")
        .and_then(Value::as_u64)
        .map(|s| s as u32)
}
