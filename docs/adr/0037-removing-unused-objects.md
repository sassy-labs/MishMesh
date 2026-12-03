# 0037 — Removing unused objects

- Status: Accepted
- Date: 2026-12-03

## Context

Export writes every object in the document, used or not, so a file round-trips as it came.
Files from other tools often carry leftovers, though: materials nothing is drawn with, images no
texture shows, nodes in no scene. MishMesh has no way to remove them, short of deleting them
one by one, and the outliner shows nodes outside every scene, but not the rest. Gestaltor can
(its "remove unused" operations), as can Blender (File → Clean Up → Purge Unused Data). It's
item 5 of the roadmap's gaps, which asked whether export already drops such objects. It doesn't,
by design.

Buffers, buffer views and accessors aren't stored: their data lives in the rows that use it
([the data model](../architecture/02-data-model.md)). Export therefore never writes an
unused one, and there's nothing to remove.

## Decision

1. **`remove_unused(tx)`** (gltf crate) deletes everything no scene can reach, in dependency
   order so each step sees the last one's deletions:
   - **Nodes:** a node is used if it's in a scene's tree. So are the joints and skeleton of a skin
     a used node has, a used node's collider and trigger meshes and connected nodes, and the
     ancestors of each of those (their transforms place it), but not those ancestors' other
     children. **When the document has no scene, nodes stay:** it's then a library of nodes,
     not a scene with leftovers.
   - **What nodes use:** meshes, cameras, skins and lights no remaining node uses. Shapes,
     physics materials, collision filters and joints no remaining collider, trigger or node
     joint uses.
   - **Materials** no remaining primitive, material variant mapping or polygon slot uses.
   - **Textures** no remaining object refers to, found by walking every reflected column, so
     material extensions' textures count without a list of them. A texture's WebP source row and
     animation pointers don't count.
   - **Samplers and images** no remaining texture uses (images include WebP sources).
   - **XMP packets** no object links to any more.
   - **Animations:** channels whose animation pointer names a deleted object, samplers no
     channel uses, then animations left without channels (glTF requires one). Channels that
     targeted a deleted node already went with it.

   It returns how many of each kind went.
2. **Scenes and material variants always stay**, even if empty or unused. Each is something
   the user names and picks; an empty scene isn't a leftover.
3. **Animating an object doesn't make it used.** An animation pointer to a material no mesh
   draws with animates nothing visible, like a channel targeting a node in no scene.
4. **One undoable command, `document.remove_unused`**, in File → Clean Up as Remove Unused
   Objects. That's where Blender has Purge Unused Data, which has no default key, so neither
   does this. It fails with "nothing in the document is unused" when there's nothing to do,
   leaving no empty undo step.

## Alternatives considered

- **Dropping unused objects on export.** Files would then never round-trip byte-identically, and
  keeping something unused (a material library, a spare camera) is a fair choice.
- **Generic reachability through reflection.** Walking every handle from the scenes is shorter,
  but a handle doesn't say whether it's a use or ownership: a primitive names its mesh, a light's
  link row names the light, and both are ownership. The explicit rules say what a use is; the
  reflective walk is kept for textures only, where every reference is a use.
- **One command per kind**, as Gestaltor has. One pass is what Blender users expect, and undo
  covers removing too much. Per-kind commands can follow if asked for.
- **A report of what was removed.** The core returns the counts, but commands return no message
  today, so the app doesn't show them yet.

## Consequences

- The conformance run removes unused objects from all 112 sample models. Each result validates
  with no errors and with nothing of these kinds the validator calls unused, re-opens with
  nothing left to remove, and undoes byte-identically. Only one sample, with one material, had
  anything to remove; the validator agrees that the other 111 have none.
- New tables that refer to nodes, meshes, materials or the like need a rule here. Textures are
  found by reflection, so they need none.
- The app doesn't yet say what was removed (see above).
