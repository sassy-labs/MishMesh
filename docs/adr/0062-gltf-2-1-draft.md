# 0062 — glTF 2.1 (draft): GLBv3, chunk buffers and external assets

- Status: Accepted; decisions 4 and 6, and what it left out, amended by [ADR-0063](0063-gltf-2-1-in-full.md)
- Date: 2026-12-11

## Context

Khronos is working on glTF 2.1. As of 2026-12-11 it is a **draft only**. The ratified
specification is still 2.0 (2.0.1; ISO/IEC 12113:2022). khronos.org/gltf links "The glTF 2.1
Draft Specification" on the `draft-2.1` branch of KhronosGroup/glTF
(`specification/2.1/Specification.adoc`). Its "2.1" milestone still has open issues, with changes
merged as late as 2026-12-09, among them #2742 on GLBv3's implicit buffer 0 and trailing padding.

The draft's changes from 2.0:

1. **GLBv3**, beside GLBv2. The header (`glTF`, `uint32 version` = 3) is followed by a
   `uint64 length` whose top bit is 0. Each chunk is `uint32 chunkType`, `uint32 chunkEncoding`
   and `uint64 chunkLength`, then its data. Chunks start on 8-byte boundaries, with padding outside
   the length. Encoding 0 is plain, and unknown encodings MUST be refused when read. A file may
   hold several JSON and binary chunks in any order; the first JSON chunk is the asset. The GLB
   version is the container's, unrelated to `asset.version`.
2. **`buffer.chunk`**: a buffer names its GLB chunk by index. As in 2.0, buffer 0 with neither
   `uri` nor `chunk` uses the binary chunk after the JSON.
3. **A top-level `files` array**: each entry has a `uri` or `bufferView` and a required
   `mimeType`. glTF files may carry `aliases` that redirect URIs inside them to other entries.
   Aliases aren't inherited.
4. **External assets**: a top-level `externalAssets` array, each naming a glTF entry of `files`,
   and **`node.externalAsset`**. The external asset's default scene's root nodes attach as children
   of the node, one copy per referencing node. An asset without a default scene adds nothing.
   Cycles are forbidden.
5. Also: 64-bit and 16-bit accessor component types; a strict `major.minor` version syntax; at
   most one scene recommended; node visibility (`visible`, animatable when `minVersion` ≥ 2.1);
   unique IDs and a names split; shapes and bounding volumes; thumbnails; extensions promoted into
   the core spec; and, when `minVersion` ≥ 2.1, emissive strength scaling light luminance.

## Decision

MishMesh supports the draft's **container and composition** parts, items 1–4, as a subset. It
follows the draft as read on 2026-12-11 and will change with it.

1. **Import reads GLBv3** as well as GLBv2. Every chunk is kept, so buffers can name any of them
   by `chunk`. An unknown encoding refuses the chunk when something reads it, and refuses the
   file when the main JSON chunk has one. Buffer 0's implicit chunk is the first binary chunk
   after the main JSON chunk (as in 2.0), until #2742 settles it.
2. **External assets are merged on open.** For each node with `externalAsset`, the file is loaded
   through the same resolver: from a URI, a data URI or a buffer view, with its aliases applied to
   the URIs inside it. It is imported in the same transaction, without its asset and scenes. Its
   default scene's root nodes become the node's children, after the node's own. Each referencing
   node gets its own copy, as the spec asks. An external file's relative URIs resolve from its
   own folder; an embedded one's from its parent's. Nested assets work the same way. A cycle
   through named files is refused, and nesting deeper than 16 is refused as a cycle MishMesh
   couldn't name (the opened file has no name inside the crate).
3. **`minVersion` "2.1" opens** (anything above still doesn't). The asset row keeps the versions
   it was opened with.
4. **Export writes glTF 2.0 JSON.** External assets are already ordinary nodes, `files` isn't
   written, and `minVersion` is kept only when it is "2.0". The 2.1-only meanings MishMesh doesn't
   implement would otherwise be claimed.
5. **Textures may read any UV set.** glTF 2.1 lets a primitive have, say, `TEXCOORD_3` without
   `TEXCOORD_0` to `_2` (KhronosGroup/glTF#2720), and test assets do. The viewport has two UV
   inputs. Each material now picks which sets feed them (`renderer_uv_sets`): TEXCOORD_0 and _1,
   unless its textures read higher sets, which take inputs no texture of it reads.
6. **A node's `visible` is `KHR_node_visibility`'s**, which 2.1 promotes to the core: import
   reads it into the `NodeVisibility` table (the core property wins over the extension), so a
   hidden node hides its descendants, an external asset's included. Export writes it as the
   2.0 extension, as before. Animating `visible` (only with `minVersion` 2.1) isn't read.
7. **GLBv3 export is an option**: `ExportOptions::glb`, which is File → Export…'s "GLB version 3
   (glTF 2.1 draft)". It writes the JSON chunk, then the binary chunk, with zero padding, so buffer
   0 stays implicit and needs no `chunk`. GLBv2 stays the default, and Save always writes it.

Left out until the draft is ratified or a file needs them: item 5 in full. Files with the new
component types fail to open with an error. Unique IDs, shapes, bounding volumes and thumbnails
are ignored and not saved. The emissive rule isn't applied. Files with several scenes
open as before.

## Alternatives considered

- **Waiting for ratification**: 2.1 files already exist from exporters following the draft, and
  the container and composition parts are the ones a loader can't skip.
- **Keeping external assets as links** that are written back on save: the document would need a
  notion of nodes owned by another file, read-only or written through. Merging gives an editable
  document now; links can come later without changing files MishMesh writes today.
- **Flattening external assets at the JSON level** (renumbering every index into one root): every
  extension holding indices (lights, variants, physics, meshopt, the editable mesh, animation
  pointers) would need renumbering. Running the importer once per external asset gets each right
  for free.
- **Writing `chunk: 1` in GLBv3 exports**: harmless, but the implicit rule says the same, and
  the JSON stays plain 2.0.

## Consequences

- 2.1 `.glb` (v2 or v3) and `.gltf` files with external assets open like 2.0 files. 2.0 files
  load as before. The Qt app opens them by extension, as before.
- Saving a file opened with external assets writes one self-contained asset; the links are gone.
- Nodes of an external asset that aren't in its default scene are still imported, with no parent.
- A material reading more than two UV sets still reads the first input for the sets left over.
- `viewport/tests/render.rs` (`textures_read_higher_uv_sets_without_lower_ones`) renders a
  texture through TEXCOORD_1, _2 and _3 alone.
- Tests: `core/crates/gltf/tests/gltf21.rs` covers `visible` (hiding, saving as the extension,
  and hiding an included external asset), and GLBv3 with implicit and named chunks
  (including one before the JSON), unknown encodings, a GLBv3 export reopening to the same
  document, external assets by relative URI in a subfolder (two copies, after the node's own
  children), a GLB embedded in a GLBv3's buffer view, aliases, cycles, an asset without a default
  scene, non-glTF external files, and `minVersion` 2.1 saving as 2.0. `container.rs`'s unit tests
  cover the GLBv3 layout.
