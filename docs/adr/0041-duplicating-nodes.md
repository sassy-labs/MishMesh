# 0041 — Duplicating nodes

- Status: Accepted
- Date: 2026-12-04

## Context

MishMesh can add and delete nodes but not copy them, short of exporting and importing. Blender
has Duplicate (Shift+D), which copies objects and, by default, their mesh, light and camera
data, and Duplicate Linked (Alt+D), which shares the data. Gestaltor has shallow and deep node
copies. glTF has both ideas built in: several nodes may name one mesh, and that's how a file
instances geometry. It's item 9 of the roadmap's gaps.

## Decision

1. **Two commands in the Node menu and the outliner's context menu**, each working on the
   selected nodes (the topmost ones: a selected descendant comes along with its ancestor),
   each with its whole subtree, as one undo step:
   - **Duplicate** (`node.duplicate`; Blender's Shift+D, and Cmd+D on macOS / Ctrl+D elsewhere,
     the usual Duplicate key) copies the nodes and the meshes, cameras and lights they use,
     each once, so the copy can be edited on its own. Materials, textures, skins outside the
     subtree and physics shapes stay shared, as Blender's defaults have it.
     `object.make_single_user` copies any of those afterwards.
   - **Duplicate Linked** (`node.duplicate_linked`, Alt+D / Option+D) copies the nodes and
     shares their meshes, cameras and lights.
   - Neither runs in edit mode, where Shift+D will mean duplicating mesh elements.
2. **What comes along, either way:**
   - Everything attached to a node (its light link, physics components, visibility,
     instancing, extensions) is copied with it.
   - **References between copied nodes point at the copies**: children, physics joints'
     connected nodes, colliders' meshes.
   - **A skin whose joints (and skeleton) are all in the copied subtree is copied onto the
     copied joints**; otherwise the copy would bend with the original's skeleton. A skin with
     joints outside it stays shared.
   - **Animation channels targeting a copied node** (or, through `KHR_animation_pointer`, a
     copied mesh, camera or light) **get a copy in the same animation, sharing the
     original's sampler**, so the copy moves like the original, as Blender's linked actions do.
     glTF allows channels to share samplers.
3. **Placement:** each copy goes right after its original: among the same parent's children, or
   among the roots of every scene the original is a root of. It stays in place (MishMesh has
   no modal move; the gizmo moves it) and becomes the selection, the active node's copy active.
4. **Names**, where the original has one, take Blender's numbering: the lowest free
   `Name.001`, `Name.002`, … among the same kind of object, so `Cube.001` copies to `Cube.002`.
   Unnamed objects stay unnamed; glTF names are optional.
5. **The store copies any row** (`Transaction::copy_row`): each column's value cloned, bulk
   data shared as values share it, indexes updated. Copying used to work only for tables
   listed by hand, so copying a node with a light, visibility or instancing failed.

## Alternatives considered

- **Gestaltor's shallow and deep copies** as the two commands. "Deep" copying materials and
  textures too would rarely be wanted (editing a copy's material is the uncommon case), and
  Make Single User covers it per object. Blender's two are what its users reach for.
- **Starting a move after duplicating**, as Blender does. MishMesh has no modal move; that
  belongs with the transform tools, and then Shift+D can start one.
- **Copying the animations** instead of adding channels. That doubles animation data and
  makes the copy play only in a new animation of its own, not alongside the original.
- **Leaving copies unnamed or with the same name.** glTF allows it, but the outliner and
  animation retargeting by name are clearer with distinct names.

## Consequences

- Any node, subtree or whole scene can be copied, skinned and animated ones included. The
  conformance run duplicates every scene of all 112 sample models, normal and linked, and every
  result validates with no errors.
- Channels sharing a sampler share their keys: editing one channel's keys edits the other's.
  That's the linked behaviour; files may share samplers that way too.
- Make Single User, which copies with the same code, works on every table now.
