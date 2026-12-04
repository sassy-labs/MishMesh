# 0042 — Copy, Cut and Paste

- Status: Proposed
- Date: 2026-12-04

## Context

Nodes can be duplicated in place (ADR-0041) and assets dragged between documents (ADR-0026),
but nothing copies part of a scene into another file, or moves nodes between scenes, the way
every editor does with Cut, Copy and Paste. Blender copies selected objects with Ctrl+C and
pastes them with Ctrl+V, into this file or another (through a buffer `.blend` file). It has
no Cut for objects; Ctrl+X deletes in object mode. It's item 10 of the roadmap's gaps.

## Decision

1. **Edit → Cut, Copy and Paste**, on the platform's keys: Cmd+X, Cmd+C and Cmd+V on macOS,
   Ctrl+X, Ctrl+C and Ctrl+V elsewhere. Ctrl+C and Ctrl+V are Blender's keys too, and Blender's
   Ctrl+X deletes, which Cut also does.
   - They work on the selected nodes: the topmost ones, each with its whole subtree, as
     Duplicate does. Text fields keep their own Cut, Copy and Paste.
   - With the asset browser focused, they work on its selected asset instead: a material, mesh,
     texture, image, sampler, camera or light. The asset is copied as the ADR-0026 package a
     drag carries. Pasting it makes a copy through `object.receive`, even in its own document.
   - None of them runs in edit mode. There Ctrl+X stays Dissolve, and copying mesh elements is
     for later.
2. **The clipboard holds a glTF binary**, as an ADR-0026 drag does. Its default scene's roots
   are the copied nodes, so any app that reads glTF can paste it. The binary goes on the
   clipboard twice: as `model/gltf-binary`, and in MishMesh's object format, which also names
   the table and the source document.
   - **What comes along** is what the nodes need:
     - their meshes, cameras and lights, with materials, textures, images and samplers
     - attached components (light links, physics, visibility, instancing, extensions)
     - skins whose joints and skeleton are all among the copied nodes
     - every animation channel targeting a copied node, or (through `KHR_animation_pointer`)
       a copied mesh, camera or light. Each goes with its sampler, in an animation named as
       the original.
   - **A skin with joints outside the copy stays behind**, and the pasted mesh shows its
     bind pose. That's like Blender pasting a mesh without its armature. References to nodes
     outside the copy (a physics joint's other body) are dropped.
   - **The copied roots keep where they were in the world**: their parents' transforms are
     folded into their own.
3. **`node.paste {"data": base64}`** copies the default scene of any glTF binary into the
   document as one undo step:
   - Its roots become roots of the shown scene, after the others, and become the selection.
   - **Equal assets are reused, not copied again**: an image with the same bytes, or a sampler,
     texture or material with the same values and the same textures. So copying and pasting
     in one document shares materials and textures as Duplicate does, and pasting into another
     file twice doesn't pile up material copies. Meshes, cameras, lights and skins are always
     copied: each paste can be edited on its own.
   - **Animation channels join the document's animation of the same name**, or a new one if
     there's none. A pasted model then plays along with the animation it was copied from.
   - **Names that are taken get Blender's numbering** (`Cube` pastes as `Cube.001`). That covers
     nodes, meshes, cameras, lights and skins.
4. **Cut is Copy, then Delete**, one undo step. An asset can't be cut, since deleting assets is
   Remove Unused's job.
5. **The store copies a row from another store** (`Transaction::copy_row_from`), column by
   column with each value cloned. A table of the same name and column types must exist in
   both. Copying between documents (ADR-0026) uses it for every table now, instead of a typed
   list and a reflected fallback.

## Alternatives considered

- **Pasting by Duplicate** when the copy came from this document and the nodes still exist.
  Materials would be shared the same way. But a cut or edited original would paste
  differently from an untouched one, and pasting into another file would behave unlike
  pasting into this one. Reusing equal assets gives the same sharing in every case.
- **Pasting under the active node** instead of at the scene's roots. Selecting a node to paste
  next to it would then nest the paste inside it. The outliner already reparents by dragging.
- **Leaving out skins** whose joints are outside the copy, by copying the whole skeleton along.
  That pastes nodes that weren't selected.
- **A private clipboard** inside the app. Pasting between running copies of MishMesh, and into
  other glTF tools, would then not work.

## Consequences

- Nodes, subtrees and whole scenes move between documents, scenes and running copies of the
  app. Pasting a `.glb` copied from another app works too.
- Cutting and pasting nodes leaves their old meshes unused, as Delete does. Remove Unused
  clears them.
- Reusing equal assets compares images byte for byte, once per pasted image.
- The conformance run copies every scene of all 112 sample models and pastes it twice, once
  into the same document and once into a new one. Every result validates with no errors.
