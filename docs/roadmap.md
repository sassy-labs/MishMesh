# Roadmap (draft)

The milestones are deliberately thin vertical slices. Each one ends with something runnable.

| # | Milestone | Done when |
|---|-----------|-----------|
| M0 | **Walking skeleton** | The Qt window starts and calls the core through the cxx bridge (built by Corrosion). A wgpu viewport clears a `QWindow` surface on macOS, Windows and Linux (X11, then Wayland). *macOS (Metal) done 2026-10-26; Windows (DX12) done 2026-12-03; Linux on X11, XWayland included (Vulkan), done 2026-12-11; native Wayland open.* |
| M1 | **Store** | Tables, handles, chunked copy-on-write columns, transactions with rollback, journal and cursors, undo groups. Property and fuzz tests cover undo/redo round trips. *Done 2026-10-26: store core, foreign-key indexes, delete observers, ordered relations and `#[derive(Table)]`, all property-tested. Range records for bulk data move to M5, where meshes need them.* |
| M2 | **Document + glTF I/O** | Core-spec glTF schema in the store. `.gltf`/`.glb` import and export pass the Khronos sample-asset round trip (semantic equality) and the validator. *Done 2026-10-26: all 55 core-spec Khronos sample models round-trip (row-identical `.gltf`, byte-stable `.glb`) and their exports pass the Khronos validator with no errors or added warnings. Running this in CI comes with CI. 2026-12-02 (ADR-0039): CI runs the tests on macOS, Windows and Linux with the samples fetched; the conformance run with the Khronos validator is still run by hand (`--ignored`).* |
| M3 | **Editor shell** | Command registry, outliner and properties panel driven by view-model tables, selection, interactions (continuous edits as one undo step). *Done 2026-10-26, except the transform gizmo, which moved to M4: it needs scene rendering and picking.* |
| M4 | **PBR viewport** | glTF metallic-roughness to the spec's reference BRDF, IBL, PBR Neutral tone mapping, overlays, on-demand redraw, multiple viewports. Then picking and the transform gizmo (from M3), using `Document` interactions. *Done 2026-10-27: PBR drawing, orbit camera, picking, selection highlight, the move/rotate/scale gizmo, mipmaps, image-based lighting (procedural studio), the ground grid, and one, two or four viewports sharing GPU resources. Orthographic views followed 2026-10-30 (ADR-0021), punctual lights in M8, `.hdr` and `.exr` environments (View → Environment Image) by 2026-12-02, and the environment shown behind the scene (View → Environment Background, or an HDR dropped on the window or the Dock) 2026-12-10.* |
| M5 | **Polygon form** | Promote/derive pipeline, edit-mode rendering via vertex pulling, first modelling ops (extrude, inset, loop cut, merge, dissolve). Native save keeps the polygon form (ADR-0013). *Done 2026-10-27: polygon form storage and topology, promote (with quad rebuilding) and derive, edit mode (element selection, vertex-pulled drawing, gizmo transforms with normals recomputed), delete, extrude, inset, loop cut (as modal viewport tools where Blender's are), merge, dissolve, and native save in the `MISHMESH_editable_mesh` extension. Edge slide and inset's corner value interpolation come later. Range records (from M1) are still to come.* |
| M6 | **Python** | `mishmesh` module (PyO3): standalone abi3 wheel, and built into the app's embedded interpreter. PySide6 (built against vcpkg Qt) for UI extensions, with a `mishmesh_qt` bridge for docking. *Done 2026-10-28: column reflection and `table.set` (ADR-0014), and the standalone module (documents, commands, tables and rows, handles, open and save), 2026-10-27; PySide6 builds from source against the vcpkg Qt (`scripts/build-pyside6.sh`), and Debug builds link release Qt so PySide6 can share it, change subscriptions and commands written in Python, and the interpreter embedded in the app (shared document, console, startup scripts, Python commands in the menus, PySide6 loading the app's Qt), the `mishmesh_qt` bridge docking PySide6 widgets, and extensions' own tables defined from Python (ADR-0015), saved in `MISHMESH_tables`, 2026-10-28.* |
| M7 | **Animation & skins** | Playback, keyframe editing for TRS and morph weights, skin preview. *Done 2026-10-28: animation evaluation into a derived pose, playback commands and the timeline dock, with the frame rate saved (ADR-0016); GPU skinning and morph targets, with picking and bounds following the posed shape; keyframe editing (Insert and Delete Keyframe, temporary pose edits on animated properties, key ticks on the timeline).* |
| M8 | **Pipeline extensions** | Open and show what real-time pipelines produce, with supported extensions as typed document data (ADR-0017). In order: required extensions accepted once supported; `KHR_mesh_quantization`, `KHR_texture_transform`, `KHR_materials_emissive_strength`, `KHR_materials_unlit`; decoding `EXT_meshopt_compression` (and its `KHR_` successor), `KHR_draco_mesh_compression` and `KHR_texture_basisu` on open, saving uncompressed; `KHR_lights_punctual` (lit in the viewport, editable); `EXT_mesh_gpu_instancing`; `KHR_materials_variants` with a way to switch them. The fetch script and conformance run grow to the Khronos extension samples. *Done 2026-10-28: supported required extensions open; quantization, texture transforms, emissive strength and unlit are typed data, rendered and saved back; the conformance run covers the five Khronos test models of those extensions and the quantized Duck and AnimatedMorphCube (62 models); `EXT_meshopt_compression` and `KHR_meshopt_compression` decode on open through meshoptimizer, with MeshoptCubeTest and BrainStem's meshopt variants in the conformance run (66 models); `KHR_draco_mesh_compression` decodes through draco-oxide (pure Rust, amending ADR-0017), with the eight Draco variants of core models in the conformance run (74 models); `KHR_texture_basisu` transcodes KTX2 through basisu (pure Rust, amending ADR-0017) and keeps the images as PNG, with CarConcept's KTX2 and Draco variant in the conformance run (75 models); `KHR_lights_punctual` as `Light` and `NodeLight` tables, lit in the viewport on top of the studio (View → Scene Lights, Studio Environment), drawn and clickable Blender-style, added from a new Add menu (Shift+A: Empty, Light → Point, Sun, Spot) at the view's orbit target, and edited in a Light section of the properties panel, with DirectionalLight, LightsPunctualLamp and PointLightIntensityTest in the conformance run (78 models); `EXT_mesh_gpu_instancing` as a `MeshInstances` table, each instance drawn, picked and framed, with SimpleInstancing in the conformance run (79 models); `KHR_materials_variants` as `MaterialVariant` and `VariantMapping` tables, the shown variant switched from View → Material Variant as viewing state, with MaterialsVariantsShoe in the conformance run (80 models).* |
| M9 | **Advanced materials** | Show and edit glTF's PBR material extensions, animate any property, compress on export (ADR-0018). In order: every material extension as an attached table, imported and exported (files requiring them open); pipeline variants of the PBR shader, with `KHR_materials_ior` and `_specular`; `_clearcoat` and `_sheen`; `_anisotropy` and `_iridescence`; `_transmission` (screen-space), `_volume` and `_dispersion`; `_diffuse_transmission`; material editing in the inspector (ADR-0020); `KHR_animation_pointer` through a property pose in the pose layer; File → Export… with meshopt or Draco compression and quantization. The conformance run and sample renders grow to the Khronos material, `Compare…` and animation pointer models. *2026-10-28: every material extension is an attached table, imported and exported, and files requiring them open; the conformance run covers 26 Khronos material test models (106 models); the PBR shader has pipeline variants per feature set, and `KHR_materials_ior` and `_specular` render, as do `_clearcoat`, `_sheen`, `_anisotropy` and `_iridescence`; textures share four samplers per material, and the device takes the adapter's texture limit; `_transmission`, `_volume` and `_dispersion` render in screen space, and `_diffuse_transmission` renders; `KHR_node_visibility`, `_selectability`, `_hoverability`, `KHR_xmp_json_ld` and `EXT_texture_webp` are typed data, imported and exported, and hidden nodes don't show; `KHR_animation_pointer` animates every property the object model allows, through property poses the viewport reads (112 conformance models); `KHR_gaussian_splatting` primitives are typed data and render as sorted, blended splats; files with `KHR_interactivity` graphs open and save them unchanged (ADR-0019). 2026-10-29: File → Export… writes copies compressed with meshopt (lossless, or quantized through its filters) or Draco; the conformance run validates and re-opens all three kinds for every model, and lossless meshopt re-opens to the same document. M9 is done.* |
| M10 | **Editing glTF's objects** | The editor shows and edits everything a glTF file holds, and makes glTF's sharing visible (ADR-0020): a generic inspector from reflection (components, attached rows, user counts, Make Single User, Add Component), components and the default scene in the outliner, a content browser of root-level objects whose inspector is the material editor. Then: presentation hints declared in column schemas, warnings when edits may break interactivity graphs (ADR-0019), assigning references (materials, textures) from the inspector, texture transforms, and a scene to view that isn't the default. *2026-10-29: the inspector, outliner components and default scene, and the content browser work in the app; presentation hints are declared in column schemas (Rust attributes, Python column types, saved with run-time tables); the app notes files with interactivity graphs and warns when an edit may change what they name; references (a primitive's material, a slot's texture) are chosen from menus, and texture slots and their transforms can be added and removed; any scene can be viewed without changing the file's default; materials, textures (from images), samplers, cameras and lights can be made new where they're assigned. M10 is done.* |

