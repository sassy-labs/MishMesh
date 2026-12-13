//! Compression on export (ADR-0018): `EXT_meshopt_compression` over the finished buffer views, or
//! `KHR_draco_mesh_compression` per triangle primitive. Both are optional and lossy only where
//! asked; the decoders in `compression` read what this writes.

use draco_oxide::encode::{AttributeConfig, Config, Quantization as DracoBits};
use draco_oxide::{AttributeDomain, AttributeId, AttributeType, ConfigType, MeshBuilder, NdVector};
use mishmesh_mesh::primitive::{AttributeData, ComponentType, ElementKind};
use serde_json::{Value, json};

use crate::compression::MESHOPT_EXT;
use crate::{accessor, json};

/// How export compresses geometry.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Compression {
    /// Plain buffers, as Save writes.
    #[default]
    None,
    /// `EXT_meshopt_compression` on every buffer view it can encode: vertex attributes, indices,
    /// animation and skin data. Without quantization it's exact, down to the order of each
    /// triangle's corners. With it, positions and texture coordinates keep that many bits,
    /// normals and tangents are stored octahedrally (`KHR_mesh_quantization`), and triangles may
    /// start at another corner.
    Meshopt { quantization: Option<Quantization> },
    /// `KHR_draco_mesh_compression` on triangle primitives without morph targets; other data
    /// stays plain. Always quantized. Draco reorders and merges vertices.
    Draco { quantization: Quantization },
}

impl Compression {
    /// Whether decoding gives back other values than the document holds.
    pub fn is_lossy(self) -> bool {
        match self {
            Self::None => false,
            Self::Meshopt { quantization } => quantization.is_some(),
            Self::Draco { .. } => true,
        }
    }
}

/// Bits kept per attribute kind by lossy compression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quantization {
    pub position: u8,
    pub normal: u8,
    pub texcoord: u8,
    pub color: u8,
    /// Other float attributes (Draco only).
    pub generic: u8,
}

impl Default for Quantization {
    /// The defaults of gltfpack and glTF Transform: about 0.006% of the extent for positions.
    fn default() -> Self {
        Self {
            position: 14,
            normal: 10,
            texcoord: 12,
            color: 8,
            generic: 12,
        }
    }
}

impl Quantization {
    /// The same bits, clamped to what the encoders accept.
    pub(crate) fn clamped(self) -> Self {
        Self {
            position: self.position.clamp(1, 24),
            normal: self.normal.clamp(2, 16),
            texcoord: self.texcoord.clamp(1, 24),
            color: self.color.clamp(1, 16),
            generic: self.generic.clamp(1, 24),
        }
    }
}

const BYTE: u32 = 5120;
const SHORT: u32 = 5122;

/// What an accessor is used for, as far as choosing a meshopt mode and filter goes.
#[derive(Clone, PartialEq)]
enum Use {
    Unused,
    /// A base vertex attribute of this name.
    Attribute(String),
    /// Indices; `triangles` if every primitive using them is a triangle list.
    Indices {
        triangles: bool,
    },
    /// Anything else: morph targets, animation, skins, extensions, or more than one of the above.
    Other,
}

