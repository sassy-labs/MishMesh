# core

The Rust core of MishMesh. It is Qt-free and headless, and each consumer reaches it through its own
binding crate. Architecture docs and decision records are in `../docs`.

## Core crates (`crates/`)

| Crate | Responsibility |
|-------|----------------|
| `mishmesh-store`    | Tables, generational handles, chunked copy-on-write columns, transactions, journal, undo, snapshots, indexes, observers |
| `mishmesh-store-derive` | `#[derive(Table)]`, re-exported by `mishmesh-store` |
| `mishmesh-mesh`     | Polygon form (editable, n-gons) and primitive form (glTF-shaped) |
| `mishmesh-document` | glTF-shaped document schema on top of the store |
| `mishmesh-gltf`     | `.gltf` / `.glb` import and export |
| `mishmesh-runtime`  | Commands, undo, selection, tools, physics (Rapier), bakes |
| `mishmesh-viewport` | wgpu renderer (Metal / Vulkan / DX12, no GL) |

Dependencies only point downward: `store ← mesh ← document ← gltf ← runtime ← viewport`.

Core crates must stay WASM-compatible: no direct `std::thread`, no file paths (I/O on byte buffers),
and no OS APIs outside the viewport's surface creation (ADR-0011). Exceptions today, which need a
feature gate before a web build: `runtime::files` and `runtime::import::package_file` take paths,
and `runtime`'s bake and image conversion split work over `std::thread::scope`.

## Bindings (`bindings/`)

Leaf crates, one per consumer. They depend on core crates; nothing in the core depends on them.
With its `python` feature, `mishmesh-cxx` embeds `mishmesh-python` for the app's interpreter.

| Crate | Consumer | Tool |
|-------|----------|------|
| `mishmesh-cxx` | the Qt app (`../frontend-qt`) | cxx; CMake generates the C++ side as `<mishmesh_core/lib.h>` |
| `mishmesh-python` | standalone Python and the app's embedded interpreter | PyO3 |
| `mishmesh-wasm` *(later)* | a simplified web app | wasm-bindgen |
| `mishmesh-c` *(if needed)* | other languages | cbindgen |

```bash
cargo build
python3 ../scripts/fetch-gltf-samples.py   # many tests read the Khronos samples
cargo test
```

## glTF conformance

`mishmesh-gltf` has an opt-in conformance test against the Khronos sample models (about 110
models: the core-spec ones plus the supported extensions' test models, roughly 90 MB) and the Khronos glTF validator. For each model it checks that
exports validate without errors, that `.gltf` round trips reproduce the document row by row, and
that `.glb` re-export is byte-identical. From the repository root:

```bash
python3 scripts/fetch-gltf-samples.py
```

```bash
npm install --prefix tools/gltf-validator
```

```bash
cargo test --manifest-path core/Cargo.toml -p mishmesh-gltf --release --test gltf conformance:: -- --ignored --nocapture
```
