# 04 — Mesh representation

Decision: [ADR-0006 — mesh storage](../adr/0006-mesh-storage-slot-columns-not-piece-table.md)

## Two forms of a mesh

glTF meshes are GPU-shaped: triangle (or line or point) primitives with per-vertex attributes, where
seams are expressed by duplicating vertices. A modeller needs faces with any number of sides, shared
points, edges, and attributes on points, edges, faces or corners. So every `Mesh` has:

| | **Primitive form** ("render form") | **Polygon form** ("edit form") |
|---|---|---|
| Shape | list of glTF primitives: mode, material, attribute columns, indices, morph targets | points / edges / faces / corners with attribute columns on each domain |
| Maps to glTF | 1:1 | glTF can't express it (n-gons, edges, creases, seams) |
| Present | always (authored when imported, derived once edited) | only after a mesh is edited, or created in MishMesh |
| Source of truth | while no polygon form exists | as soon as it exists |

**Lifecycle:**

1. **Import.** Only the primitive form exists. Untouched meshes round-trip without loss: we re-encode
   the same values, using the encoding hints, but not necessarily the same bytes.
2. **Promote** (entering edit mode, or the first topology edit). Build the polygon form: weld vertices
   that share a position into points, move the per-vertex attributes that differ at seams onto corners,
   and turn triangles into faces. Optionally rebuild quads with a heuristic that pairs triangles.
   **Promotion is where exact round-trip stops being guaranteed**: vertex order and count may change on
   export. Promotion is explicit in the UI and undoable.
3. **Edit.** The polygon form is authoritative. A derive system rebuilds the primitive form
   incrementally: it triangulates faces, splits points wherever corner attributes differ, and groups
   faces by material slot into primitives.
4. **Export.** Writes the primitive form (File → Export… can add MikkTSpace tangents, ADR-0034).
   **Save** (native) also stores the polygon form, in the private `MISHMESH_editable_mesh` mesh
   extension (see Native save below).

The data model doesn't depend on any glTF extension. Quads and n-gons are first-class in the polygon
form whatever the file format can carry.

## Polygon form: topology

Element tables, one set per mesh, held as a sub-store inside the mesh data:

```
Point  (position, …point attributes)
Edge   (v0, v1, disk links …, crease, seam, sharp)
Face   (first_corner, corner_count, material_slot, smooth, …)
Corner (point, edge, face, next, prev, radial_next, radial_prev, …corner attributes: uv, color, …)
```

This is BMesh-style adjacency: disk cycles around points, radial cycles around edges. It handles
**non-manifold** geometry, which imported game assets often contain. Attributes are just more columns on
a domain: `uv0` is a `Vec2` column on `Corner`, joint weights are columns on `Point`, morph targets are
delta columns on `Point`. A mesh's polygon form is a small relational database living inside the larger
one.

## Storage: why not a piece table

The initial idea was to put mesh attributes in a **piece table** so insertions and deletions are cheap.
I disagree, and this is the main pushback in this round:

1. **A piece table makes positional inserts cheap, but meshes don't need positional inserts.** Faces
   refer to points by *index*. Inserting a point at position *k* shifts the logical index of every point
   after it, so every face that references one of them has to be rewritten. That's O(n) again, which
   is exactly the cost the piece table was supposed to avoid. If references used stable IDs instead of
   positions, there'd be no reason to insert in the middle: you would just append.
2. **The real "insert in the middle" cases in mesh editing are local.** Splitting an edge inserts a
   corner into *one face's* corner cycle, and adding an edge inserts into *one point's* edge fan. Linked
   cycles (`next`/`prev`, disk and radial links) handle these in O(1) without shifting anything globally.
3. **Random access and GPU upload get worse.** A piece table needs O(log pieces) per lookup and isn't
   contiguous, while GPU buffers and SIMD loops want contiguous spans.
4. **Its other big benefit, cheap undo through immutable original and add buffers, we already get**
   from chunked copy-on-write columns ([02](02-data-model.md)).

**Proposal:** mesh element tables use the same **slot columns** as every other table: append to a free
slot, delete by freeing the slot (the generation bump makes stale handles detectable), never shift
positions. Storage is **chunked copy-on-write**. This gives:

