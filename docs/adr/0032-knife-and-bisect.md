# 0032 — Slicing: the knife and bisect

- Status: Accepted
- Date: 2026-11-05

## Context

Edit mode could cut a mesh finer only along existing structure: loop cut follows a ring of quads,
subdivide splits whole faces. Blender users slice freely with the knife (K: click points across
the mesh, Return to cut) and bisect (drag a line, cut the selection with the plane it makes). The
tool shelf (ADR-0031) left a gap for them.

## Decision

1. **One primitive under both: chords.** A chord crosses one face from a point on its boundary to
   another, through any points inside it. The mesh crate's `slice` module makes the points chords
   need (on edges, shared by the faces either side, with point values interpolated; inside faces,
   with values mixed from the face's corners by inverse squared distance), rebuilds each face they
   touch as its pieces, and leaves faces that only share a cut edge with the new point on it, as
   loop cut does. Chords that would cross another or run along an existing edge are skipped.
2. **The knife walks the surface in the view's plane.** Between two path points the cut follows the
   plane through both and the eye (or along the view direction when orthographic), so it looks
   straight on screen, as Blender's does. The walk goes face to face from the first point over the
   surface to the second, preferring faces that face the viewer, so it never cuts through to the
   back. A path point inside a face bends the cut there; a cut that starts or ends inside a face
   is dropped in that face, as the polygon form has no dangling edges inside faces.
3. **Commands carry the finished cut** (`mesh.knife`, `mesh.bisect`) in the mesh's own space: the
   knife's path as points, edge positions and face positions plus the eye or direction; bisect's
   plane as a point and normal, with `clear_inner` / `clear_outer` to drop a side. Both select the
   cut's edges; a cut that changes nothing stores nothing. Undo needs nothing new.
4. **The viewport draws, then runs the command once.** Knife: clicks add points (snapping to
   points, then edges; Ctrl to an edge's middle, Shift to neither), the preview shows the real cut
   on to the pointer, Return confirms, Esc or a right click cancels. Bisect: drag a line, the cut
   happens when the button comes up; a click without a drag waits for a line.
5. **Keys**: the knife is K (Blender) and Cmd+K (`Ctrl+K`, mapped by Qt). Bisect has no key, as in
   Blender, where it's a toolbar tool; it's in the Mesh menu and on the shelf. Shelf: Loop Cut,
   Knife (`scissors`), Bisect (`square.split.diagonal`), Subdivide.

## Alternatives considered

- **Screen-space knife like Blender's** (project every edge, cut what the screen segment crosses,
  occlusion-test each crossing): matches Blender at silhouettes, but needs the view in the command
  and a depth test per crossing. The plane walk gives the same cut on what's visible from the
  first point and is a pure function of the form, so it is testable without a view.
- **Cut-through (Blender's Z)**: easy on top of the walk (start from every face the plane meets),
  left out until someone asks.
- **Splitting faces in place** (relinking corners) instead of rebuilding them: keeps face ids, but
  nothing holds face ids across edits, and rebuilding reuses loop cut's proven path.

## Consequences

- Bisect's options (clear a side) exist in the command but not yet in the viewport; Blender shows
  them in its redo panel, which MishMesh doesn't have. Fill (capping the cut) isn't done.
- Faces with an edge lying in the bisect plane and points on both sides (only non-convex ones can)
  are left uncut.
- Knife extras from Blender (angle constraint C, cut-through Z, closing the loop by clicking the
  first point to cut a hole inside one face) are left for later.

## Updates, 2026-12-10

- Decision 2: a third view, Surface, is used when neither an eye nor a direction is given (scripts).
- The redo panel now exists (Adjust Last Operation, ADR-0049), and bisect now offers Clear Inner and Clear Outer there as checkboxes (a new Toggle parameter kind).