/// Compresses every buffer view meshopt can encode, in place: the encoded bytes go into `bin`,
/// and the views move to a fallback buffer (index `fallback`) without data, as the extension
/// prescribes. Returns the fallback buffer's length, or `None` if no view was compressed.
/// Quantized normals add `KHR_mesh_quantization` to `quantized`.
pub(crate) fn meshopt(
    root: &mut json::Root,
    bin: &mut Vec<u8>,
    quantization: Option<Quantization>,
    fallback: u32,
    quantized: &mut bool,
) -> Option<usize> {
    let quantization = quantization.map(Quantization::clamped);
    let uses = accessor_uses(root);
    // The one accessor reading each view in full, if there is exactly one.
    let mut readers: Vec<Option<Option<usize>>> = vec![None; root.buffer_views.len()];
    for (index, a) in root.accessors.iter().enumerate() {
        let mut claim = |view: u32, whole: bool| {
            if let Some(slot) = readers.get_mut(view as usize) {
                *slot = match slot {
                    None if whole => Some(Some(index)),
                    _ => Some(None),
                };
            }
        };
        if let Some(view) = a.buffer_view {
            claim(view, a.byte_offset == 0 && a.sparse.is_none());
        }
        if let Some(sparse) = &a.sparse {
            claim(sparse.indices.buffer_view, false);
            claim(sparse.values.buffer_view, false);
        }
    }

    let mut compressed: Vec<Option<(Vec<u8>, Value)>> = vec![None; root.buffer_views.len()];
    for (view, reader) in readers.iter().enumerate() {
        let Some(Some(index)) = *reader else { continue };
        let Ok(encoding) = accessor::encoding(root, index as u32) else {
            continue;
        };
        let a = &root.accessors[index];
        let v = &root.buffer_views[view];
        let size = accessor::element_size(encoding);
        let stride = v.byte_stride.unwrap_or(size);
        let count = a.count;
        if count == 0 || v.buffer != 0 || stride < size {
            continue;
        }
        let Some(bytes) = bin.get(v.byte_offset..v.byte_offset + v.byte_length) else {
            continue;
        };
        let mut data = bytes.to_vec();
        data.resize(count * stride, 0);

        let encoded = match &uses[index] {
            Use::Indices { triangles } if stride == size && matches!(size, 2 | 4) => {
                let indices: Vec<u32> = data
                    .chunks_exact(size)
                    .map(|c| match size {
                        2 => u32::from(u16::from_le_bytes([c[0], c[1]])),
                        _ => u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                    })
                    .collect();
                // The triangle codec rotates triangles' corners; without quantization the file
                // must give back exactly what the document holds (the polygon form depends on
                // it), so it keeps the order with the sequence codec.
                let triangles = *triangles && count.is_multiple_of(3) && quantization.is_some();
                encode_indices(&indices, triangles).map(|bytes| {
                    let mode = if triangles { "TRIANGLES" } else { "INDICES" };
                    (bytes, mode, stride, None)
                })
            }
            Use::Indices { .. } => None,
            role if stride.is_multiple_of(4) && stride <= 256 => {
                let name = match role {
                    Use::Attribute(name) => Some(name.as_str()),
                    _ => None,
                };
                let filtered = quantization.and_then(|q| filter(name?, encoding, stride, &data, q));
                match filtered {
                    Some(filtered) => {
                        encode_vertices(&filtered.data, count, filtered.stride).map(|bytes| {
                            let stride = filtered.stride;
                            (bytes, "ATTRIBUTES", stride, Some(filtered))
                        })
                    }
                    None => encode_vertices(&data, count, stride)
                        .filter(|bytes| bytes.len() < data.len())
                        .map(|bytes| (bytes, "ATTRIBUTES", stride, None)),
                }
            }
            _ => None,
        };
        let Some((bytes, mode, stride, filtered)) = encoded else {
            continue;
        };
        let mut extension = json!({
            "buffer": 0,
            "byteLength": bytes.len(),
            "byteStride": stride,
            "count": count,
            "mode": mode,
        });
        if let Some(filtered) = filtered {
            extension["filter"] = Value::from(filtered.filter);
            let a = &mut root.accessors[index];
            if let Some((component, normalized)) = filtered.component {
                a.component_type = component;
                a.normalized = normalized;
                *quantized = true;
            }
            if let Some((min, max)) = filtered.bounds {
                a.min = Some(min);
                a.max = Some(max);
            }
            // Filters only apply to vertex attributes, whose views may always state a stride.
            root.buffer_views[view].byte_stride = Some(stride);
        }
        // Decoding gives whole elements: the last one's padding too.
        root.buffer_views[view].byte_length = count * stride;
        compressed[view] = Some((bytes, extension));
    }
    if compressed.iter().all(Option::is_none) {
        return None;
    }

    // Lay out the binary buffer again: plain views and compressed streams in view order, each
    // 4-byte aligned; compressed views take their place in the fallback buffer.
    let mut out = Vec::with_capacity(bin.len());
    let mut fallback_length = 0;
    for (view, compressed) in root.buffer_views.iter_mut().zip(compressed) {
        out.resize(out.len().next_multiple_of(4), 0);
        match compressed {
            Some((bytes, mut extension)) => {
                extension["byteOffset"] = Value::from(out.len());
                out.extend_from_slice(&bytes);
                fallback_length = usize::next_multiple_of(fallback_length, 4);
                view.buffer = fallback;
                view.byte_offset = fallback_length;
                fallback_length += view.byte_length;
                view.extensions
                    .get_or_insert_with(Default::default)
                    .insert(MESHOPT_EXT.to_owned(), extension);
            }
            None if view.buffer == 0 => {
                let at = out.len();
                out.extend_from_slice(&bin[view.byte_offset..view.byte_offset + view.byte_length]);
                view.byte_offset = at;
            }
            None => {}
        }
    }
    *bin = out;
    Some(fallback_length)
}