- O(1) insert and delete, and indices that stay stable while editing.
- Cheap undo (retained chunks) and snapshots (render thread, autosave).
- Chunk-level dirty stamps, so GPU uploads can be partial ([06](06-rendering.md)).
- Contiguous spans inside each chunk, which suit SIMD and parallel iteration.
- **Compaction** (removing holes, reordering for vertex cache locality) only on export or save, or when
  the fill ratio drops below a threshold.

A piece table is still worth keeping in mind for **ordered byte streams that users edit in the middle**,
such as an embedded script or text editor, or raw byte-level edits of preserved binary blobs. None of
those are on the near-term roadmap.

## Primitive form storage

The primitive form is a list of primitives, each with typed attribute columns (`POSITION: Vec3`,
`NORMAL: Vec3`, `TANGENT: Vec4`, `TEXCOORD_n: Vec2`, `COLOR_n: Vec4`, `JOINTS_n: [u16;4]`,
`WEIGHTS_n: Vec4`, custom `_NAME`), an optional index column, mode and material, plus morph target
deltas. Columns hold *decoded* values. An `Encoding` per attribute (component type, normalised,
element kind) lets export reproduce a comparable encoding. Morph target accessors are written
sparse when that's smaller, whatever the file had (ADR-0038). File → Export… can add MikkTSpace
`TANGENT`s where a material needs them; tangents are never stored (ADR-0034).

## Current state

Decided in [ADR-0013](../adr/0013-polygon-form-per-mesh-value.md).

- **Storage:** `mishmesh_mesh::polygon::PolygonMesh`, a per-mesh value stored in
  `Mesh::POLYGONS` (`Option<Polygons>`, a shared `EditableMesh`: the polygon form plus what each
  material slot means). Element tables are slot columns with free lists, in copy-on-write chunks of
  4096 elements, created on first use. Ids are local slot indices that stay put. Cloning copies
  chunk pointers; an unchanged chunk is still the same `Arc`, which is how GPU mirrors will find
  what changed. Selection is a flag column per domain (point, edge, face), plus an optional soft
  amount per point (ADR-0055).
- **Topology:** BMesh-style as above: points hold one disk edge, edges link into both endpoints'
  disk cycles and hold one radial corner, corners link next/prev in their face and around their
  edge's radial cycle. `add_face` creates missing edges; `remove_face`, `remove_edge` and
  `remove_point` keep every cycle consistent (`validate` checks them in tests). Edges can carry
  any number of faces.
- **Attributes:** named columns on the point domain (`JOINTS_n`, `WEIGHTS_n`, morph target deltas)
  or the corner domain (everything else: UVs, colours, normals, custom), keeping their glTF
  encoding for export.
- **UV sets** (`polygon::uv`, ADR-0023): islands are faces joined by edges whose UVs match at
  both ends, computed when needed; `translate` moves faces' UVs, `pack` lays a set's islands out
  on shelves in the unit square (moved and scaled uniformly, never turned) and `add_set` writes
  the result as a new corner set. Rebaking textures onto it is the runtime's `uv.pack`.
- **Promote** (`polygon::promote`, `promote_mesh`; `promoted_form` without storing it): welds vertices whose position, skin data and
  morph deltas are equal; puts the rest on corners; drops `TANGENT`s and degenerate triangles;
  marks edges sharp where `NORMAL`s split; then pairs triangles into quads where the shared edge
  isn't sharp, the slot and corner values match across it, the quad is convex and bent by at most
  30°, and deriving would split it along the same edge, squarest first. One material slot per
  promoted primitive.
- **Derive** (`polygon::derive`, `derive_mesh`): triangulates (quads along the shorter diagonal or
  through a reflex corner, polygons by ear clipping in their plane), splits vertices wherever
  corner values differ, and writes one `Triangles` primitive per used slot, ahead of the mesh's
  line and point primitives, in the same transaction, so undo restores both forms together.
- **Round trip:** promoting and deriving every mesh of the Khronos sample models (215 meshes,
  about a million faces, 79% of them quads after promotion) reproduces each primitive's triangles
  exactly, positions, attributes and morph deltas at every corner, apart from tangents and
  degenerate triangles (`gltf/tests/polygon_form.rs`, ignored by default since it needs the
  samples).
