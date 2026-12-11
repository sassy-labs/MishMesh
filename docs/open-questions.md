# Open questions

These are decisions we haven't made yet. Each one says what depends on it. Once a question is
answered, it becomes an ADR or an update to one.

## Needs a decision before the relevant milestone

1. **Is selection undoable?** For now, no: selection is a `Session` table (`SelectedNode`), and undo
   leaves it alone, except that nodes undo removes drop out of it. Blender includes selection in
   undo. Revisit once there's hands-on use.
2. **macOS deployment target.** Builds target the build machine's macOS, and CI's release packages
   (ADR-0039) are built on `macos-latest`, so they need that macOS or newer. Pick a minimum and set
   it in both `CMAKE_OSX_DEPLOYMENT_TARGET` and a matching vcpkg triplet. (Linux's floor is set by
   building on Ubuntu 22.04: glibc 2.35.)

## Resolved

On 2026-12-02: **Repository hosting:** GitHub, `sassy-labs/MishMesh`, with CI on GitHub Actions
([ADR-0039](adr/0039-ci-builds-and-draft-releases.md)). Public since 2026-12-11.

On 2026-12-10: **Licence:** MIT ([`LICENSE`](../LICENSE)); the bundled Lucide icons keep their own
licence. Qt and PySide6 are LGPL and linked dynamically.

On 2026-10-27, both in [ADR-0013](adr/0013-polygon-form-per-mesh-value.md):

- **Native file format:** `.glb` with a private `MISHMESH_editable_mesh` extension that carries the
  polygon form; viewers that don't know it see the derived primitives. Done in M5; the layout is
  in [04](architecture/04-mesh-representation.md) and the `mishmesh_gltf` crate docs.
- **Edit-mode element selection:** flag columns per domain (point, edge, face) inside each mesh's
  polygon form, like Blender, so it undoes with the edits it led to.

On 2026-10-26:

- **Core and UI:** Rust core, C++/Qt Widgets frontend ([ADR-0001](adr/0001-rust-core-cpp-qt-frontend.md)).
  Qt is the only frontend, and SwiftUI is dropped.
- **Repository:** a single repo with `docs/`, `core/` and `frontend-qt/` ([ADR-0010](adr/0010-single-repository.md),
  superseding ADR-0002). The viewport is a crate in `core/`.
- **Bindings:** binding crates under `core/bindings/`. The Qt app uses a cxx bridge. Python, WASM and C
  bindings come later as siblings. Core crates stay WASM-compatible
  ([ADR-0011](adr/0011-bindings-as-leaf-crates-cxx-for-qt.md)).
- **glTF conventions** are the internal conventions ([ADR-0003](adr/0003-gltf-conventions-are-internal-conventions.md)).
- **Store:** our own columnar store ([ADR-0004](adr/0004-custom-columnar-store.md)), with a transactions,
  journal and cursors change feed ([ADR-0005](adr/0005-transactions-and-commit-journal.md)).
- **Mesh storage:** chunked copy-on-write slot columns, not a piece table
  ([ADR-0006](adr/0006-mesh-storage-slot-columns-not-piece-table.md)).
- **Viewport:** wgpu, with the GL backend off ([ADR-0007](adr/0007-wgpu-viewport-in-core.md)).
- **Python:** a standalone `mishmesh` module that is also built into the app, plus PySide6 UI
  extensions, with no declarative layer ([ADR-0008](adr/0008-python-and-pyside6-extensions.md)).
- **glTF I/O:** our own serde model; unknown extensions pass through and are written back; required
  extensions open when supported and are otherwise refused ([ADR-0012](adr/0012-gltf-io.md),
  amended by [ADR-0017](adr/0017-gltf-extensions-typed-and-decoded.md)).
- **Qt** comes from vcpkg as shared libraries, and we build PySide6 against it
  ([ADR-0009](adr/0009-qt-frontend-toolchain.md)).

## Environment notes (updated 2026-10-26)

- **Rust:** fixed. Homebrew's `rust` and `rustup` are removed, and the official rustup (1.29.2) manages
  `stable` 1.99.1. The core is on edition 2024 (resolver 3, `rust-version = "1.85"`).
- **vcpkg:** updated to `817892b0` (2026-10-24; tool 2026-09-26, `qtbase` 6.11.2). `frontend-qt/vcpkg.json`
  pins it as `builtin-baseline`. To move to newer ports, pull vcpkg and run `vcpkg x-update-baseline`
  in `frontend-qt/`.
- **Homebrew Qt 6.12** isn't needed for the build. It was used once for a throwaway CMake/Corrosion
  check (build, link and offscreen launch all passed). With the vcpkg toolchain, `find_package(Qt6)`
  finds vcpkg's Qt first. Remove it if you want to rule out accidental mixing.