/// What each accessor is used for.
fn accessor_uses(root: &json::Root) -> Vec<Use> {
    let mut uses = vec![Use::Unused; root.accessors.len()];
    let mut mark = |index: u32, role: Use| {
        if let Some(slot) = uses.get_mut(index as usize) {
            *slot = match (&*slot, role) {
                (Use::Unused, role) => role,
                (Use::Indices { triangles: a }, Use::Indices { triangles: b }) => {
                    Use::Indices { triangles: *a && b }
                }
                (a, b) if *a == b => b,
                _ => Use::Other,
            };
        }
    };
    for mesh in &root.meshes {
        for primitive in &mesh.primitives {
            for (name, &index) in &primitive.attributes {
                mark(index, Use::Attribute(name.clone()));
            }
            for target in &primitive.targets {
                for &index in target.values() {
                    mark(index, Use::Other);
                }
            }
            if let Some(index) = primitive.indices {
                let triangles = primitive.mode.is_none_or(|mode| mode == 4);
                mark(index, Use::Indices { triangles });
            }
        }
    }
    for use_ in &mut uses {
        if *use_ == Use::Unused {
            *use_ = Use::Other;
        }
    }
    uses
}

/// A view's data after a lossy meshopt filter.
struct Filtered {
    data: Vec<u8>,
    stride: usize,
    filter: &'static str,
    /// The accessor's new component type and normalization, if it changed.
    component: Option<(u32, bool)>,
    /// The accessor's new bounds, as the decoder will produce the values.
    bounds: Option<(Vec<f64>, Vec<f64>)>,
}

