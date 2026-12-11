# MishMesh

A glTF-native editor and modeller for real-time 3D.

The aim is a "Blender for real-time 3D": glTF's scene, material and animation model is the native model,
not an export target. Every feature is judged by whether it helps make assets for real-time engines.

> Status: **early, in active development.** Milestones M0–M10 of the [roadmap](docs/roadmap.md) are done:
> glTF import and export, a PBR viewport, polygon modelling, animation, Python scripting and glTF's
> extensions. [`docs/open-questions.md`](docs/open-questions.md) lists what still needs a decision.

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

MishMesh reads and writes glTF 2.0. It also opens parts of the glTF 2.1 draft: GLBv3 files, buffers
in named chunks, and external assets, which merge into the document on open. It can export GLBv3
on request. See [ADR-0062](docs/adr/0062-gltf-2-1-draft.md).

## Layout

One repository ([ADR-0010](docs/adr/0010-single-repository.md)):

| Path            | Language / build             | Contents                                                        |
|-----------------|------------------------------|-----------------------------------------------------------------|
| `docs/`         | Markdown                     | Architecture, ADRs, open questions, roadmap                     |
| `core/crates/`  | Rust / Cargo                 | Data store, document model, mesh, glTF I/O, runtime, WebGPU viewport. Qt-free |
| `core/bindings/`| Rust / Cargo                 | One leaf crate per consumer: `cxx` for the Qt app, `python` for scripting; WASM and C later |
| `frontend-qt/`  | C++20 / Qt 6 / CMake + vcpkg | The desktop app, which calls the core through the cxx bridge    |
| `scripts/`      | Python                       | Developer scripts (e.g. fetching the glTF sample models)        |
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
7. [Decision records](docs/adr/README.md), [open questions](docs/open-questions.md) and the [roadmap](docs/roadmap.md)

## Building

```bash
# Core (Rust)
cargo build --manifest-path core/Cargo.toml

# Qt app (vcpkg builds Qt; Corrosion builds the core and the cxx bridge)
cmake --preset dev -S frontend-qt
cmake --build frontend-qt/build/dev
```

Toolchain expectations: Rust stable through `rustup` (edition 2024, 1.87+), CMake ≥ 3.25,
Ninja, and a current vcpkg checkout with `VCPKG_ROOT` set. No system Qt is needed: vcpkg provides it
([ADR-0009](docs/adr/0009-qt-frontend-toolchain.md)). See [frontend-qt/README.md](frontend-qt/README.md)
for host prerequisites.

## License

MishMesh is released under the [MIT License](LICENSE). The bundled Lucide icons keep their own
[license](frontend-qt/resources/icons/LICENSE).
