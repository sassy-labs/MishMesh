# 01 — Architecture overview

## Goals

- **glTF-native.** glTF 2.0's scene graph, PBR metallic-roughness materials, skins, morph targets and
  animations are the internal model. Import and export are close to an identity mapping
  ([ADR-0003](../adr/0003-gltf-conventions-are-internal-conventions.md)). Files from the glTF 2.1
  draft open too: GLBv3 containers, and external assets merged into the document on open. Export
  writes glTF 2.0 JSON in a GLBv2 or, as an option, GLBv3 container
  ([ADR-0062](../adr/0062-gltf-2-1-draft.md)).
- **Modelling beyond glTF.** Editable meshes need quads, n-gons, edges, creases and seams. glTF can't
  express these without extensions, so the internal mesh model is a superset of glTF. glTF primitives are
  derived from it ([04](04-mesh-representation.md)).
- **Data-oriented core.** State lives in typed, columnar, queryable tables. Behaviour lives in systems
  that read tables and react to changes.
- **A Qt app on a headless core.** Qt 6 Widgets is the only frontend. The core never depends on Qt:
  it is a plain Rust library that binding crates wrap for each consumer: the Qt app now, a standalone
  Python module, and possibly a WASM build for a simplified web app later
  ([ADR-0011](../adr/0011-bindings-as-leaf-crates-cxx-for-qt.md)).
- **Cross-platform, Windows first-class.** No OpenGL. The viewport runs on WebGPU (Vulkan / Metal / DX12).
- **Extensible by users.** Python scripts through the `mishmesh` module, and UI extensions as PySide6
  widgets, similar to Blender add-ons ([ADR-0008](../adr/0008-python-and-pyside6-extensions.md)).

### Non-goals (for now)

- Offline rendering, node-based shading, physics beyond rigid bodies (which Rapier simulates,
  [ADR-0029](../adr/0029-physics-rigid-bodies-and-simulation.md)), video editing, sculpting at
  film scale.
- glTF extensions the editor doesn't support yet. Supported extensions become typed document data
  ([ADR-0017](../adr/0017-gltf-extensions-typed-and-decoded.md)); unknown ones, and
  `KHR_interactivity` graphs ([ADR-0019](../adr/0019-interactivity-preserved-not-run.md)), are kept
  as JSON so they survive a round trip ([open questions](../open-questions.md)).
- Byte-exact glTF round-trips. We aim for *semantic* round-trips: untouched data comes back equivalent,
  though not necessarily in the same byte layout.
- Frontends other than Qt.

## Layering

```
 ┌───────────────────────────────────────┐   ┌────────────────────┐   ┌──────────────────┐
 │ frontend-qt   (C++20, Qt 6 Widgets)    │   │ Python scripts     │   │ web app (later)  │
 │  widgets, docking, menus, input,       │   │ (standalone or in  │   │                  │
 │  surfaces, CPython + PySide6 host      │   │  the app)          │   │                  │
 └───────────────────┬───────────────────┘   └─────────┬──────────┘   └────────┬─────────┘
 ┌───────────────────┴───────────────────┐   ┌─────────┴──────────┐   ┌────────┴─────────┐
 │ bindings/cxx   cxx bridge              │   │ bindings/python    │   │ bindings/wasm    │
 │  (generated <mishmesh_core/lib.h>)     │   │  PyO3 (M6)         │   │  (later)         │
 └───────────────────┬───────────────────┘   └─────────┬──────────┘   └────────┬─────────┘
 ┌───────────────────┴─────────────────────────────────┴───────────────────────┴─────────┐
 │ mishmesh-runtime   commands, undo stack, selection & tools, physics (Rapier), bakes   │
 ├──────────────┬──────────────┬──────────────┬──────────────────────────────────────────┤
 │ document     │ mesh         │ gltf         │ viewport (wgpu)                          │
 │ glTF-shaped  │ polygon +    │ import /     │ extract → GPU scene → render graph       │
 │ schema       │ primitive    │ export       │                                          │
 ├──────────────┴──────────────┴──────────────┴──────────────────────────────────────────┤
 │ mishmesh-store     tables, columns, handles, indexes, transactions, change journal,    │
 │                    snapshots (chunked copy-on-write)                                   │
 └───────────────────────────────────────────────────────────────────────────────────────┘
```

Crate dependencies point downward only, with one exception: `viewport` depends on `runtime`, since
it reads the `Document` (through `posed::Posed`) and runs its commands from tools and gizmos.
Bindings are leaf crates: they see the core crates, and nothing in the core depends on them.

