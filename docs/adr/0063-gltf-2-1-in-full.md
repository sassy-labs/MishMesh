# 0063 — glTF 2.1 (draft) in full: the rest of the draft, and saving as 2.1

- Status: Accepted
- Date: 2026-12-11
- Amends: [ADR-0062](0062-gltf-2-1-draft.md), decisions 4 and 6 and what it left out

## Context

ADR-0062 covered the draft's container and composition parts. Everything else was ignored or
refused: files with the new component types failed to open, and unique IDs, shapes, bounding
volumes and thumbnails were dropped. Export always wrote 2.0. Test assets following the draft
(`gltf21_package.glb`, `shape_types_external_asset.gltf` and others) use all of these. Their
colliders name core `mesh` and `convexMesh` shapes.

The draft (`draft-2.1` branch, read again on 2026-12-11, unchanged) adds the following, beyond
ADR-0062's items 1–4:

- **Version syntax**: `major.minor`, digits without leading zeros. A reader takes a later minor
  version and refuses a later major version or a `minVersion` it doesn't know.
- **Accessor component types**: sint32 (5124), float64 (5130), float16 (5131), sint64 (5134) and
  uint64 (5135). No core attribute uses them; custom `_` attributes and extensions may. Only 8- and
  16-bit integers can be normalized. Bounds outside JSON's safe integers are better left out.
- **Promoted extensions**: `node.visible` (`KHR_node_visibility`) and `material.emissiveStrength`
  (`KHR_materials_emissive_strength`). Both are recognized only when `minVersion` is at least 2.1,
  and the extension object wins when both are present. `visible` can be animated: path
  `"visible"`, STEP, uint8 output. WebP (`EXT_texture_webp`) may be a texture's `source`
  directly. `KHR_mesh_quantization`'s types are core.
- **Shapes** (from `KHR_implicit_shapes`) in a core `shapes` array, plus `mesh` and `convexMesh`
  shapes naming a mesh. `KHR_physics_rigid_bodies` geometry names these core shapes in 2.1.
- **`node.boundingVolume`**: a shape with its own translation, rotation and scale.
- **`uniqueIds`**: a map from ID to `{ pointer }`, a JSON pointer into the asset.
- **`asset.thumbnail`**: an image index.
- **The emissive rule**: with `minVersion` 2.1, `emissiveStrength` multiplies the emitted
  luminance. That is what `KHR_materials_emissive_strength` already says.
- At most one scene is recommended (a SHOULD: nothing to implement).

## Decision

MishMesh implements the whole draft, as read on 2026-12-11, and saves a document as 2.1 when it
is one.

1. **Versions** parse as `major.minor`. `version` 2.x opens. A `version` that doesn't parse but
   starts with "2." still opens, so a sloppy exporter's "2.0.1" isn't refused. `minVersion` must
   parse and lie within 2.0 to 2.1.
2. **New component types** load exactly. float16 decodes to `f32` (exactly) and saves back as
   float16, rounded to nearest even. sint32 uses the existing `Values::I32`. float64, sint64 and
   uint64 get `Values::F64`, `I64` and `U64`, read without going through `f64`, so 64-bit
   integers keep every bit. Saving writes each attribute in its own component type. Bounds of
   64-bit integers beyond ±(2^53 − 1) are left out. A mesh with 64-bit values has no polygon
   form: the editable form holds 32-bit values. Draco and sparse saving skip such data, which
   is written plain.
3. **Promoted extensions** import into the same tables as their extensions. The extension wins.
   `visible` and `emissiveStrength` are read whatever `minVersion` says: files from draft
   exporters leave it out, and the draft lets readers ignore them, not forbids reading them. An
   animated `visible` becomes a `KHR_animation_pointer` channel on the node's
   `KHR_node_visibility` flag. A texture whose `source` is a WebP image (by MIME type or `.webp`
   URI) gets it as its `EXT_texture_webp` source.