- **Edit mode** (`mishmesh_runtime::edit`): `mesh.edit` (Tab) promotes the active node's mesh
  if needed (one undo step, "Edit Mode") and enters edit mode, a session row (`EditMode`) naming
  the node and the select domain. Tab again leaves it, and undoing the promotion leaves it too.
  1, 2 and 3 pick point, edge or face selection; A or ⌘A selects all, ⌥A or ⌘⇧A none. Every
  command lists its Blender key and the macOS convention. Element selection flushes between
  domains as in Blender (faces select their points and edges; points select the edges and faces
  they complete), and each change is an undo step. Node deletion is disabled in edit mode, so the
  delete keys are free for elements.
- **Editing:** every change goes through `edit::modify`, which edits a copy of the polygon form,
  recomputes the `NORMAL`s that depend on moved points (angle-weighted face normals, smooth across
  edges that aren't sharp or non-manifold) and derives the primitives again, all in one
  transaction. `Document::move_points` (the gizmo, Sculpt) and `paint_joint_weights` (Weight
  Paint) are the direct edits. Within a brush stroke the derived primitives' changed attributes
  are updated in place, and derived again when the stroke ends (ADR-0030).
- **Delete** (`mesh.delete`: X, ⌫, ⌘⌫ or forward delete) removes the selected elements of the
  current select domain with what's built on them, as Blender does: points take their edges and
  faces; edges take their faces and points left without edges; faces take edges and points only
  they used. Normals around the hole are recomputed. Loose edges and points stay in the polygon
  form but derive to nothing yet, so they only show in edit mode. A mesh left without faces
  exports without the mesh (glTF needs at least one primitive), and its nodes without one.
- **Extrude** (`mesh.extrude`: E) works like Blender's extrude region: the selected faces move
  onto copies of their rim points, joined to the old rim by side faces; selected edges outside
  them become faces and lone selected points edges. Points inside the region aren't copied. The
  copy is left selected. In the viewport it's a modal tool: the copy follows the pointer along
  the selection's normal (in Local orientation) or in the view's plane, a typed distance sets it
  (ADR-0049), and a click or Return confirms as one undo step. The command takes an `offset` for
  scripts and Adjust Last Operation; without one it extrudes in place. Corner values (UVs,
  normals) are copied from the faces they grow out of, edge sharpness carries over, and a rising
  edge is sharp where the surface it leaves has a sharp edge, so a flat-shaded box extrudes flat
  and a smooth surface smooth. Normals stay as copied until the faces have area.
- **Inset** (`mesh.inset`: I) insets the selected faces as one region, as Blender's default: the
  same split as extrude, faces only, with border faces between the old rim and its copy and no new
  sharp edges. `PolygonMesh::inset_offsets` gives each inner rim point its direction in the faces'
  plane, scaled so the border is equally wide along both its rim edges (capped at four widths
  where the rim nearly doubles back). In the viewport it's a modal tool: the border widens as the
  pointer comes closer to the selection's centre than it started; a click or Return confirms (one
  undo step), a right click or Esc cancels. The command takes a `width` for scripts. Corner values
  aren't interpolated yet, so a texture squeezes into the inner faces and the border's UVs are
  stretched from the rim.
