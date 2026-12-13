//! The primitive form's data: decoded vertex, index and keyframe data that remembers how it was
//! stored, so export can store it the same way again.

use std::sync::Arc;

/// Storage type of each component, as glTF's `accessor.componentType`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ComponentType {
    I8,
    U8,
    I16,
    U16,
    /// glTF 2.1 (draft) onwards, as are the types below `F32`.
    I32,
    U32,
    #[default]
    F32,
    F16,
    F64,
    I64,
    U64,
}

impl ComponentType {
    pub fn from_gl(code: u32) -> Option<Self> {
        Some(match code {
            5120 => Self::I8,
            5121 => Self::U8,
            5122 => Self::I16,
            5123 => Self::U16,
            5124 => Self::I32,
            5125 => Self::U32,
            5126 => Self::F32,
            5130 => Self::F64,
            5131 => Self::F16,
            5134 => Self::I64,
            5135 => Self::U64,
            _ => return None,
        })
    }

    pub fn gl(self) -> u32 {
        match self {
            Self::I8 => 5120,
            Self::U8 => 5121,
            Self::I16 => 5122,
            Self::U16 => 5123,
            Self::I32 => 5124,
            Self::U32 => 5125,
            Self::F32 => 5126,
            Self::F64 => 5130,
            Self::F16 => 5131,
            Self::I64 => 5134,
            Self::U64 => 5135,
        }
    }

    pub fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 | Self::F16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 | Self::I64 | Self::U64 => 8,
        }
    }

    /// Whether glTF 2.0 has this type; the others are glTF 2.1's.
    pub fn in_gltf_2_0(self) -> bool {
        matches!(
            self,
            Self::I8 | Self::U8 | Self::I16 | Self::U16 | Self::U32 | Self::F32
        )
    }
}

/// Shape of each element, as glTF's `accessor.type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ElementKind {
    #[default]
    Scalar,
    Vec2,
    Vec3,
    Vec4,
    Mat2,
    Mat3,
    Mat4,
}

impl ElementKind {
    pub fn from_gltf(name: &str) -> Option<Self> {
        Some(match name {
            "SCALAR" => Self::Scalar,
            "VEC2" => Self::Vec2,
            "VEC3" => Self::Vec3,
            "VEC4" => Self::Vec4,
            "MAT2" => Self::Mat2,
            "MAT3" => Self::Mat3,
            "MAT4" => Self::Mat4,
            _ => return None,
        })
    }

    pub fn gltf(self) -> &'static str {
        match self {
            Self::Scalar => "SCALAR",
            Self::Vec2 => "VEC2",
            Self::Vec3 => "VEC3",
            Self::Vec4 => "VEC4",
            Self::Mat2 => "MAT2",
            Self::Mat3 => "MAT3",
            Self::Mat4 => "MAT4",
        }
    }

    /// Components per element (a `Mat3` has 9).
    pub fn components(self) -> usize {
        match self {
            Self::Scalar => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 | Self::Mat2 => 4,
            Self::Mat3 => 9,
            Self::Mat4 => 16,
        }
    }

    /// For matrices, the number of columns (and rows); `None` for scalars and vectors.
    pub fn matrix_columns(self) -> Option<usize> {
        match self {
            Self::Mat2 => Some(2),
            Self::Mat3 => Some(3),
            Self::Mat4 => Some(4),
            _ => None,
        }
    }
}

/// How values are stored in a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Encoding {
    pub component: ComponentType,
    pub normalized: bool,
    pub kind: ElementKind,
}

/// Decoded values, flattened: `kind.components()` values per element. Floats (16-bit ones
/// included) and normalized integers decode to `F32`; other integers keep their signedness.
/// glTF 2.1's 64-bit types keep their precision in `F64`, `I64` and `U64`.
#[derive(Clone, Debug, PartialEq)]
pub enum Values {
    F32(Vec<f32>),
    U32(Vec<u32>),
    I32(Vec<i32>),
    F64(Vec<f64>),
    I64(Vec<i64>),
    U64(Vec<u64>),
}

impl Default for Values {
    fn default() -> Self {
        Self::F32(Vec::new())
    }
}