Unscheduled: a WASM binding for a simplified web app, and a C binding if another language needs one.

## glTF gaps found 2026-10-31

What glTF (ratified, archived but still common, and widely used vendor extensions) can hold that
the editor doesn't yet handle, in the order they'll be taken:

1. **`KHR_materials_pbrSpecularGlossiness`** (archived, but in many older assets): files using it
   fail to open when they require it, and otherwise show untextured. Convert to metallic-roughness
   on import, textures included (Khronos' converter's formulas). *Done 2026-10-31: files requiring
   it open; factors and textures convert, and the material saves as metallic-roughness.*
2. **Physics joints**: limits and drives are kept as JSON and not simulated (ADR-0029). *Done
   2026-10-31: they simulate (locked, limited and free axes, drives as motors).*
3. **`EXT_lights_image_based`**: an environment (prefiltered cubemap and spherical harmonics) carried
   in the file; show it as the viewport's environment and keep it on save. Today it's kept as an
   unknown root extension, whose image indices aren't renumbered if export reorders images.
4. **`KHR_audio_emitter`** and its sources (still a Khronos draft): keep and edit as data, list in
   the asset browser, once it's ratified.
5. **`EXT_texture_avif`**: decoding needs dav1d (C); revisit when a pure-Rust AV1 decoder is
   ready, keeping the images as they came until then.
