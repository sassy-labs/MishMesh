# 0002 — Workspace meta-repo with component repositories

- Status: Superseded by [ADR-0010](0010-single-repository.md)
- Date: 2026-10-26

## Context

UI and business logic should be in separate repositories under one workspace. The viewport might go
into its own submodule.

## Decision

```
MishMesh/                 meta-repo: docs/, ADRs, workspace scripts, (later) integration CI
├── core/                 mishmesh-core  — Cargo workspace (Rust)
│   └── crates/
│       ├── store/        mishmesh-store      tables, columns, transactions, journal, snapshots
│       ├── mesh/         mishmesh-mesh       polygon + primitive forms, topology ops
│       ├── document/     mishmesh-document   glTF-shaped schema on top of the store
│       ├── gltf/         mishmesh-gltf       .gltf/.glb import & export
│       ├── runtime/      mishmesh-runtime    commands, undo, systems scheduler, selection, tools
│       ├── viewport/     mishmesh-viewport   wgpu renderer
│       └── ffi/          mishmesh-ffi        C ABI → libmishmesh + mishmesh.h
├── frontend-qt/          mishmesh-qt    — C++20 / Qt 6 / CMake + vcpkg
└── frontend-swiftui/     (future)
```

- **The viewport is a crate inside `mishmesh-core`, not its own repository.** It is
  frontend-independent like the rest of the core. It depends heavily on the store's snapshot and
  journal API, which will churn a lot early on. A separate repository would mean cross-repo version
  bumps for every store change. The crate boundary (it may only use `store`, `document`, `mesh` and
  `runtime` public APIs) keeps it easy to split out later, if, say, another project wants to reuse the
  renderer.
- **The frontend finds the core** through `MISHMESH_CORE_DIR`, which defaults to `../core` and is
  built from source through Corrosion. A later option is a prebuilt *core SDK* (header + library,
  `find_package(MishMeshCore)`), which is also how a SwiftUI frontend (`.xcframework`) would consume it.
- **Submodules once remotes exist.** `git submodule add` records a URL, so until the component repos
  have remotes they are independent nested repos that the meta-repo's `.gitignore` excludes. Once they
  are hosted, the meta-repo pins them as submodules. That gives a reproducible "these commits work
  together" record and lets integration CI run against it.

## Alternatives considered

- **Monorepo.** Simplest for atomic cross-cutting changes. It was rejected because separate
  repositories were an explicit requirement, and because separate repos keep the core/frontend
  boundary honest.
- **Viewport as its own repository/submodule.** Possible. It is deferred until the store API
  stabilises (see above).
- **Plain sibling repos, no meta-repo.** That leaves nowhere for cross-cutting docs to live and no
  record of which commits are compatible.

## Consequences

- Cross-repo changes (a new C ABI function plus a Qt feature using it) need two commits and, with
  submodules, a pointer bump in the meta-repo.
- The ABI version check at `mm_app_create` catches mismatched checkouts early.
