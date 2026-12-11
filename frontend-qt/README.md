# frontend-qt

The Qt 6 Widgets app, and MishMesh's only frontend. It calls the Rust core through the cxx bridge in
`../core/bindings/cxx`. CMake builds that crate through Corrosion and generates its C++ side as
`<mishmesh_core/lib.h>`. Architecture and decisions are in `../docs`, in particular ADR-0009 and
ADR-0011.

## What belongs here

Layout, docking, menus, theming, dialogs, input translation, native viewport surfaces, Qt item-model
adapters over the core's view-model tables, and the embedded CPython with PySide6 extensions.

The viewport (`src/ViewportWindow.*`) is a `QWindow` the core renders into with wgpu. It currently
works on macOS (Metal), Windows (DX12) and Linux on X11, XWayland included (Vulkan). On headless
Qt platforms the app shows a placeholder.

## The window

Fixed panels around the viewport, each shown and hidden as a whole from the toolbar (the bottom
panel from its own header), the View menu or the keyboard (Xcode's keys):

| Panel | Holds | Keys |
|-------|-------|------|
| Left | Outliner | ⌘0, ⌃⌘S (Show Sidebar) |
| Right | Properties | ⌥⌘0 |
| Bottom | Assets (first), Timeline or Python, chosen from a menu in its header (⇧F12 or ⌥⌘1, ⇧F1 or ⌥⌘2, ⇧F4 or ⌥⌘3) | ⇧⌘Y |

The bottom panel's header ends in its toggle, the same symbol and size as the toolbar's side
panel toggles. While the panel is hidden, the bottom right viewport shows that toggle in its
corner (drawn by the core), so the panel comes back from where it went.

The Timeline (`src/TimelinePanel.*`, `src/DopeSheet.*`, ADR-0025) is a dope sheet, or with its
header's Graph (Ctrl+Tab) a graph of the same channels' values as curves, whose points drag in
time and value: its header
holds the animation menu with New Animation, first frame, previous key, play, next key, last
frame, the frame and time, Only Selected (on by default: the selected nodes, the nodes inside
them and their skins' joints) and a filter. Below, a summary row, each animated object and each
animated property list on the left, with the keys as diamonds along a frame ruler and the
playhead through every row. Dragging in the ruler scrubs; ⌘-wheel or a pinch zooms time, a
horizontal scroll or ⌥-wheel pans, Home fits. Keys are clicked, Shift-clicked or boxed, dragged or
moved with G (snapped to frames, Shift unsnapped), deleted with Delete, ⌘⌫ or X, copied and pasted
at the playhead with ⌘C and ⌘V, and T sets interpolation; A selects all, ⌥A or Esc none. Rows select as
in Finder (click, ⌘-click, Shift-click); ⌥-click selects a column of keys, K the selected keys'
columns, [ and ] the keys before and after the playhead, and ⇧S snaps the selection to the playhead
(keeping its spacing), to the nearest frames, or the playhead to the selection. "+ Track" (and a
target's context menu) adds a track for a node's transform, weights or visibility, or through
`KHR_animation_pointer` a material, light or camera property, keyed at the playhead. In the properties
panel, animated fields are outlined as in Blender (green animated, yellow keyed on this frame,
orange changed and waiting for I); editing an animation pointer's property keys it, and a field's label (or Location, Rotation,
Scale) has Insert Keyframe in its context menu. Channels
sharing keys with another carry a warning (editing gives them their own copy); a channel's context
menu shares keys again or sets interpolation.

With nothing selected, the properties panel shows the file: its name, size and what it holds,
then the glTF asset's own properties (version, generator, copyright, default scene, extensions),
where Add Component makes new material variants. A node's Add Component also offers a new camera,
besides the extensions and flags it can take. Under a mesh's primitives, Material Variants lists
each variant with the material every primitive shows in it ("Its Own" keeps the primitive's), an
eye button to show the variant in the viewports, and New Variant.

The app icon (`resources/MishMesh.icns`, and `MishMesh.png` for other platforms, `MishMesh-512.png` for the Linux AppImage) is drawn by
`resources/draw-icon.swift`.

The toolbar also carries the menus' tools: in object mode the Add menu and Delete, in edit mode
Extrude, Inset, Loop Cut, the Merge menu, Dissolve and Delete (each its menu command; modal tools
started there begin from the active view's centre). After the gizmo modes, Global or Local
orientation (`,` toggles): Local points the gizmo along the active node's own axes, and in edit
mode along the selection's normal, which Extrude then follows; Global keeps the world's axes and
extrudes in the plane facing the view. At the right end, the viewport layouts and Frame
Selected. While dragging a gizmo or an extrusion, Shift moves a tenth as fast and Ctrl (Control
or Command) snaps: moves to the grid step at the zoom (a power of ten at least 16 points
across), turns to 5°, scale to tenths, each a tenth as large with Shift too.

View → Environment Image lights the scene with an equirectangular HDR image (`.hdr` or `.exr`)
instead of the built-in studio; the choice is remembered between sessions, not saved in files.
View → Environment Light turns the environment's light off and on. View → Environment Background
draws the environment behind the scene in the active view; dropping an `.hdr` or `.exr` file on the
window loads it and turns that on.

The toolbar holds the side panels' toggles at its ends and, in the middle, segmented controls
(`src/SegmentedControl.*`) for the mode (Object or Edit: Tab), edit mode's select modes (Vertex,
Edge, Face: 1, 2, 3; shown only in edit mode, with Blender-style icons from `src/ElementIcon.*`)
and the gizmo modes (Move, Rotate, Scale: G, R, S), with SF Symbols icons on macOS. The mode and
select-mode buttons run the same commands as the Mesh menu and show which is on from the core's
`checked` state for modes and toggles, which menus show as check marks. On macOS it shares the title bar's row, like Finder's and Xcode's: `src/MacWindow.mm` hides
the title text, gives the window a unified toolbar's height and lets the widgets draw under the
title bar (`Qt::ExpandedClientAreaHint`); dragging the toolbar's empty space moves the window.
Panels added by PySide6 extensions (`mishmesh_qt.add_dock`) are ordinary docks.

The window's look is our own flat theme over Qt's Fusion style (`src/Theme.*`, ADR-0022): warm
neutral greys, hairlines, rounded fields and popups, the system's accent and light or dark
appearance. `MISHMESH_APPEARANCE=dark` (or `light`) overrides the system's appearance. The
properties panel uses one label column and SF Symbols for its buttons (`src/InspectorStyle.hpp`),
whose object symbols the outliner (filtered by name) and the asset grid share. The asset grid
lists scenes (double-click opens one) and root nodes as folders (double-click shows a node's
children, with a path back; a root node dragged onto a scene in the outliner, or into a viewport,
joins that scene), each preview badged with its kind's symbol, and its New menu makes scenes, materials, cameras, lights, samplers
and material variants (ADR-0024). It shows scenes and nodes as they render, materials as spheres,
meshes as themselves, textures on a turned tile and images flat,
rendered by the core (`src/PreviewCache.*`, shared with the inspector's reference menus, which
show each row's preview). Assets dragged from the bottom panel onto a reference of their kind (a
primitive's material, a texture slot) are assigned; dragged onto a node in the outliner or onto a
node's properties, meshes, cameras and lights become the node's (dropped on a scene's row or
empty space in the outliner, a new node's) and materials and textures dress
its mesh; dragged into a viewport, materials and textures land on the highlighted object under the
pointer, and meshes, cameras and lights become new objects there. The outliner's context menu adds
child nodes and components and deletes nodes. File → Open Recent lists the last ten files. File → New Window (⌥⌘N) opens another document beside
this one; assets drag between windows, and between running copies of the app, carrying a small
glTF package of what they need (ADR-0026). PNG and JPEG files dropped from Finder become textures
(on the asset browser) or texture the object under the pointer (in a viewport), and a dropped
`.glb` or `.gltf` opens.

Selected lights and cameras show their values in the world (a point light's range, a spot's
cone out to its range with its inner angle, a camera's near and far planes); Tab with a light or
camera active shows handles that drag those values and a camera's field of view (ADR-0027).

Physics (ADR-0029): nodes get rigid bodies, colliders, triggers and joints from Add Component,
with shapes, physics materials and collision filters in the asset browser; selected colliders draw
as wireframes. Physics → Simulate (⌥⌘P, or the toolbar's atom) runs the simulation as viewing
state, and Apply Simulation keeps where the bodies came to rest.

Each viewport names its view in its top left corner (User Perspective, Top Orthographic, a
camera); clicking the name opens a menu of projections, axis views and the scene's cameras to look
through. Views are divided by thin dark lines, lit while hovered, the active one outlined in the
accent colour. View → Viewpoint does the same for the active viewport with Blender's numpad keys or Option and the number row (⌥1 front,
⌥3 right, ⌥7 top, with Shift for the opposite side; ⌥5 orthographic; ⌥0 looks through the selected
or first camera), and frames: Frame Selected (F, numpad period; in edit mode the selected
elements), Frame All (Home, ⇧F) and Orbit Around Selection (⌥F), which pans to centre the
selection without zooming. The core draws a navigation cube in each viewport's corner and, while a camera is
selected or pinned, a preview of what it sees, which folds down to its title bar (ADR-0021).

The view menu also makes a viewport a **UV editor** (ADR-0023): the selected mesh's UVs over one
of its textures (or a checkerboard), with the UV set and texture chosen from the same menu.
Clicking selects an island (⇧ adds or removes), dragging moves the selected islands (Esc
cancels), dragging empty space or with the middle button pans and the wheel zooms; Frame Selected
fits the selected islands and Frame All the unit square. The menu also duplicates the shown UV
set, packs its islands in place, bakes ambient occlusion or thickness into it (ray traced, then
used by the mesh's materials; ADR-0028), and opens **Bake Textures…** (`src/BakeDialog.*`): a window that
bakes textures from one set onto another (or onto a new packed copy), listing each material
texture slot with whether to point it at the new set and whether to bake it, previewing the
selected one, and offering to copy materials that meshes without the target set share.
`MISHMESH_SCREENSHOT_DIALOG=bake` shows it for screenshots. Choosing a
3D view (a side, a projection, a camera) leaves the UV editor. `MISHMESH_SCREENSHOT_VIEW=uv` makes
the last viewport shown a UV editor for screenshots.

**Not** here: selection logic, tools, gizmos, rendering, undo. Those live in the core, so they also
work from standalone Python, in tests and in a later web build.

## Build

Requirements: CMake ≥ 3.25, Ninja, a C++20 compiler, Rust 1.87+ (`core/Cargo.toml`'s
`rust-version`), Python 3.10+ with its development files for the embedded interpreter (or configure
with `-DMISHMESH_PYTHON=OFF`), and vcpkg (`VCPKG_ROOT` set). Qt comes from vcpkg; no system Qt is needed (ADR-0009).

Some of Qt's dependencies are autotools ports (e.g. `libb2`), so vcpkg needs autotools on the host:

- macOS: `brew install autoconf autoconf-archive automake libtool`
- Debian/Ubuntu (with what Qt's `xcb` build needs, as CI installs it):
  ```bash
  sudo apt install ninja-build autoconf autoconf-archive automake libtool bison flex gperf \
    pkg-config '^libxcb.*-dev' libx11-xcb-dev libx11-dev libxext-dev libxi-dev libxrender-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libglu1-mesa-dev libegl1-mesa-dev libgl1-mesa-dev \
    libltdl-dev
  ```
- Windows: nothing extra (vcpkg fetches MSYS2 itself)

`qtbase` requests the `freetype` feature because Qt only builds the `offscreen` platform plugin with
it. That plugin is what headless runs and CI use (`MishMesh -platform offscreen`).

Keep `CPPFLAGS` / `LDFLAGS` that point at other Qt installs out of the environment. vcpkg's autotools
ports and CMake's linker flags pick them up.

```bash
# The first configure builds qtbase, which takes a while; later builds use vcpkg's binary cache.
# The first build also compiles cxxbridge once.
cmake --preset dev
cmake --build --preset dev
```

The app lands in `build/dev` (`MishMesh.app` on macOS). `--preset release` builds RelWithDebInfo
into `build/release`, as CI does; `scripts/package.sh build/release VERSION dist` packages it (a
`.dmg`, `.zip` or AppImage, without Python).

For screenshots and debugging, `MISHMESH_SCREENSHOT=out.png` saves an image of the window once it
settles, then quits (`src/main.cpp` lists the `MISHMESH_SCREENSHOT_*` options that set it up), and
`MISHMESH_BUNDLED_SYMBOLS=1` shows the bundled stand-in icons on macOS instead of SF Symbols.

On Windows, configure from a *Developer PowerShell for VS* so Ninja picks up MSVC.

Debug builds link vcpkg's *release* Qt (our own code stays Debug), so PySide6, which is built
against release Qt, loads the same Qt as the app; two Qts in one process crash. MSVC can't mix the
two, so Windows will need a debug PySide6 instead.

### Python

The app embeds CPython 3.10 or newer (`-DMISHMESH_PYTHON=OFF` builds without it). CMake's
`FindPython3` picks the interpreter, which may be a conda one if conda is active; choose it
explicitly, matching the Python PySide6 is built for:

```bash
cmake --preset dev -DPython3_EXECUTABLE=/opt/homebrew/bin/python3.13
```

At startup the app runs every `*.py` in `MISHMESH_SCRIPTS` (or `scripts` in its data folder) and
opens a Python console dock. Development builds find the `mishmesh_qt` package (`python/`) and
the PySide6 that `scripts/build-pyside6.sh` built; `MISHMESH_PYTHONPATH` adds more module folders.
An extension docking a PySide6 panel:

```python
import mishmesh, mishmesh_qt
from PySide6 import QtWidgets

button = QtWidgets.QPushButton("Add box")
button.clicked.connect(lambda: mishmesh.app_document().run("node.add", name="Box"))
mishmesh_qt.add_dock(button, "Box Tools", area="left")
```

### PySide6

UI extensions use PySide6 built from source against this Qt (ADR-0008). On macOS:

```bash
scripts/build-pyside6.sh    # after the dev preset's first configure, which installs Qt
```

It needs `uv`, and assumes Apple silicon and Homebrew's Python 3.13; pass `--qt-prefix` and
`--python` otherwise.

It fetches pyside-setup at the tag matching Qt, Qt's prebuilt libclang and the build requirements
into `frontend-qt/build/pyside6/` (about 6 GB, 5 of them libclang, which is only needed to build),
builds QtCore, QtGui and QtWidgets in about a minute, and checks that only this Qt gets loaded.
Two small patches adapt PySide6 to vcpkg's Qt; the script explains them.

> On Linux, Qt is built with `xcb` only: the app runs on X11, and under XWayland on a Wayland
> desktop. Native Wayland (`qtwayland`) isn't built yet.