6. **`KHR_interactivity`**: kept unchanged (ADR-0019); executing and editing graphs is a larger
   project of its own.
7. **`MSFT_lod`**, **`MSFT_texture_dds`**, **`EXT_mesh_manifold`**: vendor extensions; keep as data.

## Modelling and rigging, 2026-11-01

Primitive shapes (Add → Mesh), Subdivide and Subdivide Smooth, Bevel (one segment), Decimate;
Sculpt and Weight Paint modes; binding to joints with automatic weights; creating and editing morph
targets; fitting colliders (box, sphere, capsule, cylinder, convex hull) with handles to resize
them; wireframe overlay and shading and a UV checker; Quick Look, image conversion and resizing in
the asset browser; media keys driving playback; completions in the Python console (ADR-0030).
Next: rounded bevels, heat-diffusion weights, sculpting and painting on the posed mesh, and a
dynamic-topology sculpt brush.

An auto-key toggle and collision on a physics trigger's events follow the editor's own plans
(ADR-0025, ADR-0029). *The graph view's tangent handles were done 2026-11-01 (ADR-0025).*

## Gaps against Gestaltor, 2026-12-02

Compared with UX3D Gestaltor's operations (`OpenGL-Renderer/Tools/tools/operations`) and editor UI.
Gestaltor reads fewer extensions than MishMesh (all but its draft `KHR_audio` are covered here),
so the gaps are mostly operations on glTF data. Found by searching the code; items marked
*verify* may already exist under another name. In order:

**Extension and core-spec completeness**

1. **Writing `KHR_texture_basisu`**: KTX2 images are decoded to PNG on open and saved
   uncompressed, so the extension is lost on a round trip. Encode KTX2 (and WebP for
   `EXT_texture_webp`) per image or on export. *2026-12-02: File → Export… writes KTX2 through
   imgio (ADR-0033): ETC1S for colour and UASTC for data, or either everywhere, with or
   without fallback images; all 112 conformance models export, validate and re-open. Still open:
   running export off the UI thread. 2026-12-10: WebP is written per image (File → Convert
   Images To, or one image from the content browser), as `EXT_texture_webp`.*
2. **MikkTSpace tangents**: a command that bakes `TANGENT`; *verify* that normal-mapped meshes
   without tangents render as the spec expects.
   *2026-12-02 (ADR-0034): the viewport ignored `TANGENT` and derived the frame from
   screen-space derivatives. It now draws with `TANGENT`, or MikkTSpace tangents generated on
   upload, and File → Export… can write them (vertices split at seams). Morph targets' tangent
   deltas are still open.*
