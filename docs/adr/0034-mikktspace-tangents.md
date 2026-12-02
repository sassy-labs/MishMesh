# 0034 — MikkTSpace tangents: drawn when missing, written on export

- Status: Accepted
- Date: 2026-12-02

## Context

A tangent-space normal map is only right in the tangent frame it was baked in. glTF says a
primitive's `TANGENT`s, when it has them, are that frame. When it has none, clients **should**
compute MikkTSpace tangents. Bakers (Blender, Substance, xNormal) bake against MikkTSpace too.

The viewport used neither. It derived the frame per pixel from screen-space derivatives (the glTF
Sample Viewer's fallback) and ignored `TANGENT` entirely. That's close on smooth UV layouts, but
it differs from MikkTSpace at UV seams and mirrored islands, and it gets files that ship their own
tangents wrong (NormalTangentMirrorTest). Promotion to the polygon form also drops `TANGENT`
([ADR-0013](0013-polygon-form-per-mesh-value.md)), since edits invalidate it, so edited meshes
never have tangents. ADR-0013 left "MikkTSpace tangents on export" as a later option. Gestaltor
has a "create tangents" operation.

## Decision

1. **MikkTSpace through `bevy_mikktspace`** (Zlib, MIT or Apache 2.0): safe Rust, byte-identical
   to the reference implementation with its default features, which is the point: the frame
   must be the one bakers used. The correction features stay off. It lives in
   `mishmesh_mesh::tangents`, shared by the viewport and export.
2. **glTF's V runs down the image**, MikkTSpace's up. The generated bitangent sign is flipped,
   so glTF's bitangent (normal × tangent × w) points up the image, as normal maps' green channel
   does. three.js does the same for glTF.
3. **Which UV set.** A material's tangent frame comes from its normal texture's UV set
   (`KHR_texture_transform`'s override included), else its clearcoat normal texture's, else its
   anisotropy texture's, else set 0 for untextured anisotropy. A material with none of these
   needs no frame (`mishmesh_document::tangent_set`).
4. **The viewport draws with vertex tangents.** It uses `TANGENT` when the primitive has it.
   Otherwise, when the material needs a frame, it generates MikkTSpace on upload, cached with
   the mesh (the UV set is part of the cache key). Corners that disagree at a vertex take the
   first corner's tangent. Without vertex normals the spec ignores tangents, and the derivative
   frame stays.
5. **Tangents aren't stored in the document.** They're derived data, like the primitives of a
   polygon-form mesh, and edits would invalidate stored ones (ADR-0013's reasoning). Imported
   `TANGENT`s on unpromoted meshes stay as they came.
6. **Export can write them.** `ExportOptions::tangents` (File → Export…'s *Write tangents*; the
   Python `tangents=True`) adds MikkTSpace `TANGENT`s to triangle-list primitives whose material
   needs a frame and that have none. Vertices whose corners need different tangents are split,
   with every attribute and morph target copied, so the written tangents are exact. Like lossy
   compression, this changes the primitives, so the copy leaves out `MISHMESH_editable_mesh`.
   Save doesn't write tangents.

## Alternatives considered

- **Keep the derivative frame and only use authored tangents**: cheaper, but generated frames
  would still disagree with the baker's at seams. The spec asks for MikkTSpace.
- **The `mikktspace` crate** (gltf-rs): a mechanical translation of the C code, with `unsafe`,
  and less maintained.
- **Generating tangents as a document command** (storing `TANGENT`): it would only hold until
  the next edit, and the polygon form drops it anyway.
- **Storing per-corner tangents in the polygon form**: exact through edits, but every edit would
  have to keep them current. Regenerating is cheap enough.

## Consequences

- Uploading a mesh whose material needs a frame and that has no tangents costs a MikkTSpace pass.
  That's milliseconds for typical meshes, but it runs on every re-upload: while sculpting or
  editing a normal-mapped mesh, each change pays it.
- At vertices where MikkTSpace's corners disagree (mirror seams on shared vertices), the viewport
  is approximate: it would need split vertices. Export splits them.
- Morph targets' `TANGENT` deltas still aren't applied.
- NormalTangentTest (generated) and NormalTangentMirrorTest (authored) render with every
  normal-mapped tile matching its reference, and join the sample renders.
