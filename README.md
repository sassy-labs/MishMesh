# MishMesh

A glTF-native editor and modeller for real-time 3D.

The aim is a "Blender for real-time 3D": glTF's scene, material and animation model is the native model,
not an export target. Every feature is judged by whether it helps make assets for real-time engines.

> Status: **early, in active development.** glTF import and export, a PBR viewport, polygon
> modelling, animation, physics, Python scripting and glTF's extensions work (see [Features](#features)).
> The [roadmap](docs/roadmap.md) lists what's planned next and what still needs a decision.

## glTF support

- **glTF 2.0** in full: `.gltf` and `.glb` open and save. The Khronos sample models round-trip and
  pass the Khronos validator in the conformance run. Nodes keep the form the file gave them: a
  matrix is written back to the bit until the node is moved
  ([ADR-0064](docs/adr/0064-matrix-nodes-kept-to-the-bit.md)); the inspector edits TRS either way.
- **glTF 2.1**, the Khronos draft in full ([ADR-0062](docs/adr/0062-gltf-2-1-draft.md),
  [ADR-0063](docs/adr/0063-gltf-2-1-in-full.md)): GLBv3 containers, buffers in named chunks,
  `files` and aliases, external assets (merged into the document on open), core shapes, bounding
  volumes, unique IDs, thumbnails, the new 16-, 32- and 64-bit accessor types, the promoted
  extensions (`visible`, animated too, `emissiveStrength`, WebP sources), and textures on any UV
  set. A 2.1 document saves as 2.1, and File → Export… can write GLBv3. The draft isn't ratified,
  so this follows it as it changes.

### Extensions

| Area | Extensions |
|------|------------|
| Materials | `KHR_materials_emissive_strength`, `_unlit`, `_ior`, `_specular`, `_clearcoat`, `_sheen`, `_transmission`, `_volume`, `_iridescence`, `_anisotropy`, `_dispersion`, `_diffuse_transmission`, `_variants`; `KHR_materials_pbrSpecularGlossiness` (converted to metallic-roughness on open) |
| Textures | `KHR_texture_transform`, `KHR_texture_basisu` (KTX2), `EXT_texture_webp` |
| Geometry | `KHR_mesh_quantization`, `EXT_mesh_gpu_instancing`, `KHR_gaussian_splatting` |
| Compression | `EXT_meshopt_compression`, `KHR_meshopt_compression`, `KHR_draco_mesh_compression`: decoded on open, and written by File → Export…, with KTX2 textures |
| Scene | `KHR_lights_punctual`, `KHR_node_visibility`, `KHR_node_selectability`, `KHR_node_hoverability`, `KHR_xmp_json_ld` |
| Animation | `KHR_animation_pointer` |
| Physics | `KHR_physics_rigid_bodies`, `KHR_implicit_shapes` (simulated with Rapier) |
| Kept as is | `KHR_interactivity`: graphs open and save unchanged, not run yet |

Every supported extension is typed document data: shown in the viewport, edited in the inspector,
and saved back. Native saves keep editing data in `MISHMESH_editable_mesh`, `MISHMESH_tables` and
`MISHMESH_timeline`, and are still valid glTF.

## Features

- **Viewport**: glTF's reference PBR, image-based lighting and HDR environments, PBR Neutral tone
  mapping, one, two or four views, orthographic views, a navigation cube, looking through cameras,
  fly mode, and lights and cameras drawn and edited in place.
- **Scene editing**: outliner with drag-to-reparent, an inspector built from the document's tables,
  a content browser of materials, textures, meshes, scenes and more, move/rotate/scale gizmos with
  typed amounts, copy and paste between documents, several windows, and full undo.
- **Modelling** on an editable polygon form: primitives, extrude, inset, loop cut, bevel, subdivide,
  decimate, knife and bisect, merge and dissolve, proportional editing and soft selection, box and
  paint selection, and sculpting brushes.
- **UVs and baking**: a UV editor with islands and packing, generated UV sets, MikkTSpace tangents,
  and ambient occlusion and thickness baked by ray tracing.
