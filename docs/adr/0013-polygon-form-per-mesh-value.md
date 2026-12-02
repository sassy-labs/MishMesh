# 0013 — The polygon form is a per-mesh value; derive writes ordinary primitives

- Status: Accepted
- Date: 2026-10-27

## Context

M5 brings the polygon form ([04](../architecture/04-mesh-representation.md)): points, edges,
faces and corners with BMesh-style adjacency, promoted from glTF primitives and derived back into
them. Several things had to be settled first: where the polygon form lives in the store, where
edit-mode selection lives (open question 4), whether native save is part of M5 (open question 2),
how derived primitives reach export and the renderer, and what promotion does with authored
normals and tangents.

## Decision

1. **A per-mesh value.** Each `Mesh` row can hold a polygon form (`Mesh.polygons`). It's one value
   holding the mesh's own element tables: points, edges, faces and corners as slot columns with
   generations, copy-on-write in large chunks (`mishmesh_mesh::polygon`). Element ids are local to
   the mesh. Editing a mesh clones the value (copying chunk pointers only), changes the chunks it
   touches and writes the new value back in the document's transaction, so undo, redo and the
   journal work as for any other column: they see "this mesh's polygon form changed". The chunks'
   revision stamps say which parts did, for partial GPU uploads.
2. **Selection is flags in the polygon form**: a selected column per domain (point, edge, face),
   like Blender. It undoes with the edits it led to, stays cheap for large selections, and is
   never exported.
3. **Native save is M5's last step**: the polygon form is written into the `.glb` through a
   private `MISHMESH_editable_mesh` extension (open question 2, option a). Viewers that don't know
   it see the derived primitives.
4. **Derive writes ordinary `Primitive` rows.** An operation that changes a polygon form re-derives
   that mesh's primitives in the same transaction. Export and the object-mode renderer keep working
   unchanged on `Primitive` rows, and undo restores both forms together. Deriving is a full rebuild
   of the edited mesh for now; incremental derive comes when big meshes need it. Line and point
   primitives don't promote; the polygon form keeps them and derive passes them through.
5. **Promotion and normals.** Vertices weld into one point when their position, skin weights and
   morph target deltas are equal; everything else that differs between welded vertices (UVs,
   colours, normals) moves to corners. Authored `NORMAL`s are kept as a corner attribute, so
   hand-tuned normals survive in untouched regions. Edges where they split are marked sharp. When
   an edit moves or rebuilds geometry, the normals of the affected corners are recomputed from the
   geometry, smooth across edges that aren't sharp. **`TANGENT`s are dropped** on promotion: they
   only stay valid for unedited geometry, and the renderer already derives a tangent frame.
   Generating MikkTSpace tangents on export is a later option.
6. **Quads come back.** Promotion pairs triangles into quads where the two share an edge that
   isn't sharp, the same material and continuous corner attributes, and form a flat, convex quad.

## Alternatives considered

- **Global `Point`/`Edge`/`Face`/`Corner` document tables** with an indexed mesh key: undo, the
  journal and reflection work with no new code, but every mesh's elements interleave in shared
  columns, so per-mesh iteration goes through indexes and GPU buffers can't mirror one mesh's
  columns one-to-one.
- **Selection as a session table** (`SelectedElement(mesh, domain, index)`): a row per selected
  element is heavy for big selections, and undoing an operation would leave the selection
  pointing at elements that are gone.
- **Derived primitives in a separate `Derived` table**: export and the renderer would have to read
  from two places, and undo would need the derived table rebuilt rather than restored.
- **Recomputing all normals from geometry** on promotion: simpler, but loses the custom normals
  game assets often carry (weighted normals, baked shading).

## Consequences

- The mesh crate owns a second, smaller table implementation (slot columns, generations, chunks)
  sized for element data. It mirrors the store's design but carries no journal or undo of its own.
- Python and the generic property tools will need reflection of the polygon form's columns.
- Derive is O(mesh) per edit until it's incremental; edit-mode rendering draws the polygon form
  directly (vertex pulling), so live drags don't wait on it.
- Promotion is where exact round trip stops (vertex order and count, tangents), as 04 already says.
