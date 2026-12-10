//! The application runtime.
//!
//! - **[`Document`]**: an open document, the store plus the editor's session tables, the
//!   command registry and the view models frontends read.
//! - **Commands** ([`Command`], [`Registry`]): every user-facing mutation is a named command
//!   with a `poll` predicate and JSON arguments; frontends and Python invoke commands, never raw
//!   store writes. Built in: `node.add`, `node.delete`, `node.rename`, `node.set_transform`, and
//!   the edit-mode commands in [`edit`] (`mesh.edit`, `mesh.select_points` / `_edges` / `_faces`,
//!   `mesh.select_all`, `mesh.select_none`).
//! - **Reflection** ([`reflect`]): any table read generically as JSON-able values, and `table.set`
//!   for setting simple columns (ADR-0014), for bindings and property editors.
//! - **Edit mode** ([`edit`]): editing one mesh's polygon form, with element selection and
//!   transforms that keep normals and derived primitives up to date.
//! - **Interactions**: [`Document::begin_interaction`] turns a continuous edit (slider or gizmo
//!   drag) into one undo step while every frame still commits.
//! - **Selection** ([`SelectedNode`]): a session table, shared by every frontend, not undoable.
//! - **View models** ([`OutlinerRow`]): derived tables rebuilt from the journal by
//!   [`Document::update`]. A general system scheduler comes later.
//!
//! See `docs/architecture/03-transactions-and-change-tracking.md`.

pub mod anim;
pub mod attributes;
pub mod bake;
pub mod brush;
pub mod cameras;
pub mod cleanup;
pub mod clipboard;
mod command;
mod commands;
mod document;
pub mod drop;
pub mod duplicate;
pub mod edit;
pub mod extensions;
pub mod files;
pub mod fitting;
pub mod images;
pub mod import;
pub mod inspector;
pub mod keyframes;
pub mod math;
pub mod modeling;
pub mod morph;
pub mod occlusion;
pub mod parenting;
pub mod physics;
pub mod posed;
pub mod preview;
pub mod progress;
pub mod proportional;
pub mod reflect;
pub mod restructure;
pub mod retarget;
pub mod scenes;
mod selection;
mod session;
pub mod sheet;
pub mod skinning;
pub mod slice;
pub mod stats;
pub mod transfer;
pub mod transform_by;
pub mod transforms;
pub mod units;
pub mod uv;
pub mod variants;

pub use command::{
    Command, CommandError, CommandInfo, Context, MenuInfo, Param, ParamKind, Registry, ViewPose,
    floats_arg, handle_arg, pack, unpack,
};
pub use document::{Changes, Document, LastOperation};
/// Export options (ADR-0018), for File → Export….
pub use mishmesh_gltf::{
    Compression, ExportOptions, ExtensionUse, GlbVersion, Ktx2Mode, Quantization,
    TextureCompression, extensions_in_use,
};
pub use selection::SelectMode;
pub use session::{OutlinerKind, OutlinerRow, SelectedNode};
