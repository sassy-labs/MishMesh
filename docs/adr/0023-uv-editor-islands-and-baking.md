# 0023 — A UV editor in the viewport: islands, moving them, packing and rebaking

- Status: Proposed
- Date: 2026-10-30

## Context

glTF meshes carry their UVs as `TEXCOORD_n` attributes, and textures say which set they read
(`texCoord`, or `KHR_texture_transform`'s override). MishMesh couldn't show UVs at all, so there
was no way to see how a texture lands on a mesh, fix a misplaced island or tidy wasted texture
space. Import already promotes triangle meshes to the polygon form (ADR-0013), where UVs live on
corners, so a seam is two faces whose corners at a point differ.

What people expect comes from Blender's UV editor, Maya's UV Editor and RizomUV: a 2D view of the
unit square with a texture behind the UV wireframe, islands to select and move, and packing,
which lays islands out again without overlaps and with less wasted space.

## Decision

1. **The UV editor is a kind of view, not a panel.** Any viewport switches to it from its view
   menu, as it switches to Top or to a camera. It shows the mesh being edited, or else the active
   node's mesh. The view menu also chooses the UV set and the texture behind it: the textures the
   mesh's materials use, named by material and slot (ToyCar · Base Color), or a checker.
   Choosing a texture switches to the UV set it reads. The core draws the view: the unit square
   and its grid, the texture, the UV edges, the selected islands filled.
2. **Islands are computed, not stored**: faces joined by edges whose UVs match at both ends.
   Clicking selects an island (Shift adds or removes), dragging moves the selected islands, Esc
   cancels, and the move is one undo step (`uv.translate`). The island selection is viewing state
   of the UV view, like the 3D views' camera, not the mesh's element selection. Dragging empty
   space pans, the wheel zooms around the pointer, and Frame Selected fits the selected islands
   (else the unit square).
3. **Pack and rebake makes a new UV set** (`uv.pack`). Islands of a set keep their relative sizes
   and shapes and are laid out without overlaps on shelves, scaled to fill the square, with a
   margin in texels. They're only moved and scaled uniformly, never rotated or mirrored, so
   tangent-space normal maps stay valid. The packed UVs are a new `TEXCOORD_k`, and each texture
   of the mesh's materials that reads the old set is rebaked into a new image through the old
   UVs (with its `KHR_texture_transform` applied), then points to the new set. The old set stays,
   so textures that weren't rebaked (extension textures, so far) still work. A material that
   other meshes use too is copied first, so they keep their look.
4. **Sets are copied, packed and baked in steps.** `uv.duplicate` copies a set into a new
   one, `uv.pack_islands` packs a set's islands in place (without rebaking), and `uv.bake` points
   chosen texture infos (a material's texture slots) at another set, baking their textures from
   one set's layout onto the other's where asked. The UV editor's menu has the first two and opens
   a Bake Textures window for the third: from and onto which set (or onto a new packed copy of
   the source, which runs all three), the size and margin, every texture info with whether to
   point it at the new set and whether to bake it, and a preview of the selected one baked. A
   material that other meshes use is a problem only if one of them lacks the target set: the
   window names those, and offers to give this mesh its own copies of the materials first
   (the default), so the others keep reading sets they have. `uv.pack` (pack into a new set and
   rebake every texture reading the old one, in one go) stays for scripts. This replaces the
   earlier texture atlas command.
5. **Baking runs on the CPU**: each face's triangles are rasterised in the new UVs, each texel
   samples the old texture bilinearly with the sampler's wrapping, and the islands' edges are
   grown by the margin so mipmaps and filtering don't bleed the background in.

## Alternatives considered

- **A separate UV panel** (a dock beside the viewport): it would need its own canvas and input
  handling, where a view kind reuses the viewport's rendering, menu and layouts (a quad view can
  show UVs in one corner).
- **Storing islands or seams**: glTF has nowhere to keep them, and they follow from the UVs.
- **Sharing the mesh's element selection** with the 3D view, as Blender's sync mode does: more
  useful later for editing points and edges in UV space, but not needed to move islands.
- **Rebaking on the GPU**: faster for big textures, but the CPU version is simpler, needs no
  readback and runs in tests and headless scripts.
- **Packing with rotation** (tighter, as most packers allow): breaks tangent-space normal maps
  unless they're rebaked with their tangent frames turned, so it waits.

## Consequences

- Packing grows the file by a UV set and the rebaked images. Removing the old set when nothing
  reads it any more is a later step.
- Only a material's own texture slots (base colour, metallic-roughness, normal, occlusion,
  emissive) are listed and baked; extension textures (clearcoat and the rest) keep the set they
  read.
- Atlases across meshes or materials (several materials baked into one) can come back on top of
  these steps.
- The UV view only moves whole islands for now; editing points, edges and faces in UV space,
  rotating and scaling islands and unwrapping are later steps.
- Material variants (`KHR_materials_variants`) that point the mesh at other materials aren't
  rebaked.

## Updates, 2026-12-10

- The UV menu has grown: Smart UV Project… and Cube Projection… (ADR-0040), Bake Ambient Occlusion… and Bake Thickness… (ADR-0028). An old set can be removed by hand with Remove Attribute (ADR-0040); removing it automatically after a rebake is still to come.
- The checker is labelled Checkerboard.
- While dragging islands, Shift moves a tenth as far and Ctrl snaps to the grid.