/// Quantizes a base vertex attribute with a meshopt filter, if it's one quantization covers:
/// float positions and texture coordinates (exponential, one exponent per component, so a fixed
/// step over the whole range), and float normals and tangents (octahedral).
fn filter(
    name: &str,
    encoding: mishmesh_mesh::primitive::Encoding,
    stride: usize,
    data: &[u8],
    q: Quantization,
) -> Option<Filtered> {
    if encoding.component != ComponentType::F32 {
        return None;
    }
    let components = encoding.kind.components();
    let count = data.len() / stride;
    let floats = |element: usize, component: usize| {
        let at = element * stride + component * 4;
        f32::from_le_bytes(data[at..at + 4].try_into().expect("four bytes"))
    };
    let exponential = |bits: u8| {
        if stride != components * 4 {
            return None;
        }
        let input: Vec<f32> = (0..count)
            .flat_map(|e| (0..components).map(move |c| (e, c)))
            .map(|(e, c)| floats(e, c))
            .collect();
        let mut out = vec![0u8; data.len()];
        // SAFETY: `out` holds `count` elements of `stride` bytes and `input` the `stride / 4`
        // floats per element the filter reads; the stride is a multiple of 4 and at most 256.
        unsafe {
            meshopt::ffi::meshopt_encodeFilterExp(
                out.as_mut_ptr().cast(),
                count,
                stride,
                i32::from(bits),
                input.as_ptr(),
                meshopt::ffi::meshopt_EncodeExpMode_meshopt_EncodeExpSharedComponent,
            );
        }
        Some(out)
    };
    match (name, encoding.kind) {
        ("POSITION", ElementKind::Vec3) => {
            let out = exponential(q.position)?;
            // The bounds of the values the decoder will give back.
            let mut decoded = out.clone();
            // SAFETY: as above; the decode filter rewrites the same elements in place.
            unsafe {
                meshopt::ffi::meshopt_decodeFilterExp(decoded.as_mut_ptr().cast(), count, stride);
            }
            let mut min = vec![f64::INFINITY; 3];
            let mut max = vec![f64::NEG_INFINITY; 3];
            for element in decoded.chunks_exact(stride) {
                for c in 0..3 {
                    let value = f64::from(f32::from_le_bytes(
                        element[c * 4..c * 4 + 4].try_into().expect("four bytes"),
                    ));
                    min[c] = min[c].min(value);
                    max[c] = max[c].max(value);
                }
            }
            Some(Filtered {
                data: out,
                stride,
                filter: "EXPONENTIAL",
                component: None,
                bounds: Some((min, max)),
            })
        }
        (name, ElementKind::Vec2) if name.starts_with("TEXCOORD_") => Some(Filtered {
            data: exponential(q.texcoord)?,
            stride,
            filter: "EXPONENTIAL",
            component: None,
            bounds: None,
        }),
        ("NORMAL", ElementKind::Vec3) | ("TANGENT", ElementKind::Vec4) => {
            let bits = q.normal;
            let (stride, component) = if bits <= 8 { (4, BYTE) } else { (8, SHORT) };
            let input: Vec<f32> = (0..count)
                .flat_map(|e| (0..4).map(move |c| if c < components { floats(e, c) } else { 0.0 }))
                .collect();
            let mut out = vec![0u8; count * stride];
            // SAFETY: `out` holds `count` elements of 4 or 8 bytes, as the stride says and the
            // bits allow; `input` holds the four floats per vector the filter reads.
            unsafe {
                meshopt::ffi::meshopt_encodeFilterOct(
                    out.as_mut_ptr().cast(),
                    count,
                    stride,
                    i32::from(bits),
                    input.as_ptr(),
                );
            }
            Some(Filtered {
                data: out,
                stride,
                filter: "OCTAHEDRAL",
                component: Some((component, true)),
                bounds: None,
            })
        }
        _ => None,
    }
}

/// Vertex data in meshopt's vertex codec, version 0 (what `EXT_meshopt_compression` decoders
/// read).
fn encode_vertices(data: &[u8], count: usize, stride: usize) -> Option<Vec<u8>> {
    // SAFETY: pure size computation.
    let bound = unsafe { meshopt::ffi::meshopt_encodeVertexBufferBound(count, stride) };
    let mut out = vec![0u8; bound];
    // SAFETY: `data` holds `count` vertices of `stride` bytes (a multiple of 4, at most 256), and
    // `out` the bound the encoder asks for. Passing the version keeps the global default alone.
    let size = unsafe {
        meshopt::ffi::meshopt_encodeVertexBufferLevel(
            out.as_mut_ptr(),
            out.len(),
            data.as_ptr().cast(),
            count,
            stride,
            2,
            0,
        )
    };
    (size > 0).then(|| {
        out.truncate(size);
        out
    })
}

/// Indices in meshopt's index codec: as a triangle list, or as a plain sequence.
fn encode_indices(indices: &[u32], triangles: bool) -> Option<Vec<u8>> {
    let vertices = indices.iter().max().map_or(0, |&m| m as usize + 1);
    // SAFETY: pure size computations.
    let bound = unsafe {
        if triangles {
            meshopt::ffi::meshopt_encodeIndexBufferBound(indices.len(), vertices)
        } else {
            meshopt::ffi::meshopt_encodeIndexSequenceBound(indices.len(), vertices)
        }
    };
    let mut out = vec![0u8; bound];
    // SAFETY: `out` holds the bound for these indices; the encoders read `indices.len()` of them.
    let size = unsafe {
        let encode = if triangles {
            meshopt::ffi::meshopt_encodeIndexBuffer
        } else {
            meshopt::ffi::meshopt_encodeIndexSequence
        };
        encode(out.as_mut_ptr(), out.len(), indices.as_ptr(), indices.len())
    };
    (size > 0).then(|| {
        out.truncate(size);
        out
    })
}

