# 05 — Bindings, the Qt boundary & Python

Decisions: [ADR-0001 — Rust core, C++/Qt frontend](../adr/0001-rust-core-cpp-qt-frontend.md),
[ADR-0011 — bindings as leaf crates, cxx for Qt](../adr/0011-bindings-as-leaf-crates-cxx-for-qt.md),
[ADR-0008 — Python & PySide6 extensions](../adr/0008-python-and-pyside6-extensions.md),
[ADR-0009 — Qt frontend toolchain](../adr/0009-qt-frontend-toolchain.md)

## Bindings are leaf crates

The core crates (`core/crates/*`) are plain Rust libraries with no Qt, no Python and no FFI. Each
consumer gets its own binding crate in `core/bindings/`, which wraps the core in that consumer's
idiom:

```
             frontend-qt (C++/Qt)      python scripts / app      web app (later)
                     │                         │                       │
   core/bindings/  cxx ──────────────┐    python (PyO3) ───┐      wasm (wasm-bindgen)    c (later, if needed)
                                     ▼                     ▼            ▼
   core/crates/    runtime · viewport · gltf · document · mesh · store      (Qt-free, WASM-compatible)
```

- Bindings depend on core crates, never the other way round. The one link between bindings: with
  its `python` feature, `mishmesh-cxx` embeds `mishmesh-python` (see Inside the app).
- **WASM compatibility rules for core crates:** no direct `std::thread` (use a cargo feature or an
  executor trait), no file paths (I/O on byte buffers plus a resolver trait for external resources),
  no OS APIs outside the viewport's surface creation. Exceptions today, to gate before a WASM
  build: `runtime::files` and `runtime::import::package_file` take paths, and `runtime::occlusion`
  and `runtime::images` split work over `std::thread::scope`.

## The Qt bridge: cxx

`core/bindings/cxx` (`mishmesh-cxx`) holds a single `#[cxx::bridge(namespace = "mishmesh")]` module.
CMake builds the crate through Corrosion and generates the C++ side with `corrosion_add_cxxbridge` as
the `mishmesh_core` target:

```rust
#[cxx::bridge(namespace = "mishmesh")]
mod ffi {
    struct Version { major: u32, minor: u32, patch: u32 }
    extern "Rust" {
        fn version() -> Version;
        fn version_string() -> String;
    }
}
```

```cpp
#include <mishmesh_core/lib.h>   // generated
const mishmesh::Version v = mishmesh::version();
```

### Rules

- **No Qt types cross the bridge.** The Qt side converts, e.g. `mishmesh::toQString(rust::String)` in
  `frontend-qt/src/core/MishMesh.hpp`.
- **Long-lived core objects are opaque Rust types** (`Box<Document>`, `Box<Gpu>`,
  `Box<Viewport>`, `Box<Task>`) with methods. C++ owns them through `rust::Box` (RAII).
- **Row references** are packed `u64` handles (index in the high half, generation in the low).
  In JSON command arguments they may also be decimal strings, because Qt's and JavaScript's JSON
  numbers are doubles and can't hold every `u64`.
- **Errors:** fallible functions return `Result`, which C++ sees as a `rust::Error` exception. The Qt
  side catches it at the event-handler boundary, because exceptions must not unwind through Qt's
  event loop. A panic in a bridged function aborts, so recoverable errors are always `Result`.
- **Thread affinity** is documented per function: *model thread only* or *any thread*.
- **No ABI versioning**: both sides are generated from one source in one build.

### Surface (main items)

| Area | Bridge items |
|---|---|
| Lifecycle | `new_document()`, `open_document(path)`, `Document::save(path)` (`.glb`/`.gltf` by extension), `export_to(path, ExportSettings)`, `default_export_settings()`, `package_gltf_file(path)`, `is_modified()`, `revision()` |
| Commands | `Document::commands() -> Vec<CommandInfo>` (id, label, menu path such as `Mesh/Merge`, shortcuts, enabled), `Document::menus() -> Vec<MenuInfo>` (submenus whose shortcuts pop them up at the pointer, such as M for merge), `Document::run(id, args_json)`, `can_run(id)`, `checked_command(id)`, `command_params(id)`, `last_operation()`, `adjust_last(args_json)` (ADR-0049) |
| Undo | `undo()`, `redo()`, `undo_label()`, `redo_label()`, `begin_interaction(label)` / `end_interaction()` / `cancel_interaction()` |
| Selection | `selection() -> Vec<u64>` (active last), `select(&[u64], mode)` |
| View models | `outliner() -> Vec<OutlinerRow>`, `node_properties(node) -> NodeProperties` (Euler degrees), `light_properties(node)`, `inspect(table, row)`, `rows(table)` and `assets()` as reflection JSON, `animations()`, `playback()`, `material_variants()` |
| Change feed | `update() -> Changes` (document, outliner, selection, pose, interactivity): call after mutations; drains the core's journal cursor |
| Viewport | `create_gpu() -> Result<Box<Gpu>>`, `Gpu::create_viewport(SurfaceHandle, w, h) -> Result<Box<Viewport>>` (AppKit `NSView*`, Win32 `HWND`, or an XCB window and connection), `Viewport::resize(w, h)`, `Viewport::render(document) -> Result<bool>`; input as `pointer_down/move/up(x, y, button, modifiers)`, `wheel`, `scroll`, `pinch`, `fly_key`/`fly_look`, and modal tools through `start_tool`, `type_value`, `confirm`, `cancel` |
| Tasks | `Gpu::start_occlusion_bake(document, args_json)`, `start_image_conversion(document, args_json)` → `Box<Task>`: work on other threads; `label()`, `progress()`, `finished()`, `cancel()`, and `finish(document)` applies the result on the model thread as one undo step. Dropping a task cancels it |
| Physics | `physics_start()`, `physics_step(seconds)`, `physics_stop()`, `physics_running()` (ADR-0029) |

