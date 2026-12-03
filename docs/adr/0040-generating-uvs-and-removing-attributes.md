# 0040 — Generating UV sets and removing vertex attributes

- Status: Proposed
- Date: 2026-12-03

## Context

A mesh without texture coordinates can't show a texture, and MishMesh can copy, move, pack and
bake UV sets ([ADR-0023](0023-uv-editor-islands-and-baking.md)) but not make one. Files often carry vertex
attributes nobody needs too (a second UV set, vertex colours a tool left behind, an unused
custom attribute), and nothing removes them. Gestaltor has both; Blender has Smart UV Project
and Cube Projection in its UV menu (U) and a remove button per UV map and colour attribute.
It's item 7 of the roadmap's gaps.

glTF numbers its indexed attributes (`TEXCOORD_n`, `COLOR_n`, `JOINTS_n`, `WEIGHTS_n`) from 0
without gaps, and a texture names the UV set it reads by that number (`texCoord`, or
`KHR_texture_transform`'s override). The validator calls a texture reading a set its
primitive lacks an error.

## Decision

1. **`uv.generate`** writes a UV set made from the geometry, on the mesh's polygon form
   (promoting it first), as one undo step:
   - **Smart UV Project** (the default): faces are grouped by the way they face. Taking faces
     largest first, a face more than the angle limit (66° by default, as in Blender) from
     every direction so far adds a direction. Each direction then moves to its faces'
     area-weighted mean normal, twice. Every face goes to the closest direction, and
     edge-connected faces with the same one make a chart. Each chart is projected flat
     along its direction, so lengths keep their proportions everywhere (one texel density). It
     is turned to its smallest bounding box, unless that saves under 1%, so upright charts stay
     upright. Then the charts are packed into the unit square with the existing shelf packer.
   - **Cube Projection**: each face is projected along the axis it faces most, a given size in
     metres (default 1) to one UV unit, without packing, for tiling textures.
   - Seen from outside a face, `u` runs right and `v` down, as glTF's image space has it, so
     images aren't mirrored; sides keep +Y up.
   - **Into a new set by default** (the first free number), so the textures reading the
     existing sets are left alone, or into a set the caller names, replacing it. A number past
     the first free one is refused.
2. **`mesh.remove_attribute`** removes a vertex attribute from every primitive of a mesh,
   with its morph target deltas, as one undo step. It edits the primitives themselves (and
   the polygon form if there is one), so it doesn't promote the mesh:
   - `POSITION` can't be removed.
   - `JOINTS_n` and `WEIGHTS_n` go together. The last pair isn't removed while a node skins
     the mesh.
   - **Indexed sets above the removed one move down a number**, so there are no gaps.
   - **Removing `TEXCOORD_n` is refused while any of the mesh's materials** (slots, primitives
     and material variants) **has a texture reading set `n`**, with the material and slot
     named. Their textures, extension textures and transform overrides that read later
     sets are renumbered down with them. That's refused too if another mesh uses the
     material, with a pointer to making it single-user, because renumbering would break the
     other mesh.
3. **In the app:** the UV view's menu gets Smart UV Project… and Cube Projection… (each a small
   dialog: angle limit and margin, or size; and which set, defaulting to a new one). They're
   enabled for any selected mesh with faces, including one with no UV set yet. The inspector's
   list of a primitive's attributes gets a remove button per attribute. Neither has a
   shortcut: Blender's U opens a menu, not a single operator.

## Alternatives considered

- **A conformal unwrap (LSCM or ABF)**, Blender's Unwrap. It needs seams to be marked and a
  sparse least-squares solve, and MishMesh has no seam marking. Smart UV Project needs neither
  and suits the meshes glTF files usually carry. Conformal unwrapping can follow seam marking.
- **xatlas** (C++), as many tools use. Better charts and packing, but another C++ dependency
  for the Windows, macOS and Linux builds. The pure-Rust charts here reuse the existing packer.
- **Generating into the shown set by default**, as Blender replaces the active UV map. That
  silently changes how every texture reading it looks. A new set changes nothing until a
  texture reads it, and the dialog can still pick an existing set.
- **Removing a set textures read, pointing them at set 0.** That fails when set 0 is the one
  removed, and changes what the textures show without saying so.
- **Copying shared materials** instead of refusing, as `uv.pack` does. Here the copy would
  only renumber, which surprises more than it helps; making a material single-user is one
  command already.

## Consequences

- Any mesh with faces can get a UV set and so show textures, then be baked onto (ADR-0023).
- Removing attributes keeps files valid: numbering stays gapless and no texture reads a missing
  set. Morph target deltas go with their attribute.
- Smart UV Project's charts are box-packed and never turned 90°, so packing is looser than
  Blender's. Overlapping faces inside one chart (a spiral seen from above) stay overlapped.