/// A primitive Draco-encoded: the stream, each attribute's id in it, and what the accessors
/// need to describe the decoded data.
pub(crate) struct DracoPrimitive {
    pub stream: Vec<u8>,
    pub ids: Vec<(String, usize)>,
    /// Points (vertices) the stream decodes to.
    pub points: usize,
    pub triangles: usize,
    /// Decoded positions' bounds.
    pub min: Vec<f64>,
    pub max: Vec<f64>,
}

/// Draco-encodes a triangle list, or returns `None` if Draco can't hold it: no positions,
/// attributes with more than four components, or an encoder error. Every attribute is given per
/// vertex (draco-oxide's builder indexes them all by point, whatever their domain), and the
/// builder merges only vertices whose attributes all match, so seams stay apart. Float
/// attributes are quantized to the given bits; integer ones are kept exactly.
pub(crate) fn draco(
    attributes: &[(String, std::sync::Arc<AttributeData>)],
    indices: Option<&AttributeData>,
    q: Quantization,
) -> Option<DracoPrimitive> {
    let q = q.clamped();
    let position = &attributes.iter().find(|(name, _)| name == "POSITION")?.1;
    let vertices = position.count();
    let corners: Vec<usize> = match indices {
        Some(indices) => (0..indices.count())
            .map(|i| indices.values.get(i) as usize)
            .collect(),
        None => (0..vertices).collect(),
    };
    if corners.is_empty()
        || !corners.len().is_multiple_of(3)
        || corners.iter().any(|&c| c >= vertices)
    {
        return None;
    }
    let mut builder = MeshBuilder::new();
    builder.set_connectivity_attribute(
        corners
            .chunks_exact(3)
            .map(|t| [t[0], t[1], t[2]])
            .collect(),
    );
    // Positions first: the other attributes, per corner, name them as their parent.
    let all: Vec<usize> = (0..vertices).collect();
    let parent = add_attribute(
        &mut builder,
        position,
        &all,
        AttributeType::Position,
        AttributeDomain::Position,
        vec![],
    )?;
    let mut ids = vec![("POSITION".to_owned(), parent.as_usize())];
    for (name, data) in attributes.iter().filter(|(name, _)| name != "POSITION") {
        if data.count() != vertices {
            return None;
        }
        let kind = match name.as_str() {
            "NORMAL" => AttributeType::Normal,
            n if n.starts_with("TEXCOORD_") => AttributeType::TextureCoordinate,
            n if n.starts_with("COLOR_") => AttributeType::Color,
            _ => AttributeType::Custom,
        };
        // Draco's normal coding needs float unit vectors.
        if kind == AttributeType::Normal
            && (data.encoding.component != ComponentType::F32
                || data.encoding.kind != ElementKind::Vec3)
        {
            return None;
        }
        let id = add_attribute(
            &mut builder,
            data,
            &all,
            kind,
            AttributeDomain::Corner,
            vec![parent],
        )?;
        ids.push((name.clone(), id.as_usize()));
    }
    let bits = |bits| AttributeConfig {
        quantization: Some(DracoBits::Bits(bits)),
        ..Default::default()
    };
    let config = Config::default()
        .with_attribute(AttributeType::Position, bits(q.position))
        .with_attribute(AttributeType::Normal, bits(q.normal))
        .with_attribute(AttributeType::TextureCoordinate, bits(q.texcoord))
        .with_attribute(AttributeType::Color, bits(q.color))
        .with_attribute(AttributeType::Custom, bits(q.generic));
    let mut stream = Vec::new();
    draco_oxide::encode::encode_mesh(builder.build().ok()?, &mut stream, config).ok()?;

    // Decode it again for what the accessors must state: the point count and the bounds.
    let mesh = draco_oxide_decoder::Decoder::new()
        .decode_mesh(&stream)
        .ok()?;
    let find = |id: usize| mesh.attributes.iter().find(|a| a.get_id().as_usize() == id);
    if ids.iter().any(|&(_, id)| find(id).is_none()) {
        return None;
    }
    let position = find(ids.iter().find(|(n, _)| n == "POSITION")?.1)?;
    let values = crate::compression::draco_values(position)?;
    let mut min = vec![f64::INFINITY; 3];
    let mut max = vec![f64::NEG_INFINITY; 3];
    for point in values.chunks_exact(3) {
        for c in 0..3 {
            let value = f64::from(point[c] as f32);
            min[c] = min[c].min(value);
            max[c] = max[c].max(value);
        }
    }
    Some(DracoPrimitive {
        stream,
        ids,
        points: position.len(),
        triangles: mesh.faces.len(),
        min,
        max,
    })
}

