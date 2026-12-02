# 0008 — Python: a standalone `mishmesh` module plus PySide6 UI extensions

- Status: Accepted
- Date: 2026-10-26

## Context

Users should be able to build their own tools and UIs on top of the foundation, much like Blender
add-ons, using Python Qt widgets (PySide6). The core should also be scriptable from plain Python,
without the app, for batch pipelines and asset checks. Qt is the only frontend.

## Decision

1. **`mishmesh` Python module.** A PyO3 binding crate (`core/bindings/python`,
   [ADR-0011](0011-bindings-as-leaf-crates-cxx-for-qt.md)) exposes documents, tables, queries,
   commands and change subscriptions. It also lets extensions register new commands and attached
   tables. It ships as a standalone abi3 wheel (`pip install mishmesh`) and needs no Qt.
2. **Inside the app, the same module operates on the app's live core.** The Qt app embeds CPython
   and registers `mishmesh` as a *built-in* module that is linked into the app binary. Loading the
   standalone wheel inside the app would create a second, separate copy of the core with its own
   store.
3. **UI extensions are PySide6 widgets.** A small `mishmesh_qt` bridge module gives extensions the
   main window, docking and menus, using shiboken6's `wrapInstance` on the app's own objects.
   Extensions change data only through `mishmesh` commands, so the change is undoable, journaled and
   visible to the rest of the app.
4. **No declarative UI layer** (no Blender-style `Panel.draw(layout)`).

## Alternatives considered

- **Three layers** (headless API + declarative panels + PySide6; the first draft of this ADR): the
  declarative layer only pays off if extensions must run in several frontends. With Qt as the only
  frontend, that is no longer needed.
- **Headless API + declarative panels, no PySide6:** avoids building PySide6 ourselves, but power
  users couldn't add arbitrary Qt widgets.

## Consequences

- **PySide6 is on the critical path for M6.** It must be built from source against our vcpkg Qt
  ([ADR-0009](0009-qt-frontend-toolchain.md)). That build should be tested in a spike well before
  M6.
- UI extensions only work in the Qt app. Headless scripts work both in the app and standalone.
- The `mishmesh` API is shaped by the core's commands and reflection, the same surface the cxx
  bridge uses. A WASM binding could expose the same concepts to JavaScript later.
- To revisit later: free-threaded CPython versus the GIL. Python callbacks run on the model thread for
  now.
