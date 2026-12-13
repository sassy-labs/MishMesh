# Roadmap

What's planned and not done yet. Finished work leaves this list: the
[README](../README.md#features) sums up what MishMesh does, the [ADRs](adr/README.md) record how
and why, and the git history has earlier versions of this roadmap (milestones M0–M10, the glTF
gaps of 2026-10-31, the gaps against Gestaltor of 2026-12-02, and the requests of 2026-12-09 and
2026-12-10).

Open decisions are listed as items too; once made, they become an ADR.

Blender's keys go in brackets; each shortcut also gets a macOS-native one. Within a section, items
are in the order they'll be taken.

## Platforms and releases

1. **Windows title bar**: the menus and the toolbar in one row inside the title bar, as on macOS,
   so the menu bar doesn't take a row of its own. Qt 6.11's `Qt::ExpandedClientAreaHint` works on
   Windows, but its own caption buttons are basic (no Snap Layouts flyout); whether we draw them
   ourselves or use QWindowKit is still to decide.
2. **A macOS minimum version** for release packages. They're built on `macos-latest` and need
   that macOS or newer; pick a minimum and set it in both `CMAKE_OSX_DEPLOYMENT_TARGET` and a
   matching vcpkg triplet. (Linux's floor is glibc 2.35, from building on Ubuntu 22.04.)
3. **Python in release packages**: bundling the interpreter, `frontend-qt/python` and PySide6.
   Packages are built without them for now ([ADR-0039](adr/0039-ci-builds-and-draft-releases.md)).
4. **Native Wayland**: build vcpkg's Qt with `qtwayland` and hand wgpu a `wl_surface`. On a
   Wayland desktop the app runs under XWayland today.
5. **The conformance run in CI**: the Khronos validator run over every sample model
   (`cargo test -- --ignored`) is still run by hand.

## glTF

1. **`EXT_lights_image_based`**: an environment (prefiltered cubemap and spherical harmonics)
   carried in the file; show it as the viewport's environment and keep it on save. Today it's
   kept as an unknown root extension, whose image indices aren't renumbered if export reorders
   images.
2. **Morph targets' tangent deltas** (`TANGENT` in targets): drawn and written.
3. **A second set of joints and weights** (`JOINTS_1`/`WEIGHTS_1`) in the viewport.
4. **glTF 2.1 external assets kept as links** ([ADR-0062](adr/0062-gltf-2-1-draft.md)), written
   back on save rather than merged. With it, File → Import's option to link a glTF as an external
   asset rather than copy it in, on by default when the open document is 2.1. External assets'
   root extensions (`KHR_interactivity`, XMP) aren't merged today.
   **Upgrading the open document to 2.1**, so it saves as 2.1, in core forms with `minVersion`
   2.1; export already follows the document's version ([ADR-0063](adr/0063-gltf-2-1-in-full.md)).
5. **`KHR_audio_emitter`** and its sources (a Khronos draft): keep and edit as data, list in the
   asset browser, once it's ratified.
6. **`EXT_texture_avif`**: decoding needs dav1d (C); revisit when a pure-Rust AV1 decoder is
   ready, keeping the images as they came until then.
7. **`KHR_interactivity`**: kept unchanged today
   ([ADR-0019](adr/0019-interactivity-preserved-not-run.md)); running and editing graphs is a
   larger project of its own.
8. **`MSFT_lod`**, **`MSFT_texture_dds`**, **`EXT_mesh_manifold`**: vendor extensions; keep as
   data.

## Modelling and rigging

1. **Edge slide**, and interpolating corner values (UVs, split normals) for inset.
2. **Rounded bevels** (more than one segment).
3. **Conformal unwrapping** with seams, beside Smart UV Project and Cube Projection.
4. **Heat-diffusion weights** for binding to joints.
5. **Sculpting and painting on the posed mesh**, not only the rest shape.
6. **A dynamic-topology sculpt brush.**

## Animation and physics

1. **An auto-key toggle** ([ADR-0025](adr/0025-animation-panel-dope-sheet.md)).
2. **Collision events on physics triggers**
   ([ADR-0029](adr/0029-physics-rigid-bodies-and-simulation.md)).

## Viewport

1. **Rotating the environment.**
2. **ACES tone mapping, exposure, and a plain background colour.**
3. **View orientation** for the move and rotate gizmo, beside Global and Local.
4. **Face dots and a normals display** in edit mode.

## Under the hood

1. **Export off the UI thread**: encoding KTX2 textures takes a while, and blocks the window.
2. **Range records** for bulk data in the store.
3. **Incremental extraction**: the viewport updates only what the journal says changed, instead
   of re-extracting the scene every frame.
4. **Decide whether selection is undoable.** Today it isn't: selection lives in the session
   (`SelectedNode`) and undo leaves it alone, except that nodes undo removes drop out of it.
   Blender includes selection in undo. Revisit after more hands-on use.

## Later

- Narrowing index types, clamping and de-interleaving accessors, vertex clustering.
- Image filters: HSV, blur, sharpen, invert, colour space, blending, baking a texture transform.
- USDZ export.
- A validation panel, which needs a validator of our own (the Khronos one only runs in tests).
- A WASM binding for a simplified web app, and a C binding if another language needs one.
