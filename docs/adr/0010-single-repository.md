# 0010 — Single repository

- Status: Accepted (supersedes [ADR-0002](0002-repository-layout.md))
- Date: 2026-10-26

## Context

ADR-0002 split the workspace into a meta-repo plus `mishmesh-core` and `mishmesh-qt`, so the UI could
be swapped out, for example for SwiftUI. SwiftUI has since been dropped and Qt is the only planned
frontend ([ADR-0008](0008-python-and-pyside6-extensions.md)). Most features will touch the core and
the Qt UI at the same time, which in separate repos means two commits plus a submodule bump.

## Decision

One repository:

```
MishMesh/
├── docs/                 architecture, ADRs, open questions, roadmap
├── core/                 Cargo workspace, Qt-free
│   ├── crates/           store, mesh, document, gltf, runtime, viewport
│   └── bindings/         leaf crates per consumer: cxx (Qt) now; python, wasm, c later
└── frontend-qt/          C++20 / Qt 6 / CMake + vcpkg
```

- **The architectural boundaries stay, enforced by the build graph instead of repo borders.**
  `frontend-qt` links only the `mishmesh-cxx` binding. Core crates never depend on bindings or Qt
  ([ADR-0011](0011-bindings-as-leaf-crates-cxx-for-qt.md)).
- **The viewport stays a crate in `core/`**, carried over from ADR-0002, with the same rule that it
  only uses the public `store`, `document`, `mesh` and `runtime` APIs.
- **History is kept.** The two component repos were merged in with history-preserving merge commits,
  so their first commits are still reachable.

## Consequences

- A feature that spans core and UI lands in one commit and one review. CI runs against one tree.
- No submodules and no cross-repo version pinning.
- If the core is ever published separately (for example a Python wheel or WASM package), the binding
  crate is the unit of release, not the repository.
