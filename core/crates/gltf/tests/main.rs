//! The glTF crate's integration tests, built as one program rather than one per file: each
//! program is linked, and on macOS checked when first run, so fewer of them is much quicker.

mod common;
mod compression;
mod conformance;
mod editable_mesh;
mod export_compression;
mod extension_tables;
mod gltf21;
mod image_storage;
mod khr;
mod ktx2_export;
mod polygon_form;
mod round_trip;
mod sparse;
mod tangents_export;
mod unused;