impl Values {
    /// Number of components (not elements).
    pub fn len(&self) -> usize {
        match self {
            Self::F32(values) => values.len(),
            Self::U32(values) => values.len(),
            Self::I32(values) => values.len(),
            Self::F64(values) => values.len(),
            Self::I64(values) => values.len(),
            Self::U64(values) => values.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The components at `indices`, in that order, in the same variant.
    pub fn select(&self, indices: impl Iterator<Item = usize>) -> Values {
        match self {
            Self::F32(v) => Self::F32(indices.map(|i| v[i]).collect()),
            Self::U32(v) => Self::U32(indices.map(|i| v[i]).collect()),
            Self::I32(v) => Self::I32(indices.map(|i| v[i]).collect()),
            Self::F64(v) => Self::F64(indices.map(|i| v[i]).collect()),
            Self::I64(v) => Self::I64(indices.map(|i| v[i]).collect()),
            Self::U64(v) => Self::U64(indices.map(|i| v[i]).collect()),
        }
    }

    /// `parts` one after another; `None` if they aren't all the same variant.
    pub fn concat<'a>(parts: impl IntoIterator<Item = &'a Values>) -> Option<Values> {
        let mut parts = parts.into_iter();
        let mut out = parts.next()?.clone();
        for part in parts {
            match (&mut out, part) {
                (Self::F32(to), Self::F32(from)) => to.extend_from_slice(from),
                (Self::U32(to), Self::U32(from)) => to.extend_from_slice(from),
                (Self::I32(to), Self::I32(from)) => to.extend_from_slice(from),
                (Self::F64(to), Self::F64(from)) => to.extend_from_slice(from),
                (Self::I64(to), Self::I64(from)) => to.extend_from_slice(from),
                (Self::U64(to), Self::U64(from)) => to.extend_from_slice(from),
                _ => return None,
            }
        }
        Some(out)
    }

    /// The values as text, one string per component.
    pub fn to_strings(&self) -> Vec<String> {
        match self {
            Self::F32(v) => v.iter().map(f32::to_string).collect(),
            Self::U32(v) => v.iter().map(u32::to_string).collect(),
            Self::I32(v) => v.iter().map(i32::to_string).collect(),
            Self::F64(v) => v.iter().map(f64::to_string).collect(),
            Self::I64(v) => v.iter().map(i64::to_string).collect(),
            Self::U64(v) => v.iter().map(u64::to_string).collect(),
        }
    }

    /// Component `index` as `f64`, whatever the variant (64-bit integers beyond 2^53 rounded).
    pub fn get(&self, index: usize) -> f64 {
        match self {
            Self::F32(values) => f64::from(values[index]),
            Self::U32(values) => f64::from(values[index]),
            Self::I32(values) => f64::from(values[index]),
            Self::F64(values) => values[index],
            Self::I64(values) => values[index] as f64,
            Self::U64(values) => values[index] as f64,
        }
    }
}

/// One glTF accessor's worth of data: values plus the encoding to write them back with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AttributeData {
    pub encoding: Encoding,
    pub values: Values,
}

impl AttributeData {
    /// Number of elements.
    pub fn count(&self) -> usize {
        self.values.len() / self.encoding.kind.components()
    }

    /// The elements at `sources`, in that order, with the same encoding.
    pub fn gather(&self, sources: &[u32]) -> Self {
        let width = self.encoding.kind.components();
        fn pick<T: Copy>(values: &[T], width: usize, sources: &[u32]) -> Vec<T> {
            sources
                .iter()
                .flat_map(|&s| &values[s as usize * width..(s as usize + 1) * width])
                .copied()
                .collect()
        }
        let values = match &self.values {
            Values::F32(v) => Values::F32(pick(v, width, sources)),
            Values::U32(v) => Values::U32(pick(v, width, sources)),
            Values::I32(v) => Values::I32(pick(v, width, sources)),
            Values::F64(v) => Values::F64(pick(v, width, sources)),
            Values::I64(v) => Values::I64(pick(v, width, sources)),
            Values::U64(v) => Values::U64(pick(v, width, sources)),
        };
        Self {
            encoding: self.encoding,
            values,
        }
    }
}

/// Shared, immutable attribute data. Primitives that used the same accessor share one of these,
/// and export writes it once.
pub type SharedData = Arc<AttributeData>;

/// A primitive's named vertex attributes (`POSITION`, `TEXCOORD_0`, `_CUSTOM`, …), sorted by name.
pub type Attributes = Vec<(String, SharedData)>;

/// Topology of a primitive, as glTF's `primitive.mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PrimitiveMode {
    Points,
    Lines,
    LineLoop,
    LineStrip,
    #[default]
    Triangles,
    TriangleStrip,
    TriangleFan,
}

impl PrimitiveMode {
    pub fn from_gl(code: u32) -> Option<Self> {
        Some(match code {
            0 => Self::Points,
            1 => Self::Lines,
            2 => Self::LineLoop,
            3 => Self::LineStrip,
            4 => Self::Triangles,
            5 => Self::TriangleStrip,
            6 => Self::TriangleFan,
            _ => return None,
        })
    }

    pub fn gl(self) -> u32 {
        match self {
            Self::Points => 0,
            Self::Lines => 1,
            Self::LineLoop => 2,
            Self::LineStrip => 3,
            Self::Triangles => 4,
            Self::TriangleStrip => 5,
            Self::TriangleFan => 6,
        }
    }
}

mishmesh_store::reflect_unit_enum!(PrimitiveMode {
    Points,
    Lines,
    LineLoop,
    LineStrip,
    Triangles,
    TriangleStrip,
    TriangleFan,
});

/// Accessor data is bulk data: its encoding and count, not its values.
impl mishmesh_store::Reflect for AttributeData {
    fn reflect(&self) -> mishmesh_store::Dynamic {
        use mishmesh_store::Dynamic;
        Dynamic::Data {
            kind: "accessor",
            summary: vec![
                (
                    "type".into(),
                    Dynamic::String(self.encoding.kind.gltf().into()),
                ),
                (
                    "component".into(),
                    Dynamic::String(format!("{:?}", self.encoding.component)),
                ),
                ("normalized".into(), Dynamic::Bool(self.encoding.normalized)),
                ("count".into(), Dynamic::Int(self.count() as i64)),
            ],
        }
    }
}