## Core concepts in one paragraph each

**Store.** The whole application state is a set of tables, each a typed table of rows with columnar
(struct-of-arrays) storage. Rows are addressed by generational handles, and foreign keys are handle
columns. Tables are marked *Authored* (saved, undoable), *Session* (editor state such as selection or
viewport cameras), or *Derived* (caches such as world matrices, triangulations, GPU-ready buffers). See
[02](02-data-model.md).

**Transactions and the journal.** All writes happen inside a transaction. Committing a transaction
appends a *change set* to an append-only journal: inserted, deleted and updated rows, with column masks.
Systems and frontends read the journal through their own *cursors*, so deletions are real deletions with
no tombstones left in the tables. Undo is built from the same records. See
[03](03-transactions-and-change-tracking.md).

**Snapshots.** Column data lives in fixed-size chunks behind reference counts and is copied on write. A
snapshot costs about as much as copying pointers. This gives undo cheap access to old data, lets
background readers (renderer, autosave, exporter) see a consistent state without locks, and gives
chunk-level dirty tracking for GPU uploads. Today only undo uses this; no reader takes a snapshot
yet.

**Systems.** A system declares the tables and columns it reads, the derived tables it writes, and which
journal changes trigger it. The scheduler runs systems after commits in dependency order. Examples:
world-transform propagation, mesh triangulation, bounds, outliner view-model, viewport extraction.
The scheduler isn't built yet: `Document::update` (and `maintain`) reads the journal and rebuilds
the derived tables (`OutlinerRow`, `NodePose`, `PropertyPose`) directly.

**Commands.** Every user-facing mutation is a named, parameterised, reflectable command, much like
Blender operators. Menus, shortcuts, the Python API, macro recording and the undo history all work at
the command level. The Qt app and Python never write to the store directly. They invoke commands.

**Viewport.** The renderer is a core crate, not part of the Qt app. The app hands the core a native
surface handle (an `NSView` on macOS, an `HWND` on Windows, an XCB window on X11 or XWayland) and
forwards input events. Tools and gizmos run in the core, so they work the same from Python and
tests, and a web build could render into a canvas. See [06](06-rendering.md).

## Process & threading model (initial)

- **One writer.** Only one transaction is open at a time, on the *model thread*. To begin with this is
  the Qt UI thread, which keeps the bridge and Qt integration simple.
- **Many readers (planned).** Long-running reads (rendering, export, autosave, heavy derived
  computations) are meant to work on snapshots, on other threads if needed, and hand results back
  as derived-table writes or command results. Today rendering and export run on the model thread.
- **Background tasks.** Long jobs (baking ambient occlusion or thickness, converting images) are a
  bridge `Task`. The job copies what it needs on the model thread, works on other threads
  (runtime's `occlusion` and `images` split the work with `std::thread::scope`), and
  `Task::finish` writes the result on the model thread as one undo step. The frontend polls
  `progress()` and `finished()`; dropping a task cancels it. Direct threads in core crates are an
  exception to the WASM rules ([05](05-frontend-boundary.md)) that a WASM build will need to gate.
- **Notification is pull.** After its own calls, and when the event loop goes idle, the Qt app
  calls `Document::update()`, which drains the core's journal cursor. A "wake" callback for commits
  made on other threads is planned. The core never calls into app code in the middle of a
  transaction.

This lets us move rendering, and later the whole model, off the UI thread without changing the API
shape.

## Where things live

| Concern                               | Lives in                  | Why                                       |
|---------------------------------------|---------------------------|-------------------------------------------|
| Document data, undo, commands         | core (`store`, `runtime`) | Shared by the app, Python and tests       |
| Selection, active tool, tool logic    | core (`runtime`)          | Viewport, outliner and properties all react to it |
| Viewport rendering, gizmos, overlays  | core (`viewport`)         | Independent of Qt; testable headless      |
| UI view-models (outliner rows; the inspector's groups) | core (a derived table; reflection, `inspect`) | The Qt side stays thin; widgets adapt them |
| Widget layout, docking, menus, theming| frontend-qt               | Native look and feel                      |
| Input event translation               | frontend-qt → core        | Qt-specific in, Qt-neutral out            |
| `mishmesh` Python module              | core (`bindings/python`)  | Standalone wheel and built into the app   |
| Python UI extensions (PySide6)        | frontend-qt               | Qt widgets by nature                      |