- **Loop cut** (`mesh.loop_cut`: Ctrl+R, which Qt makes ⌘R on the Mac) cuts evenly spaced loops
  across an edge's ring: from each face the edge belongs to, the opposite edge, quad by quad,
  until a face that isn't a quad, a boundary or non-manifold edge, or back round to the start.
  Ring edges split into equal pieces (keeping their sharpness), crossed quads into strips, and a
  face past an open ring's end gains the new points on its edge. New points blend their edge's
  point values (skin joints and weights, and integers, take the nearer end's), new corners their
  face's corner values, so UVs carry on. The new loops end up selected. In the viewport it's a
  modal tool: the ring under the pointer previews in yellow, the wheel sets the number of cuts, a
  click cuts. There's no edge slide after the click yet; the cuts stay evenly spaced.
- **Merge** (M pops up the Merge menu at the pointer, as in Blender): `mesh.merge_center` welds
  every selected point into one at their centre, `mesh.merge_collapse` each connected group (by
  selected edges) at its own centre, and `mesh.merge_distance` selected points closer than a
  distance (default 0.0001), each group keeping its first point where it is. Welding rebuilds the
  faces through merged points on the survivors, dropping a corner where two in a row became one
  point, and the face if fewer than three are left, it passes a point twice, or it now repeats
  another face. Edges carry over (sharp if any they came from was), so a collapsed face leaves its
  edge. The survivors end up selected. A face that passes a point twice is dropped rather than
  split, unlike Blender. Merging at the first or last selected point needs a selection order,
  which the polygon form doesn't keep.
- **Dissolve** (`mesh.dissolve`: Ctrl+X, ⌘X on the Mac, Blender's dissolve selection) removes
  the selected elements of the current select domain but keeps the surface: each connected patch
  of selected faces becomes one face; each selected edge between two faces joins them; each
  selected point joins the faces around it (on the boundary it keeps its two boundary edges for
  the next step). A point then left with two edges, if a dissolved edge ended there or it was
  selected, goes too, its edges joined into one, unless that would leave a face with two
  corners. Joined faces keep their corners' values and end up selected. A patch whose outline
  isn't one loop (a ring around a hole) is left as it is; Blender would also leave it, or make a
  face with a hole, which the polygon form doesn't have.
- **Native save** (`mishmesh_gltf`, ADR-0013): every mesh with a polygon form also carries it in
  the optional `MISHMESH_editable_mesh` mesh extension, listed in `extensionsUsed` (never
  required), so other viewers read the derived primitives. It's the polygon form as flat arrays
  (`PolygonMesh::to_flat`): live elements numbered from zero, point positions and point
  attributes, morph target deltas, faces as corner counts plus their points and material slots,
  corner attributes, sharp and loose edges as point pairs, and what each material slot stands for.
  Every array is an accessor in the binary buffer. Selection isn't saved. Opening a file rebuilds
  the polygon form only if deriving it gives the mesh's triangle primitives exactly; if another
  tool changed them since, the primitives win and the extension is dropped on the next save. The
  Khronos validator reports no errors or warnings, only infos for the unknown extension and the
  accessors only it uses. Every mesh of the Khronos samples, promoted, saved and opened again,
  comes back identical (`gltf/tests/editable_mesh.rs`, ignored by default).
- **More operations on the polygon form** (each one undo step, needing nothing new from undo,
  derive or export):
  - *Add → Mesh shapes* (plane, cube, UV and ico spheres, cylinder, cone, torus), *subdivide*
    (simple and smooth), *bevel* and *decimate* (ADR-0030).
  - *Knife* and *bisect* (`mesh.knife`, `mesh.bisect`) cut faces along chords, through the mesh
    crate's `slice` module (ADR-0032).
  - *Separate* (`mesh.separate`: P) moves the selected faces into a mesh of their own, on a new
    node (ADR-0052).
  - *Generate UVs* (`uv.generate`: Smart UV Project or Cube Projection) writes a new UV set, and
    `mesh.remove_attribute` removes a vertex attribute (ADR-0040).
  - *Join*, *Join Primitives*, *Separate Primitives* and *Replace Material* restructure meshes
    from object mode (ADR-0044).
- **Selecting and moving:** box select (B, or an Option/Alt drag) and paint select (C)
  (ADR-0051); proportional editing (`mesh.proportional`: O), a setting with a radius and a
  falloff that moves points near the selection with it (ADR-0054); soft selection, amounts
  painted with Option/Alt in paint select that moves and proportional editing follow (ADR-0055).
- **Brushes:** Sculpt and Weight Paint are modes of edit mode (a session `BrushState` row); skin
  weights are `JOINTS_0`/`WEIGHTS_0` point attributes (ADR-0030).
- **Typed values:** modal tools take typed values (`5cm`, `0.1*2`), and commands with parameters
  can be adjusted after they ran (Adjust Last Operation, ADR-0049).
- **Not yet:** edge slide; corner value interpolation for inset.

## Core glTF primitive modes

All seven modes are supported in the primitive form: points, lines, line loop, line strip,
triangles, triangle strip, triangle fan. Only triangle-based modes promote to faces. Line and point
primitives are kept as primitive-form-only data. Loose edges and points exist in the polygon form,
but don't derive to line or point primitives yet.