3. **Removing extensions**: strip one extension, or every kept unknown one, keeping
   `extensionsUsed`/`extensionsRequired` in step.
   *2026-12-02 (ADR-0035): the document's Properties list every extension in use,
   each with a remove button (`document.remove_extension`). Supported extensions lose their
   typed data as a viewer without them would see it; unknown ones lose their JSON everywhere.*
4. **Image and buffer storage**: per image, embedded data URI, external file or GLB buffer view,
   instead of only by the file's extension.
   *2026-12-02 (ADR-0036): each image's `storage` (buffer, file or data URI) and the
   asset's `buffer_storage` (`.bin` or inline) are document data, set on open and shown in the
   inspector. File names are made safe and unique.*
5. **Removing unused objects**: orphaned materials, textures, images, samplers, accessors and
   nodes (*verify* whether export already drops them).
   *2026-12-03 (ADR-0037): File → Clean Up → Remove Unused Objects deletes nodes in
   no scene and everything nothing reaches, as one undo step. Export keeps unused objects by
   design, and accessors aren't stored, so none are ever written unused.*
6. **Sparse accessors on export**: written dense today; re-sparsify morph targets.
   *2026-12-03 (ADR-0038): each morph target accessor is written with no data, sparse
   over zeros, or dense, whichever is smallest, on Save and Export alike.*
7. **Generating texture coordinates**: projection or unwrap, and deleting an attribute.
   *2026-12-03 (ADR-0040): the UV view's menu has Smart UV Project… and Cube
   Projection…, into a new set by default; the inspector removes any attribute but `POSITION`
   from a mesh, keeping sets numbered without gaps and the textures reading them right.
   Conformal unwrapping (with seams) is still open.*
8. **`KHR_audio_emitter`**: stays deferred until ratified (see above).

**Editing glTF's objects**

9. **Duplicate** nodes: shallow, deep, and linked (Shift+D / Alt+D, Cmd+D).
   *2026-12-04 (ADR-0041): Node → Duplicate (Shift+D, Cmd+D) copies nodes with their
   subtrees, meshes, cameras and lights; Duplicate Linked (Alt+D) shares them. Skins and
   animation channels follow the copies.*
10. **Copy, Cut and Paste** of nodes and objects.
    *2026-12-04 (ADR-0042): Edit → Cut, Copy, Paste (Cmd/Ctrl+X, C, V) put the
    selected nodes on the clipboard as a glTF binary with what they need, and paste any glTF
    binary's scene; equal materials and textures are reused. The asset browser's asset copies
    too.*
11. **File → Import…**: a model, material, texture, image or XMP packet into the open document.
    *2026-12-04 (ADR-0043): File → Import → Model…, Materials…, Image… and XMP
    Metadata… A model's default scene joins the shown one as a paste does; a file's materials
    come in as assets, equal ones reused; an image (PNG, JPEG or WebP) becomes a texture; a
    JSON-LD packet becomes the document's metadata if it has none.*
12. **Restructuring meshes**: join meshes, join primitives, split primitives into meshes, replace a
    material everywhere it's used.
    *2026-12-04 (ADR-0044): Node → Join (Ctrl+J) moves the selected meshes into the
    active node's; Join Primitives merges equal primitives (or polygon slots); Separate
    Primitives (P) gives each primitive a node of its own; the asset browser's Replace With
    swaps a material everywhere.*
13. **Node transforms**: apply a node's transform to its geometry; store it as TRS or a matrix.
    *2026-12-07 (ADR-0045): each node's `transform_storage` (TRS or matrix) is kept from
    the file and chosen in the inspector; animated nodes stay TRS. Node → Apply (Ctrl+A) bakes
    all transforms, location, rotation, scale, or rotation and scale into the mesh and
    children, nothing moving in the world.*
14. **Cameras**: a camera from the current view, and Add → Camera.
    *2026-12-08 (ADR-0046): Add → Camera at the view's centre, turned the way it
    looks; Add → Camera From View with the view's eye and lens; and View → Viewpoint → Align
    Active Camera to View (Ctrl+Alt+Numpad 0), which then looks through it.*
15. **Animation**: remove redundant keys, retarget a skinned animation to another skeleton.
    *2026-12-08 (ADR-0047): Animation → Clean Keys removes keys a curve can do without,
    and channels that hold their node's rest; Animation → Retarget to Selected Skeleton pairs
    joints by name and carries rotations over relative to each skeleton's rest pose.*