/// Adds an attribute's values at `elements` to a Draco mesh, in its stored component type.
fn add_attribute(
    builder: &mut MeshBuilder,
    data: &AttributeData,
    elements: &[usize],
    kind: AttributeType,
    domain: AttributeDomain,
    parents: Vec<AttributeId>,
) -> Option<AttributeId> {
    let components = data.encoding.kind.components();
    let value = |element: usize, c: usize| {
        accessor::stored(data.values.get(element * components + c), data.encoding)
    };
    macro_rules! add {
        ($t:ty) => {
            match components {
                1 => add_vectors::<1, $t>(builder, elements, value, kind, domain, parents),
                2 => add_vectors::<2, $t>(builder, elements, value, kind, domain, parents),
                3 => add_vectors::<3, $t>(builder, elements, value, kind, domain, parents),
                4 => add_vectors::<4, $t>(builder, elements, value, kind, domain, parents),
                _ => return None,
            }
        };
    }
    Some(match data.encoding.component {
        ComponentType::F32 => add!(f32),
        ComponentType::I8 => add!(i8),
        ComponentType::U8 => add!(u8),
        ComponentType::I16 => add!(i16),
        ComponentType::U16 => add!(u16),
        ComponentType::U32 => add!(u32),
        // Draco has no 64-bit or half types: such primitives stay uncompressed.
        _ => return None,
    })
}

/// Converts a stored component value to its Rust type (the value is already in range).
trait FromStored {
    fn from_stored(value: f64) -> Self;
}

macro_rules! from_stored {
    ($($t:ty),*) => {
        $(impl FromStored for $t {
            fn from_stored(value: f64) -> Self {
                value as $t
            }
        })*
    };
}
from_stored!(f32, i8, u8, i16, u16, u32);

fn add_vectors<const N: usize, T>(
    builder: &mut MeshBuilder,
    elements: &[usize],
    value: impl Fn(usize, usize) -> f64,
    kind: AttributeType,
    domain: AttributeDomain,
    parents: Vec<AttributeId>,
) -> AttributeId
where
    T: FromStored,
    NdVector<N, T>: draco_oxide::core::types::Vector<N>,
{
    let vectors: Vec<NdVector<N, T>> = elements
        .iter()
        .map(|&e| NdVector::from(std::array::from_fn(|c| T::from_stored(value(e, c)))))
        .collect();
    builder.add_attribute(vectors, kind, domain, parents)
}

/// The extension object a Draco primitive carries.
pub(crate) fn draco_extension(view: u32, ids: &[(String, usize)]) -> Value {
    let attributes: serde_json::Map<String, Value> = ids
        .iter()
        .map(|(name, id)| (name.clone(), Value::from(*id)))
        .collect();
    json!({ "bufferView": view, "attributes": attributes })
}

/// Component types Draco index accessors are written with.
pub(crate) fn draco_index_component(points: usize) -> u32 {
    if points <= usize::from(u16::MAX) {
        5123
    } else {
        5125
    }
}