4. **Core shapes** import as `KHR_implicit_shapes` shapes do (into `Shape`). `mesh` and
   `convexMesh` shapes aren't rows: a collider, trigger or bounding volume naming one stores the
   mesh, and whether it is convex. That is how colliders already name meshes (ADR-0061). When a
   file has core shapes, `KHR_implicit_shapes` is not read.
5. **New tables** (`document/src/gltf21.rs`): `BoundingVolume` (node, then a shape or a mesh with
   its convex flag, its transform, extras and extensions), `UniqueId` (the ID, the object it
   points into, the rest of the pointer as `path`, extras and extensions) and `AssetThumbnail`.
   A bounding volume goes with its node. A unique ID goes with its object. A thumbnail goes
   with its image. Unique-ID pointers resolve to nodes, meshes, materials, textures, images,
   samplers, cameras, scenes, skins, animations, shapes and `KHR_lights_punctual` lights. IDs
   whose pointer names nothing else, or nothing that exists, are dropped with the file's other
   unknowns.
6. **Animation pointers resolve per file.** External assets (ADR-0062) bring their own
   animations, whose pointers name their own objects; each file's pointers now resolve against
   that file's objects instead of the opened file's.
7. **Export writes glTF 2.1** when the document is a 2.1 one (`Asset.version` ≥ 2.1), or holds
   what only 2.1 can say: a thumbnail, bounding volumes, unique IDs, or values of the new
   component types (`writes_gltf_2_1`). Otherwise it writes 2.0, as before. In 2.1 output:
   - shapes go in the core `shapes` array, not `KHR_implicit_shapes`. Mesh colliders and
     triggers, and mesh bounding volumes, name `mesh` and `convexMesh` shapes, added after the
     implicit ones, one per mesh and kind;
   - bounding volumes, unique IDs (pointing at the objects' indices in the written file) and the
     thumbnail are written;
   - `minVersion` is kept when it is at most the written version;
   - with `minVersion` 2.1, promoted features take their core form: `visible` (animated as path
     `"visible"`), `emissiveStrength`, and a WebP image with no fallback as the texture's
     `source`. Without it they stay extensions, which any reader takes.

   External assets are still merged on open and saved as one file; `files` isn't written.
8. **Remove Unused** (ADR-0037) keeps meshes and shapes bounding volumes name, and the thumbnail's
   image. A unique ID doesn't keep its object.

## Alternatives considered

- **Always writing 2.0**, as ADR-0062 did: a 2.1 file's shapes, bounding volumes, IDs and
  thumbnail would be lost on every save, and colliders on mesh shapes changed form.
- **Writing core forms whatever `minVersion` says**: 2.0 readers, and 2.1 readers going by the
  draft, would ignore `visible` and `emissiveStrength`. The extensions mean the same thing and
  every reader takes them.
- **Widening every value to 64 bits**: doubles memory for every mesh, for attributes no core
  semantic uses.
- **Storing `mesh` shapes as `Shape` rows**: colliders already name meshes directly (ADR-0061);
  a second way to say the same would need keeping both in step.

## Consequences

- The draft's test assets open and save with their shapes, bounding volumes, unique IDs and
  thumbnails, and their colliders keep naming mesh shapes.
- 2.0 files load and save as before. A 2.0 file saves as 2.1 only once it holds a 2.1-only
  feature.
- A document's version decides what export writes. Upgrading a document to 2.1 (roadmap) only
  needs to set `Asset.version`, and `minVersion` for the core forms.
- External assets' root extensions (`KHR_interactivity`, XMP packets) are still not merged: only
  the opened file's are kept.
- Tests: `core/crates/gltf/tests/gltf21.rs` covers core forms with `minVersion` 2.1 (and
  extensions without it), 2.0 files saving as 2.0, version syntax, core shapes with bounding
  volumes and colliders on mesh shapes (saving again the same), `KHR_implicit_shapes` staying in
  2.0 files, unique IDs and the thumbnail (with Remove Unused), animated `visible` both ways, a WebP
  source, and every new component type loading exactly and surviving a save. Unit tests cover
  every float16 value converting both ways, and pointer and version parsing.