16. **Partial export**: the selection only, or one accessor or image to a file.
    *2026-12-08 (ADR-0048): Export… → Selected nodes only writes what Copy packages,
    where it is in the world; Save Image… writes an image's own bytes; Save Data… writes an
    accessor as CSV or as glTF stores it.*
17. **Typed values**: set a tool's value by typing it, and adjust the last operation afterwards.
    *2026-12-09 (ADR-0049): typing while bevel, inset, extrude or loop cut runs sets
    its value, with units and arithmetic, shown by the pointer; the Adjust Last Operation panel
    (F9) re-runs the last bevel, shape, subdivide, decimate and the like with new values as one
    undo step.*
    *2026-12-09 (ADR-0050): typing during a gizmo drag sets the distance, angle or
    scale factor; every drag shows its amount by the pointer and can be adjusted afterwards as
    Move, Rotate or Scale.*

## Requests, 2026-12-09

Found while using the editor. Blender's keys in brackets; each also gets a macOS-native one.

1. **Arcball orbiting**: an orbit that can also roll the view about its own axis, as an
   alternative to the turntable orbit that keeps Z up.
   *2026-12-10 (ADR-0056): View → Viewpoint → Arcball Orbiting, a remembered
   preference; turning to an axis view eases the roll away.*
2. **Fly mode** (Shift+`): WASD to move, the mouse to look, Q/E down and up, the wheel for speed.
   *2026-12-10 (ADR-0057): View → Viewpoint → Fly, Shift+` or Option+Shift+F; a
   click keeps the view, Esc puts it back.*
3. **Carrying the view along**: holding a key while dragging the move gizmo moves the camera with
   the object, so it stays where it was on screen.
   *2026-12-10 (ADR-0058): done, see the requests of 2026-12-10, 1.*
4. **Box and paint selection in edit mode** (B, C): drag a rectangle, or paint with a brush
   over points, edges or faces; Shift adds and Ctrl takes away.
   *2026-12-09 (ADR-0051): B or Option-drag draws a box, C paints with a circle the
   wheel sizes; Shift adds, Ctrl/Cmd takes away.*
5. **Separate** (P): move the selected points, edges or faces into a new mesh on a new node.
   *2026-12-09 (ADR-0052): P in edit mode moves the selected faces into a mesh on a
   new node right after the edited one; editing carries on in what's left.*
6. **Reparenting by dragging** in the outliner: drop a node on another to parent it, between
   nodes to reorder, and on the scene to unparent, keeping where it is in the world.
   *2026-12-10 (ADR-0053): drag node rows onto a node, between rows or onto a
   scene; they keep where they are in the world.*
7. **Proportional editing** (O): moves, rotations and scales fall off around the selection.
   Comes with soft selection, where each point has a selected amount from 0 to 1 that
   selection painting (4) can paint and the falloff starts from.
   *2026-12-10 (ADR-0054): O in edit mode; gizmo drags take the points around
   along by a falloff, the wheel sizing the radius.*
   *2026-12-10 (ADR-0055): soft selection: Option-drag in Paint Select paints a
   selected amount per point that moves follow and the falloff starts from.*

## Requests, 2026-12-10

1. **Carrying the view along** (request 3 above): the view moves with an object being dragged.
   *2026-12-10 (ADR-0058): hold Option/Alt during a move drag.*
2. **Clicking the navigation cube's facing side** turns to the opposite side: from the front,
   clicking Front looks from the back; the same for the other axes.
   *2026-12-10: done; faces and axis ends both.*
3. **The orbit method as a menu choice**: Turntable (the default) or Arcball.
   *2026-12-10: done, View → Viewpoint → Orbit Method.*
4. **Sharp dropdown arrows** on high-resolution screens, without the dark shapes beside them.
   *2026-12-10: arrows drawn at the size shown (1×, 2×, 3×); the arrow part of buttons has
   no background in any state. The dark shapes were the outliner's: Qt painted a hovered or
   selected row's indentation, arrow and item apart, leaving blocks and notches beside the
   arrows; the outliner now paints each row's background as one rounded strip.*
5. **Grid levels that fade gradually** when zooming out, rather than switching.
   *2026-12-10: done; each level's strength and width follow its cell size against the
   zoom, so a level passing from strong to faint does it gradually.*
6. **A plane collider shape.**
   *2026-12-10 (ADR-0059): KHR_implicit_shapes' plane, and Fit Plane Collider.*
7. **Origin to geometry**: move a node's origin to the centre of its mesh, keeping the mesh
   where it is, for rotating about its middle.
   *2026-12-10 (ADR-0060): Node → Set Origin → Origin to Geometry, the middle of
   the mesh's bounds.*
8. **Converting images** to WebP, PNG or JPEG.
   *2026-12-10: File → Convert Images To converts every image at once, as one undo step,
   passing over KTX2 images and, for JPEG, images with transparency; one image still converts
   from the content browser's context menu. Later on 2026-12-10: it runs as a background
   task, encoding on every core, with the bake's progress and cancelling, as one undo step.*
9. **Naming the file** a `.gltf`'s buffer is stored in, when it's stored as a file.
   *2026-12-10: the asset's Buffer URI, a path inside the `.gltf`'s folder; unset (as
   files open), the buffer is named after the `.gltf`. Optional text fields (it, an image's
   URI) can now be typed into when unset, and emptying one unsets it.*
10. **Marbles Forever** (a Khronos physics asset) didn't work.
   *2026-12-10 (ADR-0061): its colliders name meshes (`geometry.mesh`), which
   MishMesh read as nothing; its spiral is a kinematic body moving at its velocity. Triangle
   meshes now smooth their inner edges, so the marbles ride the spiral to the top and go round,
   and a file simulates the same way every time.*
   It also didn't open from Finder: the app ignored the open requests macOS sends.
   *2026-12-10: MishMesh now declares glTF and GLB documents, so Open With lists it and
   double-clicking can use it, and opens what Finder or the Dock hands it (asking first to
   save unsaved changes).*
11. **Shortcuts a MacBook can't reach**: Fly couldn't be started, as Shift+` isn't a shortcut
    there.
   *2026-12-10: a menu shows only an action's first key, and Fly's, Frame All's, Adjust Last
   Operation's and the bottom panel views' first keys were Blender's (`, Home, F9, Shift+F-keys).
   On macOS the Mac key now comes first, so the menus show Option+Shift+F, Shift+F,
   Option-Command-L (new) and Option-Command-1…3. Keys two commands share (I, P, X, Cmd+A) belong
   to different modes and never both work at once.*