- **Animation**: playback, a timeline and dope sheet, keyframe editing, skinning and weight paint,
  morph targets (sparse on export), cleaning keys and retargeting.
- **Physics**: rigid bodies and colliders as glTF data, simulated in the viewport.
- **Export**: compressed copies (meshopt, Draco, KTX2), partial export, converting images,
  and removing unused objects or extensions.
- **Python**: a standalone `mishmesh` module and an embedded interpreter with a console, scripted
  commands, extension tables and PySide6 panels.
- **Platforms**: macOS, Windows and Linux.

## How it was made

MishMesh is written with an LLM coding assistant. The direction, the design decisions and the review
come from what [@mobecher](https://github.com/mobecher) and [@jim-ec](https://github.com/jim-ec) learned
building [Gestaltor](https://gestaltor.io), a glTF editor, and working on the Khronos
[glTF Sample Viewer](https://github.com/KhronosGroup/glTF-Sample-Viewer). The decisions are written
down as [ADRs](docs/adr/README.md), so the reasoning behind the code can be read and questioned.

## Feedback

We want MishMesh to be a useful tool in the glTF ecosystem, and we'd like to hear from you. Feedback,
feature requests and bug reports are welcome as [issues](https://github.com/sassy-labs/MishMesh/issues).
We'll try to work in what fits the project's aim.

## Layout

One repository ([ADR-0010](docs/adr/0010-single-repository.md)):

| Path            | Language / build             | Contents                                                        |
|-----------------|------------------------------|-----------------------------------------------------------------|
| `docs/`         | Markdown                     | Architecture, ADRs, open questions, roadmap                     |
| `core/crates/`  | Rust / Cargo                 | Data store, document model, mesh, glTF I/O, runtime, WebGPU viewport. Qt-free |
| `core/bindings/`| Rust / Cargo                 | One leaf crate per consumer: `cxx` for the Qt app, `python` for scripting; WASM and C later |
| `frontend-qt/`  | C++20 / Qt 6 / CMake + vcpkg | The desktop app, which calls the core through the cxx bridge    |
| `scripts/`      | Python, Bash                 | Developer scripts: fetching glTF samples and icons, building PySide6, packaging releases |
| `tools/`        | Node                         | Test tooling (the Khronos glTF validator wrapper)               |

Qt is the only frontend, but the core never depends on it. Commands, undo, selection, tools and the
viewport renderer live in the core, so the same core can be scripted from standalone Python and,
later, built for the web. See [ADR-0011](docs/adr/0011-bindings-as-leaf-crates-cxx-for-qt.md).

## Reading order

1. [Architecture overview](docs/architecture/01-overview.md)
2. [Data model & store](docs/architecture/02-data-model.md)
3. [Transactions, change tracking & undo](docs/architecture/03-transactions-and-change-tracking.md)
4. [Mesh representation](docs/architecture/04-mesh-representation.md)
5. [Bindings, the Qt boundary & Python](docs/architecture/05-frontend-boundary.md)
6. [Viewport rendering](docs/architecture/06-rendering.md)
7. [Decision records](docs/adr/README.md) and the [roadmap](docs/roadmap.md)

## Building

```bash
# Core (Rust)
cargo build --manifest-path core/Cargo.toml

# Qt app (vcpkg builds Qt; Corrosion builds the core and the cxx bridge)
cmake --preset dev -S frontend-qt
cmake --build frontend-qt/build/dev
```

Toolchain expectations: Rust stable through `rustup` (edition 2024, 1.87+), CMake ≥ 3.25,
Ninja, Python 3.10+ with its development files for the embedded interpreter (or configure with
`-DMISHMESH_PYTHON=OFF`), and a current vcpkg checkout with `VCPKG_ROOT` set. No system Qt is needed: vcpkg provides it
([ADR-0009](docs/adr/0009-qt-frontend-toolchain.md)). See [frontend-qt/README.md](frontend-qt/README.md)
for host prerequisites.

## License

MishMesh is released under the [MIT License](LICENSE). The bundled Lucide icons keep their own
[license](frontend-qt/resources/icons/LICENSE).
