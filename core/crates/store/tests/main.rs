//! The store's integration tests, built as one program rather than one per file: each
//! program is linked, and on macOS checked when first run, so fewer of them is much quicker.

mod common;
mod dynamic;
mod model;
mod store;