**Later**: narrowing index types, clamping and de-interleaving accessors, vertex clustering;
image filters (HSV, blur, sharpen, invert, colour space, blending, baking a texture transform);
ACES tone mapping, exposure and a plain background colour in the viewport (the environment can
be shown behind the scene since 2026-12-10); USDZ export; a validation panel, which needs a validator of our own (the Khronos one only runs in tests).

## Also done, 2026-12-10 and 2026-12-11

Work that came without a roadmap entry:

- **Tool shelf** as a half-transparent floating palette, and **tool options** beside it: a
  brush's radius, strength and mirroring, Weight Paint's joint, and proportional editing's
  falloff and radius (ADR-0031).
- **A right-click menu in the 3D view** with the mode's common commands and a search over every
  menu command (ADR-0031).
- **macOS trackpad**: two fingers pan, Option and two fingers orbit, a pinch zooms, and a
  two-finger double tap frames the selection (ADR-0021).
- **Dropping files**: a glTF file dropped on a viewport opens; an HDR image dropped on the
  window or the Dock lights the scene.
- **The macOS accent colour** is followed (ADR-0022).
- **Linux AppImage** built on Ubuntu 22.04, so it runs on glibc 2.35 and newer.
- **MIT licence**; the repository is public.

## glTF 2.1 (draft), 2026-12-11

glTF 2.1 is a Khronos draft, not ratified (ADR-0062).

1. **GLBv3 and buffers in named chunks**: open, and write from File → Export… as an option.
   *2026-12-11: done; Save keeps writing GLBv2.*
2. **External assets**, with `files` and aliases: open, merged into the document as copies under
   the nodes that include them.
   *2026-12-11: done; saving writes one self-contained 2.0 file.*
   Textures reading UV sets above 1, which 2.1 allows without the lower ones, show in the
   viewport. *2026-12-11: done.*
   A node's `visible: false` hides it and what it includes; it saves as `KHR_node_visibility`.
   *2026-12-11: done.*
3. **The rest of the draft**: 64-bit and 16-bit accessor types, animating `visible`, unique IDs,
   shapes and bounding volumes, thumbnails, promoted extensions, and the emissive rule for
   `minVersion` 2.1. Follows once 2.1 is ratified, or sooner if a file needs one.
4. **External assets kept as links**, written back on save rather than merged.
