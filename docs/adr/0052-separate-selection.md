# 0052 — Separate the selection in edit mode

- Status: Proposed
- Date: 2026-12-09

## Context

ADR-0044 gave object mode Separate Primitives (P), which splits a mesh by primitive or material
slot. Blender's P in edit mode does something else, and it's used more: it moves the selected
geometry into an object of its own. MishMesh had no way to do that. Splitting a piece off meant
duplicating the whole node and deleting the other part in each copy.

## Decision

1. **`mesh.separate` (P in edit mode, Mesh → Separate Selection)** moves the selected faces into
   a mesh of their own, on a new node:
   - **Where it goes:** the node sits right after the edited one, among its siblings and its
     scene roots, with the same parent, transform, skin and morph weights. Nothing moves in the
     world.
   - **Animation:** it gets copies of the edited node's animation channels, sharing their
     samplers, so it moves along as Separate Primitives' parts do.
   - **Names:** the node and mesh are numbered after the originals ("Cube.001").
   - **Materials:** the new mesh keeps only the material slots its faces use, and the mesh's own
     settings (weights, extras) come along.
2. **The faces are removed from the edited mesh, and editing carries on there**, as in Blender.
   Points and edges that only those faces used go with them; normals at the cut are worked out
   again.
3. **Faces only.** In point or edge mode, the faces the selection fully covers are what
   separates (selections carry over between modes that way). Loose edges and points don't
   separate.
4. **Refused**, with a message, when no face is selected, or every face is (there'd be nothing
   left to edit).
5. **One key, two commands**: P runs Separate Primitives in object mode and Separate Selection
   in edit mode. Each is disabled in the other mode, as X already works for Delete.

## Alternatives considered

- **Blender's P menu** (Selection, By Material, By Loose Parts). By Material is object mode's
  Separate Primitives already; By Loose Parts could be added to it later.
- **Leaving edit mode for the new node.** Blender stays in the original, and so does this.
- **Separating loose edges and points too.** Glossed over until the polygon form has a use for
  wire geometry in glTF (lines are separate primitives already).

## Consequences

- Separating changes another node: it adds one, in one undo step with the mesh edit. The
  selection doesn't change, so the new node isn't selected.
- If the edited mesh is shared, its other users lose the separated faces too. Only the node
  being edited gets the new node.
- Checked in the app: a cube's top face, separated, became "Cube.001" with its own mesh, and the
  cube kept five faces in edit mode.
- Tests: `runtime/tests/restructure.rs` (`separating_the_selection_in_edit_mode_gives_it_a_node`).
