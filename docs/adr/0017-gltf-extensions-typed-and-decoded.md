# 0017 — Supported glTF extensions get typed data; compression is decoded on open

- Status: Accepted
- Date: 2026-10-28

## Context

So far MishMesh reads core glTF 2.0 only ([ADR-0012](0012-gltf-io.md)): unknown extensions pass
through as JSON, and a file listing anything in `extensionsRequired` is refused. Real-time
pipelines lean on extensions, and their compression and quantization extensions are usually
required, so files from gltfpack, KTX2 texture tools or Draco-compressed web assets can't be opened
at all. M8 makes MishMesh open and show what those pipelines produce; the advanced PBR material
extensions follow in M9. Decisions were needed on how supported extensions' data lives in the
document, which native libraries the compression extensions may pull in, and what saving a
compressed file writes.

## Decision

1. **Supported extensions get typed data**, as [02](../architecture/02-data-model.md) intends for
   extension data: attached tables keyed to their owner row (a node's punctual light, a mesh's
   instancing transforms, a material's variant mappings), or a field where the data is part of a
   value (a texture reference's transform). Reflection, Python and the property tools see them like
   core data. Import fills them and removes the extension from the owner's pass-through JSON; export
   writes them back and lists them in `extensionsUsed`. Unknown extensions keep passing through.
2. **A required extension is accepted once it's supported.** `extensionsRequired` is still checked,
   against the list of extensions MishMesh implements; anything else is refused with its name.
3. **Compression is decoded on open**: `EXT_meshopt_compression` (and its `KHR_` successor where
   files use it), `KHR_draco_mesh_compression` and `KHR_texture_basisu` (KTX2 with Basis Universal,
   transcoded to plain RGBA8 for now and saved as PNG). Decoding uses:
   - meshoptimizer (MIT), the reference native library, built from source by the `meshopt`
     crate;
   - draco-oxide (MIT or Apache 2.0) for Draco: a pure-Rust Draco codec whose decoder decoded
     all 377 primitives of the Khronos Draco samples in a spike, matching their face counts and
     bounds. It reads bitstream 2.2, Draco's default since 2017, and refuses older streams with
     an error naming the version;
   - basisu (Apache 2.0) for Basis Universal: a pure-Rust port of the current reference
     transcoder, verified byte-identical to it by its author. In a spike it transcoded all 94
     KTX2 textures of the Khronos samples (ETC1S with BasisLZ, UASTC with zstd), with a median
     difference of 1.9/255 from the models' PNG and JPEG originals.

   The two Rust decoders are young (draco-oxide is an alpha, basisu has had one release), so
   both are pinned to exact releases and the conformance run covers every Khronos sample that
   uses them.
4. **Saving writes uncompressed data.** The document holds ordinary decoded accessors and images,
   so a compressed file saves as an uncompressed one and no compression settings have to be guessed
   and replayed. Compressing on export is an explicit export option, later.
5. **`KHR_mesh_quantization` keeps its encodings**: quantized positions, normals and texture
   coordinates decode like any accessor and save in the encoding they came in, as accessors already
   do.

## Alternatives considered

- **Columns on core tables** for each extension's fields: simpler queries, but core tables would
  grow with every extension, and most rows would carry empty extension columns.
- **Keeping extensions as JSON and interpreting them on the fly** (renderer and editors reading
  the pass-through JSON): no schema work, but nothing could edit them through commands, reflection
  couldn't show them, and every reader would parse JSON.
- **Pure-Rust decoders only**, meshopt included: no native code in the core at all, but the
  `meshopt` crate builds the reference library without trouble, so a port wasn't looked for.
- **Google's Draco library** (C++, Apache 2.0), as first proposed: decodes every bitstream
  version and is the reference, but adds about 150 C++ files to build on every platform and in
  WASM, and parses untrusted files in C++. draco-oxide covers the bitstream real files use,
  memory-safely and faster.
- **Binomial's Basis Universal transcoder** (C++, Apache 2.0), as first proposed: the reference,
  but the `basis-universal` crate bundles version 1.16 from 2021 and doesn't expose its KTX2
  transcoder, so it would mean vendoring the current transcoder and zstd behind a C shim of our
  own, and parsing untrusted files in C++.
- **Re-compressing on save as the file came**: closer to the source file, but edited data would be
  re-compressed with settings guessed from the original.

## Consequences

- One native library joins the build (meshoptimizer's C++ sources, compiled through Cargo); the
  WASM build, when it comes, needs it compiled for WASM too, which it supports. draco-oxide and
  basisu are Rust and build for WASM as they are.
- Draco files from before 2017 (bitstreams 2.0 and 2.1) don't open.
- Draco can add vertices when it decodes (splitting non-manifold ones); a Draco primitive whose
  attributes or morph targets outside the stream don't match the decoded vertex count is refused
  rather than shown scrambled.
- Opening and saving a compressed file makes it bigger; the export option to compress fixes that.
- Textures from KTX2 are transcoded to RGBA8 on the CPU and kept as PNG; uploading
  GPU-compressed formats (BCn, ASTC, ETC2), which basisu can transcode to, is a later
  optimisation.
- Each supported extension needs sample files in the conformance run; the fetch script grows to
  include the Khronos extension samples.