The frontend **never writes to the store directly**. A property edit runs a command
(`node.rename`, `node.set_transform`), so it's undoable, scriptable and journaled like anything
else. Reflection-driven editors (the inspector, ADR-0020) set any simple column with `table.set`
`{table, row, column, value}`; on a column the active animation animates, it keys the current
frame instead.

## Qt frontend responsibilities

- Layout, docking, menus, theming, dialogs, file pickers (the bridge takes the chosen path;
  `runtime::files` reads and writes it and resolves external resources next to it).
- Mapping core **view models** onto widgets: the outliner is a `QTreeWidget` rebuilt from
  `outliner()` when `update()` reports outliner changes; the inspector is built from `inspect()`'s
  JSON.
- Providing native **surfaces** for viewports, and forwarding input events (pointer, wheel,
  trackpad scroll and pinch, typed keys for tools, modifiers) in Qt-neutral form.
- Building menus and shortcuts from the **command registry**.
- Hosting CPython and PySide6 for extensions (below).

The frontend **does not** contain selection logic, tool logic, gizmo math, rendering or undo. That
keeps those features usable without Qt (Python scripts, tests, a later web build) and keeps the C++
side thin.

## Python & extensions

| Part | What | Lives in | Works in |
|---|---|---|---|
| **`mishmesh` module** | documents, tables, queries, commands, subscriptions; register commands and attached tables | `core/bindings/python` (PyO3) | standalone Python (abi3 wheel) and inside the app |
| **PySide6 UI extensions** | `QWidget`s docked into the main window via a `mishmesh_qt` bridge (shiboken6 `wrapInstance`) | `frontend-qt` | the Qt app |

- **One core per process.** Inside the app, `mishmesh` is a *built-in* module linked into the app
  binary and registered with the embedded interpreter, so scripts see the live document. Loading the
  standalone wheel inside the app would create a second, separate copy of the core.
- **PySide6 must be built against exactly the Qt the app uses.** Two Qt copies in one process will
  crash. Qt comes from vcpkg ([ADR-0009](../adr/0009-qt-frontend-toolchain.md)), so we build and
  ship our own shiboken6 and PySide6 against it, as Maya, Houdini and Nuke do.
- Extensions change data only through `mishmesh` commands. PySide6 widgets are views and inputs, never
  a second source of truth.
- To revisit later: free-threaded CPython versus the GIL. Python callbacks run on the model thread for
  now.

### The `mishmesh` module so far (M6)

`core/bindings/python` builds the `mishmesh` extension (PyO3, abi3 for Python 3.10 and newer) with
maturin. Python reads any table through reflection and changes the document only through commands
([ADR-0014](../adr/0014-reflection-and-the-python-surface.md)):

- `Document()`, `Document.open(path)`, `save(path)`, `export_glb()`, `modified`;
- `export(path, compression=None, quantize=True, …, textures=None, tangents=False)` with
  File → Export…'s options, and `extensions()` (name, required, supported; ADR-0035);
- `command_params(id)`, `last_operation()` and `adjust_last(**args)` (ADR-0049);
- `commands()`, `can_run(id)`, `checked(id)` (whether a mode such as edit mode is on; `None` for
  ordinary commands), `run(id, **args)` (refusals raise `mishmesh.CommandError`), `undo()`,
  `redo()`, `undo_label`, `redo_label`;
- `tables()`, `table(name)` (`columns`, `kind`, rows by iterating), `row(handle)`; a row reads its
  columns as attributes or items and assigning one runs `table.set`; references come back as
  `Handle(table, id)`, bulk data as `{"$data": kind, ...}` summaries;
