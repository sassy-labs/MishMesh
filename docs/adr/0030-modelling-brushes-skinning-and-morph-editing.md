# 0030 — Modelling, brushes, skinning and morph targets on the polygon form

- Status: Accepted
- Date: 2026-11-01

## Context

MishMesh could open, show and lightly edit glTF meshes (extrude, inset, loop cut, merge,
dissolve), but couldn't make one from nothing, reshape one broadly, or author the data that makes
meshes move: skin weights and morph targets. Physics colliders could be added by hand but not fitted
to a mesh. The polygon form (ADR-0013) already keeps every attribute on points or corners,
morph target deltas included, and derives primitives from it in the same transaction.

## Decision

1. **Every new operation works on the polygon form**, so undo, derive and export need nothing new:
   - *Primitive shapes* (plane, cube, UV and ico spheres, cylinder, cone, torus) are built as
     polygon forms with normals and UVs, flat sides meeting at sharp edges; Add → Mesh adds them as
     a node, or into the edited mesh in edit mode.
   - *Subdivide* (simple and Catmull–Clark) and *bevel* (one-segment chamfers, capped where three
     meet) rebuild the form, each new point and corner a weighted mix of old ones, so every
     attribute interpolates; skin weights follow the strongest source instead of blending.
   - *Decimate* simplifies the derived triangles with meshoptimizer (already a dependency for
     meshopt compression), weighing normals and UVs, then promotes the result again.
2. **Brushes are modes of edit mode.** Sculpt and Weight Paint are session state (a `BrushState`
   row, like `EditMode`), shown as two more segments of the mode switch. A stroke is one
   interaction: each dab moves points (`Document::move_points`, which keeps normals and primitives
   current) or paints weights (`Document::paint_joint_weights`). Dabs are pure functions of the form
   in `mishmesh_runtime::brush`, optionally mirrored across the mesh's x = 0 (off at first:
   imported meshes are often not centred on it). Within a stroke, dabs update the derived
   primitives' changed attributes in place (`refresh_mesh`) instead of deriving them again; the
   stroke's end derives once more, so quads split along their better diagonal.
3. **Skin weights are `JOINTS_0`/`WEIGHTS_0` point attributes**, four influences a point as glTF has
   them. Binding makes a new skin from the selected joint hierarchy, its inverse bind matrices
   holding the joints where they are, with automatic weights from each point's distance to the
   bones, smoothed over edges (shorter edges pulling harder). Painting one joint's weight rescales
   the others to keep the sum at one. The viewport shows the painted joint's weights in place of the
   material, computed in the vertex shader from the same attributes skinning uses.
4. **Morph targets keep their deltas in the form; their names in `extras.targetNames`** (what
   exporters write and engines read) and their default weights in `Mesh::weights`. Editing a target
   folds its deltas into the positions (the rest shape kept in a `_MISHMESH_REST_POSITION` point
   attribute) so every edit-mode tool and brush shapes it; stopping unfolds it and recomputes its
   normal deltas.
5. **Fitted colliders go on child nodes.** A fitted box, sphere, capsule or cylinder sits on a child
   placed and turned to fit (implicit shapes are centred on their node), which edit mode's handles
   resize and the gizmo moves; a convex hull is an editable mesh on a hidden child
   (`KHR_node_visibility`) used as a convex-hull collider, drawn as edges.

## Alternatives considered

- **Sculpting on the derived triangles or a separate sculpt mesh**: faster for dense meshes, but a
  second geometry to keep in step with the polygon form, its attributes and undo.
- **Heat-diffusion (Blender's bone heat) or geodesic voxel weights**: better around close limbs,
  but a sparse linear solve or a voxelization; distance weights smoothed over the surface are a
  start that painting corrects.
- **Morph targets edited as a separate form**: cleaner while editing, but every tool would need to
  know which form it's on; folding keeps one form, at the cost of the rest-position attribute
  existing while a target is edited (and exporting as a custom attribute if saved then).
- **Implicit shapes on the mesh node itself when centred**: fewer nodes, but edit mode on that node
  edits the mesh, leaving the shape's handles unreachable.

## Consequences

- A dab costs a pass over the mesh's vertices (refreshing positions and normals), not a derive;
  quads keep their diagonal until the stroke ends.
- Brushes meet the mesh at its rest positions: a posed skinned mesh paints where its rest shape is.
- Bevel has one segment; rounded profiles, vertex bevels and clamping overlaps come later.
- Automatic weights can leak between limbs close together; the weight brush fixes them.
- Removing a morph target doesn't renumber animation channels that key weights by index.

## Updates, 2026-12-10

- Decision 5, amended by ADR-0061: Fit Convex Hull Collider puts the hull on the node itself, as a mesh no node shows, named by the node's collider and drawn as edges when the node is selected. It is no longer editable. Implicit shapes, the plane included (ADR-0059), still go on a "… Collider" child.
