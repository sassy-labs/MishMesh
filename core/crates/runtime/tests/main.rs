//! The runtime's integration tests, built as one program rather than one per file: each
//! program is linked, and on macOS checked when first run, so fewer of them is much quicker.

mod adjusting;
mod animation;
mod animation_tools;
mod attributes;
mod cameras;
mod cleanup;
mod clipboard;
mod commands_conformance;
mod document;
mod duplicate;
mod edit_mode;
mod extensions;
mod images;
mod import;
mod inspector;
mod occlusion;
mod parenting;
mod partial_export;
mod physics;
mod proportional;
mod reflection;
mod restructure;
mod sheet;
mod spec_gloss;
mod transfer;
mod transforms;
mod uv;
