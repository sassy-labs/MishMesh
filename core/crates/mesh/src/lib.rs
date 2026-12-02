//! Mesh data in two forms.
//!
//! - **Primitive form**: glTF-shaped primitives (mode, material, typed attribute columns,
//!   indices, morph targets). Authored for imported meshes, derived once a mesh is edited.
//! - **Polygon form**: points / edges / faces / corners with BMesh-style adjacency and
//!   attribute columns per domain. Supports n-gons and non-manifold geometry.
//!
//! Element tables use the store's slot columns (stable positions, no shifting on insert or
//! delete) rather than a piece table. See `docs/architecture/04-mesh-representation.md`.

pub mod decimate;
pub mod polygon;
pub mod primitive;
pub mod tangents;
