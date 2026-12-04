# 0044 — Restructuring meshes

- Status: Proposed
- Date: 2026-12-04

## Context

A glTF mesh is a list of primitives, each with one material, and nodes name meshes. Files often
need that structure changed. Gestaltor-style tools have these operations:
- several meshes become one, to cut draw calls or to ship one object
- many small primitives become one
- one mesh splits so its parts move on their own
- one material replaces another everywhere

Blender has the same operations:
- Join (Ctrl+J) merges the selected objects into the active one.
- Separate → By Material (P) splits a mesh into one object per material.
- Remap Users swaps one data-block for another wherever it's used.

None of these exist in MishMesh, short of editing the file by hand. It's item 12 of the roadmap's
gaps.

## Decision

All four are one undo step each, and none runs in edit mode.

1. **Node → Join** (`node.join`, Blender's Ctrl+J; Cmd+J on macOS) joins the selected nodes'
   meshes into the active node's mesh, as Blender's Join does:
   - **The joined geometry is moved into the active node's space**, so nothing moves in the
     world:
     - Positions move with the node.
     - Normals and tangents turn with it.
     - A mirroring transform reverses the triangles' winding, so faces keep facing out.
     - Quantized positions and normals become floats, since moved values may not fit the
       quantized range.
   - **Each joined mesh's primitives are added after the active mesh's own**, as they are. Two
     primitives with the same material stay two; Join Primitives merges them.
   - **The joined nodes are deleted.** Their children move up to the joined node's parent (or
     the scene's roots) and keep their place in the world. Blender hands them to the active
     object instead, but a joined node may be the active node's own ancestor, and moving its
     children under the active node would make a loop. Meshes left without users stay until
     Remove Unused.
   - **If the active node's mesh is shared** with nodes that aren't joined, the active node
     first gets its own copy, so the others don't change.
   - **Skins:** every joined node must have the active node's skin, or all must have none.
     Skinned geometry is joined without moving, since a skin places it.
   - **Morph targets:**
     - Meshes with morph targets must have as many as the active node's mesh, with the same
       names where both name them.
     - Geometry without morph targets gets all-zero targets, as glTF needs every primitive of
       a mesh to have the same number.
     - The active node's morph target weights and their animation stay.
   - **Material variants** of the joined primitives come along.
   - **Polygon forms:** if any of the meshes has one (ADR-0013), the joined meshes are promoted
     and added to the active mesh's polygon form, each primitive in a material slot of its own.
     The primitives are then derived again from it, so the result stays editable.
   The outliner's context menu has Join, Join Primitives and Separate Primitives too.
2. **Node → Join Primitives** (`mesh.join_primitives`) merges, in each selected node's mesh, the
   primitives that can be one:
   - **Which merge:** primitives with the same mode (triangles, lines or points; strips, fans
     and loops are left as they are), material and material variants.
   - **They must also match in** their attributes (names and encodings), their morph targets,
     extras and extensions.
   - **Result:** the merged primitive takes the first one's place. Indices are added where one
     of them had some, 32-bit once there are more than 65,535 vertices.
   - **A mesh with a polygon form** merges its material slots that mean the same thing instead,
     and derives its primitives again.
3. **Node → Separate Primitives** (`node.separate`, P; Blender's Separate → By Material in edit
   mode) gives each primitive after the first a mesh and a node of its own:
   - **The node keeps a mesh with the first primitive.** If that mesh is shared with nodes that
     aren't separated, the node gets a copy and the others keep the whole mesh.
   - **Each new node goes right after the node, with the same parent:**
     - It has the node's transform, skin and morph target weights.
     - Its name gets Blender's numbering, as its mesh's does.
     - Animation channels on the node are copied to it, sharing their samplers (as Duplicate
       does), so it moves and morphs along.
   - **Each new mesh keeps the mesh's morph target weights and names** and its primitive's
     material variants.
   - **A mesh with a polygon form** separates by material slot, and each part keeps a polygon
     form of its own faces.
   - The node and the new nodes become the selection.
4. **Replace Material** (`material.replace {"from", "to"}`) makes every primitive, material slot
   and material variant mapping that uses one material use another. The asset browser's context
   menu on a material has it, as Replace With → a list of the document's other materials. The
   replaced material stays until Remove Unused.

## Alternatives considered

- **Joining by baking into world space** and leaving the active node's transform at identity.
  Blender keeps the active object's transform, and so does this. Apply Transform (item 13) can
  bake it later.
- **Merging morph targets by name, adding the ones only one mesh has.** The weights of the
  joined nodes, and their animations, would then have nowhere to go, since the joined nodes
  are deleted. Requiring matching morph targets keeps every animation that survives correct.
- **Separated primitives as children** of the node instead of siblings. Children would follow
  the node's animation without copied channels, but not its morph weights. Blender makes
  separate objects side by side.
- **Join Primitives also merging different encodings** (floats with normalized integers). That
  converts data that didn't need converting. Exporting with quantization makes encodings uniform
  first.

## Consequences

- A scene can go from many draw calls to few, and back.
- Variant mappings point at primitives by position. Every operation here renumbers them with the
  primitives. Deriving from a polygon form doesn't track them yet, which was already so before
  this change.
- The conformance run tries all four on every one of the 112 sample models: joining the meshes
  in each scene, then separating and joining primitives, then replacing a material. Every result
  validates with no errors.
