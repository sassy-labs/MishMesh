# 0045 — Node transforms

- Status: Accepted; decision 1 amended by [ADR-0064](0064-matrix-nodes-kept-to-the-bit.md)
- Date: 2026-12-07

## Context

A glTF node places itself with either a `matrix` or `translation`, `rotation` and `scale`
(TRS). MishMesh splits a matrix into TRS on import and always writes TRS, so a file that used
matrices changes form on a round trip. Neither can be chosen.

There's also no way to bake a node's transform into its geometry. Blender's Apply (Ctrl+A) does
that: it sets the object's transform back to identity and moves the mesh to match. Exporters
want it when a target engine ignores node scale, and modellers want it before mirroring or
measuring. It's item 13 of the roadmap's gaps.

## Decision

1. **Each node says how its transform is written**: a new Node column `transform_storage`, set
   on open from how the file wrote the node. It's shown in the inspector, beside the
   translation, rotation and scale it's made from.
   - **TRS** (the default) writes `translation`, `rotation` and `scale`, each left out at its
     default.
   - **Matrix** writes the same transform as one column-major `matrix`, left out when it's the
     identity.
   - **Editing is unchanged:** a node is edited as TRS either way, and the matrix is composed
     when the file is written, on Save and Export alike.
   - **An animated node is written as TRS** whatever it says, since glTF forbids a matrix on a
     node whose translation, rotation or scale is animated (through channels or
     `KHR_animation_pointer`).
   - A matrix with shear still can't be held. glTF forbids it, so an open file never has one.
2. **Node → Apply** (Blender's Ctrl+A, which pops the menu up at the pointer; Cmd+A on macOS) has
   five entries, one command each, as Blender's Apply has:
   - **All Transforms** (`node.apply_all_transforms`)
   - **Location** (`node.apply_location`)
   - **Rotation** (`node.apply_rotation`)
   - **Scale** (`node.apply_scale`)
   - **Rotation & Scale** (`node.apply_rotation_scale`)

   Each sets those parts of the selected nodes back to their defaults, without moving anything
   in the world. One undo step:
   - **The mesh takes up the difference:** its positions, normals, tangents and morph target
     deltas move with it.
     - A mirroring scale reverses its triangles, or flips its polygon form's faces, so faces
       still face out.
     - An editable mesh (one with a polygon form) moves its polygon form and derives its
       primitives again.
   - **A mesh shared with nodes that aren't applied** is copied for the node first, so the
     others don't move. Blender refuses there unless the data is made single-user first. Copying
     here is that step, done for you.
   - **Children keep their place in the world**: their transforms take up the difference.
     - If a child would need shear to stay put, which a glTF node can't hold, the command
       refuses. That happens when non-uniform scale meets a rotated child.
   - **Some nodes are refused**, saying why:
     - **Skinned nodes:** skinning ignores the node's transform, so apply on the skeleton.
     - **Nodes with a camera or light:** they have no geometry to take the transform.
     - **GPU-instanced nodes:** their instances are placed in the node's space.
     - **Nodes whose applied parts are animated:** the animation would set them again.
   - A node without a mesh (an empty) only passes the difference to its children.
3. **The Ctrl+A clash:** in edit mode Ctrl+A is Select All. Each pop-up menu's key now works only
   while something in its menu can run, so Apply's Ctrl+A is off in edit mode and Select All's
   key is off outside it.

## Alternatives considered

- **Keeping the file's matrix as it was**, as a value beside TRS, so a matrix round-trips to the
  bit. Editing would then have to keep two forms in step. Composing from TRS gives the same
  matrix up to float rounding, and glTF matrices can't hold anything TRS can't.
- **Refusing a shared mesh**, as Blender does. A copy is what Blender's fix would make anyway, and
  Make Single User (ADR-0041) already makes copies.
- **Baking into world space** (applying parents' transforms too). Blender applies only the
  object's own transform. Baking a whole hierarchy is Apply on each node, parents first.
- **Applying to cameras and lights** by moving the transform into their children. A camera or
  light has nothing to bake into, and moving it would change where it looks from.

## Consequences

- Files that use matrices keep them on a round trip.
- A mesh can be normalized to its node's identity before export, for engines that want
  unscaled nodes.
- The conformance run applies all transforms to every node it can, in all 112 sample models,
  and stores every node as a matrix. Every result validates with no errors, and the scene looks
  the same, point for point in the world.