- `selection` and `select(handles, mode)`;
- `subscribe(callback, tables=None)`: after each change the callback gets a `Changes` (the change
  sets' labels, and per table the rows inserted, deleted, and updated with the columns written),
  limited to the named tables, or to document and editor data (not caches) by default. Callbacks run
  post-commit, may change the document themselves (the same dispatch picks that up), and an
  exception in one is reported as unraisable. `cancel()` the returned `Subscription` to stop;
- `@mishmesh.command(id, label, menu, shortcuts)` registers a Python function as a command, in
  every document's registry (so menus list it). `run` calls it with the document and its keyword
  arguments inside one interaction: one undo step under its label, rolled back if it raises.
  Interactions nest, so Python commands can run each other. Registering an id again replaces the
  function; built-in ids are refused.

Develop and test it in a local venv:

```sh
cd core/bindings/python
uv venv --python 3.13 .venv && VIRTUAL_ENV=$PWD/.venv uv pip install maturin pytest
env -u CONDA_PREFIX VIRTUAL_ENV=$PWD/.venv .venv/bin/maturin develop
.venv/bin/python -m pytest tests
```

### Inside the app

The app embeds CPython (the cxx bridge's `python` feature, on by default in the Qt build). The
bridge starts the interpreter through PyO3 with `mishmesh` registered as a built-in module; the
C++ side never touches the Python C API. The app and Python share one document
(`Rc<RefCell<Document>>`): bridge calls borrow it only for their own duration, and a Python
command started from a menu runs in the interpreter with nothing borrowed, since it uses the
document itself.

- `mishmesh.app_document()` is the app's document (`None` in plain Python), re-pointed when another
  file opens; the console has it as `doc`.
- The **Python** console, in the bottom panel with the timeline: input runs in a persistent
  namespace, an expression's value is printed, and errors show their traceback.
- Startup scripts run in name order from `MISHMESH_SCRIPTS`, or `scripts` in the app's data folder,
  before the menus are built, so the commands they register appear in the menus (commands
  registered later, from the console, are added as they come).
- After the app's own changes (menus, viewport) the bridge's `update` calls Python's subscribers;
  what their callbacks change is reported to the UI with the rest. Python calls
  `Document::maintain`, which keeps the document consistent without taking the UI's change report.
- `MISHMESH_PYTHONPATH` puts module folders first on `sys.path`. Pointed at the PySide6 build's
  site-packages, `import PySide6` inside the app finds the app's own `QApplication` and windows,
  with one Qt loaded.

- **`mishmesh_qt`** (`frontend-qt/python`) is PySide6 extensions' way into the window:
  `main_window()` (the app's `QMainWindow`, through `shiboken6.wrapInstance` on the address the app
  leaves in `mishmesh._qt_main_window`, so PySide6 only loads when an extension uses it),
  `add_dock(widget, title, area)` (the window takes ownership; docking again under the same name
  replaces the dock) and `menu(path)` for actions that aren't commands.
- Widgets change the document outside any of the app's calls (a button running a command), and
  scripts can register commands at any time. When the event loop goes idle the app compares the
  document's revision and the Python command registry's version with what it last saw, and
  refreshes the panels or adds menu entries.
- Development builds put `frontend-qt/python` and the PySide6 build's site-packages on `sys.path`.
  Release packages are built without the embedded Python for now (`MISHMESH_PYTHON=OFF`,
  ADR-0039): bundling a Python runtime, `frontend-qt/python` and PySide6 is left for later.

### Animation

Scripts play animations through the same commands as the timeline: `playback.set_animation`
(`animation=handle`, or `None` for the rest pose), `playback.set_time` (`time=` seconds or
`frame=`) and `playback.toggle`, and key them through `anim.insert_key` and `anim.delete_key`
on the selected nodes. The pose is a derived table, `NodePose`, readable like any other.

### Extensions' own tables

`mishmesh.define_table(name, columns, kind="authored")` defines a table in every document
([ADR-0015](../adr/0015-tables-defined-at-run-time.md)), like `@mishmesh.command` registers
commands. Names contain a dot (`tags.Tag`). Columns are `bool`, `int`, `float`, `str`,
`mishmesh.Ref(table, cascade=False)`, `mishmesh.Vector(n)`, `"floats"` or `"json"`; every write is
checked, and a reference must point at a live row. `mishmesh.Color(alpha=False)`,
`mishmesh.Angle()` and `mishmesh.Choice([...])` are vectors, floats and strings the inspector shows
as a colour, in degrees and as a menu (ADR-0020). `table.insert(**values)` adds a row and returns
it, `row.delete()` removes one, and assigning a column sets it: commands (`table.insert`,
`table.delete`, `table.set`), each one undo step. Authored tables are saved in the `MISHMESH_tables`
root extension and come back when the file opens, before the extension that defined them has run.
Defining a table again with more columns adds them; a file whose saved table differs from the
definition keeps its data, and `Document.table` reports the difference.
