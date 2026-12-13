//! glTF 2.0 import and export (`.gltf`, `.glb`, data URIs), plus part of the glTF 2.1 draft:
//! GLBv3 containers, buffers in named chunks and external assets (ADR-0062).
//!
//! Import decodes accessors into typed columns and keeps encoding hints; export re-encodes the
//! primitive form. The goal is semantic round-trips of untouched data, not byte-identical files.
//! Core specification only for now: unknown extensions are kept as JSON and written back, and
//! files that *require* an extension are refused (ADR-0012).
//!
//! Nothing here touches the file system: import takes bytes plus a resolver for external URIs,
//! and export returns bytes.
//!
//! Meshes with a polygon form (ADR-0013) also carry it, in the private, optional
//! `MISHMESH_editable_mesh` mesh extension; viewers that don't know it read the derived
//! primitives. Its object holds accessor indices (unsigned-int scalars for every list of
//! indices, and element counts are never zero):
//!
//! ```json
//! "MISHMESH_editable_mesh": {
//!   "points": { "POSITION": 0, "JOINTS_0": 1 },     // per point, as the form keeps them
//!   "targets": [{ "POSITION": 2 }],                  // morph target deltas per point
//!   "faces": { "sizes": 3, "points": 4, "slots": 5 },// corners per face; their points; slots
//!   "corners": { "NORMAL": 6, "TEXCOORD_0": 7 },     // per corner, faces' corners in order
//!   "sharpEdges": 8, "looseEdges": 9,                // point pairs, if any
//!   "slots": [{ "material": 0 }]                     // what each material slot stands for
//! }
//! ```
//!
//! Import keeps the polygon form only if deriving it gives back the mesh's triangle primitives
//! exactly; otherwise another tool changed them since, and the primitives win.

mod accessor;
mod compress;
mod compression;
mod container;
mod export;
mod extension_use;
mod import;
pub mod json;
pub mod khr;
mod ktx2;
mod materials;
pub mod physics;
pub mod pointer;
pub mod spec_gloss;
mod tables;
mod tangents;
mod unused;

use std::fmt;

pub use accessor::accessor_bytes;
pub use compress::{Compression, Quantization};
/// Base64 as `data:` URIs use it, for bindings that pass bytes as text.
pub use container::{GlbVersion, base64_decode, base64_encode, percent_decode};
pub use export::{
    ExportOptions, GENERATOR, GltfFiles, export_glb, export_glb_with, export_gltf,
    export_gltf_embedded, export_gltf_with, safe_relative_uri, writes_gltf_2_1,
};
pub use extension_use::{ExtensionUse, extensions_in_use, is_own_extension, remove_extension};
pub use ktx2::{Ktx2Mode, TextureCompression};

/// The mesh extension holding a polygon form (see the crate docs).
pub const EDITABLE_MESH: &str = "MISHMESH_editable_mesh";
pub use import::{Imported, import};
pub use tables::TABLES;
pub use unused::{Removed, remove_unused};

/// The root extension holding the timeline's frame rate (ADR-0016): `{"frameRate": 24}`, written
/// when it isn't the default 30.
pub const TIMELINE: &str = "MISHMESH_timeline";

#[derive(Debug)]
pub enum ImportError {
    Json(serde_json::Error),
    UnsupportedVersion(String),
    /// The file lists extensions in `extensionsRequired` that MishMesh doesn't implement.
    UnsupportedExtensions(Vec<String>),
    /// The document already has content; import into an empty document.
    DocumentNotEmpty,
    Resolve {
        uri: String,
        message: String,
    },
    Invalid(String),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(e) => write!(f, "invalid glTF JSON: {e}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported glTF version {v}"),
            Self::UnsupportedExtensions(names) => {
                write!(
                    f,
                    "required glTF extensions not supported: {}",
                    names.join(", ")
                )
            }
            Self::DocumentNotEmpty => f.write_str("glTF import needs an empty document"),
            Self::Resolve { uri, message } => write!(f, "could not load {uri}: {message}"),
            Self::Invalid(reason) => write!(f, "invalid glTF: {reason}"),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<serde_json::Error> for ImportError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}
